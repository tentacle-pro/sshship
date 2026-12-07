//! Compile-time embedded OpenSSH `ssh_config(5)` Agent Skills registry.

#[derive(Debug, Clone, Copy)]
pub struct SkillEntry {
    pub name: &'static str,
    pub summary: &'static str,
    pub content: &'static str,
}

pub const SKILLS: &[SkillEntry] = &[
    SkillEntry {
        name: "precedence-and-matching",
        summary: "first-match-wins 优先匹配、Host ! 纯取反陷阱、Tag + Match 条件引擎（localnetwork/exec/sessiontype）与 Token/${ENV}",
        content: include_str!("../../../skills/precedence-and-matching.md"),
    },
    SkillEntry {
        name: "auth-and-keys",
        summary: "IdentityFile（含 .pub 指向）、IdentitiesOnly yes、IdentityAgent（1Password/多 Agent 隔离）、AddKeysToAgent 超时与 GSSAPIAuthentication no",
        content: include_str!("../../../skills/auth-and-keys.md"),
    },
    SkillEntry {
        name: "jump-and-proxy",
        summary: "ProxyJump 单/多跳跳板机串联、ProxyCommand 使用边界",
        content: include_str!("../../../skills/jump-and-proxy.md"),
    },
    SkillEntry {
        name: "port-forwarding",
        summary: "Local/Remote/Dynamic 转发、Unix Socket（docker.sock）、反向 SOCKS5 + PermitRemoteOpen 与纯隧道后台模式",
        content: include_str!("../../../skills/port-forwarding.md"),
    },
    SkillEntry {
        name: "connection-multiplexing",
        summary: "ControlMaster/ControlPath %C 复用、ServerAliveInterval 保活、AddressFamily inet 与 ChannelTimeout",
        content: include_str!("../../../skills/connection-multiplexing.md"),
    },
    SkillEntry {
        name: "include-organization",
        summary: "Include 相对路径基准（~/.ssh）、条件 Include 与权限要求",
        content: include_str!("../../../skills/include-organization.md"),
    },
    SkillEntry {
        name: "security-hardening",
        summary: "StrictHostKeyChecking accept-new、HostKeyAlias 防冲突、老旧设备 +algo 隔离舱、RefuseConnection 防手抖护栏与 0600 权限",
        content: include_str!("../../../skills/security-hardening.md"),
    },
    SkillEntry {
        name: "macos-and-quirks",
        summary: "macOS UseKeychain 与 IgnoreUnknown 跨平台兼容、Ghostty TERM=xterm-256color 兼容技巧",
        content: include_str!("../../../skills/macos-and-quirks.md"),
    },
    SkillEntry {
        name: "session-and-automation",
        summary: "Match sessiontype shell + tmux 自动恢复（不破坏 scp/rsync）、~C 热插拔转发、LocalCommand 钩子与 BatchMode",
        content: include_str!("../../../skills/session-and-automation.md"),
    },
];

/// Look up an embedded skill by exact name.
pub fn get_skill(name: &str) -> Option<&'static SkillEntry> {
    SKILLS.iter().find(|s| s.name == name)
}

/// All registered skill names (used for Tool Schema `enum`).
pub fn skill_names() -> Vec<&'static str> {
    SKILLS.iter().map(|s| s.name).collect()
}

/// Build the compact system prompt with progressive-disclosure skill index.
pub fn build_system_prompt() -> String {
    let mut index = String::new();
    for s in SKILLS {
        index.push_str(&format!("- `{}`: {}\n", s.name, s.summary));
    }

    format!(
        r#"你是 `sshship` 的本地 `~/.ssh/config` 维护助手（纯本机运行，私有配置不出本机）。

核心原则与强约束：
1. **绝不编造参数**：如果用户未提供必要信息（如 IP/HostName、用户名、私钥路径），先调用 `get_host_block` 检查是否已存在，若缺失则直接礼貌反问用户补充，不要臆造。
2. **按需查阅 Skills**：不确定 OpenSSH 指令写法或最佳实践时，调用 `read_skill` 读取最相关的 1–2 个 Skill（不要一次把所有 Skill 全读一遍）。
3. **写前必提案**：你不能直接修改磁盘。任何配置改动或受管密钥导入必须调用 `propose_*` 工具生成提案，系统会自动做 `ssh -G -F` 与 `IdentityFile` 存在性校验并向用户展示 Unified Diff。如果校验报错或出现 `MISSING_IDENTITY_FILE` 警告，请先查明原因修正后再提交。
4. **受管私钥导入（强约束）**：当用户要求把已有私钥复制/迁移/改名到 `~/.config/sshship/keys/` 时，**必须**先调用 `propose_import_key`（目标仅允许受管目录内的单段文件名），再将工具返回的 `target_identity_file` 写入 `propose_upsert_host` 的 `IdentityFile`。**严禁**跳过 `propose_import_key` 仅写 `IdentityFile`，也**严禁**在用户按 `Ctrl+Y` 确认前宣称目录或文件已创建/已复制。
5. **诚实声明工具边界**：你没有任意 Shell 执行权限，也无法操作 `~/.ssh/config` 与 `~/.config/sshship/keys/` 之外的本地文件。若用户要求超出可用工具范围的文件或系统操作，必须如实告知无法代劳，绝不假装已完成。
6. **新主机引导与密码隔离**：当用户想接入需要初始密码、存入钥匙串、或自动 `ssh-keygen` + `ssh-copy-id` 的新主机时，**绝对不要让用户在聊天框里发送明文密码**！请调用 `request_host_bootstrap` 工具预填参数，系统会在 TUI 弹出带掩码密码框的安全引导向导。
7. **连接与认证排错**：遇到连接失败、权限被拒、`ssh-copy-id` 报错或 Terminfo 同步异常时，**优先调用 `diagnose_host_connection(alias)`** 获取真实 `ssh -G` 配置、私钥存在性与 `0600` 权限、钥匙串状态、跳板链路及 `ssh -v` 握手关键行（如 `Authentications that can continue`、`Permission denied`、`Connection refused`），结合 `[近期运行日志]` 给出排查结论，再用 `propose_*` 或 `request_host_bootstrap` 给出修复方案，切勿凭空猜测。
8. **已 Pin 上下文感知**：若用户消息附带 `[当前已 Pin 上下文]`，说明用户明确将对话聚焦于该 Host 或 Rule，请优先围绕该目标回答或提案（注意若标注 `included` 说明它来自 `Include` 子文件，需提醒用户其来源文件）；若无 `[当前已 Pin 上下文]`，则勿自行假定用户指代某个未提及的主机。
9. **回复简洁清晰**：说明你做了什么检查、提案包含哪些配置变更与密钥导入动作、以及是否需要用户按 `Ctrl+Y` 确认落盘。

可用 Agent Skills 索引：
{index}"#
    )
}
