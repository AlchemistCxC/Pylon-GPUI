use super::{Phase, SubmitDraft, Workbench};
use crate::ui::chat::Message;
use crate::ui::chat::Role;
use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementId, FontWeight, Stateful, Window, div, list,
    prelude::*, px, rgb,
};
use gpui_component::input::Input;

const INK: u32 = 0x213532;
const MUTED: u32 = 0x526963;
const LINE: u32 = 0xd3dfd9;
const GREEN: u32 = 0x166550;
const PALE: u32 = 0xe2f0e8;
const WHITE: u32 = 0xffffff;

pub(super) fn action(
    id: impl Into<ElementId>,
    label: impl Into<String>,
    primary: bool,
    enabled: bool,
) -> Stateful<Div> {
    let (background, color) = if !enabled {
        (0xe7ebe8, 0x667670)
    } else if primary {
        (GREEN, WHITE)
    } else {
        (WHITE, INK)
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .px_3()
        .py_1p5()
        .rounded_md()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .bg(rgb(background))
        .text_color(rgb(color))
        .border_1()
        .border_color(rgb(if primary && enabled { GREEN } else { LINE }))
        .when(enabled, |button| {
            button
                .tab_index(0)
                .focus(|s| s.border_color(rgb(GREEN)))
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(if primary { 0x10513f } else { 0xf0f5f1 })))
        })
        .child(label.into())
}

pub(super) fn section_label(text: &'static str) -> Div {
    div()
        .text_xs()
        .text_color(rgb(MUTED))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

impl Workbench {
    fn sidebar(&self, cx: &Context<Self>) -> Div {
        let choose = action(
            "import",
            if self.importing {
                "正在导入"
            } else {
                "导入配置"
            },
            false,
            !self.importing,
        )
        .when(!self.importing, |el| {
            el.on_click(cx.listener(|this, _, _, cx| this.pick_path(true, cx)))
        });
        let mut agents = div().flex().flex_col().gap_1();
        for (ix, agent) in self.catalog.agents.iter().enumerate() {
            let selected = self.agent_id.as_ref() == Some(&agent.id);
            let id = agent.id.clone();
            agents = agents.child(
                div()
                    .id(("agent", ix))
                    .tab_index(0)
                    .focus(|s| s.bg(rgb(PALE)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .min_w_0()
                    .when(selected, |el| el.bg(rgb(PALE)))
                    .hover(|s| s.bg(rgb(0xe6efe9)))
                    .child(
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(rgb(if selected { GREEN } else { 0xa5b8ae })),
                    )
                    .child(div().truncate().text_sm().child(agent.name.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.agent_id = Some(id.clone());
                        cx.notify();
                    })),
            );
        }
        let mut history = div().w_full().flex().flex_col().gap_1();
        for (ix, chat) in self
            .chats
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, c)| !c.archive.removed())
        {
            let selected = self.active == Some(ix);
            let subtitle = if chat.archive.is_external_snapshot() {
                "导入快照 · 只读"
            } else if !chat.session.forms.is_empty() {
                "等待答复"
            } else if chat.permissions.is_empty() {
                chat.phase.label()
            } else {
                "等待授权"
            };
            history = history.child(
                div()
                    .id(("history", ix))
                    .tab_index(0)
                    .focus(|s| s.bg(rgb(PALE)))
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .min_w_0()
                    .when(selected, |el| el.bg(rgb(0xdfece5)))
                    .hover(|s| s.bg(rgb(0xe6efe9)))
                    .child(
                        div()
                            .w(px(192.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(chat.name.clone()),
                    )
                    .child(
                        div()
                            .w(px(192.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{} · {subtitle}", chat.agent.name)),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.select_chat(ix, window, cx)),
                    ),
            );
        }

        let cwd = self
            .workspace
            .as_deref()
            .or_else(|| self.selected_agent().and_then(|agent| agent.cwd.as_deref()));
        let path = cwd
            .map(|p| p.display().to_string())
            .or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.display().to_string())
            })
            .unwrap_or_else(|| "选择目录".into());
        let can_create = self.selected_agent().is_some() && !self.closing;
        div()
            .w(px(236.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(rgb(0xf3f7f3))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .px_4()
                    .py_4()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .child("Pylon"),
            )
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb_2()
                            .child(
                                action("manage-agents", "管理 Agent", false, true).on_click(
                                    cx.listener(|this, _, w, cx| this.open_manager(w, cx)),
                                ),
                            )
                            .child(choose),
                    )
                    .child(agents)
                    .child(
                        div()
                            .mt_4()
                            .mb_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                action("archive-history", "本地历史", false, true).on_click(
                                    cx.listener(|this, _, w, cx| this.open_history(w, cx)),
                                ),
                            )
                            .child(action("create", "＋ 新会话", true, can_create).when(
                                can_create,
                                |el| {
                                    el.on_click(cx.listener(|this, _, window, cx| {
                                        this.create_chat(window, cx)
                                    }))
                                },
                            )),
                    )
                    .child(history),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(section_label("新会话工作目录"))
                            .child(
                                action("workspace", "选择", false, true).on_click(
                                    cx.listener(|this, _, _, cx| this.pick_path(false, cx)),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(path),
                    ),
            )
    }

    fn message_row(message: &Message, agent: &str) -> AnyElement {
        let (label, color, bg) = match message.role {
            Role::User => ("你", GREEN, Some(0xf1f7f3)),
            Role::Assistant => (agent, INK, None),
            Role::Thought => ("思考", MUTED, None),
            Role::Tool => ("工具", MUTED, Some(0xf4f5f6)),
            Role::Error => ("错误", 0xa63129, Some(0xfff1ec)),
            Role::Notice => ("连接", MUTED, None),
        };
        div()
            .w_full()
            .px_5()
            .when(!message.continuation, |el| el.pt_2())
            .child(
                div()
                    .px_3()
                    .when(!message.continuation, |el| el.pt_2())
                    .rounded_md()
                    .when_some(bg, |el, bg| el.bg(rgb(bg)))
                    .when(!message.continuation, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(color))
                                .child(label.to_owned()),
                        )
                    })
                    .child(
                        div()
                            .when(!message.continuation, |el| el.mt_1())
                            .text_sm()
                            .whitespace_normal()
                            .text_color(rgb(if message.role == Role::Thought {
                                MUTED
                            } else {
                                INK
                            }))
                            .child(message.text.clone()),
                    ),
            )
            .into_any_element()
    }

    fn conversation(&self, ix: usize, cx: &Context<Self>) -> Div {
        let chat = &self.chats[ix];
        let phase = chat.phase;
        let read_only = chat.archive.is_external_snapshot();
        let view = cx.weak_entity();
        let messages = list(chat.list.clone(), move |row, _, cx| {
            view.read_with(cx, |this, _| {
                this.chats.get(ix).and_then(|chat| {
                    chat.messages
                        .get(row)
                        .map(|msg| Self::message_row(msg, &chat.agent.name))
                })
            })
            .ok()
            .flatten()
            .unwrap_or_else(|| div().into_any_element())
        })
        .size_full();
        let mut pane = div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_5()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(chat.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!(
                                        "{}  ·  {}",
                                        chat.agent.name,
                                        chat.cwd.display()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_xs().text_color(rgb(MUTED)).child(if read_only {
                                "导入快照 · 只读"
                            } else {
                                phase.label()
                            }))
                            .when(phase.can_send() && chat.pending_prompt.is_some(), |el| {
                                el.child(action("retry-turn", "重试上一条", false, true).on_click(
                                    cx.listener(|this, _, window, cx| this.retry_turn(window, cx)),
                                ))
                            })
                            .when(chat.tx.is_some(), |el| {
                                el.child(action("disconnect", "断开", false, true).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.chats[ix].disconnect();
                                        this.remember_chat(ix, cx);
                                        cx.notify();
                                    }),
                                ))
                            })
                            .when(
                                phase.retryable()
                                    && !read_only
                                    && self.catalog.agents.iter().any(|a| a.id == chat.agent.id),
                                |el| {
                                    el.child(action("reconnect", "重新连接", false, true).on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.reconnect(window, cx)
                                        }),
                                    ))
                                },
                            ),
                    ),
            )
            .when(!read_only, |pane| pane.child(self.tabs(ix, cx)))
            .child(div().flex_1().min_h_0().overflow_hidden().child(messages));
        if read_only {
            return pane;
        }
        if let Some(request) = chat.permissions.front() {
            let generation = chat.generation;
            let request_id = request.request;
            let mut actions = div().flex().flex_wrap().gap_2();
            for (n, (option, label)) in request.options.iter().enumerate() {
                let option = option.clone();
                actions = actions.child(
                    action(("permission", n), label.clone(), false, true).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.answer(ix, generation, request_id, Some(option.clone()), cx);
                        },
                    )),
                );
            }
            actions = actions.child(action("reject", "拒绝本次请求", false, true).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.answer(ix, generation, request_id, None, cx)
                }),
            ));
            pane = pane.child(
                div()
                    .id(("permission-card", ix))
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .mx_5()
                    .mb_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(0xe9c774))
                    .bg(rgb(0xfff8e6))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(section_label("Agent 请求授权"))
                    .child(div().text_sm().child(request.title.clone()))
                    .child(actions),
            );
        }
        if chat.permissions.is_empty()
            && let Some(form) = self.host_form(ix, cx)
        {
            pane = pane.child(form);
        }
        if let Some(suggestion) = self.native_suggestion(ix, cx) {
            pane = pane.child(suggestion);
        }
        let has_draft = !chat.files.is_empty()
            || !chat.links.is_empty()
            || self
                .input
                .read(cx)
                .text()
                .chunks()
                .any(|c| !c.trim().is_empty());
        let busy = matches!(phase, Phase::Streaming | Phase::Cancelling);
        let can_send = chat.session.pending.is_none()
            && chat.session.prediction.is_none()
            && !self.closing
            && !chat.preparing
            && has_draft
            && (phase.can_send() || busy || chat.edit.is_some());
        let mut controls = div().flex().items_center().gap_1();
        if busy {
            controls = controls.child(
                action(
                    "cancel",
                    if phase == Phase::Cancelling {
                        "正在取消"
                    } else {
                        "停止回复"
                    },
                    false,
                    phase == Phase::Streaming,
                )
                .when(phase == Phase::Streaming, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))
                }),
            );
        }
        if chat.edit.is_some() {
            controls = controls.child(
                action("cancel-edit", "取消修改", false, true)
                    .on_click(cx.listener(move |this, _, w, cx| this.cancel_edit(ix, w, cx))),
            );
        }
        let label = if chat.edit.is_some() {
            "保存修改"
        } else if chat.preparing {
            "准备附件…"
        } else if busy || !chat.queue.is_empty() {
            "排队发送"
        } else {
            "发送"
        };
        controls = controls.child(action("send", label, true, can_send).when(can_send, |el| {
            el.on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        }));
        if !chat.queue.is_empty() {
            pane = pane.child(self.queue_panel(ix, cx));
        }
        pane.child(
            div()
                .key_context("PylonComposer")
                .px_5()
                .pb_4()
                .pt_2()
                .on_action(cx.listener(|this, _: &SubmitDraft, w, cx| this.send(w, cx)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(Input::new(&self.input))
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .child(self.attachments(ix, cx))
                                .child(controls),
                        ),
                ),
        )
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_form(window, cx);
        let main = match self.active {
            Some(ix) => self.conversation(ix, cx),
            None => {
                let help = if self.catalog.agents.is_empty() {
                    "导入 Agent 配置，开始第一段对话。"
                } else {
                    "选择 Agent，然后新建会话。"
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .items_center()
                    .justify_center()
                    .size_full()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("开始对话"),
                    )
                    .child(div().text_sm().text_color(rgb(MUTED)).child(help))
            }
        };
        let mut right = div().flex_1().min_w_0().h_full().flex().flex_col();
        if let Some(note) = &self.notice {
            let (text, color) = match note {
                Ok(text) => (text, GREEN),
                Err(text) => (text, 0xa63129),
            };
            right = right.child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(rgb(color))
                            .child(text.clone()),
                    )
                    .child(action("dismiss", "关闭", false, true).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        },
                    ))),
            );
        }
        div()
            .size_full()
            .flex()
            .font_family("Microsoft YaHei UI")
            .text_color(rgb(INK))
            .bg(rgb(WHITE))
            .child(self.sidebar(cx))
            .child(right.child(div().flex_1().min_h_0().child(main)))
    }
}
