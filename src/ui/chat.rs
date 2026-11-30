use crate::acp::{Command, Event, SessionHandle};
use crate::model::Agent;
use gpui::{ListAlignment, ListState, px};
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

pub(super) struct Chat {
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

impl Chat {
    pub fn new(agent: Agent, cwd: PathBuf, ordinal: usize) -> Self {
        Self {
            name: format!("会话 {ordinal}"),
            has_user_prompt: false,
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

    pub fn disconnect(&mut self) {
        self.stop();
        self.generation += 1;
        self.tool_rows.clear();
        self.permissions.clear();
        self.phase = Phase::Closed;
    }

    pub fn submit(&mut self, text: String) -> bool {
        if !self.phase.can_send()
            || text.trim().is_empty()
            || !self.command(Command::Prompt(text.clone()))
        {
            return false;
        }
        if !self.has_user_prompt {
            self.has_user_prompt = true;
            self.name = text
                .trim()
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(24)
                .collect();
        }
        self.tool_rows.clear();
        self.phase = Phase::Streaming;
        self.pending_prompt = Some(text.clone());
        self.push(Role::User, text);
        true
    }

    fn apply(&mut self, event: Event) {
        if self.phase == Phase::Closed {
            return;
        }
        match event {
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
                self.tool_rows.clear();
                if self.phase == Phase::Failed {
                    self.phase = Phase::TurnFailed;
                } else if self.phase != Phase::Closed {
                    self.phase = Phase::Ready;
                    self.pending_prompt = None;
                }
                self.permissions.clear();
            }
            Event::Error(error) => {
                self.push(Role::Error, error);
                self.phase = Phase::Failed;
                self.permissions.clear();
            }
            Event::Closed => {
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
