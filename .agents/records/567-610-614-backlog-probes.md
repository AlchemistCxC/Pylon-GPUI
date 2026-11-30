# Dev Record — #567 / #610 / #614 性能与退出取证

## 元信息

- 署名 Codex，2026-11-30，分支 `codex/backlog-memory`，基准 `cac43b3a`。
- 范围为会话宿主驻留、真实工具拍证据、打开 Browser Sheet 的空闲占用、开发启动器的退出观测。

## 改动与验证

| 文件 | 职责 |
| --- | --- |
| `scripts/perf-bench/provider-tool-runs.py` | 对独立 SQLite 快照做只读计数，使用生产 `turn.unit` 中的 `tool-run`，分别报告保留原拍和已裁剪单元的可测指标 |
| `scripts/perf-bench/observe-tauri-dev.mts` | 启动正常的开发 CLI，提取存活、断连、panic、磁盘空间和进程退出信号，传播退出码 |
| `scripts/perf-bench/README.md` | 两个探针的命令与度量范围 |
| `src/infrastructure/tauri/browserClient.ts`、`src/sheets/browser/browserSheetEffects.solid.ts` | #756 原生 Browser Sheet 在启动时关闭，按调用顺序销毁子视图并保护快速重开 |
| `docs/说明书/Pylon-项目架构参考.md` | Browser Sheet 关闭和重开时的所有权 |

### #567 会话与工具拍

`bun run perf-bench:memory` 退出 0。真实宿主快照可达图估算 14.1 MB，加上 4 × 5.6 KB 的 pending 模型，合计 14.2 MB。60.1 MB 逻辑载荷的驻留比 **0.236×**（限 1.2×），同终值 5→40 拍驻留由 1.0 增至 1.3 MB，增长 **1.34×**（限 1.5×）。这两项描述对象可达图，不能替代进程 Working Set。

三份既有历史 SQLite 快照各含 94,678、5,213、82,035 行，本机安装数据库另有 13 行。快照可能重叠。四次执行探针均得到 0 条存续 `tool.call.updated`、0 个已存 `tool-run`。仓内 Claude 真机三步夹具仅完成拍有正文。真实累计式 provider 的归并收益本轮无可报样本。此前 #573 的合成数据仍按合成记录。

正向校验使用内存 SQL 夹具，两回合各有两拍，一回合保留四条原始事件，一回合已裁剪。探针识别 2 个工具运行、4 拍、2 行 compact/8 原始行；一组原拍完整，UTF-8 多字节和空 typed 列按 72 B / 109 B 正确配对。仅该夹具验证探针逻辑。

### #610 Browser Sheet 空闲

已合入的 `a871d063` 将原生可见性 effect 的依赖收窄至实际变化的标量，修复 `setVisible → status → setVisible` 闭环。基于本轮 main 代码重新 `bun run build` 并 `cargo build --locked --manifest-path src-tauri/Cargo.toml --bin pylon`，两者退出 0。隔离便携目录下运行调试二进制（SHA256 `3831fc6ed76030f5a2a68776f30bdbf3ab2d7e2bb522d20235c13cdcc7550f6a`）。CDP 确认宿主 Tauri invoke 可调用，经“打开 Sheet”选择 Browser，得到 1 个可见的 `about:blank` 原生标签页，phase 为 ready。

| 采样起点 | 实测窗口秒 | CPU 核数 | 工作集 MiB | 私有字节 MiB | browser_* IPC |
| --- | ---: | ---: | ---: | ---: | ---: |
| 打开前 | 6.29 | 0.089 | 426.2 | 314.9 | 0 |
| 打开后 +8 s | 5.50 | 0.088 | 510.8 | 396.1 | 0 |
| +20 s | 6.47 | 0.155 | 502.4 | 397.8 | 0 |
| +35 s | 6.52 | 0.302 | 485.6 | 423.9 | 0 |

表格使用宿主 PID 加该实例 CDP `SystemInfo.getProcessInfo` 报告的 PID，打开前 6 个进程，打开后 7 个。CPU 为同一窗口内的累计 CPU 秒差除以墙钟秒，1.0 表示占满一核。第二次独立按进程父子关系枚举宿主与 WebView2 共 8 个进程，包含 CDP 未列出的辅助进程。三个连续约四秒的窗口（4.17 / 4.03 / 4.00 秒）消耗 **0.041 / 0.182 / 0.059 核**，宿主各耗时 0.000 CPU 秒；问题报告的持续多核空转已消失。正常打开新子视图仍有内存成本。

定向 Browser feedback、boundsSync、keepAlive 三个文件 7 项测试全部通过。

### #614 开发启动器

观察器自检使用隔离目录中的本地测试命令模拟一次应用 setup、一次 replay `connection_closed` 及退出 4，日志依次记录 `app_ready`、`replay_connection_closed`、`reported_exit`、`exited`，外层退出码为 4。该项是仪器阳性校验。

真实运行复验采用 `bun run tauri dev --port 1439`、单独 Cargo target、全新数据和专用 WebView2 profile。第一轮前端可正常 invoke，主动关闭窗口时 CLI 退出 0。第二轮配置本地零网络 ACP 夹具在 `session/load` 请求时退出，真实 Tauri 命令 `load_persisted_session` 返回 `connection_closed`。应用启动后约 21 秒出现与原 issue 吻合的后端日志，约 59 秒后探针仍收到存活记录，原生 IPC 继续响应，约 101 秒后主动关窗。汇总为应用启动 1 次、replay 断连 1 次、panic 0 次、实际 CLI 退出码 0，结束时构建卷余 30.3 GB（十进制）。原单的后台自动退出 4 在这个时间窗中没有复现。如果在无人关窗时再次出现 `exited` 的退出码 4，可用相邻的心跳、启动次数和日志时间戳重开。

### #756 Browser 启动期间关闭

通过 launcher 打开 Browser，在 `browser_start` 已发送且首个 ready 回包尚未到达时，用正式的“关闭 Browser”按钮销毁工作表。main 上关闭 1.5 秒后，工作表 DOM 已卸载，宿主仍报告 `ready`、可见、1 个原生标签。卸载时的最后一份状态仍为 idle，旧代码因此跳过了 close。修复后在所有卸载路径调用幂等 close，启动与关闭由同窗 typed client 排序，下一次挂载的 status 等待之前的生命周期命令完成。

用同一台 Windows 机器从候选源码构建 Vite 资产和 Rust 可执行文件（两项均 exit 0），核对页面嵌入的 `/assets/index-WqH4d_ik.js` 与生成物一致。在独立便携目录、正常产品启动器上，使用 fetch 观测原生 start 发出后调度关闭按钮点击，保留真实 IPC 请求及回包。三次均命中该时序。连续操作“关闭／关闭后立即重开／再次关闭”，所得工作表 DOM 数、宿主原生标签数与 CDP `about:blank` 子页数三者均为 **0／1／0**，宿主状态依次 `idle／ready／idle`。此处以子页销毁检验资源回收；已退出标签对应的 WebView2 OS 进程可能由运行时复用。

## 测试、差异与未解项

新增回归用例覆盖 `browserSheetEffects.feedback.solid.test.tsx` 的启动中卸载和迟到回包，以及 `tauriClients.test.ts` 的 start / close / remount 次序，并覆盖启动失败。原有断言保持，Browser 与 typed client 定向套件 10 文件 / 36 项通过。全仓类型、测试和 Clippy 输出由集成记录归档。#610 已有修复进入 main。按本轮授权，无样本的 #567 和无可靠复现路径的 #614 可结案观察，并分别保留累计式 provider 和非人为退出 4 的重开条件。
