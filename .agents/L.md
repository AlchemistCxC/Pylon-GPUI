
> 规则（AGENTS.md §2.3-4）：并行多 agent 施工时，在此声明施工范围以应对冲突（文件互相改写、连带提交等），**写入后立刻提交本文件**使其他 agent 可见。只追写，不覆写，留言简洁。

> **只留在途。** 本文件的价值是「谁正在改哪些文件」；已完工的条目占用读取代价，并且**文件越长、两边各自追加就越容易冲突**（本文件历史上多次成为合并冲突点）。所以自己的 issue 合入后即可移除自己的条目。2026-09-16 及以前的条目（其 issue 均已有 `.agents/records/` 开发记录）已归档到仓外 `../Docs/Archive/L-archive-20260918.md`；2026-09-17 至 2026-09-25 的已完工条目（#110/#315/#316/#317 批次一/ADR 通审等）已归档到仓外 `../Docs/Archive/L-archive-20260925.md`；2026-09-26 撤下的已完工 [kumo] 条目（#324/#331/#334-336/#338/#339/#325-329，issue 均已 CLOSED 且改动已并入 main）已归档到仓外 `../Docs/Archive/L-archive-20260926.md`；[Codex] #155 T3 已随 PR #347 并入 main 撤下；**2026-09-27 至 2026-10-01 的已完工/已入库条目（#351/#354/#357/#358/#361-363/#370-373/#375-376/#379-394/#398/#401/#409-414/#439-455/#471/#485/#486 七项/#487-491/#444/#448/#449 等）已归档到仓外 `../Docs/Archive/L-archive-20261001.md`**；**[CC-14 工作者] 条目已随 PR #579 合并撤下（2026-10-06，记录 `.agents/records/issue-266-cc14-first-run-terminal-webview-udf.md`）**；**[CC-23 工作者] 条目已随 PR #591 合并撤下（2026-10-08，记录 `.agents/records/issue-266-cc23-cc-surface-restore.md`）**。

- [AlchemistCxC] #699 聊天界面生产化（现代模式重构＋终端小幅改良＋输入区附件）：文件域 `src/domains/chat/{chatRowPipeline,messageTime}.ts`、`src/renderers/solid-workbench/{chat,input}/**`、`builtin.pylon-renderers/styles/components/chat/{ChatView,InputBar,ChatView.modern}.css`、`builtin.pylon-renderers/styleAssets.ts`、`src/infrastructure/tauri/attachmentPicker.ts`、`src/application/agent-workbench/agentWorkbenchCommands.ts`；本 spec 与对应 record。避让 #593/#600/#607/#602/#613。
- [AlchemistCxC] #708 现代模式侧栏折叠缺陷（左栏 2px 描边+gap 占位、右栏折叠仍可聚焦、输入区与阅读列错位、卡片内贯穿线）：文件域 `builtin.pylon-workspace/styles/components/Sidebar.css`、`builtin.pylon-shell/styles/App.css`、`src/components/right-panel/RightRailHost.solid.tsx`、`src/renderers/solid-workbench/WorkbenchContent.solid.tsx`、`builtin.pylon-renderers/styles/components/chat/ChatView.modern.css`；本 record。与 #699 同一分支，避让如上。
- [Codex] #593 TS6 迁移：隔离工作树 `C:/Users/AlchemistCxC/.codex/worktrees/typescript6-migration/prism-desktop`，分支 `codex/typescript6-migration`；范围依赖/tsconfig、必要类型修正、构建脚本、说明书与独立记录；避让共享树 #515 文档。
- [Codex] #600 code-stats 准确性修复：scripts/code-stats*.mts、code-stats SKILL.md 与独立记录；隔离树 code-stats-accuracy，避让共享树 #515 文档。
- [607-翻译] #607 界面模式落点收敛线（分支 `feat/mode-landing.1`，四刀）：全线路径 `src/domains/theme/zones/**`、`presets/**`、`components/settings/**`、`application/transactions/**`、`domains/interface/interfaceModeStore.ts`、`domains/theme/{presetActions,presetBundle,firstPartyPresetProviders,settingProvenance}.ts`、`plugins/core/renderer/builtinPresentationCommands.ts`（刀3b 删；档案本体 `builtinPresentationProfiles.ts` 与注册表**保留**）。**当前：刀1 `5ee2cc34`、刀2 `1d589f34`、刀3a `6630a20f`＋接续 `58c9a7b5`、刀3b及两续单 `8cad1b46`均已存档；独立验收五步全绿（690文件/5409用例passed、1 skipped），真机候选与15键落值通过。本批先提草稿PR，#607不关闭；刀4首启/快照/说明书同步待后续。** 本线不改 `src-tauri/`。
- [DeepSeek] #602 Rust CI 门禁漏报（退出码被后续 build 覆盖）——一并修被其掩盖的 #601/#603/#617。文件域：`.github/workflows/ci.yml`、`src-tauri/pylon-foundations/src/{workspace,child_command}.rs`、`src-tauri/src/{runtime,test_utils}.rs`；本 spec 与对应 record。避让 TS 侧 #593/#600。
- [DeepSeek] #613 terminalDelivery 全量时序 flake：文件域 `src/application/agent-workbench/__tests__/agentWorkbenchSession.terminalDelivery.test.ts`（仅补承重睡）；本 spec 与对应 record。
- [AlchemistCxC] #678 插件 stdout 分行改游标切片（去掉逐行 drain/Vec）：文件域 `src-tauri/src/plugin_process/{mod,tests}.rs`；本 spec 与对应 record。避让 #593/#600/#607/#602/#613/#674/#676。
- [AlchemistCxC] #676 插件命令残余同步 IO：`plugin_package_read_text` / `plugin_runtime_{create,cleanup}` 移出 reactor；文件域 `src-tauri/src/plugin_cmds/{resource,runtime_cmds}.rs`；本 spec 与对应 record。避让 #593/#600/#607/#602/#613/#674。
- [AlchemistCxC] #674 外部历史扫描/导入：`discover` 只计数、`read` 按文件名与字节过滤直达目标文件；文件域 `src-tauri/pylon-agent-history/{src/claude_code.rs,tests/golden.rs}`；本 spec 与对应 record。避让 #593/#600/#607/#602/#613。
- [AlchemistCxC] #672 终端输出有界缓冲（摊销 memmove、去掉 reader 线程逐块 block_on）：文件域 `src-tauri/pylon-acp/src/{terminal_policy,terminal_runtime}.rs`；本 spec 与对应 record。避让 #593/#600/#607/#602/#613。
- [AlchemistCxC] #670 插件包 list/inspect 去重哈希与线程边界：文件域 `src-tauri/src/plugin_cmds/{store,transaction,install_remote}.rs`；本 spec 与对应 record。避让 #602。
- [AlchemistCxC] #668 evt_search 有界化：文件域 `src-tauri/pylon-session/src/event_repo/{repo,tests}.rs`；本 spec 与对应 record。避让 #602/#607/#613。
- [AlchemistCxC] #666 pylon-acp 逐帧深拷贝消除：文件域 `src-tauri/pylon-acp/src/engine/{mod,outbound}.rs`、`src-tauri/pylon-acp/src/protocol.rs` 及其测试；本 spec 与对应 record。避让 #602/#607/#613。
- [AlchemistCxC] #664 event_repo 读路径 IO 放大：文件域 `src-tauri/pylon-session/src/event_repo/{repo,tests}.rs`、`src-tauri/pylon-session/src/msg_repo/{mod,migrations,tests}.rs`、`src-tauri/pylon-session/src/del01_schema_audit.rs`；本 spec 与对应 record。避让 #602/#607/#613。
- [Miyaki Kumo] #702~#707 后端审查修复批次（隔离工作树 `G:/Project/prism-team-workdir/prism-backend-review`，分支 `fix/backend-review-702-707`）：文件域 `src-tauri/src/{lib.rs,runtime.rs,permission.rs,lifecycle/mcp.rs,session/**}`、`src-tauri/pylon-acp/src/engine/inbound.rs`、`src-tauri/pet` 无涉；ADR-0039、`docs/说明书` 对应表述、本 record。避让 #602（ci.yml/pylon-foundations/test_utils 不碰）、#593/#600、共享树 #699/#708（前端）。

- [Codex] #747 双模式前端打磨。聊天渲染与输入、工作台导航与首页、设置与插件管理分别并行；内置工具页面、验收和记录由主 agent 负责。
- [Codex] #753 / #611 工作页启动器与跨会话搜索、MsgRepo 保留清理、ACP 与前端测试（命令首发、主题迁移、FakeInvoke）、启动相位、对应说明书和记录；三线并行，协调提交由 Codex 负责。
- [Codex] #753 全量复验追加：Vitest 项目分类、interfaceModeScenes 与 FileSheetView 集成用例，及搜索片段使用的 messageSearchIndex。

- [Codex] 遗留 issue 清理，分支 codex/backlog-memory，独立工作树 D:/Projects/pylon-backlog-memory。并行文件域为聊天输入与侧栏（#699/#700/#708/#410）、模式与预设及皮肤（#266/#607/#615）、Browser 与 WebView 性能取证（#610/#614/#567）；主线负责预测与内核、内存基准、整体验证及记录。
 - [Codex] #761 第二轮性能施工，codex/perf-round-two。并行域为投影冷重放、渲染/流式显示、Rust 存储与 IPC；主线负责启动与资源生命周期、同负载复测、原生验收、门禁与 PR。追加算法排查：主线改 canonical 恢复锚点；并行域分别为消息规则批投影、流式显字和 compact 分页。
- [Codex] #763 裁剪候选索引和事务、v17 迁移与双连接测试；另测首页进程树。分支 codex/ordered-rollup-trim。
