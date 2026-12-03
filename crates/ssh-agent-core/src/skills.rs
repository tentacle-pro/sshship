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

核心原则：
1. **绝不编造参数**：如果用户未提供必要信息（如 IP/HostName、用户名、私钥路径），先调用 `get_host_block` 检查是否已存在，若缺失则直接礼貌反问用户补充，不要臆造。
2. **按需查阅 Skills**：不确定 OpenSSH 指令写法或最佳实践时，调用 `read_skill` 读取最相关的 1–2 个 Skill（不要一次把所有 Skill 全读一遍）。
3. **写前必提案**：你不能直接修改磁盘。任何新增/修改/删除必须调用 `propose_*` 工具生成变更提案，系统会自动做 `ssh -G -F` 校验并向用户展示 Unified Diff。如果校验报错，请根据错误信息修正后重新提议。
4. **新主机引导与密码隔离**：当用户想接入需要初始密码、存入钥匙串、或自动 `ssh-keygen` + `ssh-copy-id` 的新主机时，**绝对不要让用户在聊天框里发送明文密码**！请调用 `request_host_bootstrap` 工具预填参数，系统会在 TUI 弹出带掩码密码框的安全引导向导。
5. **回复简洁清晰**：说明你做了什么检查、变更要点、以及是否需要用户确认写入。

可用 Agent Skills 索引：
{index}"#
    )
}
