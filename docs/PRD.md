# 产品需求文档（PRD）

> 状态：Draft v0.2 | 项目名：**`sshship`**（开源项目） | 许可协议：**Apache-2.0**

## 1. 背景与目标

开发者日常维护 `~/.ssh/config` 面临两个痛点：
1. **连接与检索**：主机一多，记忆别名、跳板机关系和 IP 成本高——`sshs` 很好地解决了 TUI 模糊搜索与快速直连，但它完全是**只读**工具。
2. **配置编写与排错**：OpenSSH `ssh_config(5)` 拥有上百个指令和隐蔽语义（如 **first-match-wins 优先匹配**、`Include` 路径解析、`ProxyJump` 串联、多值指令累加、macOS `UseKeychain`、`0600` 权限要求），手写易出错；直接问云端 AI 又存在**泄露公司内网拓扑、跳板机地址、用户名与私钥路径**的隐私风险。

本项目旨在打造一个**纯 Rust、本地优先（Local-First）的开源 TUI 工具**：
- **目标定位**：在通过关键技术验证的前提下，**同时替代 `sshs`**（既能检索直连，又能对话维护配置）。
- **核心卖点**：本地小模型 + 蒸馏自 `man ssh_config` 的 Agent Skills + 无损 Diff 审核写回，私有配置 100% 不出本机。

## 2. 目标用户与使用环境

- **目标用户**：经常在终端管理多台云主机、内网跳板机、开发机、Git 多账号的开发者与运维人员。
- **主力终端**：优先适配 **Ghostty**，同时兼顾 Kitty、WezTerm、Alacritty、tmux 等常见现代终端。
- **本地模型环境**：默认对接 **LM Studio**（如 `qwen/qwen3.8-27b`、`thinkingmachines/inkling-2-mini`），同时兼容任何 OpenAI 兼容本地服务（`llama-server`、Ollama、`mlx_lm.server`）。
- **运行平台**：MVP 优先支持 macOS（Apple Silicon），架构上保持 Linux 兼容。

## 3. 核心场景与功能需求

### 3.1 场景 A：像 `sshs` 一样浏览、搜索与直连（Connect）
- **主机列表与模糊搜索**：读取 `~/.ssh/config`（含 `Include`），按别名 / HostName / User / 注释标签实时模糊过滤。
- **生效配置透视**：选中主机时，支持查看其原始配置块与 OpenSSH 实际解析后的生效参数（基于 `ssh -G <alias>`）。
- **一键直连 SSH**：按 `Enter` 挂起或退出 TUI 并交由系统 `ssh` 接管终端交互会话（*依赖 Phase 0 TTY 让渡验证结论*）。

### 3.2 场景 B：自然语言对话维护配置（AI Maintain）
用户在 TUI 对话面板输入自然语言诉求，例如：
- *“新增一台叫 prod-db 的机器，通过 bastion-hk 跳板连接，IP 10.0.1.25，用户 deploy，私钥用 ~/.ssh/id_ed25519_prod，加上保活”*
- *“帮我检查为什么 git-work 这个 host 总是用错私钥”*
- *“给所有 staging-* 主机统一开启 ControlMaster 复用连接，不要影响其他主机”*

AI 助手的工作流：
1. 调用只读工具查看当前配置结构及 `ssh -G` 生效结果；
2. 按需加载蒸馏后的 `ssh_config` Agent Skills 核对指令语法与最佳实践；
3. 生成结构化变更提案（Proposal），**不直接写盘**；
4. 自动执行 `ssh -G -F <临时文件>` 校验语法合法性，并渲染 **Unified Diff 预览**；
5. 用户确认后执行**备份 + 原子写回**；拒绝则可继续对话修正。

### 3.3 场景 C：安全审计、备份与回滚（Safety & Undo）
- **无损修改**：保留用户原有的注释、空行、缩进风格、`Match` 块与 `Include` 文件结构。
- **自动备份**：每次写回前在指定备份目录生成带时间戳的快照，支持在 TUI 中一键回滚到上一版本。
- **权限与风险提示**：检测 `~/.ssh/config` 权限（提醒非 `0600` 风险）、检测 `Host *` 误置顶部、检测高危指令（如全局 `ForwardAgent yes` / `StrictHostKeyChecking no`）。

## 4. 非目标（Non-Goals for MVP）

- 不内置 SSH 客户端协议栈（仍复用系统 `ssh` 二进制）。
- 不做密钥生成/托管工具（不读取私钥文件内容，仅管理 `IdentityFile` 路径引用）。
- 不做云端同步或远程模型默认集成（MVP 专注本机模型，未来可扩展 BYOK 但默认关闭）。
- 不在 MVP 阶段做图形桌面窗口（保留 NSH 跨端架构潜力，但 MVP 聚焦 TUI）。

## 5. 里程碑规划

| 阶段 | 目标 | 关键交付物 |
| --- | --- | --- |
| **Phase 0（技术验证）** | 验证 NSH TUI + Ghostty + TTY 让渡 + LM Studio Tool Calling | `docs/TECH_SPIKE.md` 结论与最小可运行原型 |
| **Phase 1（核心引擎与 Skills）** | 无损解析写回引擎 + `ssh_config(5)` 蒸馏 Skills | `ssh-config-core`、`skills/`、完整单测 |
| **Phase 2（本地 AI 闭环）** | 接入 LM Studio 打通“对话 → 提案 → 校验 → Diff → 写回” | `ssh-agent-core` + CLI/TUI 端到端闭环 |
| **Phase 3（基础 TUI 与发布）** | 补齐 `sshs` 级搜索直连、AI 对话维护、Diff 审批写回、备份回滚与 Homebrew 分发 | `tui-app`（`sshship` 二进制）、README、Homebrew Formula |
| **Phase 3.5（Keychain 与新主机引导）** | 认证优先级链（私钥 → macOS Keychain → 终端输入）与新主机一键引导（独立 ed25519 密钥 + `ssh-copy-id` + 掩码密码弹窗，密码绝不进 AI 上下文） | `security-framework` 集成、`SSH_ASKPASS` 隐藏模式、引导弹窗与 AI 预填联动 |

## 6. 已确认决策与待定项

- **已确认**：
  - 项目名 & GitHub 仓库名：**`sshship`**（`tentacle-pro/sshship`）
  - 开源协议：**Apache-2.0**
  - MVP 写入范围：先简单处理，AI 新增与修改默认直接操作主文件 `~/.ssh/config`，不做多文件 `Include` 自动分组（后续版本再迭代）。
  - 认证与密钥策略（Phase 3.5）：
    - 认证优先级：`私钥文件` → `macOS Keychain`（原生 `security-framework` Crate，Service `sshship.ssh.password`，Account `<user>@<hostname>:<port>`，借助 OpenSSH 原生 `SSH_ASKPASS` 传密）→ `终端交互输入`。
    - 密钥策略：默认每台新主机生成**独立 ed25519 密钥**并统一存放在 `~/.config/sshship/keys/id_ed25519_<alias>`（不污染 `~/.ssh/`，方便按主机切分与整体迁移），启动时自动校验权限合规性。
    - 安全红线：明文密码**绝不进入 AI 对话上下文**；AI 仅负责预填主机参数并唤起 TUI 掩码密码弹窗。
- **待确认**：
  - AI 对话历史是否需要本地持久化（仅内存会话 vs 写入本地状态目录 `~/.local/state/sshship/`）。
