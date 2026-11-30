# #394 原生预测动作与后台 fork

2026-11-30 · Codex · codex/backlog-memory · cac43b3a 起

## 交付

Peri 原生信封支持 placeholder 与 set_title。显式空文本撤回灰字，标题复用既有 session.title-updated 与自动命名路径。不能识别的动作保留字段诊断。输入框与预测卡继续共用消费状态。

维护者复议了原 issue 暂缓的后台模型请求。内置工作台把前端请求绑定到活动 sheet、会话、Agent owner 和远端映射。Rust 按协商能力 fork，在同一条连接上最多同时持有一个预测，8 KiB 的文本收集器按远端子会话 ID 筛选回复。后台请求没有本地会话槽位。子会话的权限、文件和终端请求在 ACP 入口被拦截。取消、超限和代际切换使候选失效。尽力按 Agent 的协议配置关闭，并在支持 delete 时清理子会话。模型端可能计费。

## 验收与测试处置

现有归一、覆盖与投影测试增加真实 Peri action 样本、撤回、未知/非法字段与标题回归。既有输入框、调度及设置回归覆盖 off、standalone、原生建议、切换会话与取消。前端针对绑定/调度等的六文件 88 项通过，最后一轮绑定与空历史修正三文件 64 项通过，存在重叠。

Rust 集成测试使用隔离的本地 ACP 子进程。读取实际 JSON-RPC 输入，断言父会话收到一次 session/fork，子会话收到一次 session/prompt，父会话的 prompt 为零。两段回复重组为“Next question?”。本地会话表只有原来的父会话，未生成 fork 关系。独立 ACP 单测检查工具/权限隔离、请求 ID 取消、溢出与释放单请求槽，两项通过。该验证覆盖实际协议开销，未接入商业模型账户。

WebView2 真机通过输入框发送一条父消息（测试 Agent 回复 45 段），记录父 prompt 1、fork 1、子 prompt 1、子 close 1、delete 1，Tab 接受后草稿为 “Next question?”，父会话仅一条用户消息。
