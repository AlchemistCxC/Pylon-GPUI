use super::{Chat, Event, Role, field, rows};
use serde_json::{Value, json};

fn first<'a>(v: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|k| v[k].as_str().filter(|s| !s.trim().is_empty()))
        .unwrap_or("")
}

impl Chat {
    pub(super) fn peri_event(&mut self, frame: &Value) -> bool {
        match field(frame, "sessionUpdate") {
            "peri/prediction_ready" => {
                let mut placeholder = None;
                for action in rows(&frame["actions"]) {
                    match first(action, &["kind", "type"]) {
                        "set_title" => {
                            if let Some(title) = action["title"]
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                self.restore_title(title.into());
                            }
                        }
                        "placeholder" => placeholder = action["text"].as_str(),
                        _ => {}
                    }
                }
                if !self.is_replaying() {
                    self.session.native_suggestion = frame["text"]
                        .as_str()
                        .or(placeholder)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned);
                }
            }
            "peri/agent_event_done" => {
                self.session.status = format!("Agent 传输回执 · {}", field(frame, "stopReason"));
            }
            "peri/unstable-event" | "unstable-event" => {}
            "peri/agent_event" => {
                let data = field(frame, "eventJson");
                if data.len() > 4 * 1024 * 1024 {
                    self.session.status = "Agent 活动快照过大".into();
                    return true;
                }
                if let Ok(ev) = serde_json::from_str::<Value>(data) {
                    self.peri_activity(field(&ev, "type"), &ev["value"]);
                } else {
                    self.session.status = "无法解析 Agent 活动".into();
                }
            }
            _ => return false,
        }
        true
    }

    fn peri_activity(&mut self, kind: &str, v: &Value) {
        let (category, key, status, content) = match kind {
            "goal_snapshot" | "turn_committed" | "state_snapshot" => return,
            "subagent_started" | "subagent_stopped" => (
                "子 Agent",
                first(v, &["instance_id", "agent_name"]),
                if kind == "subagent_started" {
                    "进行中"
                } else if v["is_error"] == true {
                    "失败"
                } else {
                    "完成"
                },
                first(v, &["result", "agent_name"]),
            ),
            "bg_tool_step" | "background_task_completed" => (
                "后台任务",
                first(v, &["task_id", "child_thread_id"]),
                if kind == "bg_tool_step" {
                    "进行中"
                } else if v["success"] == false {
                    "失败"
                } else {
                    "完成"
                },
                first(v, &["output", "agent_name"]),
            ),
            "workflow_progress" => (
                "工作流",
                first(v, &["run_id", "workflow_name"]),
                field(v, "run_status"),
                first(v, &["message", "label", "phase", "workflow_name"]),
            ),
            "compact_started" | "compact_completed" | "compact_error" => (
                "上下文压缩",
                "",
                if kind == "compact_started" {
                    "进行中"
                } else if kind == "compact_error" {
                    "失败"
                } else {
                    "完成"
                },
                first(v, &["message", "summary", "strategy"]),
            ),
            "rewind_completed" | "rewind_error" => (
                "历史回退",
                "",
                if kind == "rewind_error" {
                    "失败"
                } else {
                    "完成"
                },
                first(v, &["message", "summary"]),
            ),
            "turn_suspended" => ("回合", "", "已暂停", field(v, "turn_id")),
            "lsp_diagnostics" => ("代码诊断", "", "已更新", ""),
            "llm_retrying" => ("模型请求", "", "重试中", field(v, "error")),
            "agent_execution_failed" | "system_notification" => {
                let bad = kind == "agent_execution_failed" || v["level"] == "error";
                self.push(
                    if bad { Role::Error } else { Role::Notice },
                    first(v, &["message", "text"]).into(),
                );
                return;
            }
            "context_warning" | "state_snapshot_meta" => {
                let mut usage = self.session.usage.clone();
                usage["sessionUpdate"] = "usage_update".into();
                if let Some(n) = v["used_tokens"].as_u64() {
                    usage["used"] = n.into();
                }
                if let Some(n) = v["total_tokens"]
                    .as_u64()
                    .filter(|_| kind == "context_warning")
                    .or_else(|| v["context_total_tokens"].as_u64())
                {
                    usage["size"] = n.into();
                }
                if let Some(pct) = v["percentage"]
                    .as_f64()
                    .or_else(|| v["budget_pct"].as_f64().map(|p| p * 100.))
                {
                    usage["percent"] = pct.clamp(0., 100.).into();
                }
                self.apply(Event::Update(usage));
                return;
            }
            "oauth_needed" | "oauth_completed" | "oauth_failed" | "oauth_restored" => {
                let server = first(v, &["server_name", "server"]);
                if kind == "oauth_needed" && !self.is_replaying() {
                    if let Some(url) = super::session::web_url(field(v, "auth_url")) {
                        self.session.oauth.insert(server.into(), url.to_string());
                        self.session.panel = super::Panel::Settings;
                    }
                } else {
                    self.session.oauth.remove(server);
                }
                (
                    "服务授权",
                    server,
                    match kind {
                        "oauth_needed" => "等待登录",
                        "oauth_failed" => "失败",
                        "oauth_restored" => "已恢复",
                        _ => "完成",
                    },
                    first(v, &["error", "message"]),
                )
            }
            _ => {
                self.session.status = format!("Agent 活动 · {kind}");
                return;
            }
        };
        let id = format!("Peri/{category}/{key}");
        let mut summary = json!({"sessionUpdate":"tool_call_update","toolCallId":id,"kind":category,"title":if key.is_empty(){category}else{key},"status":status});
        if !content.is_empty() {
            summary["content"] =
                json!([{"type":"content","content":{"type":"text","text":content}}]);
        }
        let mut stats = serde_json::Map::new();
        for (k, label) in [
            ("errors", "错误"),
            ("warnings", "警告"),
            ("files_with_errors", "涉及文件"),
            ("attempt", "尝试"),
            ("max_attempts", "最大尝试"),
            ("delay_ms", "等待毫秒"),
            ("duration_ms", "耗时毫秒"),
            ("token_count", "tokens"),
            ("tool_count", "工具次数"),
        ] {
            if let Some(value) = v.get(k).filter(|v| v.is_number()) {
                stats.insert(label.into(), value.clone());
            }
        }
        if !stats.is_empty() {
            summary["rawOutput"] = Value::Object(stats);
        }
        self.apply(Event::Update(summary));
    }
}
