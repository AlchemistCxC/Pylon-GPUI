use super::chat::{Chat, Phase};
use crate::{
    acp::{self, Command, Control, Event, SessionOptions},
    model::{Agent, Catalog},
};
use gpui::{
    Context, Entity, EntityInputHandler, KeyBinding, PathPromptOptions, Subscription, Window,
    actions, prelude::*,
};
use gpui_component::input::{InputEvent, InputState};
use std::{path::PathBuf, time::Duration};

pub(super) mod history;
mod interactions;
mod layout;
#[path = "manager.rs"]
mod manager;
mod panels;

actions!(pylon_chat, [SubmitDraft]);

fn submit_binding() -> KeyBinding {
    KeyBinding::new("ctrl-enter", SubmitDraft, Some("PylonComposer > Input"))
}

#[derive(Clone)]
struct RemoteTarget {
    id: String,
    title: String,
    cwd: Option<PathBuf>,
}

pub(super) struct Workbench {
    window_handle: gpui::AnyWindowHandle,
    catalog: Catalog,
    agent_id: Option<String>,
    workspace: Option<PathBuf>,
    chats: Vec<Chat>,
    active: Option<usize>,
    input: Entity<InputState>,
    notice: Option<Result<String, String>>,
    workers: Vec<async_channel::Receiver<()>>,
    closing: bool,
    offered_discard: bool,
    importing: bool,
    _input_events: Subscription,
}

impl Workbench {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (catalog, notice) = match Catalog::load() {
            Ok(catalog) => (catalog, None),
            Err(error) => (Catalog { agents: Vec::new() }, Some(Err(error))),
        };
        let agent_id = catalog.agents.first().map(|agent| agent.id.clone());
        let (input, events) = Self::composer(window, cx);
        cx.bind_keys([submit_binding()]);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.prepare_close(window, cx))
                .unwrap_or(true)
        });
        Self {
            window_handle: window.window_handle(),
            catalog,
            agent_id,
            workspace: None,
            chats: Vec::new(),
            active: None,
            input,
            notice,
            workers: Vec::new(),
            closing: false,
            offered_discard: false,
            importing: false,
            _input_events: events,
        }
    }

    fn composer(window: &mut Window, cx: &mut Context<Self>) -> (Entity<InputState>, Subscription) {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .auto_grow(2, 5)
                .placeholder("输入消息，Ctrl + Enter 发送")
        });
        let events = cx.subscribe_in(&input, window, |this, editor, event, _, cx| {
            if matches!(event, InputEvent::Change)
                && &this.input == editor
                && let Some(ix) = this.active
            {
                this.chats[ix].draft = editor.read(cx).text().to_string();
                if !this.closing && !this.chats[ix].is_replaying() {
                    this.remember_chat(ix, cx);
                }
                cx.notify();
            }
        });
        (input, events)
    }

    fn selected_agent(&self) -> Option<&Agent> {
        self.catalog
            .agents
            .iter()
            .find(|agent| Some(&agent.id) == self.agent_id.as_ref())
    }

    fn pick_path(&mut self, import: bool, cx: &mut Context<Self>) {
        if import {
            if self.importing {
                return;
            }
            self.importing = true;
            cx.notify();
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: import,
            directories: !import,
            multiple: false,
            prompt: Some(
                if import {
                    "选择 Agent 配置（YAML / JSON）"
                } else {
                    "选择新会话的工作目录"
                }
                .into(),
            ),
        });
        cx.spawn(async move |view, cx| {
            let result = match picker.await {
                Ok(Ok(paths)) => Ok(paths.and_then(|paths| paths.into_iter().next())),
                other => Err(format!("无法选择路径：{other:?}")),
            };
            let mut directory = None;
            let imported = match result {
                Ok(Some(path)) if import => {
                    cx.background_executor()
                        .spawn(async move {
                            let mut catalog = Catalog::default();
                            catalog.import(&path).map(|count| Some((catalog, count)))
                        })
                        .await
                }
                Ok(path) => {
                    directory = path;
                    Ok(None)
                }
                Err(error) => Err(error),
            };
            let _ = view.update(cx, |this, cx| {
                if import {
                    this.importing = false;
                }
                if let Some(path) = directory {
                    this.workspace = Some(path);
                }
                match imported {
                    Ok(Some((catalog, count))) => {
                        this.catalog = catalog;
                        this.notice = Some(Ok(format!("已导入 {count} 个 Agent")));
                        if this.selected_agent().is_none() {
                            this.agent_id =
                                this.catalog.agents.first().map(|agent| agent.id.clone());
                        }
                    }
                    Ok(None) => {}
                    Err(error) => this.notice = Some(Err(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn create_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let Some(agent) = self.selected_agent().cloned() else {
            return;
        };
        let cwd = self
            .workspace
            .clone()
            .or_else(|| agent.cwd.clone())
            .map(Ok)
            .unwrap_or_else(std::env::current_dir);
        let cwd = match cwd {
            Ok(cwd) => cwd,
            Err(error) => {
                self.notice = Some(Err(format!("无法读取工作目录，请选择目录：{error}")));
                cx.notify();
                return;
            }
        };
        let ix = self.chats.len();
        self.chats.push(Chat::new(agent, cwd, ix + 1));
        self.select_chat(ix, window, cx);
        self.connect(ix, cx);
    }

    fn select_chat(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.active == Some(ix) {
            return;
        }
        if let Some(old) = self.active {
            self.chats[old].cancel_prediction();
            self.chats[old].draft = self.input.read(cx).text().to_string();
            self.remember_chat(old, cx);
        }
        self.active = Some(ix);
        // Undo history and IME composition belong to the outgoing draft.
        (self.input, self._input_events) = Self::composer(window, cx);
        let read_only = self.chats[ix].archive.is_external_snapshot();
        let draft = self.chats[ix].draft.clone();
        self.input.update(cx, |input, cx| {
            input.set_value(draft, window, cx);
            if !read_only {
                input.focus(window, cx)
            }
        });
        cx.notify();
    }

    fn connect(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.connect_as(ix, None, cx);
    }
    fn connect_as(&mut self, ix: usize, start: Option<Control>, cx: &mut Context<Self>) {
        if self.chats[ix].archive.is_external_snapshot() {
            self.notice = Some(Err("导入快照只支持本地查阅。".into()));
            cx.notify();
            return;
        }
        let Some(agent) = self
            .catalog
            .agents
            .iter()
            .find(|a| a.id == self.chats[ix].agent.id)
            .cloned()
        else {
            self.notice = Some(Err("此 Agent 已移除，可查看本地历史。".into()));
            cx.notify();
            return;
        };
        if self.chats[ix].session.remote_id.is_some() && !self.chats[ix].archive.owns(&agent) {
            self.notice = Some(Err(
                "该会话原来的 Agent 配置已变更，可继续查看本地记录。".into()
            ));
            cx.notify();
            return;
        }
        self.chats[ix].model_route = agent.definition().protocol().set_model_api().route("model");
        self.chats[ix].agent = agent;
        let chat = &mut self.chats[ix];
        chat.stop();
        chat.generation += 1;
        let generation = chat.generation;
        chat.phase = Phase::Connecting;
        chat.permissions.clear();
        chat.session.negotiated = Default::default();
        chat.session.modes = Default::default();
        chat.session.models = Default::default();
        chat.session.config = Default::default();
        chat.session.commands = Default::default();
        chat.session.remote.clear();
        chat.session.cursor = None;
        chat.session.listed = false;
        chat.session.suggestion = None;
        chat.session.prediction = None;
        chat.session.pending = None;
        chat.session.clear_forms();
        chat.form_editors.clear();
        let options = SessionOptions {
            remote_id: chat.session.remote_id.clone(),
            mcp_servers: chat.agent.mcp_servers.clone(),
        };
        let (tx, events) = match start {
            Some(control) => {
                acp::launch_control(chat.agent.clone(), chat.cwd.clone(), options, control)
            }
            None => acp::launch_with(chat.agent.clone(), chat.cwd.clone(), options),
        };
        chat.tx = Some(tx);
        self.workers.retain(|worker| !worker.is_closed());
        let (completion, done) = async_channel::bounded::<()>(1);
        self.workers.push(done);

        let frame = self.window_handle;
        cx.spawn(async move |view, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 64 {
                    let Ok(event) = events.try_recv() else { break };
                    batch.push(event);
                }
                let busy = batch.len() == 64;
                let _ = frame.update(cx, |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        let chat = &mut this.chats[ix];
                        let old_badge = (
                            chat.phase,
                            chat.permissions.is_empty(),
                            chat.session.badge(),
                        );
                        if !chat.accept(generation, batch) {
                            return;
                        }
                        let changed = old_badge
                            != (
                                chat.phase,
                                chat.permissions.is_empty(),
                                chat.session.badge(),
                            );
                        for url in std::mem::take(&mut chat.session.approved_urls) {
                            cx.open_url(&url);
                        }
                        let deleted = chat
                            .session
                            .deleted
                            .take()
                            .map(|id| (chat.agent.clone(), chat.cwd.clone(), id));
                        if !chat.is_replaying() {
                            this.remember_chat(ix, cx);
                        }
                        if let Some((agent, cwd, id)) = deleted {
                            let fingerprint = agent.definition().runtime_fingerprint();
                            for chat in &mut this.chats {
                                if chat.agent.id == agent.id
                                    && chat.archive.owns(&agent)
                                    && chat.cwd == cwd
                                    && chat.session.remote_id.as_deref() == Some(id.as_str())
                                {
                                    chat.disconnect();
                                    chat.session.remote_id = None;
                                    chat.session.status = "远端会话已删除".into();
                                }
                            }
                            this.forget_chat(&agent.id, &cwd, &id, &fingerprint, cx);
                        }
                        if this.active == Some(ix) || changed {
                            cx.notify();
                        }
                        this.service_queue(ix, window, cx);
                    });
                });
                if busy {
                    cx.background_executor()
                        .timer(Duration::from_millis(4))
                        .await;
                }
            }
            let _ = view.update(cx, |this, cx| {
                let chat = &mut this.chats[ix];
                if chat.accept(generation, [Event::Closed]) {
                    cx.notify();
                }
            });
            drop(completion);
        })
        .detach();
        cx.notify();
    }

    fn reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        if !self
            .catalog
            .agents
            .iter()
            .any(|a| a.id == self.chats[ix].agent.id)
        {
            self.notice = Some(Err("此 Agent 已移除，可查看本地历史。".into()));
            cx.notify();
            return;
        }
        let chat = &mut self.chats[ix];
        if self.closing || !chat.phase.retryable() {
            return;
        }
        if self.input.read(cx).text().len() == 0
            && chat.files.is_empty()
            && chat.links.is_empty()
            && let Some(prompt) = chat.pending_prompt.take()
        {
            chat.files = std::mem::take(&mut chat.pending_files);
            chat.links = std::mem::take(&mut chat.pending_links);
            self.input
                .update(cx, |input, cx| input.set_value(prompt, window, cx));
        }
        chat.session.status = "正在重新连接 Agent".into();
        self.connect(ix, cx);
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        if self.closing
            || self.input.update(cx, |input, cx| {
                input.marked_text_range(window, cx).is_some()
            })
        {
            return;
        }
        let text = self.input.read(cx).text().to_string();
        self.dispatch_prompt(ix, text, false, window, cx);
    }
    fn retry_turn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        if let Some(prompt) = self.chats[ix].pending_prompt.clone() {
            self.dispatch_prompt(ix, prompt, true, window, cx);
        }
    }
    fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let chat = &mut self.chats[ix];
        if chat.phase == Phase::Streaming && chat.command(Command::Cancel) {
            chat.queue_paused = true;
            chat.phase = Phase::Cancelling;
            chat.permissions.clear();
        }
        cx.notify();
    }

    fn answer(
        &mut self,
        ix: usize,
        generation: usize,
        request: u64,
        option: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let chat = &mut self.chats[ix];
        if chat.generation != generation
            || chat.permissions.front().map(|p| p.request) != Some(request)
        {
            return;
        }
        if chat.command(Command::Permission { request, option }) {
            chat.permissions.pop_front();
        }
        cx.notify();
    }

    fn prepare_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closing {
            return false;
        }
        let discard = self.offered_discard && self.history_failed();
        self.offered_discard = false;
        self.closing = true;
        if let Some(ix) = self.active {
            self.chats[ix].draft = self.input.read(cx).text().to_string();
        }
        for chat in &mut self.chats {
            chat.disconnect();
        }
        self.flush_history(cx);
        let workers = std::mem::take(&mut self.workers);
        let weak = cx.weak_entity();
        window
            .spawn(cx, async move |cx| {
                let wait = cx.background_executor().spawn(async move {
                    for worker in workers {
                        let _ = worker.recv().await;
                    }
                });
                // The host has already received shutdown. Bound only the extra wait for slow agents.
                let finished = async_channel::bounded::<()>(1);
                let finished_tx = finished.0.clone();
                cx.background_executor()
                    .spawn(async move {
                        wait.await;
                        let _ = finished_tx.send(()).await;
                    })
                    .detach();
                let deadline = cx.background_executor().timer(Duration::from_secs(4));
                cx.background_executor()
                    .spawn(async move {
                        deadline.await;
                        let _ = finished.0.send(()).await;
                    })
                    .detach();
                let _ = finished.1.recv().await;
                loop{
                    cx.background_executor().spawn(async{crate::archive::flush()}).await;
                    let state=cx.update(|_,cx|weak.update(cx,|this,cx|{
                        if !discard && this.history_failed(){
                            this.closing=false;this.offered_discard=true;
                            this.notice=Some(Err("本地历史保存失败。可在本地历史重试，或再次关闭窗口放弃未保存的更改。".into()));
                            cx.notify();return None;
                        }
                        Some(discard || !this.history_pending())
                    }).ok().flatten()).ok().flatten();
                    match state {Some(true)=>break,Some(false)=>cx.background_executor().timer(Duration::from_millis(16)).await,None=>return,}
                }
                let _ = cx.update(|window, _| window.remove_window());
            })
            .detach();
        cx.notify();
        false
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use gpui::{KeyContext, Keymap, Keystroke};
    use gpui_component::input::Enter;

    #[test]
    fn ctrl_enter_sends_only_in_the_chat_editor_and_plain_enter_keeps_its_native_binding() {
        let map = Keymap::new(vec![
            KeyBinding::new("enter", Enter { secondary: false }, Some("Input")),
            KeyBinding::new("secondary-enter", Enter { secondary: true }, Some("Input")),
            submit_binding(),
        ]);
        let editor = [
            KeyContext::parse("PylonComposer").unwrap(),
            KeyContext::parse("Input").unwrap(),
        ];
        let keys = [Keystroke::parse("ctrl-enter").unwrap()];
        let (bindings, _) = map.bindings_for_input(&keys, &editor);
        assert!(bindings[0].action().partial_eq(&SubmitDraft));
        let (bindings, _) = map.bindings_for_input(&keys, &editor[1..]);
        assert!(bindings[0].action().partial_eq(&Enter { secondary: true }));
        let (bindings, _) = map.bindings_for_input(&[Keystroke::parse("enter").unwrap()], &editor);
        assert!(bindings[0].action().partial_eq(&Enter { secondary: false }));
    }
}
