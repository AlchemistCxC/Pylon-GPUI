# #1 原生 GPUI 最小客户端

## 范围

Codex，2026-11-30。独立 fork 从上游 `cd6ec05b` 分出。产品入口是 `src/main.rs`，界面没有 WebView、Tauri、JavaScript 或插件宿主。复用 `pylon-acp`、`pylon-core`、`pylon-foundations` 以及只供验证使用的 Rust 测试 Agent。上游工作台和开发工具可通过 Git 历史追溯。

## 实现

- `src/model` 解析 Pylon YAML 与 JSON Agent 配置，将相对路径锚定在导入文件的目录。支持按 ID 更新、独立目录、文件锁和原子替换。并发导入和重启恢复均有 Windows 回归。解析配置本身不启动程序。
- `src/acp.rs` 在后台 Tokio 运行时拉起 ACP 子进程、建立会话，并按会话投递数据。文字和思考按增量更新，同一 toolCallId 共用一个进度条目。取消、超时、断开和权限响应都有独立回归。每个活跃回合最多等待 8 个审批，其余立即返回取消。主动拒绝、超额取消和历史请求隔离经过实进程测试。
- `src/ui` 负责 Agent 列表、会话、流式文本和原生输入。切换会话保留独立草稿、消息和滚动状态。断开会话时回收其子进程，重连建立新的 ACP 会话并保留在窗口中的历史。进程内聊天、草稿不写盘。
- Windows 测试夹具的孙进程存活检查改用 Rust 子进程。原夹具偶发卡在 PowerShell 写出孙进程 PID 之前。新测试仍要求 Windows Job 真实回收孙进程，并保持原超时和退出状态断言。

## 验证

Windows x64，release 构建。通过系统文件选择器导入一个测试 Agent，真实 GPUI 窗口从两个 session 发出了三条 prompt，包括中文。第一段两轮均显示完整回复。打开两段会话时有两个 Agent 子进程，单独断开后剩一个，关闭窗口后剩零。`Ctrl+Enter` 的按键分派经过 GPUI keymap 测试，系统窗口测试使用发送按钮。未验实体输入法选词，也没有请求云端模型。

- `cargo fmt --all --check` 通过。
- `cargo test --locked --workspace --features pylon-fake-agent/test-agent` 461 项通过，10 项标记忽略。8 项 ACP 子进程用例独立启用并全部通过，另外 2 项是由其他测试实际启动的子进程入口。
- `cargo clippy --locked --workspace --all-targets --features pylon-fake-agent/test-agent --no-deps -- -D warnings` 通过。Cargo 对依赖 `proc-macro-error2 2.0.1` 给出未来 Rust 兼容性提示。
- 可在 README 按同样步骤构建和启动离线验证。后端覆盖权限选择、拒绝与取消、卡住的握手以及退出清理。

## 空闲内存

零 Agent、全新配置、同一台 Windows 机器。每次创建一个可见主窗口，等待 8 秒后按 PID 和父子进程创建时间读取 Windows 计数器。三次均只有一个客户端进程。

| 次数 | 私有工作集（MiB） | 私有提交（MiB） |
| --- | ---: | ---: |
| 1 | 28.73 | 124.71 |
| 2 | 28.41 | 121.37 |
| 3 | 28.82 | 123.84 |
| 中位数 | 28.73 | 123.84 |

此测量覆盖空闲最小客户端。没有计量显存或第三方 Agent 自身的负载，原 Web 版拥有更多功能，并且上轮测的是 debug 宿主，不能据此推算完整功能等价时的节省量。
