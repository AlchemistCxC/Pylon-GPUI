use super::*;
use crate::ui::chat::{Draft, Panel, field};
use serde_json::{Map, Value};

impl Workbench {
    pub(super) fn panel(&mut self, ix: usize, panel: Panel, cx: &mut Context<Self>) {
        let s = &mut self.chats[ix].session;
        s.panel = if s.panel == panel {
            Panel::Closed
        } else {
            panel
        };
        cx.notify();
    }

    pub(super) fn pick_files(&mut self, ix: usize, cx: &mut Context<Self>) {
        let generation = self.chats[ix].generation;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("添加到本轮消息".into()),
        });
        cx.spawn(async move |view, cx| {
            let paths = picker.await;
            let _ = view.update(cx, |this, cx| {
                let chat = &mut this.chats[ix];
                if chat.generation != generation || chat.preparing {
                    return;
                }
                match paths {
                    Ok(Ok(Some(paths))) => {
                        for path in paths {
                            if !chat.files.contains(&path) {
                                chat.files.push(path);
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    e => chat.session.status = format!("无法选择附件：{e:?}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn link_editor(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.chats[ix].link_editor.get_or_insert_with(|| {
            cx.new(|cx| InputState::new(window, cx).placeholder("输入绝对 URI"))
        });
        editor.update(cx, |e, cx| e.focus(window, cx));
        cx.notify();
    }
    pub(super) fn add_link(&mut self, ix: usize, cx: &mut Context<Self>) {
        let chat = &mut self.chats[ix];
        let Some(editor) = &chat.link_editor else {
            return;
        };
        let value = editor.read(cx).text().to_string();
        let uri = value.trim();
        match crate::media::resource_link(uri, uri) {
            Ok(v) => {
                if !chat.links.contains(&v) {
                    chat.links.push(v);
                }
                chat.link_editor = None;
            }
            Err(e) => chat.session.status = e,
        }
        cx.notify();
    }
    pub(super) fn remote(
        &mut self,
        source: usize,
        target: RemoteTarget,
        resume: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let RemoteTarget { id, title, cwd } = target;
        let agent = self.chats[source].agent.clone();
        let workspace = cwd.unwrap_or_else(|| self.chats[source].cwd.clone());
        let start = if resume {
            Control::Resume(id.clone())
        } else {
            Control::Load(id.clone())
        };
        let ix = if let Some(ix) = self.chats.iter().position(|c| {
            !c.archive.removed()
                && c.agent.id == agent.id
                && c.archive.owns(&agent)
                && c.cwd == workspace
                && c.session.remote_id.as_deref() == Some(id.as_str())
        }) {
            self.select_chat(ix, window, cx);
            if self.chats[ix].tx.is_some() {
                return;
            }
            ix
        } else {
            let ix = self.chats.len();
            let mut chat = Chat::new(agent, workspace, ix + 1);
            if !title.is_empty() {
                chat.name = title;
            }
            chat.session.remote_id = Some(id);
            self.chats.push(chat);
            self.select_chat(ix, window, cx);
            ix
        };
        self.connect_as(ix, Some(start), cx);
    }

    pub(super) fn dispatch_prompt(
        &mut self,
        ix: usize,
        text: String,
        retry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat = &mut self.chats[ix];
        if self.closing
            || chat.preparing
            || chat.session.prediction.is_some()
            || chat.session.pending.is_some()
        {
            return;
        }
        let entry = Draft {
            text,
            files: if retry {
                chat.pending_files.clone()
            } else {
                chat.files.clone()
            },
            links: if retry {
                chat.pending_links.clone()
            } else {
                chat.links.clone()
            },
        };
        if entry.is_empty() {
            return;
        }
        if !retry && chat.edit.is_some() {
            if let Some(old) = chat.finish_edit(Some(entry)) {
                self.set_draft(ix, old, window, cx);
            }
            self.service_queue(ix, window, cx);
            cx.notify();
            return;
        }
        if !retry
            && (matches!(chat.phase, Phase::Streaming | Phase::Cancelling)
                || !chat.queue.is_empty())
        {
            let text = entry.text.clone();
            chat.queue.push_back(entry);
            self.sent(ix, &text, false, window, cx);
            self.service_queue(ix, window, cx);
            cx.notify();
            return;
        }
        if !chat.phase.can_send() {
            return;
        }
        self.transmit(ix, entry, retry, false, window, cx);
    }
    pub(super) fn service_queue(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closing
            && let Some(entry) = self.chats[ix].queued_to_send()
        {
            self.transmit(ix, entry, true, true, window, cx);
        }
    }
    fn transmit(
        &mut self,
        ix: usize,
        entry: Draft,
        retry: bool,
        queued: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Draft { text, files, links } = entry;
        let chat = &mut self.chats[ix];
        if files.is_empty() && links.is_empty() {
            if chat.submit(text.clone()) {
                if queued {
                    chat.queue.pop_front();
                }
                self.sent(ix, &text, retry, window, cx);
            }
            cx.notify();
            return;
        }
        let generation = chat.generation;
        chat.preparing = true;
        let agent = chat.agent.clone();
        let work_files = files.clone();
        let work_text = text.clone();
        let task = cx.background_executor().spawn(async move {
            if work_files.is_empty() && work_text.is_empty() {
                Ok(Vec::new())
            } else {
                crate::media::prompt(work_text, &work_files, &agent)
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            let prepared = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let chat = &mut this.chats[ix];
                    if chat.generation != generation {
                        return;
                    }
                    chat.preparing = false;
                    let blocks = prepared.and_then(|mut blocks| {
                        let caps =
                            &chat.session.negotiated["agentCapabilities"]["promptCapabilities"];
                        for block in &blocks {
                            let (cap, label) = match field(block, "type") {
                                "image" => ("image", "图片"),
                                "audio" => ("audio", "音频"),
                                "resource" => ("embeddedContext", "嵌入资源"),
                                _ => continue,
                            };
                            if caps[cap] != true {
                                return Err(format!(
                                    "此 Agent 未声明{label}输入能力，可移除附件或改用资源链接。"
                                ));
                            }
                        }
                        blocks.extend(links.iter().cloned());
                        Ok(blocks)
                    });
                    match blocks {
                        Ok(blocks) => {
                            if chat.submit_content(text.clone(), files, links, Some(blocks)) {
                                if queued {
                                    this.chats[ix].queue.pop_front();
                                }
                                this.sent(ix, &text, retry, window, cx);
                            }
                        }
                        Err(e) => {
                            if queued {
                                chat.queue_paused = true;
                            }
                            chat.session.status = e;
                            chat.session.panel = Panel::Settings;
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }
    fn set_draft(&mut self, ix: usize, entry: Draft, w: &mut Window, cx: &mut Context<Self>) {
        let chat = &mut self.chats[ix];
        chat.draft = entry.text.clone();
        chat.files = entry.files;
        chat.links = entry.links;
        if self.active == Some(ix) {
            self.input.update(cx, |e, cx| {
                e.set_value(entry.text, w, cx);
                e.focus(w, cx);
            });
        }
        self.remember_chat(ix, cx);
    }
    pub(super) fn edit_queue(
        &mut self,
        ix: usize,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat = &mut self.chats[ix];
        if chat.edit.is_some() || chat.preparing || self.active != Some(ix) {
            return;
        }
        let old = Draft {
            text: self.input.read(cx).text().to_string(),
            files: chat.files.clone(),
            links: chat.links.clone(),
        };
        let Some(entry) = chat.begin_edit(index, old) else {
            return;
        };
        self.set_draft(ix, entry, w, cx);
        cx.notify();
    }
    pub(super) fn cancel_edit(&mut self, ix: usize, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.chats[ix].finish_edit(None) {
            self.set_draft(ix, old, w, cx);
            self.service_queue(ix, w, cx);
        }
        cx.notify();
    }
    fn sent(
        &mut self,
        ix: usize,
        text: &str,
        retry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !retry {
            let chat = &mut self.chats[ix];
            chat.files.clear();
            chat.links.clear();
            if self.active == Some(ix) {
                if self.input.read(cx).text() == text {
                    self.input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    chat.draft.clear();
                } else {
                    chat.draft = self.input.read(cx).text().to_string();
                }
            } else if chat.draft == text {
                chat.draft.clear();
            }
        }
        self.remember_chat(ix, cx);
    }

    pub(super) fn save_media(&mut self, ix: usize, n: usize, cx: &mut Context<Self>) {
        let chat = &self.chats[ix];
        let Some(media) = chat.session.media.get(n) else {
            return;
        };
        let encoded = media.encoded.clone();
        let archived = media.archived.clone();
        let max_bytes = chat
            .agent
            .definition()
            .protocol()
            .attachment_limits()
            .max_attachment_bytes
            .min(64 * 1024 * 1024);
        let picker = cx.prompt_for_new_path(&chat.cwd, Some(&media.name));
        let generation = chat.generation;
        cx.spawn(async move |view, cx| {
            let result = match picker.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            use base64::Engine as _;
                            let encoded = if let Some((chat, key)) = archived {
                                std::sync::Arc::new(crate::archive::media(
                                    &chat,
                                    &key,
                                    max_bytes.div_ceil(3) * 4,
                                )?)
                            } else {
                                encoded
                            };
                            if encoded.len() as u64 > max_bytes.div_ceil(3) * 4 {
                                return Err("媒体超过附件大小限制".into());
                            }
                            let bytes = base64::engine::general_purpose::STANDARD
                                .decode(encoded.as_bytes())
                                .map_err(|_| "媒体编码无效".to_string())?;
                            if bytes.len() as u64 > max_bytes {
                                return Err("媒体超过附件大小限制".into());
                            }
                            pylon_foundations::atomic_write::write_file_atomically(
                            &path,
                            &bytes,
                            pylon_foundations::atomic_write::AtomicWriteOptions::synced_data_file(),
                        )
                        .map_err(|e| e.to_string())?;
                            Ok(format!("已保存到 {}", path.display()))
                        })
                        .await
                }
                Ok(Ok(None)) => return,
                _ => Err("无法打开保存对话框".into()),
            };
            let _ = view.update(cx, |this, cx| {
                let chat = &mut this.chats[ix];
                if chat.generation == generation {
                    chat.session.status = result.unwrap_or_else(|e| e);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn ensure_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let chat = &mut self.chats[ix];
        let Some(form) = chat.session.forms.front() else {
            return;
        };
        for f in &form.fields {
            if f.input {
                chat.form_editors
                    .entry((form.request, f.key.clone()))
                    .or_insert_with(|| {
                        cx.new(|cx| {
                            InputState::new(window, cx)
                                .masked(f.secret)
                                .placeholder(if f.secret {
                                    "输入后隐藏"
                                } else {
                                    "输入答复"
                                })
                        })
                    });
            }
        }
    }
    pub(super) fn submit_form(
        &mut self,
        ix: usize,
        generation: usize,
        id: u64,
        action: String,
        cx: &mut Context<Self>,
    ) {
        let chat = &mut self.chats[ix];
        if chat.generation != generation {
            return;
        }
        let Some(form) = chat.session.forms.front().filter(|f| f.request == id) else {
            return;
        };
        if !form.actions.iter().any(|(key, _)| key == &action) {
            return;
        }
        let mut values = Map::new();
        if !matches!(
            action.as_str(),
            "cancel" | "deny" | "decline" | "reject" | "dismiss" | "skip"
        ) {
            for f in &form.fields {
                let key = (id, f.key.clone());
                let mut selected = chat.session.answers.get(&key).cloned().unwrap_or_default();
                if let Some(input) = chat.form_editors.get(&key) {
                    let text = input.read(cx).text().to_string();
                    if !text.trim().is_empty() {
                        if !f.multi {
                            selected.clear();
                        }
                        selected.push(text);
                    }
                }
                if selected.is_empty() {
                    if f.required {
                        chat.session.status = format!("请填写「{}」", f.label);
                        cx.notify();
                        return;
                    }
                    continue;
                }
                let val = if f.multi {
                    Value::from(selected)
                } else {
                    Value::from(selected.remove(0))
                };
                values.insert(f.key.clone(), val);
            }
        }
        if chat.command(Command::HostAnswer {
            request: id,
            action,
            values: Value::Object(values),
        }) {
            chat.session.dismiss_form(id);
            chat.form_editors.retain(|(request, _), _| *request != id);
        }
        cx.notify();
    }
}
