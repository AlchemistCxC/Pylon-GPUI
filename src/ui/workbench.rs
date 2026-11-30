use super::chat::{Chat, Phase, Role};
use crate::{
    acp::{self, Command, Event},
    model::{Agent, Catalog},
};
use gpui::{
    Context, Entity, EntityInputHandler, KeyBinding, PathPromptOptions, Subscription, Window,
    actions, prelude::*,
};
use gpui_component::input::{InputEvent, InputState};
use std::{path::PathBuf, time::Duration};

mod layout;

actions!(pylon_chat, [SubmitDraft]);

fn submit_binding() -> KeyBinding {
    KeyBinding::new("ctrl-enter", SubmitDraft, Some("PylonComposer > Input"))
}

pub(super) struct Workbench {
    catalog: Catalog,
    agent_id: Option<String>,
    workspace: Option<PathBuf>,
    chats: Vec<Chat>,
    active: Option<usize>,
    input: Entity<InputState>,
    notice: Option<Result<String, String>>,
    workers: Vec<async_channel::Receiver<()>>,
    closing: bool,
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
            catalog,
            agent_id,
            workspace: None,
            chats: Vec::new(),
            active: None,
            input,
            notice,
            workers: Vec::new(),
            closing: false,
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
        let events = cx.subscribe_in(&input, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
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
            self.chats[old].draft = self.input.read(cx).text().to_string();
        }
        self.active = Some(ix);
        // Undo history and IME composition belong to the outgoing draft.
        (self.input, self._input_events) = Self::composer(window, cx);
        let draft = self.chats[ix].draft.clone();
        self.input.update(cx, |input, cx| {
            input.set_value(draft, window, cx);
            input.focus(window, cx)
        });
        cx.notify();
    }

    fn connect(&mut self, ix: usize, cx: &mut Context<Self>) {
        let chat = &mut self.chats[ix];
        chat.stop();
        chat.generation += 1;
        let generation = chat.generation;
        chat.phase = Phase::Connecting;
        chat.permissions.clear();
        let (tx, events) = acp::launch(chat.agent.clone(), chat.cwd.clone());
        chat.tx = Some(tx);
        self.workers.retain(|worker| !worker.is_closed());
        let (completion, done) = async_channel::bounded::<()>(1);
        self.workers.push(done);

        cx.spawn(async move |view, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 64 {
                    let Ok(event) = events.try_recv() else { break };
                    batch.push(event);
                }
                let busy = batch.len() == 64;
                let _ = view.update(cx, |this, cx| {
                    let chat = &mut this.chats[ix];
                    let old_badge = (chat.phase, chat.permissions.is_empty());
                    if chat.accept(generation, batch)
                        && (this.active == Some(ix)
                            || old_badge != (chat.phase, chat.permissions.is_empty()))
                    {
                        cx.notify();
                    }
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
        let chat = &mut self.chats[ix];
        if self.closing || !chat.phase.retryable() {
            return;
        }
        if self.input.read(cx).text().len() == 0
            && let Some(prompt) = chat.pending_prompt.take()
        {
            self.input
                .update(cx, |input, cx| input.set_value(prompt, window, cx));
        }
        chat.push(
            Role::Notice,
            "正在建立新的 Agent 会话，之前的记录保留在此窗口。".into(),
        );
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
        let chat = &mut self.chats[ix];
        if chat.submit(text) {
            chat.draft.clear();
            self.input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    fn retry_turn(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let chat = &mut self.chats[ix];
        if self.closing || !chat.phase.can_send() {
            return;
        }
        if let Some(prompt) = chat.pending_prompt.clone() {
            chat.submit(prompt);
        }
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let chat = &mut self.chats[ix];
        if chat.phase == Phase::Streaming && chat.command(Command::Cancel) {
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
        self.workers.retain(|worker| !worker.is_closed());
        if self.closing {
            return false;
        }
        if self.workers.is_empty() {
            return true;
        }
        self.closing = true;
        for chat in &mut self.chats {
            chat.stop();
        }
        let workers = std::mem::take(&mut self.workers);
        window
            .spawn(cx, async move |cx| {
                for worker in workers {
                    let _ = worker.recv().await;
                }
                let _ = cx.update(|window, _| window.remove_window());
            })
            .detach();
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(Duration::from_secs(4)).await;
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
