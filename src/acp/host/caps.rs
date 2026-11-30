use pylon_acp::host_tools::HostToolsPolicy;
use pylon_core::agent_config::{AgentDef, HostToolsMode};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(crate) struct Capabilities {
    pub read: bool,
    pub write: bool,
    pub terminal: bool,
    pub form: bool,
    pub url: bool,
    pub auth_terminal: bool,
}

impl Capabilities {
    pub(crate) fn resolve(def: &AgentDef) -> Result<Self, String> {
        let proto = def.protocol();
        let env = def
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let policy = HostToolsPolicy::resolve(proto.host_tools, proto.host_terminal, &env)
            .map_err(|_| "invalid PYLON_ACP_HOST_TOOLS".to_string())?;
        if policy.fs == HostToolsMode::Unrestricted {
            return Err("host_tools: unrestricted is unavailable; choose host for workspace-only file access".into());
        }
        let mut caps = Self {
            read: policy.fs_hosts(),
            write: policy.fs_hosts(),
            terminal: policy.terminal_hosts(),
            form: true,
            url: true,
            auth_terminal: crate::terminal_auth::available(def),
        };
        if let Some(explicit) = &proto.initialize_caps {
            let obj = explicit
                .as_object()
                .ok_or("initialize_caps must be an object")?;
            if obj
                .keys()
                .any(|k| !matches!(k.as_str(), "fs" | "terminal" | "elicitation" | "auth"))
            {
                return Err("initialize_caps contains unsupported capabilities".into());
            }
            let fs = obj
                .get("fs")
                .map(|v| v.as_object().ok_or("initialize_caps.fs must be an object"))
                .transpose()?;
            if fs.is_some_and(|fs| {
                fs.keys()
                    .any(|k| k != "readTextFile" && k != "writeTextFile")
            }) {
                return Err("unknown initialize_caps.fs capability".into());
            }
            let flag = |v: Option<&Value>| {
                v.map(|v| {
                    v.as_bool()
                        .ok_or("initialize_caps capability must be a boolean")
                })
                .transpose()
                .map(|v| v.unwrap_or(false))
            };
            caps.read = flag(fs.and_then(|fs| fs.get("readTextFile")))?;
            caps.write = flag(fs.and_then(|fs| fs.get("writeTextFile")))?;
            caps.terminal = flag(obj.get("terminal"))?;
            if (caps.read || caps.write) && !policy.fs_hosts()
                || caps.terminal && !policy.terminal_hosts()
            {
                return Err(
                    "initialize_caps conflicts with host_tools/host_terminal policy".into(),
                );
            }
            let modes = obj
                .get("elicitation")
                .map(|v| v.as_object().ok_or("invalid elicitation capabilities"))
                .transpose()?;
            if modes.is_some_and(|m| {
                m.iter()
                    .any(|(k, v)| !matches!(k.as_str(), "form" | "url") || v != &json!({}))
            }) {
                return Err("invalid initialize_caps.elicitation mode".into());
            }
            caps.form = modes.is_some_and(|m| m.contains_key("form"));
            caps.url = modes.is_some_and(|m| m.contains_key("url"));
            let auth = obj
                .get("auth")
                .map(|v| v.as_object().ok_or("invalid auth capabilities"))
                .transpose()?;
            if auth.is_some_and(|m| m.keys().any(|k| k != "terminal")) {
                return Err("unknown auth capability".into());
            }
            caps.auth_terminal &= flag(auth.and_then(|m| m.get("terminal")))?;
        }
        Ok(caps)
    }

    pub fn wire(self) -> Value {
        let mut wire = json!({});
        if self.read || self.write {
            wire["fs"] = json!({"readTextFile":self.read,"writeTextFile":self.write});
        }
        if self.terminal {
            wire["terminal"] = true.into();
        }
        if self.form {
            wire["elicitation"]["form"] = json!({});
        }
        if self.url {
            wire["elicitation"]["url"] = json!({});
        }
        if self.auth_terminal {
            wire["auth"] = json!({"terminal":true});
        }
        wire
    }
}
