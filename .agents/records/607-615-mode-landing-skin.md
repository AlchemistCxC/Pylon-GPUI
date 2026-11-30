# #607 与 #615 界面模式落点与退役皮肤契约

## 元信息

Codex，2026-11-30，分支 `codex/backlog-memory`，基准 `cac43b3a`。#607 按已拍板的四步方案完成最后一步。#615 按维护者决定沿用当前行为，增加契约回归和开发者文档。

## 承接与变更

- #607 的前三步随 #621 合入。已到位的模式默认单、区域材料、蓝调桶和档案入口退役继续使用。此轮将注册前的首次启动、UI 模式切换/重置以及 CLI `theme.reset` 统一到 `applyModeDefaultLanding`。主题值、各区基准/自定义标记及消息样式身份由同一计划写入。移除旧的 store 级 `resetTheme` 写路径。有 `pylon-theme` 存档时跳过首启播种。
- 对用户的影响：切换或重置覆盖当前中控排布、显隐和插件件参数；要保留当前值可事先具名保存。三种内建模式走各自默认材料。可激活但没有默认单的第三方模式回落整份 `DEFAULTS`，没有材料身份时不伪造 profile。
- #615 用实际 `getSkinSchema`/校验器测试已退役 11 个 token、1 个 variant、5 个 CSS 变量。结构化草稿的错误包含逐键的路径；有效的作用域 CSS 可以带回退。完整清单及决定见 [ADR-0040](../decisions/0040-retired-skin-keys.md)。说明书同步用户预设流程、CLI 命令和开发者皮肤契约。
- 重新生成 `workbench-skin-baseline.json`。与旧快照相比，三套 Agent 预设的区域引用实际输出变动，Glass、Nord、混搭示例的 rightWidth 由实际默认材料取值。契约仍为 10 个内置预设、177 个主题字段、88 个 CSS 变量、15 份 fixture。

## 验证

| 路径 | 结果 |
| --- | --- |
| 三个内建模式，Tauri/WebView2 实机 | 每个模式切换后修改颜色，执行 CLI 重置，均返回 reset=true；对比各模式切换后与重置后完整持久化 theme 对象相等（含宽度共 179 项）。五区基准均为空、五区自定义均为 false。三个可见页面横向溢出均为 0 px。 |
| 空数据目录首启 | 模式 terminal-like，身份 builtin.presentation.terminal-classic；与从其它模式切回终端的整份持久化值一致。GUI/蓝调/终端三类身份各自匹配材料。 |
| 定向测试与契约 | 与 #266 合跑 13 文件 211 用例全部通过，`bun run check:types` 与 `bun scripts/check-workbench-theme-contract.mts` 退出 0。 |
| 测试处置 | `firstRunThemeSeed.test.ts` 改查首启完整落点及保留存档；`modeDefaultLanding.test.ts` 增加 CLI 与 UI 等价；`defaultPresets.solid.test.tsx`、`presetAssembly.test.ts`、`settingProvenance.test.ts` 原测试从删除的写路径转为检验统一事务或原始材料。 `skinValidation.test.ts` 覆盖 11+1+5 个退役项。 |

## 证据边界

WebView2 使用独立便携调试包、独立用户目录与调试端口。快照统计属于工作台公开契约，179 项是实际 theme 持久化键数，二者统计口径不同。插件 CSS 的限制、旧皮肤作者需要的迁移和 #266 子项的实机范围分别见开发者说明书及[总账记录](266-control-center-closeout.md)。
