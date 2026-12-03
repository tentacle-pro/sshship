# skills/AGENTS.md

本目录存放从 OpenSSH `ssh_config(5)`（`man ssh_config`）蒸馏出的模块化 Agent Skills，供 `ssh-agent-core` 按需加载（渐进式披露），降低本地小模型幻觉与 Token 消耗。

## Skills 清单

| Skill 名称 | 文件 | 适用场景 |
| --- | --- | --- |
| `precedence-and-matching` | [precedence-and-matching.md](precedence-and-matching.md) | 优先匹配规则、`Host` 通配符、`!` 取反、`Host *` 位置、`Match` 块 |
| `auth-and-keys` | [auth-and-keys.md](auth-and-keys.md) | 私钥指定、`IdentitiesOnly`、Agent、Git 多账号 |
| `jump-and-proxy` | [jump-and-proxy.md](jump-and-proxy.md) | 跳板机 `ProxyJump` 串联、`ProxyCommand`、`%h/%p/%r` 占位符 |
| `port-forwarding` | [port-forwarding.md](port-forwarding.md) | 本地/远程/动态 SOCKS 端口转发及多值累加规则 |
| `connection-multiplexing` | [connection-multiplexing.md](connection-multiplexing.md) | `ControlMaster` 连接复用、断线保活 `ServerAliveInterval` |
| `include-organization` | [include-organization.md](include-organization.md) | `Include` 相对路径基准、通配符与条件引入 |
| `security-hardening` | [security-hardening.md](security-hardening.md) | 主机指纹校验、`ForwardAgent` 风险边界、`0600` 权限要求 |
| `macos-and-quirks` | [macos-and-quirks.md](macos-and-quirks.md) | macOS `UseKeychain`、`IgnoreUnknown`、Ghostty `TERM` 兼容 |

## 编写约束

- 每份 Skill 控制在 **300–500 tokens**，结论先行，禁止大段照抄手册原文。
- 所有指令名与合法取值必须与 OpenSSH `ssh_config(5)` 一致，修改后需通过 `ssh -G` 实测验证。
