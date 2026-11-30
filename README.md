# Pylon GPUI

Pylon 的原生 Rust 桌面客户端。主窗口由 GPUI 绘制，使用 ACP 标准输入输出协议连接本地 Agent。可以导入 Agent 配置、选择工作目录、创建多个会话、发送消息、查看流式回复和处理权限请求。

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

## 数据与范围

导入的配置保存在 Windows 的 `%LOCALAPPDATA%\Pylon-GPUI\agents.json`，可以通过 `PYLON_GPUI_DATA_DIR` 指定独立数据目录。导入相同 ID 会更新配置。每个会话有独立的 Agent 子进程。聊天文本和草稿保存在本次运行的内存中，退出后开启新的会话。界面显示文本、思考、工具进度和权限选项。

本版的 UI 和会话逻辑全部使用 Rust，不加载插件、Tauri 或 WebView2。ACP 文件与终端宿主能力保持关闭。上游的完整 Web 工作台仍可在 [Pylon](https://github.com/Teens-in-Times/Pylon-co-works) 获取。

## 验证

```powershell
cargo fmt --all --check
cargo test --locked --workspace --features pylon-fake-agent/test-agent
cargo clippy --locked --workspace --all-targets --features pylon-fake-agent/test-agent --no-deps -- -D warnings
cargo build --locked -p pylon-fake-agent --features test-agent
$env:PYLON_GPUI_TEST_AGENT = (Resolve-Path .\target\debug\pylon-fake-agent.exe).Path
cargo test --locked -p pylon-gpui acp::tests -- --ignored
```

许可见 [LICENSE](LICENSE)。上游派生代码的版权和来源见 [NOTICE](NOTICE)。
