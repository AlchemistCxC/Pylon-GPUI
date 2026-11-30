use super::*;
use pylon_acp::{AcpError, PreparedRpc};
use pylon_core::agent_config::ModelSwitchTarget;

#[derive(Clone, Debug, Default)]
pub struct SessionOptions {
    pub remote_id: Option<String>,
    pub mcp_servers: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Authenticate(String),
    SetMode(String),
    SetModel(String),
    SetConfig { id: String, value: Value },
    List { cursor: Option<String> },
    Load(String),
    Resume(String),
    Fork,
    Delete(String),
    New,
}

impl Control {
    pub fn method(&self) -> &'static str {
        match self {
            Self::Authenticate(_) => "authenticate",
            Self::SetMode(_) => pylon_acp::METHOD_SESSION_SET_MODE,
            Self::SetModel(_) => pylon_acp::METHOD_SESSION_SET_MODEL,
            Self::SetConfig { .. } => pylon_acp::METHOD_SESSION_SET_CONFIG_OPTION,
            Self::List { .. } => pylon_acp::METHOD_SESSION_LIST,
            Self::Load(_) => pylon_acp::METHOD_SESSION_LOAD,
            Self::Resume(_) => pylon_acp::METHOD_SESSION_RESUME,
            Self::Fork => "session/fork",
            Self::Delete(_) => pylon_acp::METHOD_SESSION_DELETE,
            Self::New => pylon_acp::METHOD_SESSION_NEW,
        }
    }

    pub(super) fn binding(&self) -> bool {
        matches!(self, Self::Load(_) | Self::Resume(_) | Self::New)
    }
}

pub(super) struct ActiveSession {
    pub agent_id: String,
    definition: AgentDef,
    binding: Option<prediction::Lease>,
    pub id: Option<String>,
    pub state: Value,
    pub cwd: String,
    pub options: SessionOptions,
}

impl ActiveSession {
    pub fn new(
        agent_id: String,
        definition: AgentDef,
        cwd: &Path,
        options: SessionOptions,
    ) -> Self {
        Self {
            agent_id,
            definition,
            binding: None,
            id: None,
            state: json!({}),
            cwd: cwd.to_string_lossy().into_owned(),
            options,
        }
    }

    pub fn observe(&mut self, update: &Value) {
        let key = match update["sessionUpdate"].as_str() {
            Some("config_option_update") => "configOptions",
            Some("available_commands_update") => "availableCommands",
            Some("current_mode_update") => {
                if let Some(mode) = update.get("currentModeId") {
                    if !self.state["modes"].is_object() {
                        self.state["modes"] = json!({});
                    }
                    self.state["modes"]["currentModeId"] = mode.clone();
                }
                return;
            }
            Some("session_info_update") => {
                for key in ["title", "updatedAt"] {
                    if let Some(value) = update.get(key) {
                        self.state[key] = value.clone();
                    }
                }
                return;
            }
            Some("current_model_update") => {
                if let Some(id) = update.get("currentModelId") {
                    if !self.state["models"].is_object() {
                        self.state["models"] = json!({});
                    }
                    self.state["models"]["currentModelId"] = id.clone();
                }
                return;
            }
            _ => return,
        };
        if let Some(value) = update.get(key) {
            self.state[key] = value.clone();
        }
    }

    pub fn initial(&self, client: &AcpClient) -> Result<Control, String> {
        let Some(id) = &self.options.remote_id else {
            return Ok(Control::New);
        };
        for channel in client.establishment_order() {
            match channel.as_str() {
                "resume" if allowed(client, "resume") => return Ok(Control::Resume(id.clone())),
                "load" if allowed(client, "load") => return Ok(Control::Load(id.clone())),
                _ => {}
            }
        }
        Err("The agent cannot restore this remote session (load/resume unavailable)".into())
    }

    pub fn prepare(
        &self,
        client: &AcpClient,
        op: &Control,
    ) -> Result<(&'static str, PreparedRpc), String> {
        use Control::*;
        let current = || {
            self.id
                .as_deref()
                .ok_or_else(|| "No remote session has been opened".to_owned())
        };
        let need = |name: &str| {
            if allowed(client, name) {
                Ok(())
            } else {
                Err(format!("Agent did not advertise {name}"))
            }
        };
        let servers = || -> Result<Vec<Value>, String> {
            for server in &self.options.mcp_servers {
                let parsed = serde_json::from_value::<agent_client_protocol_schema::v1::McpServer>(
                    server.clone(),
                );
                parsed.map_err(|error| format!("Invalid MCP server: {error}"))?;
                if let Some(transport @ ("http" | "sse")) = server["type"].as_str()
                    && !client
                        .capabilities()
                        .supports(&["mcpCapabilities", transport])
                {
                    return Err(format!("Agent did not advertise MCP {transport}"));
                }
            }
            Ok(self.options.mcp_servers.clone())
        };
        let mut method = op.method();
        let params = match op {
            Authenticate(id) => {
                let method = client.initialize_metadata()["authMethods"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|entry| entry["id"] == *id)
                    .ok_or("Unknown agent authentication method")?;
                if !matches!(method["type"].as_str(), None | Some("agent")) {
                    return Err("Unsupported agent authentication method type".into());
                }
                json!({"methodId":id})
            }
            New => {
                pylon_acp::session_new_params(&self.cwd, servers()?, client.protocol.mcp_servers)?
            }
            Load(id) => {
                need("load")?;
                valid_id(id)?;
                pylon_acp::load_params(id, &self.cwd, servers()?, client.protocol.mcp_servers)?
            }
            Resume(id) => {
                need("resume")?;
                valid_id(id)?;
                let mut params = pylon_acp::resume_params(id, &self.cwd)?;
                let servers = servers()?;
                if !servers.is_empty() {
                    params["mcpServers"] = Value::Array(servers);
                }
                params
            }
            List { cursor } => {
                need("list")?;
                let mut value = json!({"cwd":self.cwd});
                if let Some(cursor) = cursor {
                    value["cursor"] = json!(cursor);
                }
                value
            }
            Delete(id) => {
                need("delete")?;
                valid_id(id)?;
                pylon_acp::session_delete_params(id)?
            }
            Fork => {
                need("fork")?;
                let mut params = json!({"sessionId":current()?,"cwd":self.cwd});
                let servers = servers()?;
                if !servers.is_empty() {
                    params["mcpServers"] = Value::Array(servers);
                }
                params
            }
            SetMode(id) => {
                if !array_has(&self.state["modes"]["availableModes"], "id", id) {
                    return Err("Unknown agent mode".into());
                }
                pylon_acp::session_set_mode_params(current()?, id)?
            }
            SetConfig { id, value } => {
                let opt = self.state["configOptions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|opt| opt["id"] == *id)
                    .ok_or("Unknown session config option")?;
                check_option(opt, value)?;
                let model = opt["category"] == "model" || id == "model";
                match (model, client.protocol.set_model_api().route("model")) {
                    (true, ModelSwitchTarget::Disabled) => {
                        return Err("Model switching is disabled for this agent".into());
                    }
                    (true, ModelSwitchTarget::SetModel) => {
                        method = pylon_acp::METHOD_SESSION_SET_MODEL;
                        pylon_acp::session_set_model_params(
                            current()?,
                            value.as_str().ok_or("Invalid model")?,
                        )?
                    }
                    _ => pylon_acp::session_set_config_option_params(current()?, id, value)?,
                }
            }
            SetModel(value) => {
                let option = self.state["configOptions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|opt| opt["category"] == "model" || opt["id"] == "model");
                let legacy_model =
                    array_has(&self.state["models"]["availableModels"], "modelId", value);
                let route = client.protocol.set_model_api().route("model");
                match (route, option, legacy_model) {
                    (ModelSwitchTarget::Disabled, _, _) => {
                        return Err("Model switching is disabled for this agent".into());
                    }
                    (ModelSwitchTarget::ConfigOption, Some(opt), _) => {
                        method = pylon_acp::METHOD_SESSION_SET_CONFIG_OPTION;
                        let key = opt["id"].as_str().ok_or("Invalid model option id")?;
                        check_option(opt, &json!(value))?;
                        pylon_acp::session_set_config_option_params(current()?, key, &json!(value))?
                    }
                    (_, _, true) => pylon_acp::session_set_model_params(current()?, value)?,
                    _ => return Err("Unknown agent model".into()),
                }
            }
        };
        Ok((
            method,
            client
                .prepare_rpc(method, params)
                .map_err(|e| e.to_string())?,
        ))
    }

    pub fn bind(&mut self, op: &Control, value: &Value) -> Result<String, String> {
        let id = match op {
            Control::New => pylon_acp::session_id_from(value).map_err(|e| e.to_string())?,
            Control::Load(expected) | Control::Resume(expected) => {
                if value
                    .get("sessionId")
                    .is_some_and(|id| id.as_str() != Some(expected))
                {
                    return Err("Agent returned a different remote session identity".into());
                }
                expected.clone()
            }
            _ => return Err("Operation cannot bind a session".into()),
        };
        valid_id(&id)?;
        self.binding = Some(prediction::Lease::acquire(&self.agent_id, &id, false)?);
        self.state = value.clone();
        self.id = Some(id.clone());
        Ok(id)
    }
}

fn check_option(option: &Value, value: &Value) -> Result<(), String> {
    let valid = match option["type"].as_str() {
        Some("boolean") => value.is_boolean(),
        Some("select") => {
            value.is_string()
                && option["options"].as_array().is_some_and(|options| {
                    options.iter().any(|opt| {
                        opt.get("value") == Some(value)
                            || opt["options"].as_array().is_some_and(|group| {
                                group.iter().any(|entry| entry.get("value") == Some(value))
                            })
                    })
                })
        }
        _ => false,
    };
    valid
        .then_some(())
        .ok_or_else(|| "Invalid value for the advertised session config option".to_owned())
}

pub(super) fn fork_id(value: &Value, parent: &str) -> Result<String, String> {
    if !host::fits(value, 1_048_576) {
        return Err("Fork response exceeds 1 MiB".into());
    }
    let child = pylon_acp::session_id_from(value).map_err(|e| e.to_string())?;
    valid_id(&child)?;
    if child == parent {
        return Err("Fork returned its parent session id".into());
    }
    Ok(child)
}

fn array_has(value: &Value, key: &str, id: &str) -> bool {
    value
        .as_array()
        .is_some_and(|values| values.iter().any(|v| v[key].as_str() == Some(id)))
}

pub(super) fn allowed(client: &AcpClient, name: &str) -> bool {
    let caps = client.capabilities();
    match name {
        "load" => {
            caps.supports(&["loadSession"])
                || caps.supports_object(&["sessionCapabilities", "loadSession"])
        }
        "fork" | "resume" => caps.supports_object(&["sessionCapabilities", name]),
        _ => {
            caps.supports_object(&["sessionCapabilities", name])
                || caps.supports(&["sessionCapabilities", name])
        }
    }
}

pub(super) fn valid_id(id: &str) -> Result<(), String> {
    if id.trim().is_empty() || id.len() > 4096 || id.chars().any(char::is_control) {
        Err("Invalid remote session id".into())
    } else {
        Ok(())
    }
}

pub(super) fn validate_blocks(blocks: &[Value], client: &AcpClient) -> Result<(), String> {
    if blocks.is_empty() {
        return Err("The prompt is empty".into());
    }
    let limits = client.protocol.attachment_limits();
    let mut count = 0;
    for block in blocks {
        let kind = block["type"].as_str().ok_or("Missing content block type")?;
        let capability = match kind {
            "image" | "audio" => Some(kind),
            "resource" => Some("embeddedContext"),
            "text" | "resource_link" => None,
            _ => return Err("Unknown prompt content block".into()),
        };
        if let Some(key) = capability
            && !client.capabilities().supports(&["promptCapabilities", key])
        {
            return Err(format!("Agent did not advertise prompt capability {key}"));
        }
        if kind != "text" {
            count += 1;
            if count > limits.max_attachments {
                return Err("Too many attachments".into());
            }
            let data = block
                .get("data")
                .or_else(|| block.pointer("/resource/blob"))
                .and_then(Value::as_str);
            if let Some(data) = data {
                check_base64(data, limits.max_attachment_bytes)?;
            }
            if block
                .pointer("/resource/text")
                .and_then(Value::as_str)
                .is_some_and(|s| s.len() as u64 > limits.max_attachment_bytes)
            {
                return Err("Attachment exceeds the configured size limit".into());
            }
        }
    }
    Ok(())
}

fn check_base64(data: &str, limit: u64) -> Result<(), String> {
    let bytes = data.as_bytes();
    let padding = bytes
        .iter()
        .rev()
        .take(3)
        .take_while(|b| **b == b'=')
        .count();
    let n = bytes.len() - padding;
    if padding > 2 || n % 4 == 1 || (padding > 0 && !bytes.len().is_multiple_of(4)) {
        return Err("Invalid base64 attachment".into());
    }
    let decoded = (n / 4) as u64 * 3 + ((n % 4) * 3 / 4) as u64;
    if decoded > limit {
        return Err("Attachment exceeds the configured size limit".into());
    }
    if !bytes[..n]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    {
        return Err("Invalid base64 attachment".into());
    }
    Ok(())
}

pub(super) struct Flight {
    pub op: Control,
    pub method: &'static str,
    pub reply: AfterIngress<Result<Value, AcpError>>,
    metadata: HashMap<(String, String), Value>,
    _target: Option<prediction::Lease>,
}

impl Flight {
    pub fn remember(&mut self, id: &str, value: &Value) -> Result<(), String> {
        if !self.op.binding() {
            return Ok(());
        }
        let Some(
            kind @ ("available_commands_update"
            | "config_option_update"
            | "current_mode_update"
            | "session_info_update"),
        ) = value["sessionUpdate"].as_str()
        else {
            return Ok(());
        };
        let key = (id.to_owned(), kind.to_owned());
        if self.metadata.len() >= 64 && !self.metadata.contains_key(&key) {
            return Err("Too many distinct sessions updating during session establishment".into());
        }
        self.metadata.insert(key, value.clone());
        Ok(())
    }

    pub fn take_metadata(&mut self, id: &str) -> Vec<Value> {
        self.metadata
            .drain()
            .filter_map(|((session, _), v)| (session == id).then_some(v))
            .collect()
    }

    pub fn begin(session: &ActiveSession, client: &AcpClient, op: Control) -> Result<Self, String> {
        if let Control::Authenticate(id) = &op
            && let Some(method) = client.initialize_metadata()["authMethods"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|value| value["id"] == *id && value["type"] == "terminal")
        {
            if session
                .definition
                .protocol()
                .initialize_caps
                .as_ref()
                .and_then(|caps| caps.pointer("/auth/terminal"))
                .and_then(Value::as_bool)
                != Some(true)
            {
                return Err("Terminal authentication was not negotiated".into());
            }
            let method = method.clone();
            let def = session.definition.clone();
            let workspace = PathBuf::from(&session.cwd);
            return Ok(Self {
                op,
                method: "authenticate",
                metadata: HashMap::new(),
                _target: None,
                reply: AfterIngress::new(async move {
                    crate::terminal_auth::run(&def, &workspace, &method).await?;
                    Ok(json!({}))
                }),
            });
        }
        let target = match &op {
            Control::Load(id) | Control::Resume(id) | Control::Delete(id) => {
                Some(prediction::Lease::acquire(&session.agent_id, id, false)?)
            }
            _ => None,
        };
        let (method, prepared) = session.prepare(client, &op)?;
        Ok(Self {
            op,
            method,
            reply: AfterIngress::new(prepared.complete()),
            metadata: HashMap::new(),
            _target: target,
        })
    }
}

/// SDK responses bypass the notification inbox. A full inbox can briefly
/// appear empty while its spill pump transfers the next preceding update.
/// Keep the response until every earlier ingress ordinal has reached the UI.
pub(super) struct AfterIngress<T> {
    pending: Option<std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>>,
    received: Option<(u64, T)>,
}
impl<T> AfterIngress<T> {
    pub fn new(f: impl std::future::Future<Output = T> + Send + 'static) -> Self {
        Self {
            pending: Some(Box::pin(f)),
            received: None,
        }
    }
    pub async fn finish(&mut self, client: &AcpClient, delivered: u64) -> T {
        if let Some(f) = self.pending.as_mut() {
            let response = f.as_mut().await;
            let watermark = client.backend.telemetry.snapshot().last_ingress_seq;
            self.received = Some((watermark, response));
            self.pending = None;
        }
        if self.received.as_ref().unwrap().0 > delivered {
            std::future::pending::<()>().await;
        }
        self.received.take().unwrap().1
    }
}
#[derive(Default)]
pub(super) struct Delivered {
    pub through: u64,
    ahead: std::collections::BTreeSet<u64>,
}
impl Delivered {
    pub fn observe(&mut self, seq: u64) {
        if seq == self.through + 1 {
            self.through = seq;
            while self.ahead.remove(&(self.through + 1)) {
                self.through += 1;
            }
        } else if seq > self.through {
            self.ahead.insert(seq);
        }
    }
}
