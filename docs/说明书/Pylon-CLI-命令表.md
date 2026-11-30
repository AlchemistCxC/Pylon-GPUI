# Pylon CLI 命令表

> 适用版本：Pylon 0.3.0-AUE  
> 单一真值：`shared/pylon-cli-manifest.json`（CLI 壳命令）+ 运行时 Command Registry（插件命令）

Pylon CLI 连接已经运行的桌面应用。CLI 壳不复制插件业务逻辑：固定控制命令进入对应控制端口，插件功能统一通过 `command exec <commandId>` 调用。

## 1. 通用语法

```powershell
pylon-cli [--json] [--timeout <ms>] <command> [positionals] [--key <value>] [--args <json>]
```

| 参数 | 含义 |
|:--|:--|
| `--json` | 输出稳定 JSON envelope |
| `--timeout <ms>` | 请求超时；长操作超时后进入取消路径 |
| `--args '{...}'` | 合并 JSON 对象参数；适合复杂/嵌套参数 |
| `help` / `--help` | 列出 CLI 壳命令和别名 |
| `--version` | 显示版本 |

所有变更操作返回 `operationId`；用 `operation inspect/logs/cancel` 查询或取消。

## 2. CLI 壳命令（58 个）

| 命令 | 主要参数 | 说明 |
|:--|:--|:--|
| `plugin list` | `--plugin-id` | 列出活动插件及开关状态 |
| `plugin inspect <pluginId>` | `--instance` | 检查活动实例 |
| `plugin enable/disable <pluginId>` | — | 启用或停用插件 |
| `plugin reload <pluginId>` | `--mode auto\|parallel\|exclusive\|soft-remount\|restart-required` | Shadow reload |
| `package list` | — | 列出已安装插件包 |
| `package inspect <sourcePath>` | — | 预检插件目录及 manifest |
| `package install <sourcePath>` | — | 安装新包或 Shadow Update 已安装包 |
| `package enable <pluginId>` | — | 持久启用已安装包并激活运行时 |
| `package disable <pluginId>` | — | 停用运行时并持久关闭已安装包 |
| `package reload <pluginId>` | — | 重载已启用的安装包 |
| `package versions <pluginId>` | — | 列出不可变包版本 |
| `package rollback <pluginId>` | `--package-instance-id` | 回滚 active package pointer；要求先执行 `package disable` |
| `package uninstall <pluginId>` | `--purge-data true` | 卸载包；默认保留插件数据 |
| `hook list` | `--name`、`--plugin` | 列出 Hook |
| `hook trace` | `--hook`、`--session`、`--limit` | 查询 Hook trace |
| `process list` | `--plugin`、`--runtime-instance-id` | 列出插件进程 |
| `process logs <processId>` | `--stdout/--stderr`、`--limit` | 查询进程日志 |
| `process terminate <processId>` | — | 终止插件进程 |
| `workspace list` | — | 列出打开的 Sheet |
| `workspace open <type>` | `--title`、`--agent-id`、`--state` | 打开 Sheet |
| `workspace close <workspaceId>` | — | 关闭 Sheet |
| `agent list` | — | 返回已配置 Agent、ACP 探测候选及 Agent Catalog |
| `agent import <candidateId>` | `--agent-id` | 验证并导入探测候选 |
| `agent set-default <agentId>` | — | 设置默认 Agent |
| `session list` | — | 列出持久化 Session |
| `session create` | `--agent-id`、`--cwd`、`--workspace-id`、`--title` | 创建本地及 ACP Session |
| `session send <sessionId> <content>` | 或 `--content` | 经 `message.user.beforeSend` Hook 发送 |
| `session close <sessionId>` | — | 关闭 ACP Session |
| `session cancel <sessionId>` | — | 调用 ACP `cancel_prompt` |
| `session inspect <sessionId>` | — | 单会话状态 + generating 标志 + ownerKey |
| `session messages <sessionId>` | `--after-seq`、`--limit` | journal 消息查询（增量分页，AI 驱动闭环） |
| `session config set <agentId> <sessionId> <key> <value>` | — | 会话级配置选项（模型/思考档位等） |
| `session export <agentId> <periId> <outputPath>` | `--format` | 会话 journal 导出 |
| `approval get` | — | 读取当前全局审批模式 + 落盘健康位：返回 `{ mode, persisted }`（bypass/auto/edit/default；`persisted=false` 即当前值尚未被 SQLite 持有——落盘降级，重启会回退，#463） |
| `approval set <mode>` | — | 设置全局审批模式，返回 `{ mode, persisted }` 快照；#448 起写穿 user_data 跨重启持久化（后端为权威，GUI 重启不再回滚 CLI 设置）；#463 起落盘失败仍内存生效但 `persisted=false` 外部可查（不再只可查后端日志）。approval-mode 为保留键：`user_data save` 对它拒绝（`user_data_reserved_key`），必经本命令持锁演化 |
| `interaction list` | — | 全部挂起交互快照：权限请求（`kind: approval`）与私有交互（elicitation/ask-user/exit-plan，#230），含应答所需 identity、`kind`、options 与 prompt 摘要 |
| `interaction respond <requestId> <optionId>` | `--args`（`values`/`text`） | 应答挂起交互（optionId 经白名单校验；`kind` 取列表条目透传；ask-user/elicitation 自由作答可省 optionId 改传 values/text，#230） |
| `workspace registry list` | — | 列出注册表工作区（Workspace 实体，非打开的 Sheet） |
| `workspace registry create <agentId> <name> <rootPath>` | — | 创建工作区实体 |
| `workspace registry update <workspaceId>` | `--name`、`--root-path` | 更新工作区名称/根路径 |
| `workspace registry delete <workspaceId>` | — | 删除工作区（Session 解绑，cwd 冻结保留） |
| `workspace registry search <query>` | `--max-results` | 按名称/路径搜索工作区 |
| `command list` | `--plugin`、`--executable true` | 动态列出全部插件命令 |
| `command inspect <commandId>` | — | 查看命令 owner、参数提示、权限和可执行性 |
| `command exec <commandId>` | `--args '{...}'` | 执行任意插件命令 |
| `registry list` | — | 列出 Workspace、Renderer、Service、Sidebar、File Workbench、右栏、呈现风格、设置页等贡献 |
| `event log` | `--limit` | 聚合 operation 与 Hook trace |
| `operation inspect/logs/cancel <operationId>` | — | 操作诊断与取消 |
| `skin schema` | — | Skin Schema 快捷入口 |
| `skin draft create/patch` | 见 `command inspect` | Skin Draft 快捷入口 |
| `skin preview/capture/commit/rollback` | 见 `command inspect` | Skin preview 闭环快捷入口 |

显式别名：`ps`、`logs`、`kill`、`compact`、`model`、`new`、`export`、`clear`、`mode`。第一段还支持无歧义前缀，例如 `sess list`。

## 3. 内置插件命令（83 个）

以下命令均已注册 `execute`，通过 `pylon-cli command exec <id> --args '{...}'` 调用。外置插件新增可执行命令后会自动出现在 `command list`，无需修改 CLI 壳。

### 3.1 会话快捷命令

| Command ID | 参数 | 行为 |
|:--|:--|:--|
| `model` | `sessionId`, `name` | 切换 Session 模型 |
| `mode` | `sessionId`, `mode` | 切换权限模式 |
| `compact` | `sessionId` | 经消息 Hook 发送 `/compact` |
| `new` | `agentId?`, `cwd?`, `workspaceId?`, `title?` | 创建 Session |
| `export` | `sessionId`, `outputPath`, `format?` | 导出持久化会话 |
| `clear` | `sessionId?` | 清空活动聊天视图 |

### 3.2 FileSheet 与 Git

| Command ID | 参数 |
|:--|:--|
| `file.entries.list` | `sessionId`, `path?` |
| `file.text.read` | `sessionId`, `path` |
| `file.text.write` | `sessionId`, `path`, `content`, `expectedBaseline?`, `force?` |
| `file.search` | `sessionId`, `query` |
| `git.status` | `sessionId` |
| `git.history` | `sessionId`, `limit?` |
| `git.diff` | `sessionId`, `path`, `staged?` |

文件路径永远相对 Session 绑定的 Workspace；仍受后端 traversal/outside 校验约束。

### 3.3 布局与 Sheet

`layout.inspect`、`layout.sidebar.set`、`layout.sidebar-width.set`、`layout.right-panel.set`、`layout.agent-sidebar.block.set`、`workspace.sheet.focus`、`workspace.sheet.pin.toggle`、`workspace.sheet.close-others`、`workspace.sheet.close-right`、`workspace.sheet.reopen`。

`layout.agent-sidebar.block.set` 的入参是 `{ blockId, collapsed }`，用于设置左栏某个模块的折叠状态。折叠是**跨 Sheet 的应用级偏好**（独立持久化键，切换 Sheet 与重启都不改变），因此入参不需要 `sheetId`。它取代了更早的 `layout.agent-sidebar.set`——后者设置的 `sidebarMode ('work' | 'chat')` 随「左栏是一对互斥视图」的旧模型一并废除，参数已无消费方。更早的 `layout.pet.set` 已随宠物功能下线（#483）删除。

### 3.4 呈现风格与界面

`interface.tactical-blue.activate` 切换到蓝调战术界面。

切换模式或执行 `theme.reset` 时按模式默认单应用主题，Renderer Suite 的选择由设置中的渲染器选择器管理。

### 3.5 插件设置、主题与配置

| Command ID | 参数 |
|:--|:--|
| `plugin-settings.pages` | — |
| `plugin-settings.get` | `pluginId`, `key?` |
| `plugin-settings.set` | `pluginId`, `key`, `value` |
| `plugin-settings.remove` | `pluginId`, `key` |
| `theme.inspect` | — |
| `theme.patch` | `zone`, `patch` |
| `theme.reset-zone` | `zone` |
| `theme.reset` | 无参数。恢复当前模式的完整默认主题，返回 `{ reset: boolean }` 表示是否执行成功 |
| `config.export` | —；返回 JSON payload |
| `config.import.preflight` | `payload`；只预检，不写入 |

配置导入落盘仍保留在 GUI 确认流程；CLI 只提供预检，避免无人值守命令直接覆盖整套用户配置。

### 3.6 Skin（11 个）

`skin.schema`、`skin.inspect`、`skin.draft.create`、`skin.draft.patch`、`skin.validate`、`skin.preview`、`skin.preview.patch`、`skin.inspect-computed`、`skin.capture`、`skin.rollback`、`skin.commit`。

### 3.7 Browser Sheet（16 个）+ Agent 工具族（18 个，issue #82）

Browser Sheet 的 Agent 控制面复用同一个 `pylon_cli` 工具和 Command Registry。桌面端命令
实际操作嵌入式 WebView2；浏览器开发预览会明确返回 `iframe-preview`，不把预览伪装成
桌面会话。

| Command ID | 参数 | 行为 |
|:--|:--|:--|
| `browser.ensure` | `url?` | 打开/聚焦 Browser Sheet，等待会话就绪（可选导航） |
| `browser.status` | — | 读取会话、活动标签和地址 |
| `browser.navigate` | `url` | 当前标签导航 |
| `browser.open-tab` | `url` | 新建并激活指定 URL 的内部标签 |
| `browser.new-tab` | — | 新建空白内部标签 |
| `browser.select-tab` / `browser.close-tab` | `tabId` | 切换或关闭标签 |
| `browser.back` / `browser.forward` / `browser.reload` | — | 导航历史控制 |
| `browser.snapshot` | — | 读取正文摘要和可见链接（不含 cookie/storage） |
| `browser.click` | `selector` 或 `text` | 点击页面元素 |
| `browser.type` | `text`、`selector?` | 写入输入控件 |
| `browser.press` | `key` | 派发键盘按键 |
| `browser.scroll` | `deltaX?`、`deltaY?` | 滚动页面 |
| `browser.zoom` | `zoomPercent` | 设置 Browser Sheet 缩放 |

`browser.click` 命中普通 HTTP(S) 链接时会直接返回 `openedTab: true` 并创建内部标签，
避免 Agent 的非信任 click 事件被浏览器弹窗策略吞掉。开发浏览器通过 Vite 的
真实网页代理提供同源 iframe 桥接；无法代理或被页面策略阻断时会返回 `preview_only`。
桌面 WebView2 仍是完整操作面。

#### 3.7.1 `browser.agent-*` 工具族（issue #82）

MCP 桥（`pylon.exe browser-bridge`）与 `pylon_cli` 字典共用的浏览器工具面。策略
分档（off/readonly/full，默认 readonly）、claim 共享、审计、URL 白名单与域名黑名单
在 Rust `browser_agent_*` 命令层单点强制，两条通道都绕不开。拒绝以
`[code] message` 抛出（`readonly_restricted` / `stale_ref` / `claim_held` /
`unsupported_on_platform` / `domain_blocked` 等）。桥进程经 sessionCreation 管线
在 `session/new` 前按工作区档位注入 ACP `mcpServers`，off 档不注入。

| Command ID | 参数 | 档位 | 行为 |
|:--|:--|:--|:--|
| `browser.agent-ensure` | — | read | 确保浏览器就绪 |
| `browser.agent-navigate` | `url`、`tabId?`、`workspaceId?` | execute | 导航（白名单+黑名单） |
| `browser.agent-snapshot` | `tabId?` | read | 结构化快照：可交互元素（ref/role/name/坐标）+ 正文 |
| `browser.agent-screenshot` | `tabId?` | read | PNG 截图（CDP，仅 Windows） |
| `browser.agent-wait` | `until`、`selector?`、`timeoutMs?` | read | 等待 load / network_idle / selector |
| `browser.agent-read-network` | `tabId?`、`limit?`、`requestId?` | read | 网络观测与文本响应体预览（CDP） |
| `browser.agent-save-page` | `tabId?` | read | MHTML 整页存档（CDP） |
| `browser.agent-scroll` | `deltaX?`、`deltaY?` | read | 滚动（可信滚轮优先） |
| `browser.agent-tab-list` | — | read | 列出标签 |
| `browser.agent-tab-new` | `url?`、`background?` | read | 新建标签（可后台并行） |
| `browser.agent-tab-select` | `tabId` | read | 切换活动标签 |
| `browser.agent-tab-close` | `tabId` | execute | 关闭标签 |
| `browser.agent-click` | `ref` 或 `selector` | execute | 点击（高亮+指纹复核，CDP 可信事件优先） |
| `browser.agent-type` | `text`、`ref`/`selector`、`submit?` | execute | 输入（可信 insertText 优先） |
| `browser.agent-press` | `key` | execute | 按键（CDP 可信按键优先） |
| `browser.agent-download` | `url`、`filename?` | execute | 显式下载 |
| `browser.agent-emulate` | `width?`/`height?`、`userAgent?`、`clear?` | read | 设备仿真（CDP） |
| `browser.agent-history` | `limit?` | read | Sheet 本地浏览历史（只读） |

Agent 操作审计写入 SQLite（`user_data` 表 `browser-agent-ops` 行，50 条 ring
buffer）。Browser Sheet「Agent」面板提供档位切换、域名黑名单、广告过滤开关、
claim 持有者与最近操作展示；用户在 Sheet 上的手动交互（导航/标签/缩放）会立即
抢占 agent claim。

## 4. 常用示例

```powershell
pylon-cli command list --executable true --json
pylon-cli registry list --json
pylon-cli command inspect file.text.read --json
pylon-cli command exec file.text.read --args '{"sessionId":"sabc","path":"src/App.tsx"}' --json
pylon-cli command exec theme.reset --json
pylon-cli command exec layout.sidebar.set --args '{"collapsed":true}'
pylon-cli command exec plugin-settings.set --args '{"pluginId":"gui.renderer","key":"density","value":"compact"}'
```

## 5. 插件作者契约

```ts
context.commands.register({
  id: 'example.reindex',
  name: 'example.reindex',
  description: '重建索引',
  permission: 'gate',
  priority: 100,
  inputHint: '{ "workspaceId": "..." }',
  execute: async ({ args, signal }) => reindex(args, signal),
})
```

要求：

- `id` 在活动 Command Registry 中唯一；
- CLI 输入输出必须可 JSON 序列化；
- 长操作消费 `signal`；
- 变更操作标记 `permission: 'gate'`；
- 不提供 `execute` 的命令只用于 Agent prompt/输入建议，`command exec` 会明确拒绝；
- 插件停用或热替换后，旧 runtime 拥有的命令自动消失。
