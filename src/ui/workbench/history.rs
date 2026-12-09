#[path = "history_import.rs"]
mod history_import;
use super::Workbench;
use crate::{
    archive::{self, ActivityPatch, Detail, Header, Patch, Row},
    model::Agent,
    ui::{
        chat::{Chat, Message, Phase, ReceivedMedia, Role, SessionView},
        panels::{self, button, editor, field},
    },
};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub(crate) struct Binding {
    key: String,
    identity: Option<String>,
    revision: i64,
    dirty: usize,
    last: Option<Header>,
    scheduled: bool,
    writing: usize,
    removed: bool,
    failed: Arc<AtomicBool>,
    activity: DirtyActivity,
}
impl Default for Binding {
    fn default() -> Self {
        Self {
            key: uuid::Uuid::new_v4().to_string(),
            identity: None,
            revision: 0,
            dirty: usize::MAX,
            last: None,
            scheduled: false,
            writing: 0,
            removed: false,
            failed: Default::default(),
            activity: Default::default(),
        }
    }
}
#[derive(Default)]
struct DirtyActivity {
    all: bool,
    plan: bool,
    usage: bool,
    tools: std::collections::BTreeSet<String>,
    media: usize,
}
impl Binding {
    pub fn bind(&mut self, agent: &Agent) {
        self.identity = Some(agent.definition().runtime_fingerprint());
    }
    pub fn owns(&self, agent: &Agent) -> bool {
        self.identity.as_deref() == Some(agent.definition().runtime_fingerprint().as_str())
    }
    pub fn is_external_snapshot(&self) -> bool {
        crate::external_history::is_snapshot(&self.key)
    }
    pub fn removed(&self) -> bool {
        self.removed
    }
    pub fn reset_activity(&mut self) {
        self.activity = DirtyActivity {
            all: true,
            ..Default::default()
        };
    }
    pub fn activity(&mut self, event: &serde_json::Value) {
        match event["sessionUpdate"].as_str() {
            Some("plan") => self.activity.plan = true,
            Some("usage_update") => self.activity.usage = true,
            Some("tool_call" | "tool_call_update") => {
                if let Some(k) = event["toolCallId"].as_str() {
                    self.activity.tools.insert(k.into());
                }
            }
            _ => {}
        }
    }
    fn details(&mut self, view: &SessionView) -> Result<ActivityPatch, String> {
        let dirty = std::mem::take(&mut self.activity);
        let mut records = vec![];
        if dirty.plan || dirty.all {
            records.push(Detail::json("plan", "", &view.plan)?);
        }
        if dirty.usage || dirty.all {
            records.push(Detail::json("usage", "", &view.usage)?);
        }
        let add = |records: &mut Vec<_>, k: &String| -> Result<(), String> {
            if let Some(t) = view.tools.get(k) {
                records.push(Detail::json("tool", k, t)?);
            }
            Ok(())
        };
        if dirty.all {
            for k in view.tools.keys() {
                add(&mut records, k)?;
            }
        } else {
            for k in &dirty.tools {
                add(&mut records, k)?;
            }
        }
        let mut copied_media = vec![];
        for (i, m) in view.media.iter().enumerate().skip(dirty.media) {
            if let Some(source) = &m.archived {
                copied_media.push(source.clone());
                continue;
            }
            records.push(Detail {
                kind: "media".into(),
                key: format!("{i:08}-{}", uuid::Uuid::new_v4()),
                label: serde_json::to_string(&(&m.name, &m.mime)).map_err(|e| e.to_string())?,
                payload: m.encoded.clone(),
            });
        }
        self.activity.media = view.media.len();
        Ok(ActivityPatch {
            reset: dirty.all,
            copied_media,
            records,
        })
    }
    pub fn touch(&mut self, index: usize) {
        self.dirty = self.dirty.min(index);
    }
}
fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Thought => "thought",
        Role::Tool => "tool",
        Role::Notice => "notice",
        Role::Error => "error",
    }
}
fn role_value(name: &str) -> Role {
    match name {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "thought" => Role::Thought,
        "tool" => Role::Tool,
        "error" => Role::Error,
        _ => Role::Notice,
    }
}
impl Workbench {
    pub(super) fn remember_chat(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.closing {
            self.write_chat(ix, cx);
            return;
        }
        let b = &mut self.chats[ix].archive;
        if b.scheduled || b.writing > 0 || b.removed || b.failed.load(Ordering::Acquire) {
            return;
        }
        b.scheduled = true;
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = view.update(cx, |this, cx| this.write_chat(ix, cx));
        })
        .detach();
    }
    pub(super) fn history_pending(&self) -> bool {
        self.chats.iter().any(|q| q.archive.writing != 0)
    }
    pub(super) fn history_failed(&self) -> bool {
        self.chats
            .iter()
            .any(|q| !q.archive.removed && q.archive.failed.load(Ordering::Acquire))
    }
    fn recover_history(&mut self, ix: usize, cx: &mut Context<Self>) {
        let chat = &mut self.chats[ix];
        chat.archive = Binding {
            identity: chat.archive.identity.clone(),
            ..Default::default()
        };
        chat.archive.touch(0);
        chat.archive.reset_activity();
        if !chat.name.ends_with("（本地恢复副本）") {
            chat.name.push_str("（本地恢复副本）");
        }
        self.notice = Some(Ok("正在为当前窗口保存独立的本地恢复副本".into()));
        self.write_chat(ix, cx);
        cx.notify();
    }
    pub(super) fn flush_history(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.chats.len() {
            self.write_chat(ix, cx);
        }
    }
    fn write_chat(&mut self, ix: usize, cx: &mut Context<Self>) {
        let chat = &mut self.chats[ix];
        chat.archive.scheduled = false;
        if chat.archive.removed
            || chat.is_replaying()
            || chat.archive.failed.load(Ordering::Acquire)
        {
            return;
        }
        let b = &mut chat.archive;
        let h = Header {
            key: b.key.clone(),
            agent: chat.agent.id.clone(),
            identity: b.identity.clone(),
            cwd: chat.cwd.clone(),
            remote: chat.session.remote_id.clone(),
            title: chat.name.clone(),
            draft: if self.active == Some(ix) {
                self.input.read(cx).value().to_string()
            } else {
                chat.draft.clone()
            },
        };
        let activity = match b.details(&chat.session) {
            Ok(v) => v,
            Err(e) => {
                self.notice = Some(Err(e));
                cx.notify();
                return;
            }
        };
        if b.last.as_ref() == Some(&h)
            && b.dirty == usize::MAX
            && !activity.reset
            && activity.records.is_empty()
        {
            return;
        }
        let rows = chat
            .messages
            .get(b.dirty..)
            .unwrap_or(&[])
            .iter()
            .map(|r| Row {
                role: role_name(r.role).into(),
                text: r.text.clone(),
                continuation: r.continuation,
            })
            .collect();
        let persisted_media: Vec<_> = activity
            .records
            .iter()
            .filter(|r| r.kind == "media")
            .map(|r| (r.key.clone(), Arc::downgrade(&r.payload)))
            .collect();
        let patch = Patch {
            head: h.clone(),
            revision: b.revision,
            from: b.dirty,
            rows,
            activity,
        };
        let epoch = b.failed.clone();
        let copied_media = patch.activity.copied_media.clone();
        match archive::save(patch, b.failed.clone()) {
            Ok(rx) => {
                b.writing += 1;
                b.revision += 1;
                b.dirty = usize::MAX;
                b.last = Some(h);
                cx.spawn(async move |view, cx| {
                    let outcome = rx
                        .recv()
                        .await
                        .unwrap_or_else(|_| Err("历史写入线程已关闭".into()));
                    let _ = view.update(cx, |v, c| {
                        let chat = &mut v.chats[ix];
                        if !Arc::ptr_eq(&chat.archive.failed, &epoch) {
                            return;
                        }
                        chat.archive.writing -= 1;
                        if outcome.is_ok() {
                            for m in &mut chat.session.media {
                                if let Some((source, key)) = &mut m.archived
                                    && copied_media
                                        .iter()
                                        .any(|pair| &pair.0 == source && &pair.1 == key)
                                {
                                    *source = chat.archive.key.clone();
                                }
                            }
                            for (key, weak) in persisted_media {
                                if let Some(item) = chat.session.media.iter_mut().find(|m| {
                                    std::sync::Weak::ptr_eq(&Arc::downgrade(&m.encoded), &weak)
                                }) {
                                    item.archived = Some((chat.archive.key.clone(), key));
                                    item.encoded = Arc::default();
                                }
                            }
                        }
                        match outcome {
                            Err(e) if e == archive::REVISION_CONFLICT => v.recover_history(ix, c),
                            Err(e) => {
                                v.notice = Some(Err(e));
                                c.notify()
                            }
                            Ok(()) if !v.closing => v.remember_chat(ix, c),
                            Ok(()) => {}
                        }
                    });
                })
                .detach();
            }
            Err(e) => {
                b.failed.store(true, Ordering::Release);
                self.notice = Some(Err(e));
                cx.notify();
            }
        }
    }
    pub(super) fn forget_chat(
        &mut self,
        agent: &str,
        cwd: &Path,
        id: &str,
        fingerprint: &str,
        cx: &mut Context<Self>,
    ) {
        let mut open = Vec::new();
        for ix in 0..self.chats.len() {
            let chat = &self.chats[ix];
            if chat.archive.identity.as_deref() == Some(fingerprint)
                && chat.agent.id == agent
                && chat.cwd == cwd
                && chat.archive.last.as_ref().and_then(|h| h.remote.as_deref()) == Some(id)
            {
                open.push(chat.archive.key.clone());
                self.write_chat(ix, cx);
            }
        }
        match archive::unlink(agent.into(), cwd, id.into(), fingerprint.into(), open) {
            Ok(rx) => {
                cx.spawn(async move |v, c| {
                    if let Ok(Err(e)) = rx.recv().await {
                        let _ = v.update(c, |this, c| {
                            this.notice = Some(Err(e));
                            c.notify();
                        });
                    }
                })
                .detach();
            }
            Err(e) => {
                self.notice = Some(Err(e));
                cx.notify();
            }
        }
    }
    pub(super) fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for ix in 0..self.chats.len() {
            if self.chats[ix].archive.failed.load(Ordering::Acquire)
                && self.chats[ix].archive.writing == 0
            {
                self.recover_history(ix, cx);
            }
        }
        self.flush_history(cx);
        let parent = window.window_handle();
        let owner = cx.weak_entity();
        if let Err(e) = panels::open("本地会话历史", cx, move |w, c| {
            Library::new(owner, parent, w, c)
        }) {
            self.notice = Some(Err(e));
            cx.notify();
        }
    }
    fn restore_chat(
        &mut self,
        head: Header,
        rev: i64,
        rows: Vec<Row>,
        details: Vec<Detail>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.chats.iter().position(|c| c.archive.key == head.key) {
            if !self.chats[ix].archive.removed {
                self.select_chat(ix, window, cx);
            }
            return;
        }
        let agent = self
            .catalog
            .agents
            .iter()
            .find(|a| a.id == head.agent)
            .cloned()
            .unwrap_or_else(|| Agent::stdio(head.agent.clone(), head.agent.clone(), ""));
        let ix = self.chats.len();
        let mut chat = Chat::new(agent, head.cwd.clone(), ix + 1);
        chat.messages = rows
            .into_iter()
            .map(|r| Message {
                role: role_value(&r.role),
                text: r.text,
                continuation: r.continuation,
            })
            .collect();
        chat.list.splice(0..0, chat.messages.len());
        chat.restore_title(head.title.clone());
        chat.draft = head.draft.clone();
        chat.session.remote_id = head.remote.clone();
        for r in details {
            match r.kind.as_str() {
                "plan" => chat.session.plan = serde_json::from_str(&r.payload).unwrap_or_default(),
                "usage" => {
                    chat.session.usage = serde_json::from_str(&r.payload).unwrap_or_default()
                }
                "tool" => {
                    if let Ok(tool) = serde_json::from_str(&r.payload) {
                        chat.session.tools.insert(r.key, tool);
                    }
                }
                "media" => {
                    if let Ok((name, mime)) = serde_json::from_str(&r.label) {
                        chat.session.media.push(ReceivedMedia {
                            name,
                            mime,
                            encoded: Arc::default(),
                            archived: Some((head.key.clone(), r.key)),
                        });
                    }
                }
                _ => {}
            }
        }
        chat.archive = Binding {
            activity: DirtyActivity {
                media: chat.session.media.len(),
                ..Default::default()
            },
            key: head.key.clone(),
            identity: head.identity.clone(),
            revision: rev,
            last: Some(head),
            ..Binding::default()
        };
        chat.phase = Phase::Closed;
        self.chats.push(chat);
        self.select_chat(ix, window, cx);
    }
}
struct Library {
    owner: WeakEntity<Workbench>,
    parent: AnyWindowHandle,
    search: Entity<InputState>,
    include_body: bool,
    rows: Vec<(Header, i64)>,
    start: usize,
    more: bool,
    epoch: u64,
    status: String,
    confirm: Option<String>,
    _changes: Subscription,
}
impl Library {
    fn new(
        owner: WeakEntity<Workbench>,
        parent: AnyWindowHandle,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Self {
        let search = editor("标题、Agent 或工作路径", false, w, c);
        let changes = c.subscribe_in(&search, w, |this: &mut Self, _, ev, _, c| {
            if matches!(ev, InputEvent::Change) {
                this.start = 0;
                this.reload(c)
            }
        });
        let mut this = Self {
            owner,
            parent,
            search,
            include_body: false,
            rows: vec![],
            start: 0,
            more: false,
            epoch: 0,
            status: String::new(),
            confirm: None,
            _changes: changes,
        };
        this.reload(c);
        this
    }
    fn reload(&mut self, c: &mut Context<Self>) {
        self.epoch += 1;
        let epoch = self.epoch;
        let offset = self.start;
        let include_body = self.include_body;
        let term = self.search.read(c).value().to_string();
        self.confirm = None;
        c.spawn(async move |v, c| {
            c.background_executor()
                .timer(Duration::from_millis(140))
                .await;
            if v.read_with(c, |x, _| x.epoch != epoch).unwrap_or(true) {
                return;
            }
            let rs = c
                .background_executor()
                .spawn(async move {
                    archive::flush();
                    archive::list(&term, offset, include_body)
                })
                .await;
            let _ = v.update(c, |this, c| {
                if this.epoch != epoch {
                    return;
                }
                match rs {
                    Ok(mut rows) => {
                        this.more = rows.len() > 50;
                        rows.truncate(50);
                        this.rows = rows;
                        this.status = if this.rows.is_empty() {
                            "没有匹配的会话".into()
                        } else {
                            String::new()
                        };
                    }
                    Err(e) => this.status = e,
                };
                c.notify();
            });
        })
        .detach();
    }
    fn select(&mut self, key: String, c: &mut Context<Self>) {
        let owner = self.owner.clone();
        let parent = self.parent;
        c.spawn(async move |v, c| {
            let rs = c
                .background_executor()
                .spawn(async move { archive::load(&key) })
                .await;
            match rs {
                Ok((h, rev, rows, details)) => {
                    let _ = c.update_window(parent, |_, w, c| {
                        let _ = owner
                            .update(c, |this, c| this.restore_chat(h, rev, rows, details, w, c));
                        w.activate_window();
                    });
                }
                Err(e) => {
                    let _ = v.update(c, |this, c| {
                        this.status = e;
                        c.notify();
                    });
                }
            }
        })
        .detach();
    }
    fn remove(&mut self, key: String, rev: i64, c: &mut Context<Self>) {
        if self
            .owner
            .read_with(c, |o, _| {
                o.chats.iter().any(|chat| {
                    chat.archive.key == key
                        && (!matches!(chat.phase, Phase::Closed | Phase::Failed)
                            || chat.tx.is_some())
                })
            })
            .unwrap_or(false)
        {
            self.status = "请先断开此会话，再删除本地历史".into();
            c.notify();
            return;
        }
        if self.confirm.as_ref() != Some(&key) {
            self.confirm = Some(key);
            c.notify();
            return;
        }
        c.spawn(async move |v, c| {
            let db_key = key.clone();
            let result = c
                .background_executor()
                .spawn(async move { archive::delete(&db_key, rev) })
                .await;
            let _ = v.update(c, |this, c| {
                match result {
                    Ok(()) => {
                        let _ = this.owner.update(c, |o, c| {
                            if let Some(ix) = o.chats.iter().position(|q| q.archive.key == key) {
                                let generation = o.chats[ix].generation + 1;
                                let mut empty =
                                    Chat::new(Agent::stdio("", "", ""), Default::default(), 0);
                                empty.archive.key = key.clone();
                                empty.archive.removed = true;
                                empty.generation = generation;
                                empty.phase = Phase::Closed;
                                o.chats[ix] = empty;
                                if o.active == Some(ix) {
                                    o.active = None;
                                }
                                c.notify();
                            }
                        });
                        this.reload(c);
                    }
                    Err(e) => this.status = e,
                };
                c.notify();
            });
        })
        .detach();
    }
}
impl Render for Library {
    fn render(&mut self, _: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        let mut items = div().flex().flex_col().gap_2();
        for (i, (h, rev)) in self.rows.iter().enumerate() {
            let key = h.key.clone();
            let remove_key = key.clone();
            let revision = *rev;
            items = items.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        button(("load", i), h.title.clone())
                            .on_click(c.listener(move |s, _, _, c| s.select(key.clone(), c))),
                    )
                    .child(div().flex_1().text_sm().child(format!(
                        "{} · {}",
                        h.agent,
                        h.cwd.display()
                    )))
                    .child(
                        button(
                            ("delete", i),
                            if self.confirm.as_ref() == Some(&remove_key) {
                                "确认删除"
                            } else {
                                "删除"
                            },
                        )
                        .on_click(
                            c.listener(move |s, _, _, c| s.remove(remove_key.clone(), revision, c)),
                        ),
                    ),
            );
        }
        let mut pager = div().flex().gap_2();
        if self.start > 0 {
            pager = pager.child(button("prev", "上一页").on_click(c.listener(|s, _, _, c| {
                s.start = s.start.saturating_sub(50);
                s.reload(c)
            })));
        }
        if self.more {
            pager = pager.child(button("next", "下一页").on_click(c.listener(|s, _, _, c| {
                s.start += 50;
                s.reload(c)
            })));
        }
        div()
            .id("local-library")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .bg(rgb(0xfafffc))
            .text_color(rgb(0x263b32))
            .child(
                button("import-external-history", "导入 Claude Code 历史")
                    .tab_index(0)
                    .on_click(c.listener(|s, _, _, c| s.open_import(c))),
            )
            .child(field("搜索本地会话", &self.search))
            .child(
                button(
                    "include-body",
                    if self.include_body {
                        "✓ 搜索正文"
                    } else {
                        "搜索正文"
                    },
                )
                .on_click(c.listener(|s, _, _, c| {
                    s.include_body = !s.include_body;
                    s.start = 0;
                    s.reload(c);
                })),
            )
            .child(items)
            .child(pager)
            .child(self.status.clone())
    }
}
