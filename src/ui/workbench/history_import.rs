use super::Library;
use crate::{
    external_history::{self, Candidate},
    ui::panels,
};
use gpui::{prelude::*, *};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const PAGE: usize = 16;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Task {
    #[default]
    Idle,
    Picking,
    Scanning,
    Importing,
}

#[derive(Default)]
struct Results {
    imported: usize,
    skipped: usize,
    failed: usize,
    rows: BTreeMap<usize, String>,
}

impl Results {
    fn record(&mut self, index: usize, outcome: Result<bool, String>) {
        let status = match outcome {
            Ok(true) => {
                self.imported += 1;
                "已导入".into()
            }
            Ok(false) => {
                self.skipped += 1;
                "已存在，已跳过".into()
            }
            Err(e) => {
                self.failed += 1;
                format!("导入失败 · {e}")
            }
        };
        self.rows.insert(index, status);
    }

    fn total(&self) -> usize {
        self.imported + self.skipped + self.failed
    }

    fn summary(&self) -> String {
        format!(
            "导入 {} 个 · 跳过 {} 个 · 失败 {} 个",
            self.imported, self.skipped, self.failed
        )
    }
}

struct ImportWindow {
    library: WeakEntity<Library>,
    directory: Option<PathBuf>,
    candidates: Arc<Vec<Candidate>>,
    selected: BTreeSet<usize>,
    page: usize,
    force: bool,
    task: Task,
    scanned: bool,
    status: String,
    results: Results,
    cancel: Arc<AtomicBool>,
}

impl Drop for ImportWindow {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Library {
    pub(super) fn open_import(&mut self, cx: &mut Context<Self>) {
        let library = cx.weak_entity();
        if let Err(error) = panels::open("导入 Claude Code 历史", cx, move |_, _| {
            ImportWindow::new(library)
        }) {
            self.status = error;
            cx.notify();
        }
    }
}

impl ImportWindow {
    fn new(library: WeakEntity<Library>) -> Self {
        Self {
            library,
            directory: None,
            candidates: Arc::default(),
            selected: BTreeSet::new(),
            page: 0,
            force: false,
            task: Task::Idle,
            scanned: false,
            status: String::new(),
            results: Results::default(),
            cancel: Default::default(),
        }
    }
    fn change_directory(&mut self, path: PathBuf) {
        if self.directory.as_ref() != Some(&path) {
            self.directory = Some(path);
            self.candidates = Arc::default();
            self.selected.clear();
            self.page = 0;
            self.results = Default::default();
            self.scanned = false;
            self.force = false;
            self.status.clear();
        }
    }
    fn choose(&mut self, cx: &mut Context<Self>) {
        if self.task != Task::Idle {
            return;
        }
        self.task = Task::Picking;
        cx.notify();
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择 Claude Code 的 projects 目录".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = dialog.await;
            let _ = view.update(cx, |this, cx| {
                this.task = Task::Idle;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.change_directory(path);
                        }
                    }
                    Ok(Ok(None)) => {}
                    other => this.status = format!("无法选择目录：{other:?}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn scan(&mut self, cx: &mut Context<Self>) {
        if self.task != Task::Idle {
            return;
        }
        let Some(path) = self.directory.clone() else {
            return;
        };
        self.task = Task::Scanning;
        self.status = "正在扫描…".into();
        self.scanned = false;
        self.selected.clear();
        self.candidates = Arc::default();
        self.results = Default::default();
        self.page = 0;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { external_history::scan(&path) })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.task = Task::Idle;
                match result {
                    Ok(found) => {
                        this.selected = (0..found.len()).collect();
                        this.scanned = true;
                        this.status = if found.is_empty() {
                            "没有发现 Claude Code 历史会话".into()
                        } else {
                            format!("找到 {} 个会话", found.len())
                        };
                        this.candidates = Arc::new(found);
                    }
                    Err(e) => this.status = format!("扫描失败 · {e}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn import_selected(&mut self, cx: &mut Context<Self>) {
        if self.task != Task::Idle || !self.scanned || self.selected.is_empty() {
            return;
        }
        self.task = Task::Importing;
        self.results = Default::default();
        self.status = "正在导入…".into();
        let chosen = self.selected.iter().copied().collect::<Vec<_>>();
        let candidates = self.candidates.clone();
        let force = self.force;
        let library = self.library.clone();
        self.cancel = Default::default();
        let cancel = self.cancel.clone();
        cx.spawn(async move |view, cx| {
            let mut imported = false;
            for batch in chosen.chunks(8) {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let batch = batch.to_owned();
                let candidates = candidates.clone();
                let token = cancel.clone();
                let outcomes = cx
                    .background_executor()
                    .spawn(async move {
                        let mut output = vec![];
                        for ix in batch {
                            if token.load(Ordering::Acquire) {
                                break;
                            }
                            output.push((ix, external_history::import(&candidates[ix], force)));
                        }
                        output
                    })
                    .await;
                imported |= outcomes.iter().any(|(_, r)| matches!(r, Ok(true)));
                let _ = view.update(cx, |this, cx| {
                    for (ix, r) in outcomes {
                        this.results.record(ix, r);
                    }
                    this.status = format!("已处理 {} / {}", this.results.total(), chosen.len());
                    cx.notify();
                });
            }
            if imported {
                let _ = library.update(cx, |library, cx| {
                    library.start = 0;
                    library.reload(cx);
                });
            }
            let _ = view.update(cx, |this, cx| {
                this.task = Task::Idle;
                let stopped = this.results.total() < chosen.len();
                this.status = if stopped {
                    format!("已停止后续导入 · {}", this.results.summary())
                } else {
                    this.results.summary()
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn control(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        enabled: bool,
    ) -> Stateful<Div> {
        panels::button(id, label)
            .when(enabled, |b| b.tab_index(0).focus(|s| s.bg(rgb(0xcce5da))))
            .when(!enabled, |b| b.cursor_default().opacity(0.5))
    }
}

impl Render for ImportWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let idle = self.task == Task::Idle;
        let mut paths = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(Self::control("choose", "选择目录", idle).when(idle, |b| {
                b.on_click(cx.listener(|s, _, _, cx| s.choose(cx)))
            }))
            .child(
                Self::control("default", "使用默认目录", idle).when(idle, |b| {
                    b.on_click(cx.listener(|s, _, _, cx| {
                        match external_history::default_root() {
                            Ok(path) => s.change_directory(path),
                            Err(e) => s.status = e,
                        }
                        cx.notify();
                    }))
                }),
            );
        let can_scan = idle && self.directory.is_some();
        paths = paths.child(Self::control("scan", "扫描", can_scan).when(can_scan, |b| {
            b.on_click(cx.listener(|s, _, _, cx| s.scan(cx)))
        }));
        let path = self
            .directory
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "选择 Claude Code 的 projects 目录".into());
        let mut body = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .bg(rgb(0xfafffc))
            .text_color(rgb(0x263b32))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("导入 Claude Code 历史"),
            )
            .child(div().text_sm().child(path))
            .child(paths);
        if !self.status.is_empty() {
            body = body.child(div().text_sm().child(self.status.clone()));
        }
        if !self.candidates.is_empty() {
            let count = self.candidates.len();
            let pages = count.div_ceil(PAGE);
            let mut options = div().flex().flex_wrap().items_center().gap_2().child(
                div()
                    .text_sm()
                    .child(format!("已选 {} / {count}", self.selected.len())),
            );
            for (id, label, select) in [("all", "全选", true), ("none", "清空选择", false)] {
                options = options.child(Self::control(id, label, idle).when(idle, |b| {
                    b.on_click(cx.listener(move |s, _, _, cx| {
                        s.selected = if select {
                            (0..s.candidates.len()).collect()
                        } else {
                            BTreeSet::new()
                        };
                        cx.notify();
                    }))
                }));
            }
            body = body.child(options);
            let mut items = div()
                .id("import-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll();
            for (ix, candidate) in self
                .candidates
                .iter()
                .enumerate()
                .skip(self.page * PAGE)
                .take(PAGE)
            {
                let info = &candidate.summary;
                let mut row = div().py_2().border_b_1().border_color(rgb(0xdbe7df));
                let toggle = if self.selected.contains(&ix) {
                    "✓ 已选"
                } else {
                    "选择"
                };
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Self::control(("select", ix), toggle, idle).when(idle, |b| {
                            b.on_click(cx.listener(move |s, _, _, cx| {
                                if !s.selected.remove(&ix) {
                                    s.selected.insert(ix);
                                }
                                cx.notify();
                            }))
                        }))
                        .child(
                            div().min_w_0().flex_1().text_sm().child(
                                info.title
                                    .as_deref()
                                    .filter(|t| !t.is_empty())
                                    .unwrap_or(&info.external_id)
                                    .to_string(),
                            ),
                        ),
                );
                let mut summary = format!("{} 条事件", info.event_count);
                if !info.started_at.is_empty() {
                    summary.push_str(&format!(" · {}", info.started_at));
                }
                if info.skipped_line_count != 0 {
                    summary.push_str(&format!(" · {} 行无法识别", info.skipped_line_count));
                }
                row = row.child(div().text_xs().child(summary)).child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x526963))
                        .child(info.source_path.clone()),
                );
                if let Some(result) = self.results.rows.get(&ix) {
                    row = row.child(div().text_sm().child(result.clone()));
                }
                items = items.child(row);
            }
            body = body.child(items);
            if pages > 1 {
                let prev = self.page > 0;
                let next = self.page + 1 < pages;
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Self::control("prev", "上一页", prev).when(prev, |b| {
                            b.on_click(cx.listener(|s, _, _, cx| {
                                s.page -= 1;
                                cx.notify();
                            }))
                        }))
                        .child(format!("{} / {pages}", self.page + 1))
                        .child(Self::control("next", "下一页", next).when(next, |b| {
                            b.on_click(cx.listener(|s, _, _, cx| {
                                s.page += 1;
                                cx.notify();
                            }))
                        })),
                );
            }
            let import = idle && !self.selected.is_empty();
            let mut actions = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    Self::control(
                        "force",
                        if self.force {
                            "✓ 已有会话另存副本"
                        } else {
                            "已有会话另存副本"
                        },
                        idle,
                    )
                    .when(idle, |b| {
                        b.on_click(cx.listener(|s, _, _, cx| {
                            s.force = !s.force;
                            cx.notify();
                        }))
                    }),
                )
                .child(
                    Self::control("import", "导入选中会话", import).when(import, |b| {
                        b.on_click(cx.listener(|s, _, _, cx| s.import_selected(cx)))
                    }),
                );
            if self.task == Task::Importing {
                actions = actions.child(Self::control("stop", "停止后续导入", true).on_click(
                    cx.listener(|s, _, _, cx| {
                        s.cancel.store(true, Ordering::Release);
                        s.status = "正在完成当前会话…".into();
                        cx.notify();
                    }),
                ));
            }
            body = body.child(actions).child(
                div()
                    .text_xs()
                    .child("导入结果为本地只读快照。默认跳过已导入的会话。"),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::Results;
    #[test]
    fn results_keep_row_errors_and_distinguish_new_and_existing_sessions() {
        let mut results = Results::default();
        results.record(0, Ok(true));
        results.record(1, Ok(false));
        results.record(2, Err("文件已移动".into()));
        assert_eq!(
            (
                results.imported,
                results.skipped,
                results.failed,
                results.total()
            ),
            (1, 1, 1, 3)
        );
        assert!(results.rows[&2].contains("文件已移动"));
    }
}
