mod control;
pub(crate) mod host;
mod prediction;
use control::{ActiveSession, AfterIngress, Delivered, Flight};
pub use control::{Control, SessionOptions};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use agent_client_protocol_schema::v1::ErrorCode;
use async_channel::Sender;
use pylon_acp::adapter::permission_wire::{permission_response, permission_response_cancelled};
use pylon_acp::{AcpClient, AcpKind, RawMessage, RequestId};
use pylon_core::agent_config::AgentDef;
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc as channel, oneshot, watch};

use crate::model::Agent;

#[derive(Debug)]
pub enum Command {
    Prompt(String),
    PromptBlocks(Vec<Value>),
    Control(Control),
    Predict {
        request: u64,
        instruction: String,
    },
    CancelPrediction {
        request: u64,
    },
    HostAnswer {
        request: u64,
        action: String,
        values: Value,
    },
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
    Negotiated(Value),
    Session {
        id: String,
        state: Value,
    },
    ReplayStart(String),
    ReplayEnd {
        id: String,
        success: bool,
    },
    Update(Value),
    Prediction {
        request: u64,
        result: Result<Option<String>, String>,
    },
    Stop(String),
    ControlResult {
        method: String,
        result: Result<Value, String>,
    },
    HostInteraction(host::HostForm),
    HostDismissed(u64),
    HostUrlComplete(String),
    HostOpenUrl(String),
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

#[cfg(test)]
pub fn launch(agent: Agent, workspace: PathBuf) -> (SessionHandle, async_channel::Receiver<Event>) {
    launch_with(agent, workspace, SessionOptions::default())
}

pub fn launch_with(
    agent: Agent,
    workspace: PathBuf,
    options: SessionOptions,
) -> (SessionHandle, async_channel::Receiver<Event>) {
    launch_inner(agent, workspace, options, None)
}

pub fn launch_control(
    agent: Agent,
    workspace: PathBuf,
    options: SessionOptions,
    start: Control,
) -> (SessionHandle, async_channel::Receiver<Event>) {
    launch_inner(agent, workspace, options, Some(start))
}

fn launch_inner(
    agent: Agent,
    workspace: PathBuf,
    options: SessionOptions,
    start: Option<Control>,
) -> (SessionHandle, async_channel::Receiver<Event>) {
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
        let result = session(
            (agent.id.clone(), agent.definition()),
            workspace,
            options,
            start,
            command_rx,
            closing,
            &events,
        )
        .await;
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
    (agent_id, definition): (String, AgentDef),
    workspace: PathBuf,
    options: SessionOptions,
    start: Option<Control>,
    commands: channel::UnboundedReceiver<Command>,
    mut closing: watch::Receiver<bool>,
    events: &Sender<Event>,
) -> Result<(), String> {
    let workspace = std::path::absolute(workspace).map_err(|e| e.to_string())?;
    let (conn, mut host, definition) = tokio::select! {
        biased;
        _ = closing.changed() => return Ok(()),
        _ = events.closed() => return Ok(()),
        connection = connect(definition, &workspace) => connection?,
    };
    let client = &conn.0;
    let inbox = client
        .take_notification_inbox()
        .ok_or("Agent inbox unavailable")?;
    let mut permissions = Permissions::default();
    let mut active = ActiveSession::new(agent_id, definition, &workspace, options);
    let mut prediction = prediction::Prediction::default();
    let (explicit, result) = tokio::select! {
        biased;
        signal = closing.changed() => (signal.is_ok() && *closing.borrow(),Ok(())),
        _ = events.closed() => (false,Ok(())),
        result = turns(client,&mut active,inbox,commands,events,&mut permissions,&mut host,&mut prediction,start) => (false,result),
    };
    prediction.shutdown(client).await;
    if explicit {
        permissions.cancel_all(client).await;
    }
    host.shutdown(client, events).await;
    if explicit
        && client.protocol.close_via_rpc()
        && let Some(id) = active.id
        && let Ok(params) = pylon_acp::session_close_params(&id)
        && let Ok(close) = client.prepare_rpc(pylon_acp::METHOD_SESSION_CLOSE, params)
    {
        let _ = tokio::time::timeout(Duration::from_millis(400), close.complete()).await;
    }
    result
}

async fn connect(
    mut def: AgentDef,
    workspace: &Path,
) -> Result<(Connection, host::HostState, AgentDef), String> {
    if def.hermes_profile.is_some() {
        let profile = pylon_core::hermes::resolve_profile_dir(&def, None).ok_or(
            "Unable to resolve the requested Hermes profile. Install Hermes or set HERMES_HOME.",
        )?;
        def.hermes_profile = Some(profile.to_string_lossy().into_owned());
    }
    let cwd = def
        .cwd
        .as_deref()
        .map_or_else(|| workspace.to_owned(), |cwd| workspace.join(cwd));
    let executable = Path::new(&def.exe);
    if executable.is_relative() && executable.components().count() > 1 {
        def.exe = cwd.join(executable).to_string_lossy().into_owned();
    }
    def.cwd = Some(cwd.to_string_lossy().into_owned());
    let host = host::HostState::configure(&mut def, workspace)?;
    let conn = Connection(
        AcpClient::connect_with_logs(&def, None)
            .await
            .map_err(|e| e.to_string())?,
    );
    let client = &conn.0;
    if let Some(trace) = client.wire_trace() {
        trace.set_enabled(false);
    }
    Ok((conn, host, def))
}

#[allow(clippy::too_many_arguments)]
async fn turns<'a>(
    client: &'a AcpClient,
    active: &mut ActiveSession,
    mut inbox: pylon_acp::NotificationInbox,
    mut commands: channel::UnboundedReceiver<Command>,
    events: &Sender<Event>,
    permissions: &mut Permissions,
    host: &mut host::HostState,
    prediction: &mut prediction::Prediction<'a>,
    start: Option<Control>,
) -> Result<(), String> {
    let mut crashed = client.crashed_receiver();
    emit(
        events,
        Event::Negotiated(client.initialize_metadata().clone()),
    )
    .await?;
    let fallback_load = start.is_none() && active.options.remote_id.is_some();
    let bootstrap = match start {
        Some(op) => op,
        None => active.initial(client)?,
    };
    if !bootstrap.binding() {
        return Err("Expected new, load or resume as the initial operation".into());
    }
    let mut automatic = true;
    let mut authentication_retry = None;
    let mut flight = Some(begin(active, client, bootstrap, events).await?);
    let mut turn: Option<AfterIngress<Result<RawMessage, oneshot::error::RecvError>>> = None;
    let mut delivered = Delivered::default();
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
                Some(cmd @ (Command::Prompt(_) | Command::PromptBlocks(_))) => {
                    let blocks=match cmd { Command::Prompt(text)=>vec![json!({"type":"text","text":text})], Command::PromptBlocks(blocks)=>blocks, _=>unreachable!() };
                    let prepared = (|| {
                        let id=active.id.as_deref().ok_or("No remote session is ready")?;
                        if turn.is_some() || flight.is_some() || prediction.active() {return Err("Another operation is active".into());}
                        control::validate_blocks(&blocks,client)?;
                        client.prepare_prompt(id,blocks).map_err(|e|e.to_string())
                    })();
                    match prepared {
                        Ok(rpc) => {
                            preceding_ingress = client.backend.telemetry.snapshot().last_ingress_seq;
                            turn = Some(AfterIngress::new(rpc.send_keep_rx().await.map_err(|e|e.to_string())?));
                            activity_deadline = activity_timeout(client.protocol.first_token_timeout());
                        }
                        Err(error) => { emit(events,Event::Error(error)).await?;emit(events,Event::TurnDone).await?; }
                    }
                }
                Some(Command::Control(op)) => {
                    let method=op.method();
                    let result=if turn.is_some() || flight.is_some() || prediction.active() {
                        Err("Wait for the current operation to finish".into())
                    } else { begin(active,client,op,events).await };
                    match result {
                        Ok(new) => { flight=Some(new); automatic=false; }
                        Err(error)=> emit(events,Event::ControlResult{method:method.into(),result:Err(error)}).await?,
                    }
                }
                Some(Command::Predict{request,instruction}) => {
                    let started = if turn.is_some() || flight.is_some(){Err("Wait for the current operation to finish".into())}
                        else {prediction.start(client,active,request,instruction)};
                    if let Err(error)=started {emit(events,Event::Prediction{request,result:Err(error)}).await?;}
                }
                Some(Command::CancelPrediction{request}) => {client.backend.prediction.cancel(&request.to_string());}
                Some(Command::Cancel) if turn.is_some() && cancel_deadline.is_none() => {
                    permissions.cancel_all(client).await;
                    host.cancel_turn(client,events).await;
                    cancel_deadline = cancel(client,active.id.as_deref().unwrap_or_default()).await?;
                    activity_deadline = None;
                }
                Some(Command::Cancel) => {}
                Some(Command::Permission { request, option }) => {
                    if permissions.answer(client, request, option).await && turn.is_some() {
                        activity_deadline = activity_timeout(client.protocol.idle_timeout());
                    }
                }
                Some(Command::HostAnswer{request,action,values})=>{
                    host.answer(client,request,action,values,events).await?;
                    if turn.is_some() { activity_deadline=activity_timeout(client.protocol.idle_timeout()); }
                }
            },
            (request,result) = prediction.finish(), if prediction.active() => {
                emit(events,Event::Prediction{request,result}).await?;
            }
            frame = inbox.recv_biased() => {
                let frame = frame.ok_or("Agent connection closed")?;
                delivered.observe(frame.ingress_seq);
                let current_turn = turn.is_some() && frame.ingress_seq > preceding_ingress;
                let mut raw = frame.raw;
                if raw.kind == AcpKind::ProviderExtension {
                    raw.params=pylon_acp::wrap_provider_extension_notification(raw.method.as_deref().unwrap_or_default(),raw.params);
                    raw.kind=AcpKind::SessionUpdate;
                }
                if raw.kind == AcpKind::Crashed {return Err("Agent disconnected".into());}
                let replay=flight.as_ref().and_then(|f|match &f.op{Control::Load(id)=>Some(id.as_str()),_=>None});
                if raw.kind==AcpKind::ElicitationComplete && raw.id.is_none(){
                    host.complete_url(client,raw.params.as_ref(),events).await?;
                } else if let Some(request_id) = raw.id {
                    if raw.kind == AcpKind::PermissionRequest {
                        permissions.receive(client, request_id, raw.params.as_ref(), active.id.as_deref().unwrap_or_default(), current_turn && cancel_deadline.is_none(), events).await?;
                    } else {
                        let context=(replay.or(active.id.as_deref()),(current_turn || flight.is_some()) && cancel_deadline.is_none());
                        host.request(client,request_id,raw.method.as_deref().unwrap_or_default(),raw.params,context,events).await?;
                    }
                } else if raw.kind == AcpKind::SessionUpdate && let Some(mut params)=raw.params {
                    let sid=params["sessionId"].as_str();
                    let is_replay=replay.is_some() && sid==replay;
                    let bound=active.id.is_some() && sid==active.id.as_deref();
                    if let (Some(sid),Some(pending))=(sid,flight.as_mut()) {
                        pending.remember(sid,&params["update"])?;
                    }
                    if is_replay || bound {
                        if current_turn && cancel_deadline.is_none(){ activity_deadline=activity_timeout(client.protocol.idle_timeout()); }
                        let source=params.get_mut("update").map(Value::take).unwrap_or_default();
                        if bound { active.observe(&source); }
                        publish_update(events,source,is_replay || current_turn,&mut tools).await?;
                    }
                }
            }
            result = async {flight.as_mut().unwrap().reply.finish(client,delivered.through).await}, if flight.is_some()=>{
                let mut completed=flight.take().unwrap();
                let op=completed.op.clone();
                let old_id=active.id.clone();
                host.cancel_all(client,events).await;
                let method=completed.method.to_owned();
                let result=result.and_then(|value|{
                    if !value.is_object() {return Err("Malformed agent response: expected an object".to_owned().into());}
                    if matches!(op,Control::Fork) {
                        control::fork_id(&value,active.id.as_deref().unwrap_or_default())?;
                    }
                    if matches!(op,Control::List{..}) && !value["sessions"].is_array(){
                        return Err("Malformed session list".to_owned().into());
                    }
                    if op.binding() {active.bind(&op,&value)?;}
                    Ok(value)
                });
                if let Control::Load(id)=&op {
                    emit(events,Event::ReplayEnd{id:id.clone(),success:result.is_ok()}).await?;
                    tools=ToolUpdates::default();
                }
                match result {
                    Ok(value)=>{
                        if old_id.is_some() && ((op.binding() && old_id!=active.id) || matches!(&op, Control::Delete(id) if Some(id)==old_id.as_ref())) {
                            host.cancel_turn(client,events).await;
                        }
                        if op.binding(){
                            let id=active.id.clone().unwrap();
                            let early=completed.take_metadata(&id);
                            for update in &early {active.observe(update);}
                            emit(events,Event::Session{id,state:active.state.clone()}).await?;
                            for update in early {emit(events,Event::Update(update)).await?;}
                            emit(events,Event::Ready).await?;
                        } else {
                            let changes=control_updates(&op,&value);
                            for change in changes {active.observe(&change);emit(events,Event::Update(change)).await?;}
                            emit(events,Event::ControlResult{method,result:Ok(value)}).await?;
                            if matches!(op,Control::Authenticate(_)) && let Some(retry)=authentication_retry.take(){
                                flight=Some(begin(active,client,retry,events).await?);
                            } else if let Control::Delete(target)=op && active.id.as_ref()==Some(&target) {
                                active.id=None;
                                return Ok(());
                            }
                        }
                    }
                    Err(error)=>{
                        if automatic && fallback_load && matches!(op,Control::Resume(_)) && error.is_method_not_found() && control::allowed(client,"load") {
                            flight=Some(begin(active,client,Control::Load(active.options.remote_id.clone().unwrap()),events).await?);
                            continue;
                        }
                        let authentication=error.rpc_failure_kind()==Some(pylon_acp::RpcFailureKind::AuthRequired)
                            && client.initialize_metadata()["authMethods"].as_array().is_some_and(|a|!a.is_empty());
                        emit(events,Event::ControlResult{method,result:Err(error.to_string())}).await?;
                        if authentication && op.binding() { authentication_retry=Some(op); }
                        else if automatic && active.id.is_none() {return Err(error.to_string());}
                    }
                }
                automatic=false;
            }
            response = async { turn.as_mut().unwrap().finish(client,delivered.through).await }, if turn.is_some() => {
                turn = None;
                tools = ToolUpdates::default();
                cancel_deadline = None;
                activity_deadline = None;
                permissions.cancel_all(client).await;
                host.cancel_all(client,events).await;
                let response = response.map_err(|_| "Agent closed before completing the turn")?;
                let error=turn_error(&response);
                if let Some(reason)=response.result.as_ref().and_then(|v|v["stopReason"].as_str()){
                    emit(events,Event::Stop(reason.to_owned())).await?;
                }
                if let Some(Value::Object(mut extra))=response.result {
                    extra.remove("stopReason");
                    if !extra.is_empty() {
                        extra.insert("sessionUpdate".into(),json!("prompt_result"));
                        emit(events,Event::Update(Value::Object(extra))).await?;
                    }
                }
                if let Some(error) = error {emit(events, Event::Error(error)).await?;}
                emit(events, Event::TurnDone).await?;
            }
            _ = until(activity_deadline), if permissions.entries.is_empty() && !host.has_pending() => {
                activity_deadline = None;
                host.cancel_turn(client,events).await;
                cancel_deadline = cancel(client,active.id.as_deref().unwrap_or_default()).await?;
                emit(events, Event::Error("Agent response timed out".into())).await?;
            }
            _ = disconnected(&mut crashed) => return Err("Agent disconnected".into()),
        }
    }
}

async fn begin(
    active: &ActiveSession,
    client: &AcpClient,
    op: Control,
    events: &Sender<Event>,
) -> Result<Flight, String> {
    let flight = Flight::begin(active, client, op)?;
    if let Control::Load(id) = &flight.op {
        emit(events, Event::ReplayStart(id.clone())).await?;
    }
    Ok(flight)
}

fn control_updates(op: &Control, value: &Value) -> Vec<Value> {
    let mut changes = Vec::new();
    if let Some(options) = value.get("configOptions") {
        changes.push(json!({"sessionUpdate":"config_option_update","configOptions":options}));
    }
    match op {
        Control::SetMode(mode) => {
            changes.push(json!({"sessionUpdate":"current_mode_update","currentModeId":mode}))
        }
        Control::SetModel(model) => {
            changes.push(json!({"sessionUpdate":"current_model_update","currentModelId":model}))
        }
        _ => {}
    }
    changes
}

async fn publish_update(
    events: &Sender<Event>,
    source: Value,
    streaming: bool,
    tools: &mut ToolUpdates,
) -> Result<(), String> {
    use pylon_acp::SessionUpdateVariant as Kind;
    match pylon_acp::classify_session_update(&source) {
        Some(Kind::AgentMessageChunk | Kind::AgentThoughtChunk) if streaming => {
            if let Some(event) = text_update(&source) {
                emit(events, event).await?;
                if source.get("_meta").is_some()
                    || source["content"].get("_meta").is_some()
                    || source["content"].get("annotations").is_some()
                {
                    emit(events, Event::Update(source)).await?;
                }
            } else {
                emit(events, Event::Update(source)).await?;
            }
        }
        Some(Kind::ToolCall | Kind::ToolCallUpdate) if streaming => {
            let changed = tools.apply(&source);
            let visible = changed.is_some();
            if let Some(event) = changed {
                emit(events, event).await?;
            }
            if visible
                || [
                    "content",
                    "locations",
                    "rawInput",
                    "rawOutput",
                    "kind",
                    "_meta",
                ]
                .iter()
                .any(|key| source.get(*key).is_some())
            {
                emit(events, Event::Update(source)).await?;
            }
        }
        Some(
            Kind::AgentMessageChunk
            | Kind::AgentThoughtChunk
            | Kind::ToolCall
            | Kind::ToolCallUpdate
            | Kind::UserMessageChunk,
        ) if !streaming => {}
        _ => emit(events, Event::Update(source)).await?,
    }
    Ok(())
}

fn text_update(update: &Value) -> Option<Event> {
    let content = &update["content"];
    if content["type"].as_str().is_some_and(|kind| kind != "text") {
        return None;
    }
    let text = content["text"].as_str()?.to_owned();
    Some(if update["sessionUpdate"] == "agent_message_chunk" {
        Event::Text(text)
    } else {
        Event::Thought(text)
    })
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

fn turn_error(response: &RawMessage) -> Option<String> {
    if let Some(error) = &response.error {
        return Some(
            error
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| error.to_string()),
        );
    }
    let value = response.result.as_ref().unwrap_or(&Value::Null);
    if value["stopReason"] == "cancelled" {
        return None;
    }
    pylon_acp::prompt_stop_outcome(value)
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

#[cfg(test)]
fn update(params: &Value, session: &str, tools: &mut ToolUpdates) -> Option<Event> {
    if params["sessionId"].as_str() != Some(session) {
        return None;
    }
    let source = &params["update"];
    match pylon_acp::classify_session_update(source)? {
        pylon_acp::SessionUpdateVariant::AgentMessageChunk
        | pylon_acp::SessionUpdateVariant::AgentThoughtChunk => text_update(source),
        pylon_acp::SessionUpdateVariant::ToolCall
        | pylon_acp::SessionUpdateVariant::ToolCallUpdate => tools.apply(source),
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
