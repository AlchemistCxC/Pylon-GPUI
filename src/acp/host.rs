//! Connection-owned client methods. Session IDs and the advertised capability set are checked before execution.
pub(crate) mod caps;
mod files;
mod forms;
mod terminal;

use super::Event;
use agent_client_protocol_schema::v1::{CreateElicitationRequest, ElicitationScope, ErrorCode};
use async_channel::Sender;
use pylon_acp::{AcpClient, RequestId, ResponderHandle, terminal_runtime::TerminalRegistry};
use pylon_core::agent_config::AgentDef;
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, sync::Arc};
use tokio::task::JoinSet;

#[derive(Debug, Clone, PartialEq)]
pub struct HostField {
    pub key: String,
    pub label: String,
    pub description: String,
    pub options: Vec<(String, String)>,
    pub multi: bool,
    pub secret: bool,
    pub required: bool,
    pub input: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct HostForm {
    pub request: u64,
    pub title: String,
    pub url: Option<String>,
    pub fields: Vec<HostField>,
    pub actions: Vec<(String, String)>,
}

#[derive(Debug)]
struct WireError {
    code: ErrorCode,
    message: String,
    data: Option<Value>,
}
impl WireError {
    fn invalid(msg: &str) -> Self {
        Self {
            code: ErrorCode::InvalidParams,
            message: msg.into(),
            data: None,
        }
    }
    fn unknown() -> Self {
        Self {
            code: ErrorCode::MethodNotFound,
            message: "Unsupported client method".into(),
            data: None,
        }
    }
    fn not_found(msg: &str) -> Self {
        Self {
            code: ErrorCode::ResourceNotFound,
            message: msg.into(),
            data: None,
        }
    }
    fn missing(path: String) -> Self {
        Self {
            code: ErrorCode::ResourceNotFound,
            message: "file not found".into(),
            data: Some(json!({"uri":path})),
        }
    }
}
async fn respond(handle: ResponderHandle, wire: RequestId, result: Result<Value, WireError>) {
    match result {
        Ok(v) => {
            handle.respond(wire, v).await;
        }
        Err(e) => {
            handle
                .respond_error_data(wire, e.code, &e.message, e.data)
                .await;
        }
    }
}

enum Pending {
    Terminal(terminal::Launch),
    Interaction(forms::Interaction),
}
impl Pending {
    fn cancelled(&self) -> Result<Value, WireError> {
        match self {
            Self::Terminal(_) => Err(WireError::invalid("terminal creation denied")),
            Self::Interaction(i) => Ok(i.cancelled()),
        }
    }
}
struct Entry {
    wire: RequestId,
    item: Pending,
    scope: Option<RequestId>,
}
pub(super) struct HostState {
    caps: caps::Capabilities,
    root: Arc<files::Workspace>,
    terminals: Arc<TerminalRegistry>,
    pending: HashMap<u64, Entry>,
    completed_later: std::collections::HashSet<String>,
    next: u64,
    jobs: JoinSet<()>,
    lifecycle_jobs: JoinSet<()>,
}
impl HostState {
    pub(super) fn configure(def: &mut AgentDef, workspace: &Path) -> Result<Self, String> {
        let caps = caps::Capabilities::resolve(def)?;
        def.acp.get_or_insert_with(Default::default).initialize_caps = Some(caps.wire());
        Ok(Self {
            caps,
            root: Arc::new(files::Workspace::new(workspace)?),
            terminals: Arc::default(),
            pending: HashMap::new(),
            completed_later: Default::default(),
            next: 0,
            jobs: JoinSet::new(),
            lifecycle_jobs: JoinSet::new(),
        })
    }
    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) async fn request(
        &mut self,
        client: &AcpClient,
        wire: RequestId,
        method: &str,
        params: Option<Value>,
        scope: (Option<&str>, bool),
        events: &Sender<Event>,
    ) -> Result<(), String> {
        while self.jobs.try_join_next().is_some() {}
        while self.lifecycle_jobs.try_join_next().is_some() {}
        let params = params.unwrap_or(Value::Null);
        let (session, active) = scope;
        let matching =
            session.filter(|id| !id.is_empty() && params["sessionId"].as_str() == Some(*id));
        let negotiated = match method {
            "fs/read_text_file" => self.caps.read,
            "fs/write_text_file" => self.caps.write,
            "terminal/create"
            | "terminal/kill"
            | "terminal/output"
            | "terminal/release"
            | "terminal/wait_for_exit"
            | "terminal/waitForExit" => self.caps.terminal,
            "elicitation/create" if params["mode"] == "url" => self.caps.url,
            "elicitation/create" => self.caps.form,
            "_x.ai/ask_user_question" | "pi/select_ask" | "_x.ai/exit_plan_mode" => true,
            _ => false,
        };
        if !negotiated {
            respond(client.responder(), wire, Err(WireError::unknown())).await;
            return Ok(());
        }
        let resource = matches!(
            method,
            "terminal/output"
                | "terminal/wait_for_exit"
                | "terminal/waitForExit"
                | "terminal/kill"
                | "terminal/release"
        );
        if !resource
            && !method.starts_with("fs/")
            && !fits(
                &params,
                if method == "terminal/create" {
                    16 * 1024
                } else {
                    512 * 1024
                },
            )
        {
            respond(
                client.responder(),
                wire,
                Err(WireError::invalid("interaction data exceeds budget")),
            )
            .await;
            return Ok(());
        }
        let scope_id = params.get("requestId").and_then(RequestId::from_json_value);
        if method == "elicitation/create"
            && params.get("sessionId").is_some()
            && params.get("requestId").is_some()
        {
            respond(
                client.responder(),
                wire,
                Err(WireError::invalid("ambiguous elicitation scope")),
            )
            .await;
            return Ok(());
        }
        let request_scoped = method == "elicitation/create"
            && params.get("sessionId").is_none()
            && active
            && scope_id.as_ref().is_some_and(|id| {
                client
                    .wire_trace()
                    .is_some_and(|hub| hub.has_request_scope(id))
            })
            && serde_json::from_value::<CreateElicitationRequest>(params.clone())
                .is_ok_and(|r| matches!(r.scope(), ElicitationScope::Request(_)));
        if !request_scoped && (matching.is_none() || (!active && !resource)) {
            respond(
                client.responder(),
                wire,
                Err(WireError::invalid(
                    "request does not belong to the active session/operation",
                )),
            )
            .await;
            return Ok(());
        }
        let sid = matching.unwrap_or_default();
        if method.starts_with("fs/") {
            if self.jobs.len() >= 16 {
                respond(
                    client.responder(),
                    wire,
                    Err(WireError::invalid("too many host operations")),
                )
                .await;
                return Ok(());
            }
            let root = self.root.clone();
            let handle = client.responder();
            let method = method.to_owned();
            self.jobs.spawn(async move {
                let result = tokio::task::spawn_blocking(move || root.access(&method, params))
                    .await
                    .unwrap_or_else(|_| Err(WireError::invalid("filesystem worker failed")));
                respond(handle, wire, result).await;
            });
            return Ok(());
        }
        if resource {
            let jobs = if matches!(method, "terminal/release" | "terminal/kill") {
                &mut self.lifecycle_jobs
            } else {
                &mut self.jobs
            };
            if jobs.len() >= 16 {
                respond(
                    client.responder(),
                    wire,
                    Err(WireError::invalid("too many terminal operations")),
                )
                .await;
                return Ok(());
            }
            let Some(id) = params["terminalId"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() < 128)
                .map(str::to_owned)
            else {
                respond(
                    client.responder(),
                    wire,
                    Err(WireError::invalid("missing or invalid terminalId")),
                )
                .await;
                return Ok(());
            };
            let registry = self.terminals.clone();
            let method = method.to_owned();
            let sid = sid.to_owned();
            let handle = client.responder();
            jobs.spawn(async move {
                let result = terminal::operation(&registry, &method, &id, &sid).await;
                respond(handle, wire, result).await;
            });
            return Ok(());
        }
        if self.pending.len() >= 8 {
            respond(
                client.responder(),
                wire,
                Err(WireError::invalid("interaction budget exceeded")),
            )
            .await;
            return Ok(());
        }
        let parsed = if method == "terminal/create" {
            terminal::Launch::parse(params, sid, &self.root).map(|(c, f)| (Pending::Terminal(c), f))
        } else {
            forms::Interaction::parse(method, &params).map(|(p, f)| (Pending::Interaction(p), f))
        };
        match parsed {
            Ok((item, mut form)) => {
                if let Pending::Interaction(forms::Interaction::Url { id, .. }) = &item {
                    let ids = self.pending.values().filter_map(|e| match &e.item {
                        Pending::Interaction(forms::Interaction::Url { id, .. }) => Some(id),
                        _ => None,
                    });
                    if self.completed_later.contains(id)
                        || ids.clone().any(|pending| pending == id)
                        || ids.count() + self.completed_later.len() >= 16
                    {
                        respond(
                            client.responder(),
                            wire,
                            Err(WireError::invalid("duplicate or too many URL elicitations")),
                        )
                        .await;
                        return Ok(());
                    }
                }
                self.next += 1;
                form.request = self.next;
                self.pending.insert(
                    self.next,
                    Entry {
                        wire,
                        item,
                        scope: if request_scoped { scope_id } else { None },
                    },
                );
                events
                    .send(Event::HostInteraction(form))
                    .await
                    .map_err(|_| "window closed".to_owned())?;
            }
            Err(e) => respond(client.responder(), wire, Err(e)).await,
        }
        Ok(())
    }

    pub(super) async fn answer(
        &mut self,
        client: &AcpClient,
        request: u64,
        action: String,
        values: Value,
        events: &Sender<Event>,
    ) -> Result<(), String> {
        let Some(entry) = self.pending.remove(&request) else {
            return Ok(());
        };
        let expired = entry.scope.as_ref().is_some_and(|id| {
            !client
                .wire_trace()
                .is_some_and(|hub| hub.has_request_scope(id))
        });
        let result = if expired {
            entry.item.cancelled()
        } else {
            match entry.item {
                Pending::Terminal(launch) if action == "allow" => {
                    launch.start(&self.terminals, &self.root).await
                }
                Pending::Terminal(_) => Err(WireError::invalid("terminal creation denied")),
                Pending::Interaction(forms::Interaction::Url { id, url }) if action == "accept" => {
                    events
                        .send(Event::HostOpenUrl(url))
                        .await
                        .map_err(|_| "window closed")?;
                    self.completed_later.insert(id);
                    Ok(json!({"action":"accept"}))
                }
                Pending::Interaction(i) if fits(&values, 512 * 1024) => i.answer(&action, &values),
                Pending::Interaction(_) => {
                    Err(WireError::invalid("answer exceeds interaction budget"))
                }
            }
        };
        respond(client.responder(), entry.wire, result).await;
        events
            .send(Event::HostDismissed(request))
            .await
            .map_err(|_| "window closed".into())
    }

    pub(super) async fn complete_url(
        &mut self,
        client: &AcpClient,
        params: Option<&Value>,
        events: &Sender<Event>,
    ) -> Result<(), String> {
        let Some(id) = params.and_then(|p| p["elicitationId"].as_str()) else {
            return Ok(());
        };
        let was_accepted = self.completed_later.remove(id);
        let pending = self.pending.iter().find_map(|(request, e)| match &e.item {
            Pending::Interaction(forms::Interaction::Url { id: candidate, .. })
                if candidate == id =>
            {
                Some(*request)
            }
            _ => None,
        });
        if let Some(request) = pending
            && let Some(entry) = self.pending.remove(&request)
        {
            respond(client.responder(), entry.wire, entry.item.cancelled()).await;
            events
                .send(Event::HostDismissed(request))
                .await
                .map_err(|_| "window closed")?;
        }
        if was_accepted || pending.is_some() {
            events
                .send(Event::HostUrlComplete(id.to_string()))
                .await
                .map_err(|_| "window closed")?;
        }
        Ok(())
    }

    pub(super) async fn cancel_all(&mut self, client: &AcpClient, events: &Sender<Event>) {
        for (id, e) in self.pending.drain() {
            respond(client.responder(), e.wire, e.item.cancelled()).await;
            let _ = events.send(Event::HostDismissed(id)).await;
        }
    }

    pub(super) async fn cancel_turn(&mut self, client: &AcpClient, events: &Sender<Event>) {
        self.cancel_all(client, events).await;
        self.terminals.clear().await;
    }

    pub(super) async fn shutdown(&mut self, client: &AcpClient, events: &Sender<Event>) {
        self.jobs.shutdown().await;
        // Run any already-admitted release to completion before checking the registry.
        while self.lifecycle_jobs.join_next().await.is_some() {}
        self.terminals.clear().await;
        self.cancel_all(client, events).await;
    }
}
impl Drop for HostState {
    fn drop(&mut self) {
        let terminals = self.terminals.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                terminals.clear().await;
            });
        }
    }
}
pub(super) fn fits(value: &Value, max: usize) -> bool {
    struct Budget(usize);
    impl std::io::Write for Budget {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or_else(|| std::io::Error::other("size limit"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Budget(max), value).is_ok()
}

#[cfg(test)]
mod tests;
