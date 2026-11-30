use super::Workbench;
use crate::{
    model::{Agent, management},
    ui::panels::{self, button, editor, field},
};
use gpui::{prelude::*, *};
use gpui_component::input::InputState;
use pylon_core::agent_detection::AgentRuntimeCandidate;
use serde_json::{Value, json};

impl Workbench {
    pub(super) fn open_manager(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let owner = cx.weak_entity();
        let agents = self.catalog.agents.clone();
        if let Err(e) = panels::open("Agent 管理", cx, move |w, c| {
            Manager::new(owner, agents, w, c)
        }) {
            self.notice = Some(Err(e));
            cx.notify();
        }
    }
}
struct Manager {
    owner: WeakEntity<Workbench>,
    agents: Vec<Agent>,
    found: Vec<AgentRuntimeCandidate>,
    original: Option<(String, Value)>,
    id: Entity<InputState>,
    name: Entity<InputState>,
    exe: Entity<InputState>,
    args: Entity<InputState>,
    cwd: Entity<InputState>,
    advanced: Entity<InputState>,
    mcp: Entity<InputState>,
    verified: Option<String>,
    advanced_open: bool,
    editing_mcp: bool,
    pending: bool,
    confirm_delete: bool,
    status: String,
}
impl Manager {
    fn new(
        owner: WeakEntity<Workbench>,
        agents: Vec<Agent>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            owner,
            agents,
            found: vec![],
            original: None,
            id: editor("例如 my-agent", false, w, cx),
            name: editor("显示名称", false, w, cx),
            exe: editor("ACP 可执行文件或 PATH 命令", false, w, cx),
            args: editor("每行一个启动参数", true, w, cx),
            cwd: editor("默认使用会话工作目录", false, w, cx),
            advanced: editor("额外启动配置 JSON 对象", true, w, cx),
            mcp: editor("ACP MCP 服务器列表", true, w, cx),
            verified: None,
            advanced_open: false,
            editing_mcp: false,
            pending: false,
            confirm_delete: false,
            status: String::new(),
        }
    }
    fn fill(
        &mut self,
        id: String,
        raw: Value,
        exists: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        self.verified = None;
        self.original = exists.then(|| (id.clone(), raw.clone()));
        self.confirm_delete = false;
        self.advanced_open = false;
        self.editing_mcp = false;
        let txt = |k: &str| raw[k].as_str().unwrap_or("").to_owned();
        let mut extra = raw.clone();
        if let Some(v) = extra.as_object_mut() {
            for k in ["name", "exe", "args", "cwd", "mcpServers"] {
                v.remove(k);
            }
        }
        let args = raw["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        let servers = raw.get("mcpServers").cloned().unwrap_or(json!([]));
        for (input, value) in [
            (&self.id, id),
            (&self.name, txt("name")),
            (&self.exe, txt("exe")),
            (&self.args, args),
            (&self.cwd, txt("cwd")),
            (
                &self.advanced,
                serde_json::to_string_pretty(&extra).unwrap(),
            ),
            (&self.mcp, serde_json::to_string_pretty(&servers).unwrap()),
        ] {
            input.update(cx, |s, c| s.set_value(value, w, c));
        }
        self.status.clear();
        cx.notify();
    }
    fn value(&self, cx: &App) -> Result<(String, Value), String> {
        let text = |i: &Entity<InputState>| i.read(cx).value().to_string();
        let id = text(&self.id).trim().to_owned();
        if id.is_empty() {
            return Err("需要 Agent ID".into());
        }
        if self.original.as_ref().is_some_and(|(old, _)| old != &id) {
            return Err("编辑已有 Agent 时需要保留 ID；要用新 ID 请点新增".into());
        }
        let extra = text(&self.advanced);
        let mut raw: Value = if extra.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&extra).map_err(|_| "额外启动配置需要有效的 JSON 对象")?
        };
        let obj = raw.as_object_mut().ok_or("额外启动配置需要 JSON 对象")?;
        obj.entry("transport").or_insert(json!("subprocess"));
        obj.insert("name".into(), json!(text(&self.name).trim()));
        obj.insert("exe".into(), json!(text(&self.exe).trim()));
        let arg_text = text(&self.args);
        // An untouched imported argv preserves empty and multiline arguments exactly.
        let old_args = self
            .original
            .as_ref()
            .and_then(|(_, v)| v["args"].as_array());
        let args = if let Some(old) = old_args.filter(|vs| {
            vs.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
                == arg_text
        }) {
            Value::Array(old.clone())
        } else {
            json!(arg_text.lines().map(str::to_owned).collect::<Vec<_>>())
        };
        obj.insert("args".into(), args);
        let cwd = text(&self.cwd);
        if !cwd.trim().is_empty() {
            obj.insert("cwd".into(), json!(cwd.trim()));
        } else {
            obj.remove("cwd");
        }
        let v = text(&self.mcp);
        if !v.trim().is_empty() {
            let a: Value =
                serde_json::from_str(&v).map_err(|_| "MCP 配置必须是有效的 JSON 数组")?;
            management::mcp_servers(&a)?;
            obj.insert("mcpServers".into(), a);
        }
        Ok((id, raw))
    }
    fn inspect(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        match management::raw(&id) {
            Ok(raw) => self.fill(id, raw, true, w, cx),
            Err(e) => self.status = e,
        };
        cx.notify()
    }
    fn discover(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.pending = true;
        self.status = "正在查找本机 Agent…".into();
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async { management::scan() })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.pending = false;
                match result {
                    Ok(report) => {
                        this.found = report.candidates;
                        this.status = format!("找到 {} 个启动入口", this.found.len());
                    }
                    Err(e) => this.status = e,
                };
                cx.notify();
            });
        })
        .detach();
    }
    fn apply(&mut self, probe: bool, delete: bool, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let input = if delete {
            self.original
                .clone()
                .ok_or("请选择要删除的 Agent".to_owned())
        } else {
            self.value(cx)
        };
        let (id, value) = match input {
            Ok(v) => v,
            Err(e) => {
                self.status = e;
                cx.notify();
                return;
            }
        };
        let old = self.original.as_ref().map(|(_, v)| v.clone());
        if delete && !self.confirm_delete {
            self.confirm_delete = true;
            self.status = format!("再次确认将移除 {id} 的启动配置");
            cx.notify();
            return;
        }
        self.pending = true;
        self.status = if probe {
            "正在验证 ACP 握手…"
        } else {
            "正在保存…"
        }
        .into();
        cx.notify();
        let selected = id.clone();
        let proof = self.verified.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if probe {
                        return management::probe(&management::candidate(&id, value)?)
                            .map(|(s, proof)| (s, None, None, Some(proof)));
                    }
                    let (cat, persisted) = management::save(
                        &id,
                        old.as_ref(),
                        (!delete).then_some(value),
                        proof.as_deref(),
                    )?;
                    Ok((
                        (if delete {
                            "已移除 Agent"
                        } else {
                            "已保存 Agent"
                        })
                        .into(),
                        Some(cat),
                        persisted,
                        proof,
                    ))
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.pending = false;
                this.confirm_delete = false;
                match result {
                    Ok((s, catalog, persisted, proof)) => {
                        this.verified = proof;
                        this.status = s;
                        if let Some(cat) = catalog {
                            this.agents = cat.agents.clone();
                            this.original = persisted.map(|v| (selected.clone(), v));
                            let _ = this.owner.update(cx, |owner, cx| {
                                owner.catalog = cat;
                                if !delete {
                                    owner.agent_id = Some(selected);
                                } else if owner.selected_agent().is_none() {
                                    owner.agent_id =
                                        owner.catalog.agents.first().map(|a| a.id.clone());
                                }
                                cx.notify();
                            });
                        }
                    }
                    Err(e) => this.status = e,
                };
                cx.notify();
            });
        })
        .detach()
    }
}
impl Render for Manager {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut installed = div().flex().flex_wrap().gap_2();
        for (i, a) in self.agents.iter().enumerate() {
            let id = a.id.clone();
            installed = installed.child(
                button(("edit-agent", i), a.name.clone())
                    .on_click(cx.listener(move |m, _, w, cx| m.inspect(id.clone(), w, cx))),
            );
        }
        let mut found = div().flex().flex_col().gap_1();
        for (i, row) in self.found.iter().enumerate() {
            let mut choices = vec![(row.executable.clone(), row.args.clone())];
            for alt in &row.alternatives {
                if !choices
                    .iter()
                    .any(|(x, a)| x == &alt.executable && a == &alt.args)
                {
                    choices.push((alt.executable.clone(), alt.args.clone()));
                }
            }
            for (j, (exe, args)) in choices.into_iter().enumerate() {
                let id = row.suggested_agent_id.clone();
                let value = json!({"transport":"subprocess","name":row.name,"provider":row.provider,"exe":exe,"args":args});
                found = found.child(
                    button(
                        SharedString::from(format!("found-{i}-{j}")),
                        format!("{} · {}", row.name, exe),
                    )
                    .on_click(cx.listener(move |m, _, w, cx| {
                        m.fill(id.clone(), value.clone(), false, w, cx)
                    })),
                );
            }
        }
        let mut form = div()
            .id("manager-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .text_color(rgb(0x243a32))
            .bg(rgb(0xfafffc))
            .child(div().text_xl().child("Agent 管理"))
            .child(installed)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("add-agent", "新增").on_click(cx.listener(|m, _, w, c| {
                            m.fill(
                                String::new(),
                                json!({"transport":"subprocess"}),
                                false,
                                w,
                                c,
                            )
                        })),
                    )
                    .child(
                        button("discover", "扫描本机")
                            .on_click(cx.listener(|m, _, _, c| m.discover(c))),
                    ),
            )
            .child(found)
            .child(field("Agent ID", &self.id))
            .child(field("名称", &self.name))
            .child(field("启动命令", &self.exe))
            .child(field("启动参数", &self.args))
            .child(field("启动目录", &self.cwd))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("advanced", "协议与环境变量").on_click(cx.listener(
                        |m, _, _, c| {
                            m.advanced_open = !m.advanced_open;
                            c.notify()
                        },
                    )))
                    .child(
                        button("mcp", "MCP 服务器").on_click(cx.listener(|m, _, _, c| {
                            m.editing_mcp = !m.editing_mcp;
                            c.notify()
                        })),
                    ),
            );
        if self.advanced_open {
            form = form.child(field("额外启动配置（JSON 对象）", &self.advanced));
        }
        if self.editing_mcp {
            form = form.child(field("ACP MCP 服务器（JSON 数组）", &self.mcp));
        }
        let mut actions = div()
            .flex()
            .gap_2()
            .child(
                button("validate", "验证握手")
                    .on_click(cx.listener(|m, _, _, c| m.apply(true, false, c))),
            )
            .child(
                button("save", "保存").on_click(cx.listener(|m, _, _, c| m.apply(false, false, c))),
            );
        if self.original.is_some() {
            actions = actions.child(
                button(
                    "delete-agent",
                    if self.confirm_delete {
                        "确认移除"
                    } else {
                        "移除"
                    },
                )
                .on_click(cx.listener(|m, _, _, c| m.apply(false, true, c))),
            );
        }
        form.child(actions)
            .child(div().text_sm().child(self.status.clone()))
    }
}
