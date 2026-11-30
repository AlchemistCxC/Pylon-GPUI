mod peri;
mod session;
use super::workbench::history::Binding;
use crate::acp::{Command, Control, Event, SessionHandle};
use crate::model::Agent;
use gpui::{ListAlignment, ListState, px};
use serde_json::Value;
pub(super) use session::*;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Connecting,
    Ready,
    Streaming,
    Cancelling,
    Failed,
    TurnFailed,
    Closed,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connecting => "正在连接",
            Self::Ready => "就绪",
            Self::Streaming => "正在回复",
            Self::Cancelling => "正在取消",
            Self::TurnFailed => "上一轮出错",
            Self::Failed => "连接或请求出错",
            Self::Closed => "已断开",
        }
    }

    pub fn can_send(self) -> bool {
        matches!(self, Self::Ready | Self::TurnFailed)
    }

    pub fn retryable(self) -> bool {
        matches!(self, Self::Failed | Self::Closed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    User,
    Assistant,
    Thought,
    Tool,
    Notice,
    Error,
}

pub(super) struct Message {
    pub role: Role,
    pub text: String,
    pub continuation: bool,
}

pub(super) struct Permission {
    pub request: u64,
    pub title: String,
    pub options: Vec<(String, String)>,
}

#[derive(Default, Clone)]
pub(super) struct Draft {
    pub text: String,
    pub files: Vec<PathBuf>,
    pub links: Vec<Value>,
}
impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.links.is_empty()
    }
    pub fn label(&self) -> String {
        let s: String = self.text.trim().chars().take(32).collect();
        if s.is_empty() {
            format!("{} 个附件", self.files.len() + self.links.len())
        } else {
            s
        }
    }
}

pub(super) struct Chat {
    pub queue: VecDeque<Draft>,
    pub queue_paused: bool,
    pub edit: Option<(usize, Draft)>,
    pub archive: Binding,
    pub session: SessionView,
    pub files: Vec<PathBuf>,
    pub links: Vec<Value>,
    pub pending_links: Vec<Value>,
    pub link_editor: Option<gpui::Entity<gpui_component::input::InputState>>,
    pub form_editors: HashMap<(u64, String), gpui::Entity<gpui_component::input::InputState>>,
    pub pending_files: Vec<PathBuf>,
    pub preparing: bool,
    replay: Option<Replay>,
    pub model_route: pylon_core::agent_config::ModelSwitchTarget,
    pub agent: Agent,
    pub cwd: PathBuf,
    pub name: String,
    has_user_prompt: bool,
    pub draft: String,
    pub generation: usize,
    pub phase: Phase,
    pub permissions: VecDeque<Permission>,
    pub messages: Vec<Message>,
    tool_rows: HashMap<String, usize>,
    pub list: ListState,
    pub tx: Option<SessionHandle>,
    pub pending_prompt: Option<String>,
}

struct Replay {
    id: String,
    messages: Vec<Message>,
    list: ListState,
    tool_rows: HashMap<String, usize>,
    title: String,
    has_user: bool,
    details: std::collections::BTreeMap<String, ToolDetail>,
    plan: Value,
    usage: Value,
    media: Vec<ReceivedMedia>,
}

impl Chat {
    pub fn new(agent: Agent, cwd: PathBuf, ordinal: usize) -> Self {
        let mut archive = Binding::default();
        archive.bind(&agent);
        Self {
            queue: VecDeque::new(),
            queue_paused: false,
            edit: None,
            archive,
            session: SessionView::default(),
            links: vec![],
            pending_links: vec![],
            link_editor: None,
            form_editors: HashMap::new(),
            files: vec![],
            pending_files: vec![],
            preparing: false,
            replay: None,
            name: format!("会话 {ordinal}"),
            has_user_prompt: false,
            model_route: agent.definition().protocol().set_model_api().route("model"),
            agent,
            cwd,
            draft: String::new(),
            generation: 0,
            phase: Phase::Connecting,
            permissions: VecDeque::new(),
            messages: Vec::new(),
            tool_rows: HashMap::new(),
            list: ListState::new(0, ListAlignment::Bottom, px(220.)),
            tx: None,
            pending_prompt: None,
        }
    }

    pub fn push(&mut self, role: Role, text: String) {
        let ix = self.messages.len();
        self.touch(ix);
        self.messages.push(Message {
            role,
            text,
            continuation: false,
        });
        self.list.splice(ix..ix, 1);
    }

    // Keep shaping and copying bounded even when the Agent streams a very long single reply.
    fn delta(&mut self, role: Role, text: String) {
        if text.is_empty() {
            return;
        }
        const BLOCK: usize = 4096;
        let old_count = self.messages.len();
        let top = self.list.logical_scroll_top();
        let continues = self.messages.last().is_some_and(|row| row.role == role);
        let extend = continues
            && self.messages.last().unwrap().text.len() + text.chars().next().unwrap().len_utf8()
                <= BLOCK;
        let first = old_count - usize::from(extend);
        self.touch(first);
        let mut tail = text.as_str();
        let mut fresh = !extend;
        while !tail.is_empty() {
            if fresh {
                self.messages.push(Message {
                    role,
                    text: String::new(),
                    continuation: continues || self.messages.len() > old_count,
                });
            }
            let line = &mut self.messages.last_mut().unwrap().text;
            let mut n = (BLOCK - line.len()).min(tail.len());
            while !tail.is_char_boundary(n) {
                n -= 1;
            }
            if n < tail.len() && n >= BLOCK / 2 {
                // Prefer a natural text boundary near the end of a full received block.
                if let Some((at, ch)) = tail[..n]
                    .char_indices()
                    .rev()
                    .take_while(|(i, _)| *i >= n - BLOCK / 4)
                    .find(|(_, c)| c.is_whitespace() || matches!(c, '。' | '！' | '？'))
                {
                    n = at + ch.len_utf8();
                }
            }
            line.push_str(&tail[..n]);
            tail = &tail[n..];
            fresh = true;
        }
        self.list
            .splice(first..old_count, self.messages.len() - first);
        if top.item_ix == first && first < old_count {
            self.list.scroll_to(top);
        }
    }

    pub fn accept(&mut self, generation: usize, events: impl IntoIterator<Item = Event>) -> bool {
        if self.generation != generation || self.phase == Phase::Closed {
            return false;
        }
        let mut pending = None;
        for event in events {
            match (&mut pending, &event) {
                (Some(Event::Text(text)), Event::Text(next))
                | (Some(Event::Thought(text)), Event::Thought(next)) => text.push_str(next),
                _ => {
                    if let Some(previous) = pending.replace(event) {
                        self.apply(previous);
                    }
                }
            }
        }
        if let Some(last) = pending {
            self.apply(last);
        }
        true
    }

    fn tool(&mut self, id: String, summary: String) {
        if let Some(&ix) = self.tool_rows.get(&id) {
            if summary.is_empty() || self.messages[ix].text == summary {
                return;
            }
            self.touch(ix);
            self.messages[ix].text = summary;
            let top = self.list.logical_scroll_top();
            self.list.splice(ix..ix + 1, 1);
            if top.item_ix == ix {
                self.list.scroll_to(top);
            }
        } else {
            self.tool_rows.insert(id.clone(), self.messages.len());
            self.push(Role::Tool, if summary.is_empty() { id } else { summary });
        }
    }

    pub fn is_replaying(&self) -> bool {
        self.replay.is_some()
    }
    pub fn restore_title(&mut self, title: String) {
        self.name = title;
        self.has_user_prompt = true;
    }
    fn touch(&mut self, index: usize) {
        if !self.is_replaying() {
            self.archive.touch(index);
        }
    }

    fn begin_replay(&mut self, id: String) {
        self.session.current_tools.clear();
        self.session.turn_media_start = 0;
        self.end_replay(false);
        self.replay = Some(Replay {
            id,
            messages: std::mem::take(&mut self.messages),
            list: std::mem::replace(
                &mut self.list,
                ListState::new(0, ListAlignment::Bottom, px(220.)),
            ),
            tool_rows: std::mem::take(&mut self.tool_rows),
            title: self.name.clone(),
            has_user: self.has_user_prompt,
            details: std::mem::take(&mut self.session.tools),
            plan: std::mem::take(&mut self.session.plan),
            usage: std::mem::take(&mut self.session.usage),
            media: std::mem::take(&mut self.session.media),
        });
    }
    fn end_replay(&mut self, ok: bool) {
        if let Some(old) = self.replay.take() {
            if ok {
                self.archive.touch(0);
                self.archive.reset_activity();
            } else {
                self.messages = old.messages;
                self.list = old.list;
                self.tool_rows = old.tool_rows;
                self.name = old.title;
                self.has_user_prompt = old.has_user;
                self.session.tools = old.details;
                self.session.plan = old.plan;
                self.session.usage = old.usage;
                self.session.media = old.media;
            }
        }
    }

    pub fn queued_to_send(&self) -> Option<Draft> {
        if self.session.prediction.is_some()
            || self.session.pending.is_some()
            || self.queue_paused
            || self.preparing
            || self.edit.is_some()
            || !self.phase.can_send()
        {
            None
        } else {
            self.queue.front().cloned()
        }
    }
    pub fn begin_edit(&mut self, index: usize, old: Draft) -> Option<Draft> {
        if self.preparing || self.edit.is_some() {
            return None;
        }
        let queued = self.queue.get(index)?.clone();
        self.edit = Some((index, old));
        Some(queued)
    }
    pub fn finish_edit(&mut self, replacement: Option<Draft>) -> Option<Draft> {
        let (index, old) = self.edit.take()?;
        if let (Some(item), Some(replacement)) = (self.queue.get_mut(index), replacement) {
            *item = replacement;
        }
        Some(old)
    }

    pub fn control(&mut self, control: Control) {
        if self.session.pending.is_some() || self.session.prediction.is_some() || self.tx.is_none()
        {
            return;
        }
        if self.command(Command::Control(control.clone())) {
            self.session.pending = Some(control);
            self.session.status = "正在等待 Agent…".into();
        }
    }

    pub fn predict(&mut self) {
        if !self.phase.can_send()
            || self.preparing
            || self.session.pending.is_some()
            || self.session.prediction.is_some()
            || !self.session.supported("fork")
            || self.messages.is_empty()
        {
            return;
        }
        self.session.next_prediction += 1;
        let request = self.session.next_prediction;
        if self.command(Command::Predict {
            request,
            instruction: "根据本次对话，预测用户接下来可能发送的一条消息。只输出候选消息正文。"
                .into(),
        }) {
            self.session.prediction_cancelling = false;
            self.session.prediction = Some(request);
            self.session.suggestion = None;
        }
    }
    pub fn cancel_prediction(&mut self) {
        if !self.session.prediction_cancelling
            && let Some(request) = self.session.prediction
            && let Some(tx) = &self.tx
        {
            self.session.prediction_cancelling = true;
            let _ = tx.send(Command::CancelPrediction { request });
        }
        self.session.suggestion = None;
    }

    pub fn disconnect(&mut self) {
        self.end_replay(false);
        self.queue_paused = true;
        self.cancel_prediction();
        self.stop();
        self.session.native_suggestion = None;
        self.session.oauth.clear();
        self.session.clear_forms();
        self.form_editors.clear();
        self.session.pending = None;
        self.preparing = false;
        self.generation += 1;
        self.tool_rows.clear();
        self.permissions.clear();
        self.phase = Phase::Closed;
    }

    pub fn submit(&mut self, text: String) -> bool {
        self.submit_content(text, Vec::new(), Vec::new(), None)
    }

    pub fn submit_content(
        &mut self,
        text: String,
        files: Vec<PathBuf>,
        links: Vec<Value>,
        blocks: Option<Vec<Value>>,
    ) -> bool {
        if self.session.pending.is_some()
            || self.session.prediction.is_some()
            || !self.phase.can_send()
            || (text.trim().is_empty() && files.is_empty() && links.is_empty())
        {
            return false;
        }
        let command = match blocks {
            Some(blocks) => Command::PromptBlocks(blocks),
            None => Command::Prompt(text.clone()),
        };
        if !self.command(command) {
            return false;
        }
        let mut labels = files
            .iter()
            .map(|f| {
                f.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        labels.extend(links.iter().map(|v| field(v, "uri").to_string()));
        let display = if labels.is_empty() {
            text.clone()
        } else {
            format!("{}\n附件 · {}", text, labels.join("、"))
                .trim()
                .to_string()
        };
        if !self.has_user_prompt {
            self.has_user_prompt = true;
            self.name = display
                .trim()
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(24)
                .collect();
        }
        self.tool_rows.clear();
        self.session.current_tools.clear();
        self.session.turn_media_start = self.session.media.len();
        self.pending_files = files;
        self.pending_links = links;
        if self.queue.is_empty() {
            self.queue_paused = false;
        }
        self.session.native_suggestion = None;
        self.phase = Phase::Streaming;
        self.pending_prompt = Some(text.clone());
        self.push(Role::User, display);
        true
    }

    fn apply(&mut self, event: Event) {
        if self.phase == Phase::Closed {
            return;
        }
        match event {
            Event::Prediction { request, result } => {
                if self.session.prediction == Some(request) {
                    self.session.prediction = None;
                    if std::mem::take(&mut self.session.prediction_cancelling) {
                        self.session.status = "预测已取消".into();
                        return;
                    }
                    match result {
                        Ok(Some(text)) => self.session.suggestion = Some(text),
                        Ok(None) => self.session.status = "未生成预测".into(),
                        Err(e) => self.session.status = e,
                    }
                }
            }
            Event::Negotiated(v) => self.session.negotiated = v,
            Event::Session { id, state } => self.session.session(id, state),
            Event::ControlResult { method, result } => {
                if self.phase == Phase::Connecting && result.is_err() {
                    self.session.panel = Panel::Settings;
                }
                self.session.finish(&method, result);
            }
            Event::HostOpenUrl(url) => {
                if !self.is_replaying()
                    && let Some(url) = web_url(&url)
                {
                    self.session.approved_urls.push(url.to_string());
                }
            }
            Event::HostUrlComplete(id) => {
                self.push(Role::Notice, format!("Agent 已确认外部操作完成 · {id}"))
            }
            Event::HostInteraction(form) => {
                self.session.forms.push_back(form);
            }
            Event::HostDismissed(id) => {
                self.session.dismiss_form(id);
                self.form_editors.retain(|(request, _), _| *request != id);
            }
            Event::ReplayStart(id) => self.begin_replay(id),
            Event::ReplayEnd { id, success } => {
                if self.replay.as_ref().is_some_and(|r| r.id == id) {
                    self.end_replay(success);
                }
            }
            Event::Stop(reason) => {
                if matches!(reason.as_str(), "cancelled" | "canceled" | "refusal") {
                    self.queue_paused = true;
                }
                self.session.status = format!("回合结束 · {reason}");
            }
            Event::Update(mut v) => {
                if self.peri_event(&v) {
                    return;
                }
                if v["sessionUpdate"] == "prompt_result" {
                    if let Some(usage) = v["usage"].as_object() {
                        let mut updated = self.session.usage.clone();
                        updated["sessionUpdate"] = "usage_update".into();
                        updated["lastTurn"] = Value::Object(usage.clone());
                        self.apply(Event::Update(updated));
                    }
                    return;
                }
                if v["sessionUpdate"] == "usage_update"
                    && v.get("lastTurn").is_none()
                    && let Some(last) = self.session.usage.get("lastTurn")
                {
                    v["lastTurn"] = last.clone();
                }
                self.session.localize_tool(&mut v);
                if !self.is_replaying() {
                    self.archive.activity(&v);
                }
                self.session.update(&v);
                let kind = field(&v, "sessionUpdate");
                if kind == "session_info_update"
                    && let Some(title) = v["title"].as_str().filter(|s| !s.is_empty())
                {
                    self.restore_title(title.into());
                }
                let block = &v["content"];
                if kind == "user_message_chunk"
                    || (matches!(kind, "agent_message_chunk" | "agent_thought_chunk")
                        && block["type"] != "text")
                {
                    let text = content_text(block);
                    if !text.is_empty() {
                        self.delta(
                            match kind {
                                "user_message_chunk" => Role::User,
                                "agent_thought_chunk" => Role::Thought,
                                _ => Role::Assistant,
                            },
                            text,
                        );
                    }
                }
                if matches!(
                    kind,
                    "agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk"
                ) && matches!(field(block, "type"), "audio" | "image" | "resource")
                {
                    let limits = self.agent.definition().protocol().attachment_limits();
                    self.session.take_media(
                        &mut v["content"],
                        limits.max_attachment_bytes,
                        limits.max_attachments,
                    );
                }
            }
            Event::Ready => {
                self.tool_rows.clear();
                self.phase = Phase::Ready;
            }
            Event::Text(text) => self.delta(Role::Assistant, text),
            Event::Thought(text) => self.delta(Role::Thought, text),
            Event::Tool { id, summary } => self.tool(id, summary),
            Event::Permission {
                request,
                title,
                options,
            } => {
                if self.phase == Phase::Cancelling {
                    self.command(Command::Permission {
                        request,
                        option: None,
                    });
                    return;
                }
                self.permissions.push_back(Permission {
                    request,
                    title,
                    options,
                });
            }
            Event::TurnDone => {
                self.session.current_tools.clear();
                self.session.turn_media_start = self.session.media.len();
                self.tool_rows.clear();
                if self.phase == Phase::Failed {
                    self.phase = Phase::TurnFailed;
                } else if self.phase != Phase::Closed {
                    self.phase = Phase::Ready;
                    self.pending_prompt = None;
                    self.pending_files.clear();
                    self.pending_links.clear();
                }
                self.permissions.clear();
            }
            Event::Error(error) => {
                self.queue_paused = true;
                self.push(Role::Error, error);
                self.phase = Phase::Failed;
                self.permissions.clear();
            }
            Event::Closed => {
                self.session.native_suggestion = None;
                self.session.oauth.clear();
                self.session.prediction = None;
                self.session.suggestion = None;
                self.queue_paused = true;
                self.end_replay(false);
                self.session.clear_forms();
                self.form_editors.clear();
                self.session.pending = None;
                self.preparing = false;
                self.tool_rows.clear();
                self.tx.take();
                self.permissions.clear();
                if self.phase != Phase::Failed {
                    self.phase = Phase::Closed;
                }
            }
        }
    }

    pub fn command(&mut self, command: Command) -> bool {
        if self.tx.as_ref().is_some_and(|tx| tx.send(command).is_ok()) {
            return true;
        }
        self.apply(Event::Error("Agent 连接已关闭".into()));
        false
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Command::Shutdown);
        }
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::ListOffset;

    fn new_chat() -> Chat {
        Chat::new(Agent::stdio("test", "Agent", "fixture"), PathBuf::new(), 1)
    }

    fn tool(id: &str, summary: &str) -> Event {
        Event::Tool {
            id: id.into(),
            summary: summary.into(),
        }
    }

    #[test]
    fn disconnect_keeps_history_and_draft_and_discards_old_worker_events() {
        let mut chat = new_chat();
        let (handle, mut commands, stopped) = SessionHandle::test_channel();
        chat.tx = Some(handle);
        chat.accept(0, [Event::Ready]);
        assert!(chat.submit("已发送".into()));
        assert!(matches!(commands.try_recv(), Ok(Command::Prompt(text)) if text=="已发送"));
        chat.draft = "下一条草稿".into();
        chat.accept(
            0,
            [
                Event::Text("已显示".into()),
                Event::Permission {
                    request: 7,
                    title: "请批准".into(),
                    options: vec![],
                },
            ],
        );
        chat.disconnect();
        assert!(*stopped.borrow());
        assert!(!chat.accept(
            0,
            [
                Event::Ready,
                Event::TurnDone,
                Event::Text("迟到".into()),
                Event::Closed
            ]
        ));
        assert!(!chat.accept(1, [Event::Ready, Event::TurnDone]));
        assert!(chat.phase == Phase::Closed && chat.tx.is_none() && chat.permissions.is_empty());
        assert_eq!(chat.draft, "下一条草稿");
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[1].text, "已显示");
    }

    #[test]
    fn recoverable_prompt_can_retry_on_same_connection_and_preserve_draft() {
        let mut chat = new_chat();
        let (handle, mut commands, _stopped) = SessionHandle::test_channel();
        chat.tx = Some(handle);
        chat.accept(0, [Event::Ready]);
        chat.submit("最初的请求".into());
        chat.accept(0, [Event::Error("失败".into()), Event::TurnDone]);
        assert!(chat.phase == Phase::TurnFailed);
        chat.draft = "待编辑".into();
        assert!(chat.submit(chat.pending_prompt.clone().unwrap()));
        for _ in 0..2 {
            assert!(matches!(commands.try_recv(), Ok(Command::Prompt(text)) if text=="最初的请求"));
        }
        assert_eq!(chat.draft, "待编辑");
        chat.accept(0, [Event::TurnDone]);
        assert!(chat.phase == Phase::Ready && chat.pending_prompt.is_none());
    }

    #[test]
    fn streaming_blocks_preserve_unicode_order_and_mid_message_scroll_anchor() {
        let mut chat = new_chat();
        chat.accept(0, [Event::Text("开头。".into())]);
        chat.list.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(37.),
        });
        let text = "字符🧭 e\u{301}。\n".repeat(3300);
        chat.accept(0, text.chars().map(|ch| Event::Text(ch.to_string())));
        let actual: String = chat.messages.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(actual, format!("开头。{text}"));
        assert!(chat.messages.len() > 3);
        assert!(
            chat.messages
                .iter()
                .all(|row| row.text.len() <= 4096 && !row.text.is_empty())
        );
        assert!(!chat.messages[0].continuation);
        assert!(chat.messages[1..].iter().all(|row| row.continuation));
        let offset = chat.list.logical_scroll_top();
        assert_eq!((offset.item_ix, offset.offset_in_item), (0, px(37.)));
        chat.accept(
            0,
            [
                Event::Thought("分析".into()),
                Event::Thought("一".into()),
                Event::Text("答复".into()),
            ],
        );
        let last = &chat.messages[chat.messages.len() - 2..];
        assert_eq!(last[0].text, "分析一");
        assert_eq!(last[1].text, "答复");
        assert!(last.iter().all(|row| !row.continuation));
    }

    #[test]
    fn updates_one_tool_row_per_id_in_each_turn() {
        let mut chat = new_chat();
        chat.accept(
            0,
            [
                tool("1", "开始"),
                Event::Text("中间消息".into()),
                tool("2", "另一个工具"),
            ],
        );
        chat.list.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(9.),
        });
        for i in 0..1000 {
            chat.accept(0, [tool("1", &format!("进度 {i}"))]);
        }
        chat.accept(0, [tool("1", ""), tool("2", "完成")]);
        assert_eq!(chat.messages.len(), 3);
        assert_eq!(chat.messages[0].text, "进度 999");
        assert_eq!(chat.messages[1].text, "中间消息");
        assert_eq!(chat.messages[2].text, "完成");
        assert_eq!(chat.list.logical_scroll_top().offset_in_item, px(9.));
        chat.accept(0, [Event::TurnDone, tool("1", "下轮")]);
        assert_eq!(chat.messages.len(), 4);
        assert_eq!(chat.messages[3].text, "下轮");
        chat.disconnect();
        chat.phase = Phase::Connecting;
        chat.accept(1, [Event::Ready, tool("1", "新的连接")]);
        assert_eq!(chat.messages.len(), 5);
    }

    #[test]
    fn replay_replaces_only_on_success_and_preserves_local_history_on_disconnect() {
        let mut c = new_chat();
        c.push(Role::User, "本地历史".into());
        c.accept(
            0,
            [
                Event::ReplayStart("s".into()),
                Event::Text("不完整".into()),
                Event::ReplayEnd {
                    id: "s".into(),
                    success: false,
                },
            ],
        );
        assert_eq!(c.messages.len(), 1);
        assert_eq!(c.messages[0].text, "本地历史");
        c.accept(
            0,
            [Event::ReplayStart("s".into()), Event::Text("第二次".into())],
        );
        c.disconnect();
        assert_eq!(c.messages[0].text, "本地历史");
        c.phase = Phase::Connecting;
        c.accept(1,[Event::ReplayStart("s".into()),Event::Update(serde_json::json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"来自历史"}})),Event::Text("完整记录".into()),Event::ReplayEnd{id:"s".into(),success:true},Event::Session{id:"s".into(),state:serde_json::json!({})},Event::Ready]);
        assert_eq!(c.messages.len(), 2);
        assert_eq!(c.messages[0].text, "来自历史");
        assert_eq!(c.messages[1].text, "完整记录");
        c.accept(
            1,
            [
                Event::Session {
                    id: "s".into(),
                    state: serde_json::json!({}),
                },
                Event::Ready,
            ],
        );
        assert_eq!(c.messages.len(), 2);
    }

    #[test]
    fn queue_suspends_during_edit_and_cancel_and_preserves_unsent_draft() {
        let mut c = new_chat();
        let draft = |s: &str| Draft {
            text: s.into(),
            ..Default::default()
        };
        c.phase = Phase::Streaming;
        c.queue.extend([draft("A"), draft("B")]);
        assert!(c.queued_to_send().is_none());
        c.accept(0, [Event::TurnDone]);
        assert_eq!(c.queued_to_send().unwrap().text, "A");
        let editing = c.begin_edit(0, draft("没发送的草稿")).unwrap();
        assert_eq!(editing.text, "A");
        assert!(c.queued_to_send().is_none());
        assert_eq!(
            c.finish_edit(Some(draft("A 已改"))).unwrap().text,
            "没发送的草稿"
        );
        assert_eq!(c.queued_to_send().unwrap().text, "A 已改");
        c.queue.pop_front();
        c.accept(0, [Event::Stop("cancelled".into()), Event::TurnDone]);
        assert!(c.queued_to_send().is_none());
        assert_eq!(c.queue.front().unwrap().text, "B");
        c.queue_paused = false;
        assert_eq!(c.queued_to_send().unwrap().text, "B");
    }
    #[test]
    fn side_panel_tracks_page_cursor_config_ack_and_separate_tools_after_reused_ids() {
        use serde_json::json;
        let mut c = new_chat();
        let (h, mut wire, _stop) = SessionHandle::test_channel();
        c.tx = Some(h);
        c.accept(0,[Event::Negotiated(json!({"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{},"fork":{}}}})),Event::Session{id:"p".into(),state:json!({"configOptions":[{"id":"variant","category":"model"},{"id":"effort"}],"models":{"availableModels":[{"modelId":"only"}]}})},Event::Ready]);
        assert!(c.session.supported("load") && !c.session.supported("resume"));
        use pylon_core::agent_config::ModelSwitchTarget;
        assert_eq!(
            c.session.model_source(ModelSwitchTarget::ConfigOption),
            ModelSource::Config("variant")
        );
        assert_eq!(
            c.session.model_source(ModelSwitchTarget::SetModel),
            ModelSource::Legacy
        );
        assert_eq!(
            c.session.model_source(ModelSwitchTarget::Disabled),
            ModelSource::Disabled
        );
        c.control(Control::List { cursor: None });
        c.control(Control::Fork);
        assert!(matches!(
            wire.try_recv(),
            Ok(Command::Control(Control::List { cursor: None }))
        ));
        assert!(wire.try_recv().is_err());
        assert!(!c.submit("尚在刷新".into()));
        c.accept(
            0,
            [Event::ControlResult {
                method: "session/list".into(),
                result: Ok(json!({"sessions":[{"sessionId":"a"}],"nextCursor":"next"})),
            }],
        );
        c.control(Control::List {
            cursor: c.session.cursor.clone(),
        });
        c.accept(
            0,
            [Event::ControlResult {
                method: "session/list".into(),
                result: Ok(
                    json!({"sessions":[{"sessionId":"a","title":"更新"},{"sessionId":"b"}]}),
                ),
            }],
        );
        assert_eq!(c.session.remote.len(), 2);
        assert_eq!(c.session.remote[0]["title"], "更新");
        assert_eq!(c.session.cursor, None);
        let activity = |title| {
            Event::Update(
                json!({"sessionUpdate":"tool_call","toolCallId":"same","title":title,"content":[{"type":"diff","path":"file.txt","newText":"new"}]}),
            )
        };
        c.accept(0, [activity("首次"), Event::TurnDone, activity("第二轮")]);
        assert_eq!(c.session.tools.len(), 2);
        assert_eq!(c.session.tools["same"].title, "首次");
        assert_eq!(c.session.tools["same · 2"].title, "第二轮");
        assert!(c.session.tools["same"].output[0].contains("file.txt"));
    }

    #[test]
    fn cancelling_prediction_ignores_late_result_and_prompt_is_not_replaced() {
        use serde_json::json;
        let mut c = new_chat();
        let (h, mut wire, _stop) = SessionHandle::test_channel();
        c.tx = Some(h);
        c.accept(
            0,
            [
                Event::Negotiated(json!({"agentCapabilities":{"sessionCapabilities":{"fork":{}}}})),
                Event::Ready,
            ],
        );
        c.predict();
        assert!(wire.try_recv().is_err());
        c.push(Role::User, "之前的问题".into());
        c.draft = "当前输入".into();
        c.predict();
        assert!(matches!(
            wire.try_recv(),
            Ok(Command::Predict { request: 1, .. })
        ));
        assert!(!c.submit("不要并行".into()));
        c.cancel_prediction();
        assert!(matches!(
            wire.try_recv(),
            Ok(Command::CancelPrediction { request: 1 })
        ));
        c.predict();
        assert_eq!(c.session.prediction, Some(1));
        c.accept(
            0,
            [Event::Prediction {
                request: 1,
                result: Ok(Some("过期".into())),
            }],
        );
        assert!(c.session.suggestion.is_none());
        c.predict();
        assert_eq!(c.session.prediction, Some(2));
        c.accept(
            0,
            [Event::Prediction {
                request: 2,
                result: Ok(Some("候选".into())),
            }],
        );
        assert_eq!(c.session.suggestion.as_deref(), Some("候选"));
        assert_eq!(c.draft, "当前输入");
    }

    #[test]
    fn native_prediction_can_be_withdrawn_and_provider_completion_cannot_close_a_turn() {
        use serde_json::json;
        let mut c = new_chat();
        c.phase = Phase::Streaming;
        c.draft = "正在打字".into();
        c.accept(0,[Event::Update(json!({"sessionUpdate":"peri/prediction_ready","actions":[{"type":"set_title","title":"新标题"},{"kind":"placeholder","text":"继续处理"}]}))]);
        assert_eq!(c.session.native_suggestion.as_deref(), Some("继续处理"));
        assert_eq!(c.name, "新标题");
        assert_eq!(c.draft, "正在打字");
        c.accept(0,[Event::Update(json!({"sessionUpdate":"peri/prediction_ready","text":"","actions":[{"kind":"placeholder","text":"不可恢复的旧建议"}]})),
            Event::Update(json!({"sessionUpdate":"peri/agent_event_done","stopReason":"complete"}))]);
        assert!(c.session.native_suggestion.is_none());
        assert!(c.phase == Phase::Streaming);
        let event = |t: &str, v: Value| {
            Event::Update(
                json!({"sessionUpdate":"peri/agent_event","eventJson":json!({"type":t,"value":v}).to_string()}),
            )
        };
        c.accept(
            0,
            [
                event(
                    "subagent_started",
                    json!({"instance_id":"build","agent_name":"编译"}),
                ),
                event(
                    "subagent_stopped",
                    json!({"instance_id":"build","result":"成功"}),
                ),
                event(
                    "state_snapshot_meta",
                    json!({"context_total_tokens":500,"total_tokens":9999,"budget_pct":0.4}),
                ),
            ],
        );
        assert_eq!(c.session.tools.len(), 1);
        let t = &c.session.tools["Peri/子 Agent/build"];
        assert_eq!(t.status, "完成");
        assert_eq!(t.output[0], "成功");
        assert_eq!(c.session.usage["percent"], 40.0);
        assert!(c.session.usage["used"].is_null());
        c.accept(
            0,
            [event(
                "oauth_needed",
                json!({"server_name":"a","auth_url":"https://fixtures.example/authorize"}),
            )],
        );
        assert!(c.session.oauth.contains_key("a"));
        c.accept(0, [event("oauth_completed", json!({"server_name":"a"}))]);
        assert!(c.session.oauth.is_empty());
    }

    #[test]
    fn connection_forms_survive_turn_done_and_only_matching_dismissal_clears_fields() {
        use crate::acp::host::HostForm;
        let mut c = new_chat();
        let form = |id| HostForm {
            request: id,
            title: "问题".into(),
            fields: vec![],
            actions: vec![("cancel".into(), "取消".into())],
            url: None,
        };
        c.accept(
            0,
            [
                Event::HostInteraction(form(3)),
                Event::HostInteraction(form(4)),
                Event::TurnDone,
            ],
        );
        c.session.answers.insert((3, "k".into()), vec!["v".into()]);
        c.accept(0, [Event::HostDismissed(3)]);
        assert!(c.session.answers.is_empty());
        assert_eq!(c.session.forms.front().unwrap().request, 4);
        assert!(web_url("file:///windows/notepad.exe").is_none());
        assert!(web_url("https://name:pass@fixtures.example/").is_none());
    }

    #[test]
    fn multimedia_retry_keeps_attachments_and_incoming_audio_bytes_remain_exportable() {
        use serde_json::json;
        let mut c = new_chat();
        let (h, mut wire, _stop) = SessionHandle::test_channel();
        c.tx = Some(h);
        c.accept(0, [Event::Ready]);
        let link = json!({"type":"resource_link","name":"笔记","uri":"file:///notes.txt"});
        assert!(c.submit_content(
            "".into(),
            vec![],
            vec![link.clone()],
            Some(vec![link.clone()])
        ));
        assert!(matches!(wire.try_recv(),Ok(Command::PromptBlocks(v)) if v==vec![link.clone()]));
        c.accept(0, [Event::Error("失败".into()), Event::TurnDone]);
        assert_eq!(c.pending_links, vec![link]);
        c.accept(0,[Event::Update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"audio","mimeType":"audio/wav","data":"YWJj"}}))]);
        assert_eq!(&*c.session.media[0].encoded, "YWJj");
        assert!(c.messages.last().unwrap().text.contains("音频"));
        c.submit("再来".into());
        assert_eq!(c.session.media.len(), 1);
    }

    #[test]
    fn cancelling_rejects_late_permissions_with_the_original_request_id() {
        let mut chat = new_chat();
        let (handle, mut commands, _stopped) = SessionHandle::test_channel();
        chat.tx = Some(handle);
        chat.phase = Phase::Cancelling;
        chat.accept(
            0,
            [Event::Permission {
                request: 35,
                title: "权限".into(),
                options: vec![("one".into(), "一次".into())],
            }],
        );
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::Permission {
                request: 35,
                option: None
            })
        ));
        assert!(chat.permissions.is_empty());
    }
}
