use crate::acp::{Control, host::HostForm};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum Panel {
    #[default]
    Closed,
    Settings,
    Activity,
    Remote,
}

#[derive(Default)]
pub(crate) struct SessionView {
    pub negotiated: Value,
    pub modes: Value,
    pub models: Value,
    pub config: Value,
    pub commands: Value,
    pub plan: Value,
    pub usage: Value,
    pub tools: BTreeMap<String, ToolDetail>,
    pub remote: Vec<Value>,
    pub cursor: Option<String>,
    pub listed: bool,
    pub pending: Option<Control>,
    pub status: String,
    pub delete_confirm: Option<String>,
    pub forms: VecDeque<HostForm>,
    pub answers: BTreeMap<(u64, String), Vec<String>>,
    pub panel: Panel,
    pub remote_id: Option<String>,
    pub prediction: Option<u64>,
    pub prediction_cancelling: bool,
    pub suggestion: Option<String>,
    pub native_suggestion: Option<String>,
    pub oauth: BTreeMap<String, String>,
    pub approved_urls: Vec<String>,
    pub next_prediction: u64,
    pub current_tools: BTreeMap<String, String>,
    pub turn_media_start: usize,
    pub deleted: Option<String>,
    pub forked: Option<String>,
    pub media: Vec<ReceivedMedia>,
}

pub(crate) struct ReceivedMedia {
    pub name: String,
    pub mime: String,
    pub encoded: std::sync::Arc<String>,
    pub archived: Option<(String, String)>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct ToolDetail {
    pub title: String,
    pub kind: String,
    pub status: String,
    pub locations: Vec<String>,
    pub output: Vec<String>,
    pub arguments: Vec<String>,
    pub result: Vec<String>,
}

pub(crate) fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}
pub(crate) fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub(crate) fn web_url(s: &str) -> Option<url::Url> {
    url::Url::parse(s).ok().filter(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.has_host()
            && u.username().is_empty()
            && u.password().is_none()
    })
}

pub(crate) fn content_text(block: &Value) -> String {
    match field(block, "type") {
        "text" => field(block, "text").into(),
        "resource_link" => format!("资源 · {}\n{}", field(block, "name"), field(block, "uri")),
        "resource" => {
            let r = &block["resource"];
            format!(
                "{}\n{}",
                field(r, "uri"),
                r["text"].as_str().unwrap_or("二进制资源")
            )
        }
        "image" | "audio" => format!(
            "{} · {} · {} 字节",
            if block["type"] == "image" {
                "图片"
            } else {
                "音频"
            },
            field(block, "mimeType"),
            field(block, "data")
                .trim_end_matches('=')
                .len()
                .saturating_mul(3)
                / 4
        ),
        _ => String::new(),
    }
}

fn describe(value: &Value) -> Vec<String> {
    fn add(data: &Value, path: &str, lines: &mut Vec<String>) {
        if lines.len() >= 40 {
            return;
        }
        match data {
            Value::Object(map) => {
                for (k, v) in map {
                    if k == "data" && v.as_str().is_some_and(|s| s.len() > 500) {
                        continue;
                    }
                    add(
                        v,
                        &if path.is_empty() {
                            k.clone()
                        } else {
                            format!("{path}.{k}")
                        },
                        lines,
                    );
                }
            }
            Value::Array(arr) => {
                for (i, v) in arr.iter().enumerate() {
                    add(v, &format!("{path}[{i}]"), lines);
                    if lines.len() >= 40 {
                        break;
                    }
                }
            }
            Value::Null => {}
            _ => {
                let text = data
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| data.to_string());
                let text: String = text.chars().take(1200).collect();
                lines.push(if path.is_empty() {
                    text
                } else {
                    format!("{path} · {text}")
                });
            }
        }
    }
    let mut lines = vec![];
    add(value, "", &mut lines);
    lines
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ModelSource<'a> {
    Config(&'a str),
    Legacy,
    Disabled,
}
impl SessionView {
    pub fn take_media(&mut self, block: &mut Value, max_bytes: u64, max_items: usize) {
        let kind = field(block, "type");
        let value = match kind {
            "image" | "audio" => block,
            "resource" => &mut block["resource"],
            _ => return,
        };
        let encoded_key = if value.get("blob").is_some() {
            "blob"
        } else {
            "data"
        };
        let Some(data) = value[encoded_key].as_str() else {
            return;
        };
        let limit = max_bytes.min(64 * 1024 * 1024);
        if data.len() as u64 > limit.div_ceil(3) * 4
            || self.media.len().saturating_sub(self.turn_media_start) >= max_items.min(32)
            || self
                .media
                .iter()
                .map(|m| m.encoded.len())
                .sum::<usize>()
                .saturating_add(data.len())
                > 88 * 1024 * 1024
        {
            self.status = "收到的媒体超过本轮附件大小或数量限制。".into();
            return;
        }
        let mime = field(value, "mimeType").to_string();
        let ext = match mime.as_str() {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "audio/wav" | "audio/x-wav" => "wav",
            "audio/mpeg" => "mp3",
            "audio/ogg" => "ogg",
            "audio/mp4" => "m4a",
            _ => "bin",
        };
        let filename = format!("附件-{}.{}", self.media.len() + 1, ext);
        if let Value::String(encoded) = value[encoded_key].take() {
            self.media.push(ReceivedMedia {
                name: filename,
                mime,
                encoded: std::sync::Arc::new(encoded),
                archived: None,
            });
        }
    }
    pub fn localize_tool(&mut self, v: &mut Value) {
        if !matches!(field(v, "sessionUpdate"), "tool_call" | "tool_call_update") {
            return;
        }
        let Some(id) = v["toolCallId"].as_str() else {
            return;
        };
        let key = self.current_tools.entry(id.to_string()).or_insert_with(|| {
            if !self.tools.contains_key(id) {
                return id.to_string();
            }
            let mut seq = 2;
            loop {
                let key = format!("{id} · {seq}");
                if !self.tools.contains_key(&key) {
                    break key;
                }
                seq += 1;
            }
        });
        if id != key {
            v["toolCallId"] = Value::String(key.clone());
        }
    }
    pub fn model_key(&self) -> Option<&str> {
        rows(&self.config)
            .find(|o| o["category"] == "model" || o["id"] == "model")
            .and_then(|o| o["id"].as_str())
    }
    pub fn model_source(
        &self,
        route: pylon_core::agent_config::ModelSwitchTarget,
    ) -> ModelSource<'_> {
        use pylon_core::agent_config::ModelSwitchTarget::*;
        match (route, self.model_key()) {
            (Disabled, _) => ModelSource::Disabled,
            (ConfigOption, Some(key)) => ModelSource::Config(key),
            _ => ModelSource::Legacy,
        }
    }
    pub fn supported(&self, method: &str) -> bool {
        let caps = &self.negotiated["agentCapabilities"];
        if method == "load" {
            return caps["loadSession"].as_bool() == Some(true)
                || caps["sessionCapabilities"]["loadSession"].is_object();
        }
        let v = &caps["sessionCapabilities"][method];
        v.is_object() || (!matches!(method, "resume" | "fork") && v.as_bool() == Some(true))
    }
    pub fn session(&mut self, id: String, data: Value) {
        self.remote_id = Some(id);
        if !data["modes"].is_null() {
            self.modes = data["modes"].clone();
        }
        if !data["models"].is_null() {
            self.models = data["models"].clone();
        }
        if !data["configOptions"].is_null() {
            self.config = data["configOptions"].clone();
        }
    }
    pub fn update(&mut self, v: &Value) {
        match field(v, "sessionUpdate") {
            "current_mode_update" => self.modes["currentModeId"] = v["currentModeId"].clone(),
            "current_model_update" => self.models["currentModelId"] = v["currentModelId"].clone(),
            "config_option_update" => self.config = v["configOptions"].clone(),
            "available_commands_update" => self.commands = v["availableCommands"].clone(),
            "plan" => self.plan = v["entries"].clone(),
            "usage_update" => self.usage = v.clone(),
            "tool_call" | "tool_call_update" => {
                let Some(id) = v["toolCallId"].as_str() else {
                    return;
                };
                let tool = self.tools.entry(id.into()).or_default();
                for (key, dest) in [
                    ("title", &mut tool.title),
                    ("kind", &mut tool.kind),
                    ("status", &mut tool.status),
                ] {
                    if let Some(s) = v[key].as_str() {
                        *dest = s.into();
                    }
                }
                if v["locations"].is_array() {
                    tool.locations = rows(&v["locations"])
                        .map(|x| {
                            let path = field(x, "path");
                            x["line"]
                                .as_u64()
                                .map_or_else(|| path.into(), |n| format!("{path}:{n}"))
                        })
                        .collect();
                }
                if v["content"].is_array() {
                    tool.output = rows(&v["content"])
                        .filter_map(|x| match field(x, "type") {
                            "content" => Some(content_text(&x["content"])),
                            "terminal" => Some(format!("终端 · {}", field(x, "terminalId"))),
                            "diff" => Some(format!(
                                "文件差异 · {}\n− {}\n+ {}",
                                field(x, "path"),
                                field(x, "oldText"),
                                field(x, "newText")
                            )),
                            _ => None,
                        })
                        .collect();
                }
                if let Some(raw) = v.get("rawInput") {
                    tool.arguments = describe(raw);
                }
                if let Some(raw) = v.get("rawOutput") {
                    tool.result = describe(raw);
                }
            }
            _ => {}
        }
    }
    pub fn finish(&mut self, method: &str, result: Result<Value, String>) {
        let pending = self.pending.take();
        let Ok(data) = result else {
            self.status = result.unwrap_err();
            return;
        };
        self.status = "操作已完成".into();
        self.delete_confirm = None;
        match method {
            "session/list" => {
                if !matches!(pending, Some(Control::List { cursor: Some(_) })) {
                    self.remote.clear();
                }
                for entry in rows(&data["sessions"]) {
                    if let Some(id) = entry["sessionId"].as_str() {
                        if let Some(old) = self.remote.iter_mut().find(|v| v["sessionId"] == id) {
                            *old = entry.clone();
                        } else {
                            self.remote.push(entry.clone());
                        }
                    }
                }
                self.cursor = data["nextCursor"].as_str().map(Into::into);
                self.listed = true;
            }
            "session/set_mode" => {
                if let Some(Control::SetMode(id)) = pending {
                    self.modes["currentModeId"] = id.into();
                }
            }
            "session/set_model" => {
                if let Some(Control::SetModel(id)) = pending {
                    self.models["currentModelId"] = id.into();
                }
            }
            "session/set_config_option" => {
                if data["configOptions"].is_array() {
                    self.config = data["configOptions"].clone();
                }
            }
            "session/fork" => self.forked = data["sessionId"].as_str().map(Into::into),
            "session/delete" => {
                if let Some(Control::Delete(id)) = pending {
                    self.remote.retain(|v| v["sessionId"] != id);
                    self.deleted = Some(id);
                }
            }
            _ => {}
        }
    }
    pub fn dismiss_form(&mut self, request: u64) {
        self.forms.retain(|f| f.request != request);
        self.answers.retain(|(id, _), _| *id != request);
    }
    pub fn clear_forms(&mut self) {
        self.forms.clear();
        self.answers.clear();
    }
    pub fn badge(&self) -> usize {
        self.forms.len()
    }
}
