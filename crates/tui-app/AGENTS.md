# crates/tui-app/AGENTS.md

`tui-app` 是 `sshship` 的最终可运行二进制层，基于 `nsh-platform-tui`（纯 Rust，无 QuickJS）+ `ratatui` + `crossterm`。

## 职责边界

- 只负责 CLI 参数解析、终端生命周期管理（含 TTY 让渡直连 `ssh` 与重入）、UI 渲染与后台异步 Agent 通信桥接。
- **不直接实现** SSH 配置解析/写回或 LLM Tool Calling 逻辑，全部委托给 `ssh-config-core` 与 `ssh-agent-core`。

## 模块结构

- `src/config.rs`：持久化应用配置 `~/.config/sshship/config.toml`（`0600` 权限，支持 `lm-studio` / `llama-cpp` / `mlx` / `omlx` 等多组本地推理后端与独立 API Key）。
- `src/cli.rs`：CLI 参数解析（`--version`、`--help`、`--config`、`-p/--provider`、`--base-url`、`--model`、`--api-key`、`-e/--exit-on-disconnect`）与默认路径解析。
- `src/worker.rs`：后台 `tokio` 线程承载 `AgentSession`，通过 channel 与 NSH UI 通信（模型发现、对话、提案确认/拒绝、配置重载）。
- `src/ui.rs`：NSH 纯 Rust 根组件 `SshshipApp`（左侧 Host 列表 + 过滤 + 直连/透视/回滚；右侧模型栏 + 聊天流 + Diff 审批卡片 + 中文输入框）。
- `src/main.rs`：终端初始化/恢复、事件转换、TTY 让渡直连 `ssh` 主循环。
