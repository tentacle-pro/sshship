# 技术架构文档（ARCHITECTURE）

> 状态：Draft v0.1 | 技术栈：Pure Rust + NSH (`nsh.dev`, `--template rust`)

## 1. 总体分层架构

为兼顾开发效率与底层可控性，项目采用 **Cargo Workspace 三层解耦架构**。即使未来 UI 层在 NSH TUI 与原生 Ratatui 之间需要调整，核心配置引擎与 Agent 引擎 100% 复用。

```mermaid
flowchart TB
    subgraph UI["tui-app (NSH --template rust / --target tui)"]
        HostList["Host 列表 & 模糊搜索"]
        Inspector["配置详情 / ssh -G 透视 / Diff 预览"]
        ChatPane["AI 对话面板 & 确认交互"]
    end

    subgraph Agent["ssh-agent-core (Pure Rust)"]
        LLMClient["OpenAI 兼容流式客户端<br/>(LM Studio / llama-server / Ollama)"]
        SkillLoader["Agent Skills 注册与按需加载"]
        ToolRunner["Tool Calling 编排 & 提案状态机"]
    end

    subgraph Core["ssh-config-core (Pure Rust)"]
        CST["无损 CST 解析器 & 写回器"]
        IncludeGraph["Include 多文件图谱"]
        Validator["ssh -G -F 语法与生效校验器"]
        SafeIO["Diff 生成 / 时间戳备份 / 原子写回 / 0600 检查"]
    end

    UI --> Agent
    UI --> Core
    Agent --> Core
    Core --> FS["~/.ssh/config & Include 文件"]
    Core --> SSHBin["系统 ssh 二进制"]
    LLMClient --> LocalLLM["本机推理服务<br/>http://127.0.0.1:1234/v1"]
```

## 2. 核心模块设计

### 2.1 `ssh-config-core`：无损配置引擎
不同于 `sshs` 的只读有损解析，本模块采用 **行/节点保留式 CST（Concrete Syntax Tree）**：

- **数据模型**：
  - `ConfigDocument`：对应单个配置文件（主文件或 `Include` 子文件），按原始顺序持有 `Vec<Block>`。
  - `Block`：枚举类型，包含 `Preamble`（文件头部全局指令与注释）、`HostBlock { header, patterns, items }`、`MatchBlock { header, criteria, items }`。
  - `LineItem`：保留原始行文本，区分 `Directive { key, raw_separator, value, inline_comment }`、`Comment`、`Blank`。
  - **写回策略**：未修改的节点**原样输出原始字节**；仅对新增/修改/删除的节点做局部重构，确保 diff 最小且不破坏用户排版。
- **多值指令语义**：
  - 区分单值指令（如 `HostName`、`User`、`Port`）与可累加多值指令（如 `IdentityFile`、`LocalForward`、`RemoteForward`、`SendEnv`、`SetEnv`、`CertificateFile`），更新时避免误覆盖。
- **安全写入流水线**：
  1. 在内存/临时文件应用变更，生成 Unified Diff；
  2. 调用 `ssh -G -F <temp_config_path> <target_host>` 验证 OpenSSH 是否能无错解析，并提取生效配置对比；
  3. 用户确认后：复制原文件到备份目录（保留权限）→ 写临时文件并 `chmod 0600` → 同目录 `rename` 原子替换。

### 2.2 `skills/` 与 `ssh-agent-core`：本地 Agent 与 Skills 蒸馏

#### 为什么需要蒸馏 `ssh_config(5)`？
本机实测 `man ssh_config` 约 1,533 行 / 9,873 词（~13k–15k tokens）。对本地小模型（如 `inkling-2-mini`）甚至中等模型（`qwen3.8-27b`）而言，全量塞入上下文会显著拉高首字延迟（TTFT）并稀释注意力。

#### Agent Skills 渐进式披露设计
- **目录索引常驻**：System Prompt 仅注入轻量索引（Skill 名称 + 一句话适用场景 + 常见陷阱提醒，控制在 ~400 tokens 内）。
- **按需加载**：模型通过 `read_skill(name)` 工具读取具体 Skill 正文（每个 Skill 控制在 300–600 tokens，聚焦规则、正反例与 OpenSSH 陷阱）。
- **首批规划 Skills**：
  1. `precedence-and-matching`：first-match-wins、`Host *` 放文件末尾、`!` 取反、`Match` 块。
  2. `auth-and-keys`：`IdentityFile`、`IdentitiesOnly yes`、`AddKeysToAgent`、`UseKeychain`。
  3. `jump-and-proxy`：`ProxyJump` 优先、`ProxyCommand`、`%h/%p/%r/%n` 展开。
  4. `port-forwarding`：`LocalForward` / `RemoteForward` / `DynamicForward` 及多值累加。
  5. `connection-multiplexing`：`ControlMaster` / `ControlPath` / `ControlPersist` / `ServerAliveInterval`。
  6. `include-organization`：`Include` 路径解析规则（相对 `~/.ssh`）、条件 Include。
  7. `security-hardening`：`StrictHostKeyChecking`、`ForwardAgent` 风险边界、`0600` 权限要求。
  8. `macos-and-quirks`：`UseKeychain`、`IgnoreUnknown` 跨平台兼容。

#### 本地模型适配（LM Studio 优先）
- **端点与鉴权配置**：默认 `base_url = "http://127.0.0.1:1234/v1"`（LM Studio 默认端口），支持可选 Bearer Token（优先读取环境变量 `SSHSHIP_API_KEY` / `LM_API_TOKEN`，或配置文件 `api_key`），兼容 `llama-server` / Ollama / `mlx_lm.server`。
- **模型自动发现与过滤**：启动或设置页调用 `GET /v1/models` 列出当前已加载模型，自动过滤 embedding 类模型（如含 `embed` 的 ID），支持在 TUI 内热切换。
- **双档模型策略（已通过 Spike 5 验证）**：
  - 轻量快速模型（如 `thinkingmachines/inkling-2-mini`，4–10s）：原生支持并行 Tool Calling，适合日常查询与常规增改（System Prompt 需约束每轮按需调用 1–2 个相关 Skill 避免过度检索）；
  - 较强推理模型（如 `qwen/qwen3.8-27b`，6–17s）：适合复杂跳板机拓扑、排错分析与批量重构。
- **窄粒度 Tool 集合（只读 + 提议，禁止直接写盘）**：
  - 只读：`list_hosts`、`get_host_block`、`read_skill`、`inspect_effective_config`（封装 `ssh -G`）
  - 提议：`propose_upsert_host`、`propose_update_directives`、`propose_delete_host`、`propose_reorder_block`

### 2.3 `tui-app`：NSH 纯 Rust TUI 层
- 使用 `nsh init --template rust` 初始化，无 QuickJS 依赖，直接链接 `ssh-config-core` 与 `ssh-agent-core`。
- 布局规划（适配 Ghostty 等现代终端宽屏与窄屏）：
  - **主视图**：左侧 `Host 列表 + 模糊搜索`；右侧上下/Tab 切换 `配置详情 / 生效参数` 与 `AI 对话面板`；
  - **审批视图**：当 AI 产生变更提案时，弹出或切换至 `Unified Diff + ssh -G 校验结果 + [确认写入 / 拒绝修改]`。
- **架构逃生舱（Fallback Plan）**：若 Phase 0 验证发现 `nsh-platform-tui` 在 TTY 让渡（直连 `ssh`）或中文 IME 上存在短期无法绕过的框架限制，可保留 `ssh-config-core` 与 `ssh-agent-core` 不变，仅替换 `tui-app` 为原生 `ratatui + crossterm`（或采用外层 wrapper 进程处理 `ssh` 交接）。

## 3. 配置与数据目录约定

遵循 XDG 规范（macOS/Linux 统一）：
- 应用配置：`~/.config/sshship/config.toml`（LLM `base_url`、默认模型、SSH 配置文件路径、备份保留份数）。
- 自动备份：`~/.local/state/sshship/backups/`（权限 `0700`，备份文件 `0600`）。
- 目标维护文件：默认 `~/.ssh/config`（支持 `--config <path>` 覆盖，方便开发测试不污染真实配置）。
