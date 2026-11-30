use super::{Agent, Catalog, config, data_dir, storage};
use pylon_core::agent_detection::{
    AgentDetectionOptions, AgentDetectionReport, detect_agent_runtime_candidates,
};
use serde_json::Value;
use std::{collections::BTreeSet, time::Duration};

pub(crate) fn mcp_servers(value: &Value) -> Result<Vec<Value>, String> {
    let rows = value.as_array().ok_or("mcpServers 必须是 ACP 服务器数组")?;
    let mut names = BTreeSet::new();
    for (ix, r) in rows.iter().enumerate() {
        let name = r
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.trim().is_empty())
            .ok_or_else(|| format!("第 {} 个 MCP 配置缺少名称", ix + 1))?;
        if !names.insert(name) {
            return Err(format!("MCP 名称重复：{name}"));
        }
        serde_json::from_value::<agent_client_protocol_schema::v1::McpServer>(r.clone())
            .map_err(|_| format!("MCP {name} 的 transport、command、args、env 或 URL 格式错误"))?;
        match r["type"].as_str().unwrap_or("stdio") {
            "stdio" if r["command"].as_str().is_some_and(|v| !v.trim().is_empty()) => {}
            "http" | "sse"
                if r["url"]
                    .as_str()
                    .and_then(|u| url::Url::parse(u).ok())
                    .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host()) => {}
            _ => return Err(format!("MCP {name} 的传输或启动入口无效")),
        }
    }
    Ok(rows.clone())
}
pub fn raw(id: &str) -> Result<Value, String> {
    storage::read_entries(&data_dir()?)?
        .remove(id)
        .ok_or_else(|| format!("Agent {id} 已移除"))
}

pub fn candidate(id: &str, value: Value) -> Result<Agent, String> {
    let mut entries = config::Entries::from([(id.to_owned(), value)]);
    config::rebase(
        &mut entries,
        &std::env::current_dir().map_err(|e| e.to_string())?,
    )?;
    config::materialize(&entries)?
        .agents
        .pop()
        .ok_or("Agent 配置为空".into())
}

pub fn save(
    id: &str,
    expected: Option<&Value>,
    replacement: Option<Value>,
    verified: Option<&str>,
) -> Result<(Catalog, Option<Value>), String> {
    let replacement = if let Some(value) = replacement {
        let mut entries = config::Entries::from([(id.to_owned(), value)]);
        config::rebase(
            &mut entries,
            &std::env::current_dir().map_err(|e| e.to_string())?,
        )?;
        entries.remove(id)
    } else {
        None
    };
    if let (Some(old), Some(new)) = (expected, replacement.as_ref()) {
        let fingerprint = candidate(id, new.clone())?
            .definition()
            .runtime_fingerprint();
        if candidate(id, old.clone())?
            .definition()
            .runtime_fingerprint()
            != fingerprint
            && verified != Some(fingerprint.as_str())
        {
            return Err("此 Agent 的启动配置已改变，请先对当前配置验证握手".into());
        }
    }
    let catalog = storage::change(&data_dir()?, id, expected, replacement.clone())?;
    Ok((catalog, replacement))
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

pub fn scan() -> Result<AgentDetectionReport, String> {
    runtime()?.block_on(detect_agent_runtime_candidates(
        AgentDetectionOptions::default(),
    ))
}

pub fn probe(agent: &Agent) -> Result<(String, String), String> {
    let mut definition = agent.definition();
    let fingerprint = definition.runtime_fingerprint();
    let caps = crate::acp::host::caps::Capabilities::resolve(&definition)?.wire();
    definition
        .acp
        .get_or_insert_with(Default::default)
        .initialize_caps = Some(caps);
    if definition.hermes_profile.is_some() {
        let profile = pylon_core::hermes::resolve_profile_dir(&definition, None)
            .ok_or("无法解析选中的 Hermes profile")?;
        definition.hermes_profile = Some(profile.to_string_lossy().into_owned());
    }
    runtime()?.block_on(async {
        let client = tokio::time::timeout(
            Duration::from_secs(20),
            pylon_acp::AcpClient::connect_with_logs(&definition, None),
        )
        .await
        .map_err(|_| "验证超时，Agent 未在 20 秒内完成初始化".to_string())?
        .map_err(|e| e.to_string())?;
        let names = client
            .agent_capabilities()
            .and_then(Value::as_object)
            .map(|caps| {
                caps.iter()
                    .filter(|(_, v)| **v != Value::Bool(false) && !v.is_null())
                    .map(|(k, _)| k.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        client.kill().map_err(|e| e.to_string())?;
        Ok((
            if names.is_empty() {
                "ACP 握手成功".into()
            } else {
                format!("ACP 握手成功 · {}", names.join("、"))
            },
            fingerprint,
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn mcp_transports_and_duplicate_names_are_checked() {
        let http =
            json!({"type":"http","name":"docs","url":"https://example.org/mcp","headers":[]});
        let stdio = json!({"name":"local","command":"docs-server","args":[],"env":[]});
        for bad in [
            json!([http.clone(), http.clone()]),
            json!([{"type":"http","name":"x","url":"invalid","headers":[]}]),
            json!([{"name":"local","command":"  ","args":[],"env":[]}]),
        ] {
            assert!(mcp_servers(&bad).is_err());
        }
        let both = json!([stdio, http]);
        assert_eq!(
            mcp_servers(&both).unwrap(),
            both.as_array().unwrap().clone()
        );
    }
    #[test]
    fn config_edits_compare_the_selected_record_and_roundtrip_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let first = json!({"name":"One","exe":"fixture","transport":"subprocess","mcpServers":[{"name":"local","command":"docs","args":[],"env":[]}]});
        storage::change(dir.path(), "a", None, Some(first.clone())).unwrap();
        let second = json!({"name":"Two","exe":"other","transport":"subprocess"});
        storage::change(dir.path(), "b", None, Some(second.clone())).unwrap();
        let mut edited = first.clone();
        edited["name"] = json!("New");
        let c = storage::change(dir.path(), "a", Some(&first), Some(edited.clone())).unwrap();
        assert_eq!(
            c.agents
                .iter()
                .find(|a| a.id == "a")
                .unwrap()
                .mcp_servers
                .len(),
            1
        );
        assert!(storage::change(dir.path(), "a", Some(&first), None).is_err());
        assert_eq!(
            storage::change(dir.path(), "a", Some(&edited), None)
                .unwrap()
                .agents[0]
                .id,
            "b"
        );
    }
}
