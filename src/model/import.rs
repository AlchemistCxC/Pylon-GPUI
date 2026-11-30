use super::{Agent, Catalog};
use pylon_core::{
    agent_catalog::{self, CatalogSetModelApi},
    agent_config::{AgentDef, HostToolsMode, SetModelApi, validate_acp_section},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub(super) type Entries = BTreeMap<String, Value>;

#[derive(Deserialize, serde::Serialize)]
pub(super) struct Document {
    #[serde(deserialize_with = "unique_entries")]
    pub agents: Entries,
}

fn unique_entries<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Entries, D::Error> {
    struct Unique;
    impl<'de> serde::de::Visitor<'de> for Unique {
        type Value = Entries;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an agent mapping with unique IDs")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Entries, A::Error> {
            let mut entries = Entries::new();
            while let Some((id, value)) = map.next_entry()? {
                if entries.insert(id, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate agent ID"));
                }
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(Unique)
}

pub(super) fn parse(bytes: &[u8], json: bool) -> Result<Document, String> {
    if json {
        serde_json::from_slice(bytes).map_err(|e| {
            format!(
                "无效的 JSON Agent 配置（第 {} 行，第 {} 列）；需要 agents 对象",
                e.line(),
                e.column()
            )
        })
    } else {
        serde_yml::from_slice(bytes)
            .map_err(|_| "无效的 YAML Agent 配置；需要 agents 对象和唯一的 Agent ID".into())
    }
}

fn provider(def: &AgentDef) -> Result<Option<String>, String> {
    if let Some(name) = def
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        return Ok(Some(name.to_lowercase()));
    }
    if def.hermes_profile.is_some() {
        return Ok(Some("hermes".into()));
    }
    let stem = Path::new(&def.exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    agent_catalog::provider_for_executable_stem(&stem.to_lowercase())
}

fn decode(id: &str, value: &Value) -> Result<AgentDef, String> {
    let mut unknown = None;
    let mut def: AgentDef = serde_ignored::deserialize(value, |path| {
        unknown.get_or_insert_with(|| path.to_string());
    })
    .map_err(|_| {
        format!("Agent {id} 的字段类型或必填项错误；请检查 name、transport、exe、args、env 和 acp")
    })?;
    if let Some(field) = unknown {
        return Err(format!("Agent {id} 含无法识别的配置字段 {field}"));
    }
    if !matches!(def.transport.as_str(), "subprocess" | "stdio") {
        return Err(format!(
            "Agent {id} 的 transport 不受支持；需要 subprocess 或 stdio"
        ));
    }
    if id.trim().is_empty()
        || id.chars().any(char::is_control)
        || def.name.trim().is_empty()
        || def.exe.trim().is_empty()
    {
        return Err("Agent 的 ID、name 和 exe 必须有效且非空".into());
    }
    let invalid_text = def.exe.contains('\0')
        || def
            .args
            .iter()
            .chain(&def.acp_args)
            .any(|v| v.contains('\0'))
        || [
            def.cwd.as_deref(),
            def.hermes_profile.as_deref(),
            def.model.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|v| v.trim().is_empty() || v.contains('\0'));
    if invalid_text {
        return Err(format!("Agent {id} 的启动路径或参数无效"));
    }
    if def
        .env
        .iter()
        .any(|(k, v)| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0'))
    {
        return Err(format!("Agent {id} 的 env 含无效键或值"));
    }
    #[cfg(windows)]
    {
        let names: std::collections::HashSet<_> =
            def.env.keys().map(|k| k.to_uppercase()).collect();
        if names.len() != def.env.len() {
            return Err(format!("Agent {id} 的 env 包含 Windows 下重复的变量名"));
        }
    }
    def.provider = provider(&def)?;
    let protocol = def.acp.get_or_insert_with(Default::default);
    validate_acp_section(id, protocol).map_err(|e| e.to_string())?;
    for (field, mode) in [
        ("host_tools", protocol.host_tools),
        ("host_terminal", protocol.host_terminal),
    ] {
        if mode.is_some_and(|m| m != HostToolsMode::Agent) {
            return Err(format!(
                "Agent {id} 的 acp.{field} 请求了当前 GPUI 不支持的宿主工具"
            ));
        }
    }
    if let Some(mode) = def.env.get("PYLON_ACP_HOST_TOOLS").map(|v| v.trim()) {
        let valid = match mode {
            "" | "agent" => true,
            "host" | "unrestricted" | "permissive" => {
                protocol.host_tools.is_some() && protocol.host_terminal.is_some()
            }
            _ => false,
        };
        if !valid {
            return Err(format!(
                "Agent {id} 的 env.PYLON_ACP_HOST_TOOLS 与 GPUI 的宿主能力不兼容"
            ));
        }
    }
    if protocol
        .initialize_caps
        .as_ref()
        .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
    {
        return Err(format!(
            "Agent {id} 的 acp.initialize_caps 请求了当前 GPUI 不支持的能力"
        ));
    }
    if protocol.set_model_api.is_none() {
        protocol.set_model_api = Some(if value.get("set_model_api").is_some() {
            if def.set_model_api {
                SetModelApi::SetModel
            } else {
                SetModelApi::ConfigOption
            }
        } else {
            let baseline = def
                .provider
                .as_deref()
                .map(agent_catalog::set_model_api_default)
                .transpose()?
                .flatten();
            match baseline {
                Some(CatalogSetModelApi::SetModel) => SetModelApi::SetModel,
                Some(CatalogSetModelApi::None) => SetModelApi::None,
                _ => SetModelApi::ConfigOption,
            }
        });
    }
    Ok(def)
}

fn absolute_text(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "配置目录的路径不能表示为 UTF-8".into())
}

/// Rebase only declared path fields. Argument and environment strings are opaque to the launcher.
pub(super) fn rebase(entries: &mut Entries, base: &Path) -> Result<(), String> {
    for (id, raw) in entries {
        let def = decode(id, raw)?;
        let exe = Path::new(&def.exe);
        if exe.is_relative() && exe.components().count() > 1 {
            raw["exe"] = absolute_text(&base.join(exe))?.into();
        }
        if let Some(cwd) = def
            .cwd
            .as_deref()
            .map(Path::new)
            .filter(|p| p.is_relative())
        {
            raw["cwd"] = absolute_text(&base.join(cwd))?.into();
        }
        if let Some(profile) = def
            .hermes_profile
            .as_deref()
            .map(Path::new)
            .filter(|p| p.is_relative() && p.components().count() > 1)
        {
            raw["hermes_profile"] = absolute_text(&base.join(profile))?.into();
        }
    }
    Ok(())
}

pub(super) fn materialize(entries: &Entries) -> Result<Catalog, String> {
    let mut agents = Vec::with_capacity(entries.len());
    let mut has_default = false;
    for (id, raw) in entries {
        let def = decode(id, raw)?;
        if def.default && std::mem::replace(&mut has_default, true) {
            return Err("配置中只能有一个 default Agent".into());
        }
        let args = def.command_args();
        let mut agent = Agent::stdio(id, def.name, def.exe);
        agent.args = args;
        agent.env = def.env.into_iter().collect();
        agent.hermes_profile = def.hermes_profile;
        agent.cwd = def.cwd.map(Into::into);
        agent.provider = def.provider;
        agent.protocol = def.acp;
        agent.default = def.default;
        agents.push(agent);
    }
    // BTreeMap already yielded ascending ID for every group.
    agents.sort_by_key(|agent| !agent.default);
    Ok(Catalog { agents })
}
