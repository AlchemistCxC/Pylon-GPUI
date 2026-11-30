use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use agent_client_protocol_schema::v1::ErrorCode;
use async_channel::Sender;
use pylon_acp::adapter::permission_wire::{permission_response, permission_response_cancelled};
use pylon_acp::{AcpClient, AcpKind, RawMessage, RequestId};
use pylon_core::agent_config::{AgentDef, HostToolsMode};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc as channel, oneshot, watch};

use crate::model::Agent;

#[derive(Debug)]
pub enum Command {
    Prompt(String),
    Cancel,
    Permission {
        request: u64,
        option: Option<String>,
    },
    Shutdown,
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Ready,
    Text(String),
    Thought(String),
    Tool {
        id: String,
        summary: String,
    },
    Permission {
        request: u64,
        title: String,
        options: Vec<(String, String)>,
    },
    TurnDone,
    Error(String),
    Closed,
}

static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();

#[derive(Clone, Debug)]
pub struct SessionHandle {
    commands: channel::UnboundedSender<Command>,
    shutdown: watch::Sender<bool>,
}

impl SessionHandle {
    fn channel() -> (
        Self,
        channel::UnboundedReceiver<Command>,
        watch::Receiver<bool>,
    ) {
        let (commands, input) = channel::unbounded_channel();
        let (shutdown, closing) = watch::channel(false);
        (Self { commands, shutdown }, input, closing)
    }

    #[cfg(test)]
    pub(crate) fn test_channel() -> (
        Self,
        channel::UnboundedReceiver<Command>,
        watch::Receiver<bool>,
    ) {
        Self::channel()
    }

    pub fn send(&self, command: Command) -> Result<(), channel::error::SendError<Command>> {
        if matches!(command, Command::Shutdown) {
            return self
                .shutdown
                .send(true)
                .map_err(|_| channel::error::SendError(Command::Shutdown));
        }
        if *self.shutdown.borrow() {
            return Err(channel::error::SendError(command));
        }
        self.commands.send(command)
    }
}

pub fn launch(agent: Agent, workspace: PathBuf) -> (SessionHandle, async_channel::Receiver<Event>) {
    let (input, command_rx, closing) = SessionHandle::channel();
    let (events, output) = async_channel::bounded(128);
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("pylon-acp")
            .build()
            .map_err(|error| error.to_string())
    });
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = events.try_send(Event::Error(error.clone()));
            let _ = events.try_send(Event::Closed);
            return (input, output);
        }
    };
    runtime.spawn(async move {
        let result = session(agent.definition(), workspace, command_rx, closing, &events).await;
        if let Err(error) = result {
            let _ = events.send(Event::Error(error)).await;
        }
        let _ = events.send(Event::Closed).await;
    });
    (input, output)
}

struct Connection(AcpClient);

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

async fn session(
    definition: AgentDef,
    workspace: PathBuf,
    commands: channel::UnboundedReceiver<Command>,
    mut closing: watch::Receiver<bool>,
    events: &Sender<Event>,
) -> Result<(), String> {
    let (conn, id, inbox) = tokio::select! {
        biased;
        _ = closing.changed() => return Ok(()),
        _ = events.closed() => return Ok(()),
        connection = establish(definition, workspace) => connection?,
    };
    let client = &conn.0;
    let mut permissions = Permissions::default();
    let explicit_shutdown = tokio::select! {
        biased;
        signal = closing.changed() => signal.is_ok() && *closing.borrow(),
        _ = events.closed() => false,
        result = turns(client, &id, inbox, commands, events, &mut permissions) => return result,
    };
    if !explicit_shutdown {
        return Ok(());
    }
    permissions.cancel_all(client).await;
    if client.protocol.close_via_rpc() {
        let params = pylon_acp::session_close_params(&id)?;
        if let Ok(close) = client.prepare_rpc(pylon_acp::METHOD_SESSION_CLOSE, params) {
            // An unresponsive agent must not delay window or application shutdown.
            let _ = tokio::time::timeout(Duration::from_millis(400), close.complete()).await;
        }
    }
    Ok(())
}

async fn establish(
    mut def: AgentDef,
    workspace: PathBuf,
) -> Result<(Connection, String, pylon_acp::NotificationInbox), String> {
    let workspace = std::path::absolute(workspace).map_err(|error| error.to_string())?;
    if def.hermes_profile.is_some() {
        let profile = pylon_core::hermes::resolve_profile_dir(&def, None).ok_or(
            "Unable to resolve the requested Hermes profile. Install Hermes or set HERMES_HOME.",
        )?;
        def.hermes_profile = Some(profile.to_string_lossy().into_owned());
    }
    let cwd = def
        .cwd
        .as_deref()
        .map_or_else(|| workspace.clone(), |cwd| workspace.join(cwd));
    let executable = Path::new(&def.exe);
    if executable.is_relative() && executable.components().count() > 1 {
        def.exe = cwd.join(executable).to_string_lossy().into_owned();
    }
    def.cwd = Some(cwd.to_string_lossy().into_owned());
    let protocol = def.acp.get_or_insert_with(Default::default);
    protocol.initialize_caps = Some(json!({}));
    protocol.host_tools = Some(HostToolsMode::Agent);
    protocol.host_terminal = Some(HostToolsMode::Agent);
    let conn = Connection(
        AcpClient::connect_with_logs(&def, None)
            .await
            .map_err(|e| e.to_string())?,
    );
    let client = &conn.0;
    if let Some(trace) = client.wire_trace() {
        trace.set_enabled(false);
    }
    let mut inbox = client
        .take_notification_inbox()
        .ok_or("agent inbox unavailable")?;
    let mut crashed = client.crashed_receiver();
    let params = pylon_acp::session_new_params(
        &workspace.to_string_lossy(),
        Vec::new(),
        client.protocol.mcp_servers,
    )?;
    let start = client
        .prepare_rpc(pylon_acp::METHOD_SESSION_NEW, params)
        .map_err(|e| e.to_string())?
        .complete();
    tokio::pin!(start);
    let id = loop {
        tokio::select! {
            response = &mut start => {
                let value = response.map_err(|error| error.to_string())?;
                break pylon_acp::session_id_from(&value).map_err(|error| error.to_string())?;
            }
            _ = disconnected(&mut crashed) => return Err("Agent disconnected during session/new".into()),
            frame = inbox.recv_biased() => {
                let raw = frame.ok_or("Agent closed during session/new")?.raw;
                if let Some(id) = raw.id {
                    if raw.kind == AcpKind::PermissionRequest {
                        client.responder().respond(id, permission_response_cancelled()).await;
                    } else {
                        client.responder().respond_error(
                            id, ErrorCode::MethodNotFound, "Client method unavailable during session/new",
                        ).await;
                    }
                }
            }
        }
    };
    Ok((conn, id, inbox))
}

async fn turns(
    client: &AcpClient,
    id: &str,
    mut inbox: pylon_acp::NotificationInbox,
    mut commands: channel::UnboundedReceiver<Command>,
    events: &Sender<Event>,
    permissions: &mut Permissions,
) -> Result<(), String> {
    let mut crashed = client.crashed_receiver();
    emit(events, Event::Ready).await?;
    let mut turn: Option<oneshot::Receiver<RawMessage>> = None;
    let mut activity_deadline = None;
    let mut cancel_deadline = None;
    let mut preceding_ingress = 0;
    let mut tools = ToolUpdates::default();
    loop {
        tokio::select! {
            biased;
            _ = until(cancel_deadline) =>
                return Err("Agent did not acknowledge cancellation".into()),
            command = commands.recv() => match command {
                None | Some(Command::Shutdown) => return Ok(()),
                Some(Command::Prompt(text)) if turn.is_none() => {
                    let blocks = vec![json!({"type": "text", "text": text})];
                    let rpc = client.prepare_prompt(id, blocks).map_err(|error| error.to_string())?;
                    preceding_ingress = client.backend.telemetry.snapshot().last_ingress_seq;
                    turn = Some(rpc.send_keep_rx().await.map_err(|error| error.to_string())?);
                    activity_deadline = activity_timeout(client.protocol.first_token_timeout());
                }
                Some(Command::Prompt(_)) => {
                    emit(events, Event::Error("A turn is already running".into())).await?;
                }
                Some(Command::Cancel) if turn.is_some() && cancel_deadline.is_none() => {
                    permissions.cancel_all(client).await;
                    cancel_deadline = cancel(client, id).await?;
                    activity_deadline = None;
                }
                Some(Command::Cancel) => {}
                Some(Command::Permission { request, option }) => {
                    if permissions.answer(client, request, option).await && turn.is_some() {
                        activity_deadline = activity_timeout(client.protocol.idle_timeout());
                    }
                }
            },
            frame = inbox.recv_biased() => {
                let frame = frame.ok_or("Agent connection closed")?;
                let current_turn = turn.is_some() && frame.ingress_seq > preceding_ingress;
                let raw = frame.raw;
                if raw.kind == AcpKind::Crashed {
                    return Err("Agent disconnected".into());
                }
                if let Some(request_id) = raw.id {
                    if raw.kind == AcpKind::PermissionRequest {
                        permissions.receive(
                            client, request_id, raw.params.as_ref(), id, current_turn && cancel_deadline.is_none(), events,
                        ).await?;
                    } else {
                        client.responder().respond_error(
                            request_id, ErrorCode::MethodNotFound, "Unsupported client method",
                        ).await;
                    }
                } else if raw.kind == AcpKind::SessionUpdate
                    && let Some(params) = raw.params.as_ref().filter(|p| p["sessionId"] == id)
                {
                    if turn.is_some() && cancel_deadline.is_none() {
                        activity_deadline = activity_timeout(client.protocol.idle_timeout());
                    }
                    if current_turn && let Some(event) = update(params, id, &mut tools) {
                        emit(events, event).await?;
                    }
                }
            }
            response = async { turn.as_mut().unwrap().await }, if turn.is_some() => {
                turn = None;
                tools = ToolUpdates::default();
                cancel_deadline = None;
                activity_deadline = None;
                permissions.cancel_all(client).await;
                let response = response.map_err(|_| "Agent closed before completing the turn")?;
                if let Some(error) = turn_error(response) {
                    emit(events, Event::Error(error)).await?;
                }
                emit(events, Event::TurnDone).await?;
            }
            _ = until(activity_deadline), if permissions.entries.is_empty() => {
                activity_deadline = None;
                cancel_deadline = cancel(client, id).await?;
                emit(events, Event::Error("Agent response timed out".into())).await?;
            }
            _ = disconnected(&mut crashed) => return Err("Agent disconnected".into()),
        }
    }
}

async fn emit(events: &Sender<Event>, event: Event) -> Result<(), String> {
    events
        .send(event)
        .await
        .map_err(|_| "Window closed".to_owned())
}

async fn disconnected(crashed: &mut watch::Receiver<bool>) {
    let _ = crashed.wait_for(|value| *value).await;
}

fn activity_timeout(seconds: u64) -> Option<tokio::time::Instant> {
    (seconds > 0)
        .then(|| tokio::time::Instant::now().checked_add(Duration::from_secs(seconds)))
        .flatten()
}

async fn until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn cancel(client: &AcpClient, session: &str) -> Result<Option<tokio::time::Instant>, String> {
    tokio::time::timeout(
        Duration::from_secs(pylon_acp::DEFAULT_WRITE_TIMEOUT_SECS),
        client.cancel_session(session),
    )
    .await
    .map_err(|_| "Sending session/cancel timed out")?
    .map_err(|error| error.to_string())?;
    Ok(tokio::time::Instant::now()
        .checked_add(Duration::from_secs(client.protocol.cancel_settle_timeout())))
}

fn turn_error(response: RawMessage) -> Option<String> {
    if let Some(error) = response.error {
        return Some(
            error
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| error.to_string()),
        );
    }
    let value = response.result.unwrap_or(Value::Null);
    if value["stopReason"] == "cancelled" {
        return None;
    }
    pylon_acp::prompt_stop_outcome(&value)
        .err()
        .map(|error| error.to_string())
}

#[derive(Default)]
struct ToolUpdates(HashMap<String, (String, Option<String>)>);

impl ToolUpdates {
    fn apply(&mut self, update: &Value) -> Option<Event> {
        let id = update["toolCallId"].as_str()?;
        let title = update["title"].as_str();
        let status = update["status"].as_str();
        use std::collections::hash_map::Entry;
        let (title, status) = match self.0.entry(id.to_owned()) {
            Entry::Vacant(entry) => {
                entry.insert((title.unwrap_or(id).to_owned(), status.map(str::to_owned)))
            }
            Entry::Occupied(entry) => {
                let value = entry.into_mut();
                let (old_title, old_status) = &mut *value;
                let title = title.filter(|value| *value != old_title);
                let status = status.filter(|value| Some(*value) != old_status.as_deref());
                if title.is_none() && status.is_none() {
                    return None;
                }
                if let Some(title) = title {
                    title.clone_into(old_title);
                }
                if let Some(status) = status {
                    *old_status = Some(status.to_owned());
                }
                value
            }
        };
        let summary = match status {
            Some(status) => format!("{title} · {status}"),
            None => title.clone(),
        };
        Some(Event::Tool {
            id: id.to_owned(),
            summary,
        })
    }
}

fn update(params: &Value, session: &str, tools: &mut ToolUpdates) -> Option<Event> {
    if params["sessionId"].as_str()? != session {
        return None;
    }
    let update = &params["update"];
    match update["sessionUpdate"].as_str()? {
        kind @ ("agent_message_chunk" | "agent_thought_chunk" | "agent_reasoning_chunk") => {
            let content = &update["content"];
            if content["type"].as_str().is_some_and(|kind| kind != "text") {
                return None;
            }
            let text = content["text"].as_str()?.to_owned();
            Some(if kind == "agent_message_chunk" {
                Event::Text(text)
            } else {
                Event::Thought(text)
            })
        }
        "tool_call" | "tool_call_update" => tools.apply(update),
        _ => None,
    }
}

#[derive(Default)]
struct Permissions {
    next: u64,
    entries: HashMap<u64, (RequestId, Vec<String>)>,
}

impl Permissions {
    async fn receive(
        &mut self,
        client: &AcpClient,
        wire: RequestId,
        params: Option<&Value>,
        session: &str,
        accepting: bool,
        events: &Sender<Event>,
    ) -> Result<(), String> {
        let Some(params) = params.filter(|p| {
            p["sessionId"].as_str() == Some(session)
                && accepting
                && self.entries.len() < pylon_acp::MAX_PENDING_PERMISSIONS
        }) else {
            client
                .responder()
                .respond(wire, permission_response_cancelled())
                .await;
            return Ok(());
        };
        let title = params
            .pointer("/toolCall/title")
            .or_else(|| params.pointer("/toolCall/toolCallId"))
            .or_else(|| params.get("toolCallId"))
            .and_then(Value::as_str)
            .unwrap_or("Permission requested")
            .to_owned();
        let options: Vec<_> = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| {
                let id = item["optionId"].as_str()?;
                Some((
                    id.to_owned(),
                    item["name"].as_str().unwrap_or(id).to_owned(),
                ))
            })
            .collect();
        if options.is_empty() {
            client
                .responder()
                .respond_error(wire, ErrorCode::InvalidParams, "No permission options")
                .await;
            return Ok(());
        }
        self.next += 1;
        let request = self.next;
        self.entries.insert(
            request,
            (wire, options.iter().map(|(id, _)| id.clone()).collect()),
        );
        events
            .send(Event::Permission {
                request,
                title,
                options,
            })
            .await
            .map_err(|e| e.to_string())
    }

    async fn answer(&mut self, client: &AcpClient, request: u64, option: Option<String>) -> bool {
        if let Some((wire, options)) = self.entries.remove(&request) {
            let result = option
                .filter(|id| options.contains(id))
                .map_or_else(permission_response_cancelled, |id| permission_response(&id));
            return client.responder().respond(wire, result).await;
        }
        false
    }

    async fn cancel_all(&mut self, client: &AcpClient) {
        for (_, (wire, _)) in self.entries.drain() {
            client
                .responder()
                .respond(wire, permission_response_cancelled())
                .await;
        }
    }
}

#[cfg(test)]
mod tests;
