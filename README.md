# Pylon GPUI

Pylon 的原生 Rust 桌面客户端。主窗口由 GPUI 绘制，使用 ACP 标准输入输出协议连接本地 Agent。支持 Agent 检测、认证、多会话、工具审批、附件、远端会话管理、跨重启续聊和 Claude Code 历史快照导入。

## 在 Windows 运行

安装 Rust stable 的 MSVC 工具链和 Visual Studio C++ 生成工具（含 Windows SDK）。在仓库根目录运行：

```powershell
cargo run --locked --bin pylon-gpui
```

打开 **导入配置**，选择一个含 `agents` 映射的 YAML 或 JSON 文件。选择 Agent 和工作目录，点 **新会话**。状态变为 **就绪** 后输入消息，点 **发送** 或按 **Ctrl+Enter**。可以取消当前回复、在会话之间切换，或结束连接来释放 Agent 进程。

`examples/agents.example.yaml` 是配置示例。`exe` 填本机已安装、支持 ACP stdio 的可执行文件，`args` 逐项填写。裸命令从 PATH 查找，含目录的相对可执行路径、相对 `cwd` 以配置文件目录为基准。连接在新建会话时启动。

## 不使用模型的试跑

本仓库附带本地 Rust 测试 Agent。两个命令在默认 Cargo 输出目录下生成客户端和测试 Agent：

```powershell
cargo build --locked --bin pylon-gpui
cargo build --locked -p pylon-fake-agent --features test-agent
.\target\debug\pylon-gpui.exe
```

在窗口导入 `examples/offline-windows.yaml`，新建会话，输入任意文字。收到 `golden reply` 表示界面、子进程、ACP 请求和回复整条链路已接通。该示例针对默认 Windows debug 构建目录；自定义了 `CARGO_TARGET_DIR` 时，请把示例的 `exe` 改为实际路径。换用真实 Agent 时，由该 Agent 管理自己的登录和模型服务。

多能力离线样例见 `examples/offline-features-windows.yaml`。导入并发送一条消息后，打开 **活动** 查看计划、工具位置和用量，打开 **会话设置** 切换模式或模型，在 **远端会话** 中刷新与翻页。夹具返回固定数据，适合验证客户端。

## 数据与范围

导入的配置保存在 Windows 的 `%LOCALAPPDATA%\Pylon-GPUI\agents.json`，可以通过 `PYLON_GPUI_DATA_DIR` 指定独立数据目录。导入相同 ID 会更新配置。每个在线会话拥有独立 Agent 子进程。消息、草稿、远端 ID 和活动记录保存在同目录的 `history.sqlite3`。点击 **本地历史** 可以离线查看，重新连接会按 Agent 声明的能力恢复绑定的远端会话。接收的媒体和工具输出可能含有会话内容，请按聊天记录管理该目录。

界面和会话逻辑使用 Rust。完整的 Agent 操作、兼容条件和配置示例见[原生 Agent 工作台说明](docs/说明书/原生Agent工作台.md)。原版工作台见[上游 Pylon](https://github.com/Teens-in-Times/Pylon-co-works)。

## 验证

```powershell
cargo fmt --all --check
cargo test --locked --workspace --features pylon-fake-agent/test-agent
cargo clippy --locked --workspace --all-targets --features pylon-fake-agent/test-agent --no-deps -- -D warnings
cargo build --locked -p pylon-fake-agent --features test-agent
$env:PYLON_GPUI_TEST_AGENT = (Resolve-Path .\target\debug\pylon-fake-agent.exe).Path
cargo test --locked -p pylon-gpui acp:: -- --ignored
```

许可见 [LICENSE](LICENSE)。上游派生代码的版权和来源见 [NOTICE](NOTICE)。
