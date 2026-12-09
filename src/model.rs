//! Import and persist local subprocess definitions without starting the agent.
#[path = "model/import.rs"]
mod config;
pub(crate) mod management;
#[path = "model/storage.rs"]
mod storage;

pub(crate) use storage::data_dir;

use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};

use pylon_core::agent_config::{AcpProtocolConfig, AgentDef};

#[derive(Clone)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    pub mcp_servers: Vec<serde_json::Value>,
    provider: Option<String>,
    hermes_profile: Option<String>,
    protocol: Option<AcpProtocolConfig>,
    default: bool,
}

impl fmt::Debug for Agent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Agent")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("argument_count", &self.args.len())
            .field("environment_count", &self.env.len())
            .finish_non_exhaustive()
    }
}

impl Agent {
    pub fn stdio(
        id: impl Into<String>,
        name: impl Into<String>,
        command: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            command: command.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            mcp_servers: Vec::new(),
            provider: None,
            hermes_profile: None,
            protocol: None,
            default: false,
        }
    }

    /// Model flags have been resolved into argv. The launcher resolves named Hermes profiles.
    pub fn definition(&self) -> AgentDef {
        AgentDef {
            name: self.name.clone(),
            provider: self.provider.clone(),
            transport: "subprocess".into(),
            exe: self.command.clone(),
            args: self.args.clone(),
            cwd: self
                .cwd
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned()),
            env: self
                .env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            default: self.default,
            set_model_api: matches!(
                self.protocol.as_ref().and_then(|p| p.set_model_api),
                Some(pylon_core::agent_config::SetModelApi::SetModel)
            ),
            model: None,
            hermes_profile: self.hermes_profile.clone(),
            acp_args: Vec::new(),
            acp: self.protocol.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub agents: Vec<Agent>,
}

impl Catalog {
    pub fn load() -> Result<Self, String> {
        storage::load(&storage::data_dir()?)
    }

    /// Returns the number of incoming IDs. Re-import replaces an existing ID in full.
    pub fn import(&mut self, path: &Path) -> Result<usize, String> {
        let (catalog, count) = storage::import(path, &storage::data_dir()?)?;
        *self = catalog;
        Ok(count)
    }
}

#[cfg(test)]
#[path = "model/tests.rs"]
mod tests;
