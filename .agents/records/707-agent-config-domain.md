# #707 Agent 配置写序与域所有权

2026-11-30 · Codex · codex/backlog-memory · cac43b3a 起

## 范围与裁决

#707 的 MCP、审批与宠物域、会话锁和 turn 账本入口已随此前 PR 进入 main。按维护者本轮裁决，将 ADR-0039 当时留下的配置写序一并收进生命周期模块。AppState 和 AppStateHandles 共享一个 AgentConfigDomain，替代顶层的配置写序锁、agents、active_agent、候选验证凭证四个字段。

## 实现与核验

lifecycle/config_cmds.rs 私有 write_lock 覆盖配置保存和初始化的本地写盘事务。跨进程租约、指纹验证、revision 防覆盖、原子提交均沿用。dispatcher 仍持有 agent 表的同一个 Arc。初始化需要同时操作当前 agent 与注册表时按 active_agent → agents 取锁，与其余访问者顺序一致。测试构造器改为注入同一个域。既有配置行为断言保留。await-holding 检查仍采用原有白名单。受影响的 ADR-0039、架构参考及全仓门禁与本次 PR 一并更新。

独立执行 bun run check:clippy 退出 0。写序与 await 持锁守卫仍覆盖 17 文件、55 个 HeldAcrossAwait，未增加裸 allow。前端全量测试 5,544 项通过、1 项跳过。Rust 工作区 lib 中宿主 1,008 项通过、4 项忽略，ACP crate 194 项通过。
