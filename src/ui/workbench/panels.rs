use super::{
    Control, RemoteTarget, Workbench,
    layout::{action, section_label},
};
use crate::ui::chat::{ModelSource, Panel, Phase, field, rows};
use gpui::{Context, Div, ElementId, SharedString, Stateful, div, prelude::*, px, rgb};
use gpui_component::input::Input;
use serde_json::Value;

fn text(s: impl Into<String>) -> Div {
    div().text_sm().child(s.into())
}
fn muted(s: impl Into<String>) -> Div {
    div().text_xs().text_color(rgb(0x526963)).child(s.into())
}
fn horizontal() -> Div {
    div().flex().flex_wrap().items_center().gap_1()
}
fn caption(key: &str, name: &str) -> String {
    if name.is_empty() {
        key.to_string()
    } else {
        name.to_string()
    }
}
fn eid(v: String) -> ElementId {
    SharedString::from(v).into()
}

impl Workbench {
    fn request_button(
        &self,
        ix: usize,
        button: (impl Into<ElementId>, impl Into<String>),
        cmd: Control,
        enabled: bool,
        current: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let chat = &self.chats[ix];
        let usable = enabled
            && chat.tx.is_some()
            && chat.session.pending.is_none()
            && chat.session.prediction.is_none()
            && !self.closing;
        let generation = chat.generation;
        let (id, label) = button;
        let label = label.into();
        let label = if current {
            format!("✓ {label}")
        } else {
            label
        };
        action(id, label, current, usable).when(usable, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                let chat = &mut this.chats[ix];
                if chat.generation == generation {
                    chat.control(cmd.clone());
                }
                cx.notify();
            }))
        })
    }

    pub(super) fn tabs(&self, ix: usize, cx: &Context<Self>) -> Div {
        let chat = &self.chats[ix];
        let mut bar = horizontal().px_4().py_1();
        for (name, panel) in [
            ("会话设置", Panel::Settings),
            ("活动", Panel::Activity),
            ("远端会话", Panel::Remote),
        ] {
            bar = bar.child(
                action(name, name, chat.session.panel == panel, true)
                    .on_click(cx.listener(move |this, _, _, cx| this.panel(ix, panel, cx))),
            );
        }
        let mut view = div().child(bar);
        if chat.session.panel != Panel::Closed
            && chat.session.forms.is_empty()
            && chat.permissions.is_empty()
        {
            let inner = match chat.session.panel {
                Panel::Settings => self.settings(ix, cx),
                Panel::Activity => self.activity(ix, cx),
                Panel::Remote => self.remote_panel(ix, cx),
                Panel::Closed => unreachable!(),
            };
            view = view.child(
                div()
                    .id(("session-panel", ix))
                    .max_h(px(190.))
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_4()
                    .pb_2()
                    .child(inner),
            );
        }
        view
    }

    fn settings(&self, ix: usize, cx: &Context<Self>) -> Div {
        let chat = &self.chats[ix];
        let s = &chat.session;
        let idle = chat.phase.can_send();
        let mut out = div().flex().flex_col().gap_2();
        for (name, address) in &s.oauth {
            let url = address.clone();
            out = out
                .child(text(format!("服务 {name} 请求登录")))
                .child(muted(address))
                .child(
                    action(eid(format!("oauth-{name}")), "打开登录页", false, true)
                        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
                );
        }
        let mut auth = horizontal().child(section_label("身份验证"));
        let methods = &s.negotiated["authMethods"];
        for (n, m) in rows(methods).enumerate() {
            let id = field(m, "id");
            auth = auth.child(self.request_button(
                ix,
                (
                    ("auth", n),
                    if m["type"] == "terminal" {
                        format!("在终端登录 · {}", caption(id, field(m, "name")))
                    } else {
                        caption(id, field(m, "name"))
                    },
                ),
                Control::Authenticate(id.into()),
                !id.is_empty()
                    && matches!(
                        chat.phase,
                        Phase::Ready | Phase::TurnFailed | Phase::Connecting | Phase::Failed
                    ),
                false,
                cx,
            ));
        }
        if rows(methods).next().is_none() {
            auth = auth.child(muted("未提供验证方式"));
        }
        out = out.child(auth);
        let model_source = s.model_source(chat.model_route);
        for (label, choices, id_key, current, is_mode) in [
            (
                "模式",
                &s.modes["availableModes"],
                "id",
                field(&s.modes, "currentModeId"),
                true,
            ),
            (
                "模型",
                &s.models["availableModels"],
                "modelId",
                field(&s.models, "currentModelId"),
                false,
            ),
        ] {
            if !is_mode && model_source != ModelSource::Legacy {
                if model_source == ModelSource::Disabled {
                    out = out.child(
                        horizontal()
                            .child(section_label("模型"))
                            .child(muted("此 Agent 已禁用模型切换")),
                    );
                }
                continue;
            }
            let mut line = horizontal().child(section_label(label));
            for (n, opt) in rows(choices).enumerate() {
                let id = field(opt, id_key);
                let cmd = if is_mode {
                    Control::SetMode(id.into())
                } else {
                    Control::SetModel(id.into())
                };
                line = line.child(self.request_button(
                    ix,
                    ((label, n), caption(id, field(opt, "name"))),
                    cmd,
                    idle && !id.is_empty() && id != current,
                    id == current,
                    cx,
                ));
            }
            if rows(choices).next().is_none() {
                line = line.child(muted("未提供选项"));
            }
            out = out.child(line);
        }
        for (n, option) in rows(&s.config).enumerate() {
            let id = field(option, "id");
            let is_selected_model = s.model_key() == Some(id);
            if is_selected_model && model_source != ModelSource::Config(id) {
                continue;
            }
            let mut line = horizontal().child(text(caption(id, field(option, "name"))));
            let mut opts = vec![];
            if field(option, "type") == "boolean" {
                opts.push(("开启".to_string(), Value::Bool(true)));
                opts.push(("关闭".to_string(), Value::Bool(false)));
            } else {
                for row in rows(&option["options"]) {
                    if row["options"].is_array() {
                        for item in rows(&row["options"]) {
                            opts.push((
                                format!("{} · {}", field(row, "name"), field(item, "name")),
                                item["value"].clone(),
                            ));
                        }
                    } else {
                        opts.push((
                            caption(field(row, "value"), field(row, "name")),
                            row["value"].clone(),
                        ));
                    }
                }
            }
            for (j, (label, value)) in opts.into_iter().enumerate() {
                let active = option["currentValue"] == value;
                line = line.child(self.request_button(
                    ix,
                    (eid(format!("cfg-{n}-{j}")), label),
                    Control::SetConfig {
                        id: id.into(),
                        value,
                    },
                    idle && !active,
                    active,
                    cx,
                ));
            }
            out = out.child(line);
            if let Some(description) = option["description"].as_str() {
                out = out.child(muted(description));
            }
        }
        let mut slash = horizontal().child(section_label("斜杠命令"));
        for (n, cmd) in rows(&s.commands).enumerate() {
            let name = field(cmd, "name").trim_start_matches('/').to_string();
            let suggestion = format!("/{name} ");
            let hint = cmd["input"]["hint"]
                .as_str()
                .or_else(|| cmd["description"].as_str())
                .unwrap_or("")
                .to_owned();
            slash = slash.child(action(("slash", n), format!("/{name}"), false, idle).when(
                idle,
                |b| {
                    b.on_click(cx.listener(move |this, _, w, cx| {
                        if this.active != Some(ix) {
                            return;
                        }
                        let old = this.input.read(cx).text().to_string();
                        this.input.update(cx, |input, cx| {
                            input.set_value(format!("{suggestion}{old}"), w, cx);
                            input.focus(w, cx);
                        });
                        this.chats[ix].session.status = hint.clone();
                        cx.notify();
                    }))
                },
            ));
        }
        if rows(&s.commands).next().is_none() {
            slash = slash.child(muted("Agent 未公布命令"));
        }
        let can_predict = idle
            && !chat.preparing
            && !chat.messages.is_empty()
            && chat.session.pending.is_none()
            && s.supported("fork")
            && chat.tx.is_some();
        let mut prediction = horizontal();
        if s.prediction.is_some() {
            prediction = prediction.child(text("正在预测下一条消息")).child(
                action("cancel-prediction", "取消预测", false, true).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.chats[ix].cancel_prediction();
                        cx.notify();
                    },
                )),
            );
        } else {
            prediction = prediction.child(
                action("predict", "预测下一条（额外请求）", false, can_predict).when(
                    can_predict,
                    |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.chats[ix].predict();
                            cx.notify();
                        }))
                    },
                ),
            );
        }
        out = out.child(prediction);
        if let Some(suggestion) = &s.suggestion {
            out = out.child(text(suggestion)).child(
                action("use-prediction", "追加到草稿", false, true).on_click(cx.listener(
                    move |this, _, w, cx| {
                        if this.active != Some(ix) {
                            return;
                        }
                        if let Some(suggestion) = this.chats[ix].session.suggestion.take() {
                            this.input.update(cx, |e, cx| {
                                let previous = e.text().to_string();
                                let combined = if previous.is_empty() {
                                    suggestion
                                } else {
                                    format!("{previous}\n{suggestion}")
                                };
                                e.set_value(combined, w, cx);
                                e.focus(w, cx);
                            });
                        }
                        cx.notify();
                    },
                )),
            );
        }
        out = out.child(slash);
        if !s.status.is_empty() {
            out = out.child(text(&s.status));
        }
        out
    }

    fn activity(&self, ix: usize, cx: &Context<Self>) -> Div {
        let s = &self.chats[ix].session;
        let mut out = div().flex().flex_col().gap_2();
        if let Some(used) = s.usage["used"].as_u64() {
            let cost = &s.usage["cost"];
            let detail = cost["amount"]
                .as_f64()
                .map(|n| format!(" · {n} {}", field(cost, "currency")))
                .unwrap_or_default();
            out = out.child(text(format!(
                "上下文用量  {used} / {} tokens{detail}",
                s.usage["size"].as_u64().unwrap_or(0)
            )));
        }
        if let Some(percent) = s.usage["percent"].as_f64() {
            out = out.child(muted(format!("上下文预算 · {percent:.1}%")));
        }
        if let Some(last) = s.usage.get("lastTurn") {
            let mut values = Vec::new();
            for (key, label) in [
                ("inputTokens", "输入"),
                ("outputTokens", "输出"),
                ("totalTokens", "总计"),
                ("thoughtTokens", "思考"),
                ("cachedReadTokens", "缓存读取"),
                ("cachedWriteTokens", "缓存写入"),
            ] {
                if let Some(n) = last[key].as_u64() {
                    values.push(format!("{label} {n}"));
                }
            }
            if !values.is_empty() {
                out = out.child(text(format!("上次请求 · {} tokens", values.join(" · "))));
            }
        }
        for entry in rows(&s.plan) {
            let status = match field(entry, "status") {
                "completed" => "已完成",
                "in_progress" => "进行中",
                _ => "待办",
            };
            out = out.child(text(format!("{status}  {}", field(entry, "content"))));
        }
        for (id, tool) in &s.tools {
            out = out.child(section_label("工具")).child(text(format!(
                "{} · {} {}",
                caption(id, &tool.title),
                tool.kind,
                tool.status
            )));
            for (label, lines) in [
                ("位置", &tool.locations),
                ("参数", &tool.arguments),
                ("内容", &tool.output),
                ("结果", &tool.result),
            ] {
                if !lines.is_empty() {
                    out = out.child(muted(label));
                }
                for line in lines {
                    out = out.child(text(line));
                }
            }
        }
        for (n, media) in s.media.iter().enumerate() {
            out =
                out.child(
                    horizontal()
                        .child(text(format!("{} · {}", media.name, media.mime)))
                        .child(action(("save-media", n), "另存为", false, true).on_click(
                            cx.listener(move |this, _, _, cx| this.save_media(ix, n, cx)),
                        )),
                );
        }
        if rows(&s.plan).next().is_none()
            && s.tools.is_empty()
            && s.usage.is_null()
            && s.media.is_empty()
        {
            out = out.child(muted("尚未收到计划、工具或用量更新"));
        }
        if !s.status.is_empty() {
            out = out.child(muted(&s.status));
        }
        out
    }

    fn remote_panel(&self, ix: usize, cx: &Context<Self>) -> Div {
        let chat = &self.chats[ix];
        let s = &chat.session;
        let idle = chat.phase.can_send();
        let mut out = div().flex().flex_col().gap_2();
        let mut bar = horizontal()
            .child(self.request_button(
                ix,
                ("refresh-remote", "刷新列表"),
                Control::List { cursor: None },
                idle && s.supported("list"),
                false,
                cx,
            ))
            .child(self.request_button(
                ix,
                ("fork", "分叉当前会话"),
                Control::Fork,
                idle && s.supported("fork") && s.remote_id.is_some(),
                false,
                cx,
            ));
        if let Some(cursor) = &s.cursor {
            bar = bar.child(self.request_button(
                ix,
                ("next-remote", "下一页"),
                Control::List {
                    cursor: Some(cursor.clone()),
                },
                idle && s.supported("list"),
                false,
                cx,
            ));
        }
        out = out.child(bar);
        if !s.supported("list") {
            out = out.child(muted("Agent 未声明会话列表能力"));
        } else if s.listed && s.remote.is_empty() {
            out = out.child(muted("没有远端会话"));
        }
        if let Some(id) = &s.forked {
            out = out
                .child(text(format!("新分支 · {id}")))
                .child(self.open_button(
                    ix,
                    "open-fork",
                    RemoteTarget {
                        id: id.to_string(),
                        title: "分支会话".into(),
                        cwd: None,
                    },
                    s.supported("resume"),
                    s.supported("resume") || s.supported("load"),
                    cx,
                ));
        }
        for (n, item) in s.remote.iter().enumerate() {
            let id = field(item, "sessionId");
            let title = caption(id, field(item, "title"));
            let cwd = item["cwd"].as_str().map(std::path::PathBuf::from);
            let mut row = horizontal()
                .child(self.open_button(
                    ix,
                    ("load", n),
                    RemoteTarget {
                        id: id.to_string(),
                        title: title.clone(),
                        cwd: cwd.clone(),
                    },
                    false,
                    s.supported("load"),
                    cx,
                ))
                .child(self.open_button(
                    ix,
                    ("resume", n),
                    RemoteTarget {
                        id: id.to_string(),
                        title: title.clone(),
                        cwd,
                    },
                    true,
                    s.supported("resume"),
                    cx,
                ));
            if s.delete_confirm.as_deref() == Some(id) {
                row = row
                    .child(self.request_button(
                        ix,
                        (("confirm-delete", n), "确认删除"),
                        Control::Delete(id.into()),
                        idle && s.supported("delete"),
                        false,
                        cx,
                    ))
                    .child(
                        action(("keep", n), "保留", false, true).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.chats[ix].session.delete_confirm = None;
                                cx.notify();
                            },
                        )),
                    );
            } else {
                let target = id.to_owned();
                let enabled = idle && s.supported("delete") && s.pending.is_none();
                row = row.child(
                    action(("delete", n), "删除", false, enabled).when(enabled, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.chats[ix].session.delete_confirm = Some(target.clone());
                            cx.notify();
                        }))
                    }),
                );
            }
            out = out
                .child(text(title))
                .child(muted(format!("{id}  {}", field(item, "cwd"))))
                .child(row);
        }
        if !s.status.is_empty() {
            out = out.child(text(&s.status));
        }
        out
    }

    fn open_button(
        &self,
        ix: usize,
        key: impl Into<ElementId>,
        target: RemoteTarget,
        resume: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        action(
            key,
            if resume { "恢复" } else { "加载历史" },
            false,
            enabled,
        )
        .when(enabled, |b| {
            b.on_click(
                cx.listener(move |this, _, w, cx| this.remote(ix, target.clone(), resume, w, cx)),
            )
        })
    }

    pub(super) fn host_form(&self, ix: usize, cx: &Context<Self>) -> Option<impl IntoElement> {
        let chat = &self.chats[ix];
        let form = chat.session.forms.front()?;
        let request = form.request;
        let generation = chat.generation;
        let mut body = div().flex().flex_col().gap_2().child(text(&form.title));
        if let Some(url) = form.url.as_deref().and_then(crate::ui::chat::web_url) {
            body = body
                .child(muted(format!("网站 · {}", url.host_str().unwrap_or(""))))
                .child(text(url.to_string()));
        }
        for (n, f) in form.fields.iter().enumerate() {
            body = body.child(text(format!(
                "{}{}",
                f.label,
                if f.required { " *" } else { "" }
            )));
            if !f.description.is_empty() {
                body = body.child(muted(&f.description));
            }
            let key = (request, f.key.clone());
            let mut options = horizontal();
            for (j, (val, label)) in f.options.iter().enumerate() {
                let active = chat
                    .session
                    .answers
                    .get(&key)
                    .is_some_and(|v| v.contains(val));
                let val = val.clone();
                let key = key.clone();
                let multi = f.multi;
                options = options.child(
                    action(
                        eid(format!("host-{ix}-{request}-{n}-{j}")),
                        label,
                        active,
                        true,
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let c = &mut this.chats[ix];
                        if c.generation != generation
                            || c.session.forms.front().map(|f| f.request) != Some(request)
                        {
                            return;
                        }
                        if !multi && let Some(editor) = c.form_editors.get(&key) {
                            editor.update(cx, |e, cx| e.set_value("", w, cx));
                        }
                        let selected = c.session.answers.entry(key.clone()).or_default();
                        if selected.contains(&val) {
                            selected.retain(|v| v != &val);
                        } else {
                            if !multi {
                                selected.clear();
                            }
                            selected.push(val.clone());
                        }
                        cx.notify();
                    })),
                );
            }
            body = body.child(options);
            if let Some(editor) = chat.form_editors.get(&key) {
                body = body.child(Input::new(editor));
            }
        }
        let mut actions = horizontal();
        for (n, (id, label)) in form.actions.iter().enumerate() {
            let id = id.clone();
            let label = if id == "accept" && form.url.is_some() {
                "打开链接并接受"
            } else {
                label
            };
            actions = actions.child(action(("host-answer", n), label, false, true).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.submit_form(ix, generation, request, id.clone(), cx)
                }),
            ));
        }
        if !chat.session.status.is_empty() {
            body = body.child(muted(&chat.session.status));
        }
        Some(
            div()
                .id(("host-form", ix))
                .max_h(px(190.))
                .overflow_y_scroll()
                .mx_4()
                .p_2()
                .bg(rgb(0xfff8e6))
                .child(body.child(actions)),
        )
    }

    pub(super) fn native_suggestion(&self, ix: usize, cx: &Context<Self>) -> Option<Div> {
        let chat = &self.chats[ix];
        let suggestion = chat.session.native_suggestion.as_ref()?;
        let preview: String = suggestion.chars().take(100).collect();
        Some(
            horizontal()
                .px_4()
                .child(muted(format!("Agent 建议 · {preview}")))
                .child(
                    action("use-native", "追加到草稿", false, true).on_click(cx.listener(
                        move |this, _, w, cx| {
                            if this.active != Some(ix) {
                                return;
                            }
                            if let Some(s) = this.chats[ix].session.native_suggestion.take() {
                                this.input.update(cx, |e, cx| {
                                    let old = e.text().to_string();
                                    e.set_value(
                                        if old.is_empty() {
                                            s
                                        } else {
                                            format!("{old}\n{s}")
                                        },
                                        w,
                                        cx,
                                    );
                                    e.focus(w, cx);
                                });
                            }
                            cx.notify();
                        },
                    )),
                )
                .child(
                    action("dismiss-native", "忽略", false, true).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.chats[ix].session.native_suggestion = None;
                            cx.notify();
                        },
                    )),
                ),
        )
    }
    pub(super) fn queue_panel(&self, ix: usize, cx: &Context<Self>) -> impl IntoElement {
        let chat = &self.chats[ix];
        let editable = !chat.preparing && chat.edit.is_none();
        let mut body = div().flex().flex_col().gap_1();
        let mut heading = horizontal().child(text(format!("待发送 · {}", chat.queue.len())));
        if chat.queue_paused && chat.phase.can_send() {
            heading = heading.child(action("continue-queue", "继续队列", false, true).on_click(
                cx.listener(move |this, _, w, cx| {
                    this.chats[ix].queue_paused = false;
                    this.service_queue(ix, w, cx);
                    cx.notify();
                }),
            ));
        }
        body = body.child(heading);
        for (n, item) in chat.queue.iter().enumerate() {
            body = body.child(
                horizontal()
                    .child(text(item.label()))
                    .child(action(("edit-queued", n), "编辑", false, editable).when(
                        editable,
                        |b| {
                            b.on_click(
                                cx.listener(move |this, _, w, cx| this.edit_queue(ix, n, w, cx)),
                            )
                        },
                    ))
                    .child(action(("remove-queued", n), "撤回", false, editable).when(
                        editable,
                        |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.chats[ix].queue.remove(n);
                                cx.notify();
                            }))
                        },
                    )),
            );
        }
        div()
            .id(("chat-queue", ix))
            .max_h(px(90.))
            .overflow_y_scroll()
            .px_4()
            .child(body)
    }
    pub(super) fn attachments(&self, ix: usize, cx: &Context<Self>) -> Div {
        let chat = &self.chats[ix];
        let enabled = !chat.preparing;
        let mut bar = horizontal()
            .child(
                action("attach", "添加附件", false, enabled).when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| this.pick_files(ix, cx)))
                }),
            )
            .child(
                action("uri", "资源链接", false, enabled).when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, w, cx| this.link_editor(ix, w, cx)))
                }),
            );
        for (n, path) in chat.files.iter().enumerate() {
            bar = bar.child(
                action(
                    ("file", n),
                    format!(
                        "{} ×",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    false,
                    enabled,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if n < this.chats[ix].files.len() {
                            this.chats[ix].files.remove(n);
                        }
                        cx.notify();
                    }))
                }),
            );
        }
        for (n, link) in chat.links.iter().enumerate() {
            bar = bar.child(
                action(
                    ("link", n),
                    format!("{} ×", field(link, "uri")),
                    false,
                    enabled,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if n < this.chats[ix].links.len() {
                            this.chats[ix].links.remove(n);
                        }
                        cx.notify();
                    }))
                }),
            );
        }
        if let Some(editor) = &chat.link_editor {
            bar = bar
                .child(div().w(px(210.)).child(Input::new(editor)))
                .child(
                    action("add-link", "添加链接", false, enabled).when(enabled, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| this.add_link(ix, cx)))
                    }),
                );
        }
        bar
    }
}
