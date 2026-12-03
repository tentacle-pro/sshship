# skills/AGENTS.md

本目录存放从 OpenSSH `ssh_config(5)`（`man ssh_config`，OpenSSH 10.5p1 基准）及 [docs/SSH_CONFIG_GUIDE.md](../docs/SSH_CONFIG_GUIDE.md) 蒸馏出的模块化 Agent Skills，供 `ssh-agent-core` 编译期嵌入与按需加载（渐进式披露）。

## Skills 清单（9 份）

| Skill 名称 | 文件 | 适用场景 |
| --- | --- | --- |
| `precedence-and-matching` | [precedence-and-matching.md](precedence-and-matching.md) | 优先匹配、`!` 纯取反陷阱、`Tag` + `Match` 条件引擎、Token & `${ENV}` |
| `auth-and-keys` | [auth-and-keys.md](auth-and-keys.md) | 私钥与 `.pub` 指向、`IdentitiesOnly`、`IdentityAgent`、`GSSAPIAuthentication no` |
| `jump-and-proxy` | [jump-and-proxy.md](jump-and-proxy.md) | 跳板机 `ProxyJump` 串联、`ProxyCommand`、`%h/%p/%r` 占位符 |
| `port-forwarding` | [port-forwarding.md](port-forwarding.md) | 端口转发、Unix Socket（`docker.sock`）、反向 SOCKS5 + `PermitRemoteOpen`、纯隧道模式 |
| `connection-multiplexing` | [connection-multiplexing.md](connection-multiplexing.md) | `ControlMaster`、`ServerAliveInterval`、`AddressFamily inet`、`ChannelTimeout` |
| `include-organization` | [include-organization.md](include-organization.md) | `Include` 相对路径基准、通配符与条件引入 |
| `security-hardening` | [security-hardening.md](security-hardening.md) | `StrictHostKeyChecking`、`HostKeyAlias`、老旧设备 `+algo` 隔离舱、`RefuseConnection` |
| `macos-and-quirks` | [macos-and-quirks.md](macos-and-quirks.md) | macOS `UseKeychain`、`IgnoreUnknown`、Ghostty `TERM=xterm-256color` 兼容 |
| `session-and-automation` | [session-and-automation.md](session-and-automation.md) | `Match sessiontype shell` + `tmux`（不破坏 `scp`/`rsync`）、`~C` 热转发、`LocalCommand`、`BatchMode` |

## 编写约束

- 每份 Skill 控制在 **350–550 tokens**，结论先行，禁止大段照抄手册原文。
- 所有指令名与合法取值必须与 OpenSSH `ssh_config(5)` 一致，修改后需通过 `ssh -G` 实测验证。
