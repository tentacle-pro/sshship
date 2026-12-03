# crates/ssh-agent-core/AGENTS.md

`ssh-agent-core` 是 `sshship` 的本地 AI Agent 编排引擎，**不得依赖任何 UI 库**。

## 核心约束

1. **隐私护栏（Local-Only Default）**：`LlmConfig` 默认拒绝非回环地址（`127.0.0.1` / `localhost` / `[::1]`），除非显式开启 `allow_remote`。
2. **禁止静默写盘**：所有写操作工具（`propose_upsert_host` / `propose_update_directives` / `propose_delete_host`）仅在内存中生成 `ChangeProposal`（含 Unified Diff 与 `ssh -G -F` 校验结果），必须由上层收到用户显式确认后调用 `AgentSession::confirm_proposal` 才落盘。
3. **Skills 编译期嵌入**：通过 `include_str!` 将根目录 `skills/*.md` 嵌入二进制，确保单文件分发零外部依赖。

## 模块职责

- `src/skills.rs`：8 份 `ssh_config(5)` Agent Skills 编译期注册与目录索引生成。
- `src/client.rs`：OpenAI 兼容本地客户端（默认 LM Studio `http://127.0.0.1:1234/v1`，支持可选 Bearer Token、模型发现与自动过滤 `embed` 模型）。
- `src/tools.rs`：OpenAI Tool Schema 定义与只读/提案工具执行器。
- `src/agent.rs`：多轮对话与并行 Tool Calling 循环状态机、`ChangeProposal` 确认与拒绝。
