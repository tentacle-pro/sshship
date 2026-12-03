# sshship

[English](README.md) | 简体中文

一个**本地优先（Local-First）**、纯 Rust 编写的 `~/.ssh/config` 维护与连接 TUI 工具——基于 [`nsh-platform-tui`](https://nsh.dev) 构建，优先针对 **Ghostty** 终端打磨。

## 核心特性

- **替代 `sshs` 的启动器 + 配置透视**：实时模糊搜索 `~/.ssh/config`，按 `Enter` 直连系统 `ssh`（断开后默认回到 `sshship` 并保留完整对话上下文，加 `-e` 可用完即退），并在右侧 **CONFIG 属性窗** 实时预览选中主机的原始配置段（支持鼠标选中即复制）。
- **100% 本地隐私不出本机**：仅对接本机回环地址的 OpenAI 兼容推理服务（LM Studio、`llama-server`、MLX、omlx、Ollama），默认拦截非本机地址，私有拓扑、跳板机 IP、用户名与密钥路径绝不外泄。
- **9 份蒸馏自 `ssh_config(5)` 的 Agent Skills**：将 OpenSSH `man ssh_config`（OpenSSH 10.5p1 基准）蒸馏为 9 份按需加载的模块化 Markdown Skills（`skills/`）并在编译期嵌入单二进制，大幅降低本地小模型幻觉与 Token 消耗。
- **无损编辑与写前安全闭环**：
  - 字节级无损 CST 解析与写回，完整保留原有注释、空行、缩进、`Match` 块、`Include` 与多值指令（`IdentityFile`、`LocalForward` 等）。
  - 所有 AI 修改必须经过 **Unified Diff 预览 → `ssh -G -F` 真实校验 → 用户显式确认（`Ctrl+Y`）→ `0600` 时间戳备份 + 原子写回**，支持一键回滚。
- **macOS 原生钥匙串与新主机安全接入向导**：
  - 三级认证优先级：**本地私钥文件 → macOS 钥匙串（`security-framework` + `SSH_ASKPASS`）→ 终端交互输入**。
  - 按主机生成独立 `ed25519` 密钥并统一收纳在 `~/.config/sshship/keys/id_ed25519_<alias>`（不污染 `~/.ssh/`）、`ssh-copy-id` 部署公钥与掩码密码弹窗（`n` / `Ctrl+N` 新建主机、`e` 编辑选中主机，或由 AI 预填唤起——**明文密码绝不进入 AI 上下文**）。
  - 启动时自动对 `~/.ssh/`、`~/.ssh/config`、`~/.config/sshship/**` 及配置中引用的私钥文件做读写权限合规检查。
- **Ghostty Terminfo 一键同步**：内置 `[同步 Terminfo]`（`infocmp -x $TERM | ssh ... -- tic -x -`），一键消除登录 Ubuntu/Linux 主机时的 `xterm-ghostty` 终端警告。
- **中英文双语界面**：启动时自动识别 `LANG=zh_CN*` 切换中文，其余默认英文；也可随时点击底栏 `[中/EN]` 或按 `Ctrl+L` 即时切换。

## 安装方式

### Homebrew (macOS)

```bash
brew tap tentacle-pro/sshship https://github.com/tentacle-pro/sshship
brew trust tentacle-pro/sshship
brew install sshship
```

或安装最新 `main` 分支开发版：

```bash
brew install --HEAD tentacle-pro/sshship/sshship
```

### 源码安装（Cargo）

```bash
cargo install --git https://github.com/tentacle-pro/sshship --bin sshship
```

## 快速上手

```bash
sshship                     # 管理并连接 ~/.ssh/config（SSH 断开后回到 TUI）
sshship -e                  # SSH 断开后直接退出（sshs 风格）
sshship --config /tmp/demo  # 使用隔离的测试配置文件试玩
```

### 多后端配置（`~/.config/sshship/config.toml`）

首次运行会自动以 `0600` 权限生成模板，也可直接在 TUI 中按 **`Ctrl+P`** 图形化增删切换：

```toml
default_provider = "lm-studio"
exit_on_disconnect = false

[[providers]]
name = "lm-studio"
base_url = "http://127.0.0.1:1234/v1"
api_key_env = "LM_API_TOKEN"

[[providers]]
name = "llama-cpp"
base_url = "http://127.0.0.1:8080/v1"

[[providers]]
name = "omlx"
base_url = "http://127.0.0.1:8000/v1"
```

## 快捷键一览

| 快捷键 | 功能 |
| --- | --- |
| `Tab` | 在 `HOSTS` 列表与 `CHAT` 对话框之间切换焦点 |
| `Esc` | 从任意面板/输入框一键跳回 `HOSTS` |
| `j` / `k` / `↑` / `↓` | 上下选择主机（`HOSTS` 区） |
| `/` | 聚焦顶部主机搜索框（`HOSTS` 区） |
| `Enter` | 连接选中主机（`HOSTS` 区）/ 发送消息（`CHAT` 区） |
| `Shift+Enter` | 在 `CHAT` 输入框中换行 |
| `Ctrl+G` | 运行全量 OpenSSH 语法与配置体检（`ssh -G` + 缺失密钥 + `ProxyJump` 回环/缺失跳板检查） |
| `Ctrl+Y` / `Ctrl+N` | 确认写入或拒绝当前待审批的 AI 变更提案 |
| `Ctrl+N` / `n`（`HOSTS` 区） | 打开新建主机安全接入向导（Keychain + 独立 `ed25519` + `ssh-copy-id`，无待审提案时生效） |
| `e`（`HOSTS` 区） | 编辑选中主机配置与钥匙串 / 密钥设置（自动预填） |
| `Ctrl+P` | 打开本地模型 API 后端配置面板 |
| `Ctrl+L` | 切换中英文界面 |
| `Ctrl+R` | 从磁盘重新加载 `~/.ssh/config` |
| `Ctrl+Q` | 退出 `sshship` |

## 迁移到新电脑

只需将以下两项复制到新电脑即可“一窝端走”：
1. `~/.ssh/config`
2. 整个 `~/.config/sshship/` 目录（包含 `config.toml` 与 `keys/` 下所有由 `sshship` 管理的公私钥对）

*(若 `~/.ssh/` 下还有早年手工创建的其他私钥，一并带上即可。)*

复制到新电脑后，执行以下命令修复权限（`sshship` 启动时也会自动检查合规性）：

```bash
chmod 700 ~/.ssh ~/.config/sshship ~/.config/sshship/keys
chmod 600 ~/.ssh/config ~/.config/sshship/config.toml ~/.config/sshship/keys/*
chmod 644 ~/.config/sshship/keys/*.pub
```

> **提示**：保存在 macOS 本地钥匙串（`sshship.ssh.password`）中的密码不会随文件迁移（除非开启了 iCloud 钥匙串同步）。已部署独立密钥的主机可直接使用；仅靠密码登录的主机在新电脑首次连接时会提示输入一次密码。

## 仓库结构

- `crates/ssh-config-core`：无损 CST 解析与写回、块级编辑、Unified Diff、`ssh -G -F` 校验、备份与原子写回、macOS Keychain（`security-framework`）、独立 `ed25519` 引导与 Terminfo 同步。
- `crates/ssh-agent-core`：本机回环 OpenAI 兼容客户端、并行 Tool Calling 循环与编译期嵌入的 9 份 Agent Skills。
- `crates/tui-app`：纯 Rust 三栏自适应 TUI（`nsh-platform-tui` + `ratatui` + `crossterm`），Release 精简体积 ~15 MB。
- `skills/`：从 `ssh_config(5)` 蒸馏的 9 份模块化 Agent Skills。
- `docs/`：[PRD](docs/PRD.md)、[架构文档](docs/ARCHITECTURE.md)、[Phase 0 技术验证](docs/TECH_SPIKE.md) 与 [ssh_config 完全能力指南](docs/SSH_CONFIG_GUIDE.md)。

## 开源协议

基于 [Apache License 2.0](LICENSE) 开源。
