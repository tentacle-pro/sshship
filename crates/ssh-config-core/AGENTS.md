# crates/ssh-config-core/AGENTS.md

`ssh-config-core` 是 `sshship` 的纯 Rust 无损 SSH 配置核心引擎，**不得依赖任何 UI 或 LLM 库**。

## 模块职责

- `src/cst.rs`：无损 CST 解析器与序列化器（必须保证未修改文档 `parse -> to_config_string` 字节级完全一致）。
- `src/edit.rs`：块级编辑（`upsert_host`、`update_directives`、`delete_host`）、多值指令语义、`Host *` 优先级安全插入与静态审计。
- `src/diff.rs`：Unified Diff 生成，供 TUI 审批预览。
- `src/validator.rs`：调用系统 `ssh -G -F` 做真实 OpenSSH 语法与生效配置校验。
- `src/safe_io.rs`：权限检查（`0600`）、时间戳备份、同目录原子写回与回滚。
- `src/keychain.rs`：macOS 原生 `security-framework` Keychain 读写（Service `sshship.ssh.password`，Account `<user>@<hostname>:<port>`）。
- `src/bootstrap.rs`：3 级认证优先级解析（私钥文件 → Keychain → 终端交互）、独立 ed25519 密钥生成与 `SSH_ASKPASS` 无感 `ssh-copy-id`。
