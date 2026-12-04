//! Structured OpenAI Tool definitions and safe tool executor (read-only + proposal-only).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ssh_config_core::{
    AuditWarning, ConfigDocument, DirectiveSpec, diagnose_host_connection,
    diagnose_host_connection_str, expand_tilde, sshship_keys_dir, to_tilde_path,
    truncate_host_note, unified_diff, validate_config_str, validate_managed_key_name,
};

use crate::skills::{get_skill, skill_names};

/// A validated candidate key import into `~/.config/sshship/keys/<target_name>`.
/// Never copied until user confirms the proposal.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyImportProposal {
    pub source_path: String,
    pub target_name: String,
    pub target_path: String,
    pub target_tilde_path: String,
    pub has_pub: bool,
    pub overwrite: bool,
}

/// A validated candidate change to `~/.ssh/config` (and/or managed key imports).
/// Never written to disk until user confirms.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChangeProposal {
    pub summary: String,
    pub target_host: String,
    pub before_content: String,
    pub after_content: String,
    pub unified_diff: String,
    pub validation_ok: bool,
    pub validation_message: String,
    pub audit_warnings: Vec<AuditWarning>,
    #[serde(default)]
    pub key_imports: Vec<KeyImportProposal>,
}

/// Pre-filled parameters for the TUI secure host bootstrap wizard (password is NEVER included here).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootstrapPrefill {
    pub alias: String,
    pub hostname: String,
    pub port: String,
    pub user: String,
    pub proxy_jump: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub setup_ed25519_key: Option<bool>,
    #[serde(default)]
    pub save_to_keychain: Option<bool>,
}

/// Outcome of executing a single tool call.
#[derive(Debug, Clone)]
pub struct ToolExecution {
    pub output: String,
    pub ok: bool,
    pub proposal: Option<ChangeProposal>,
    pub bootstrap_prefill: Option<BootstrapPrefill>,
}

/// OpenAI-compatible JSON schemas for all tools available to the local LLM.
pub fn tool_definitions() -> Vec<Value> {
    let skills_enum: Vec<Value> = skill_names().into_iter().map(Value::from).collect();

    vec![
        json!({
            "type": "function",
            "function": {
                "name": "read_skill",
                "description": "按主题读取蒸馏后的 ssh_config(5) 知识技能文档（每轮按需读取最相关的 1-2 个）",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": {
                            "type": "string",
                            "enum": skills_enum
                        }
                    },
                    "required": ["name"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "list_hosts",
                "description": "列出当前 ~/.ssh/config 中所有 Host 块的摘要信息（别名、HostName、User、Port、ProxyJump 等）",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "get_host_block",
                "description": "读取指定 Host 别名在当前 ~/.ssh/config 中的原始配置块文本",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "alias": { "type": "string" }
                    },
                    "required": ["alias"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_effective_config",
                "description": "调用 OpenSSH `ssh -G -F` 查看指定 Host 实际解析后的最终生效参数（hostname, user, port, proxyjump, identityfile 等）",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "alias": { "type": "string" }
                    },
                    "required": ["alias"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "diagnose_host_connection",
                "description": "对指定 Host 执行只读非交互连接诊断：汇总 ssh -G 生效配置、显式 IdentityFile 存在性与权限(0600)、macOS 钥匙串密码存在状态(布尔值，绝不回传明文)、ProxyJump 跳板链与回环检测，以及受控 ssh -v BatchMode 握手关键日志。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "alias": { "type": "string", "description": "要诊断的主机别名" }
                    },
                    "required": ["alias"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "propose_upsert_host",
                "description": "提议新增或更新一个 Host 配置块（仅生成经 ssh -G 校验的 Diff 提案，不直接写盘）",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "alias": { "type": "string" },
                        "directives": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "key": { "type": "string" },
                                    "value": { "type": "string" }
                                },
                                "required": ["key", "value"]
                            }
                        },
                        "note": {
                            "type": "string",
                            "description": "可选主机备注（最多 50 个字符，写入 `# sshship:note ...` 注释并显示在主机列表连接串下方）"
                        }
                    },
                    "required": ["alias", "directives"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "propose_update_directives",
                "description": "对已存在的 Host 块更新或删除指定指令（仅生成经 ssh -G 校验的 Diff 提案，不直接写盘）",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "alias": { "type": "string" },
                        "set": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "key": { "type": "string" },
                                    "value": { "type": "string" }
                                },
                                "required": ["key", "value"]
                            }
                        },
                        "remove_keys": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "note": {
                            "type": "string",
                            "description": "可选更新主机备注（最多 50 个字符；传空字符串可清除备注）"
                        }
                    },
                    "required": ["alias"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "propose_delete_host",
                "description": "提议删除一个单模式的 Host 配置块（仅生成 Diff 提案，不直接写盘）",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "alias": { "type": "string" }
                    },
                    "required": ["alias"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "propose_import_key",
                "description": "提议将本机已有的 SSH 私钥文件（及同名 .pub 公钥）安全复制到 sshship 受管密钥目录 ~/.config/sshship/keys/<target_name>（确认后自动建 0700 目录并设 0600 权限）。仅生成提案，不直接写盘；目标仅允许受管目录内的单段安全文件名，禁止路径穿越。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "source_path": {
                            "type": "string",
                            "description": "已有源私钥路径（支持 ~/，例如 ~/.ssh/luzhua）"
                        },
                        "target_name": {
                            "type": "string",
                            "description": "目标文件名，仅允许单段文件名 [A-Za-z0-9._-]（例如 id_luzhua），最终路径固定为 ~/.config/sshship/keys/<target_name>"
                        },
                        "overwrite": {
                            "type": "boolean",
                            "description": "若目标受管密钥已存在是否允许覆盖，默认 false"
                        }
                    },
                    "required": ["source_path", "target_name"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "request_host_bootstrap",
                "description": "当用户需要接入新主机或为已有主机安全保存登录密码到 macOS 钥匙串、或按需生成独立 ed25519 密钥并 ssh-copy-id 部署公钥时调用。此工具会在 TUI 弹出带掩码密码框的安全向导并预填参数（绝不在此参数中传密码）。向导内各复选框均可由用户自由勾选或取消。",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "alias": { "type": "string", "description": "主机别名，如 prod-web" },
                        "hostname": { "type": "string", "description": "IP 或域名" },
                        "port": { "type": "string", "description": "SSH 端口，默认 22" },
                        "user": { "type": "string", "description": "登录用户名" },
                        "proxy_jump": { "type": "string", "description": "可选跳板机别名" },
                        "note": { "type": "string", "description": "可选主机备注（最多 50 个字符）" },
                        "setup_ed25519_key": { "type": "boolean", "description": "是否默认勾选生成独立 ed25519 密钥并 ssh-copy-id；若用户明确只想把密码存入钥匙串而不生成密钥，请传 false" },
                        "save_to_keychain": { "type": "boolean", "description": "是否默认勾选将密码存入 macOS 钥匙串；若用户明确表示不要保存密码到钥匙串，请传 false" }
                    },
                    "required": ["alias", "hostname", "user"]
                }
            }
        }),
    ]
}

/// Execute a tool call against `current_content` (and optional existing proposal base).
pub fn execute_tool(name: &str, raw_args: &str, base_content: &str) -> ToolExecution {
    execute_tool_with_context(name, raw_args, base_content, None, &[])
}

/// Execute a tool call with awareness of pending managed key import destinations so
/// `MISSING_IDENTITY_FILE` warnings are not raised for keys queued in the same proposal.
pub fn execute_tool_with_pending_keys(
    name: &str,
    raw_args: &str,
    base_content: &str,
    pending_key_paths: &[PathBuf],
) -> ToolExecution {
    execute_tool_with_context(name, raw_args, base_content, None, pending_key_paths)
}

/// Execute a tool call with optional on-disk `config_path` context and pending key import paths.
pub fn execute_tool_with_context(
    name: &str,
    raw_args: &str,
    base_content: &str,
    config_path: Option<&Path>,
    pending_key_paths: &[PathBuf],
) -> ToolExecution {
    let args: Value = match serde_json::from_str(if raw_args.trim().is_empty() {
        "{}"
    } else {
        raw_args
    }) {
        Ok(v) => v,
        Err(e) => {
            return ToolExecution {
                output: format!("工具参数 JSON 解析失败: {e}"),
                ok: false,
                proposal: None,
                bootstrap_prefill: None,
            };
        }
    };

    match name {
        "read_skill" => {
            let Some(skill_name) = args.get("name").and_then(Value::as_str) else {
                return err_exec("缺少参数 `name`");
            };
            match get_skill(skill_name) {
                Some(entry) => ok_exec(entry.content.to_string()),
                None => err_exec(format!("未找到名为 `{skill_name}` 的 Skill")),
            }
        }
        "list_hosts" => {
            let doc = ConfigDocument::parse(base_content);
            let hosts = doc.list_hosts();
            let warnings = doc.audit_warnings();
            let out = json!({
                "hosts": hosts,
                "audit_warnings": warnings,
            });
            ok_exec(serde_json::to_string_pretty(&out).unwrap_or_default())
        }
        "get_host_block" => {
            let Some(alias) = args.get("alias").and_then(Value::as_str) else {
                return err_exec("缺少参数 `alias`");
            };
            let doc = ConfigDocument::parse(base_content);
            let blocks = doc.get_host_blocks(alias);
            if blocks.is_empty() {
                ok_exec(format!("未找到 Host `{alias}` 的配置块。"))
            } else {
                ok_exec(blocks.join("\n\n"))
            }
        }
        "inspect_effective_config" => {
            let Some(alias) = args.get("alias").and_then(Value::as_str) else {
                return err_exec("缺少参数 `alias`");
            };
            match validate_config_str(base_content, alias) {
                Ok(eff) => {
                    let summary = json!({
                        "host": eff.host,
                        "hostname": eff.first("hostname"),
                        "user": eff.first("user"),
                        "port": eff.first("port"),
                        "proxyjump": eff.first("proxyjump"),
                        "proxycommand": eff.first("proxycommand"),
                        "identityfile": eff.all("identityfile"),
                        "identitiesonly": eff.first("identitiesonly"),
                        "forwardagent": eff.first("forwardagent"),
                        "controlmaster": eff.first("controlmaster"),
                        "controlpath": eff.first("controlpath"),
                        "serveraliveinterval": eff.first("serveraliveinterval"),
                        "stricthostkeychecking": eff.first("stricthostkeychecking"),
                    });
                    ok_exec(serde_json::to_string_pretty(&summary).unwrap_or_default())
                }
                Err(e) => err_exec(format!("ssh -G 执行失败: {e}")),
            }
        }
        "diagnose_host_connection" => {
            let Some(alias) = args
                .get("alias")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return err_exec("缺少参数 `alias`");
            };
            let diagnosis = match config_path {
                Some(path) if path.exists() => diagnose_host_connection(path, alias),
                _ => diagnose_host_connection_str(base_content, alias, true),
            };
            ok_exec(serde_json::to_string_pretty(&diagnosis).unwrap_or_default())
        }
        "propose_upsert_host" => {
            let Some(alias) = args.get("alias").and_then(Value::as_str) else {
                return err_exec("缺少参数 `alias`");
            };
            let directives: Vec<DirectiveSpec> = match args
                .get("directives")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
            {
                Ok(Some(d)) => d,
                Ok(None) => return err_exec("缺少参数 `directives`"),
                Err(e) => return err_exec(format!("`directives` 格式错误: {e}")),
            };
            let mut doc = ConfigDocument::parse(base_content);
            if let Err(e) = doc.upsert_host(alias, &directives) {
                return err_exec(e.to_string());
            }
            if let Some(raw_note) = args.get("note").and_then(Value::as_str) {
                if let Err(e) = doc.set_host_note(alias, Some(raw_note)) {
                    return err_exec(e.to_string());
                }
            }
            build_proposal(
                format!("新增/更新 Host `{alias}`"),
                alias,
                base_content,
                &doc,
                pending_key_paths,
            )
        }
        "propose_update_directives" => {
            let Some(alias) = args.get("alias").and_then(Value::as_str) else {
                return err_exec("缺少参数 `alias`");
            };
            let set: Vec<DirectiveSpec> = match args
                .get("set")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
            {
                Ok(Some(v)) => v,
                Ok(None) => Vec::new(),
                Err(e) => return err_exec(format!("`set` 格式错误: {e}")),
            };
            let remove_keys: Vec<String> = match args
                .get("remove_keys")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
            {
                Ok(Some(v)) => v,
                Ok(None) => Vec::new(),
                Err(e) => return err_exec(format!("`remove_keys` 格式错误: {e}")),
            };
            let mut doc = ConfigDocument::parse(base_content);
            if let Err(e) = doc.update_directives(alias, &set, &remove_keys) {
                return err_exec(e.to_string());
            }
            if let Some(raw_note) = args.get("note").and_then(Value::as_str) {
                let note_opt = if raw_note.trim().is_empty() {
                    None
                } else {
                    Some(raw_note)
                };
                if let Err(e) = doc.set_host_note(alias, note_opt) {
                    return err_exec(e.to_string());
                }
            }
            build_proposal(
                format!("更新 Host `{alias}` 指令"),
                alias,
                base_content,
                &doc,
                pending_key_paths,
            )
        }
        "propose_delete_host" => {
            let Some(alias) = args.get("alias").and_then(Value::as_str) else {
                return err_exec("缺少参数 `alias`");
            };
            let mut doc = ConfigDocument::parse(base_content);
            if let Err(e) = doc.delete_host(alias) {
                return err_exec(e.to_string());
            }
            build_proposal(
                format!("删除 Host `{alias}`"),
                "localhost",
                base_content,
                &doc,
                pending_key_paths,
            )
        }
        "propose_import_key" => {
            let Some(raw_source) = args.get("source_path").and_then(Value::as_str) else {
                return err_exec("缺少参数 `source_path`");
            };
            let Some(raw_target_name) = args.get("target_name").and_then(Value::as_str) else {
                return err_exec("缺少参数 `target_name`");
            };
            let overwrite = args
                .get("overwrite")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let safe_name = match validate_managed_key_name(raw_target_name) {
                Ok(name) => name,
                Err(e) => return err_exec(format!("非法目标密钥文件名: {e}")),
            };

            let expanded_src = expand_tilde(raw_source.trim());
            if !expanded_src.is_file() {
                return err_exec(format!(
                    "源私钥文件不存在或不是普通文件: {}（展开路径: {}）。请向用户确认正确的私钥路径。",
                    raw_source.trim(),
                    expanded_src.display()
                ));
            }

            let target_path = sshship_keys_dir().join(&safe_name);
            if target_path.exists() && !overwrite {
                return err_exec(format!(
                    "受管密钥已存在: {}（若确实需要覆盖，请向用户确认后传入 overwrite=true）。",
                    to_tilde_path(&target_path)
                ));
            }

            let source_pub = PathBuf::from(format!("{}.pub", expanded_src.display()));
            let has_pub = source_pub.is_file();
            let target_tilde = to_tilde_path(&target_path);

            let key_import = KeyImportProposal {
                source_path: expanded_src.display().to_string(),
                target_name: safe_name.clone(),
                target_path: target_path.display().to_string(),
                target_tilde_path: target_tilde.clone(),
                has_pub,
                overwrite,
            };

            let doc = ConfigDocument::parse(base_content);
            let mut all_pending = pending_key_paths.to_vec();
            all_pending.push(target_path.clone());
            let audit_warnings = doc.audit_warnings_with_pending_keys(&all_pending);

            let summary = format!(
                "导入私钥 {} -> {}",
                to_tilde_path(&expanded_src),
                target_tilde
            );
            let validation_message = format!(
                "密钥导入预检通过（确认后将自动创建 0700 目录并复制为 0600 权限{}）",
                if has_pub { "，含 .pub 公钥" } else { "" }
            );

            let proposal = ChangeProposal {
                summary,
                target_host: "localhost".to_string(),
                before_content: base_content.to_string(),
                after_content: base_content.to_string(),
                unified_diff: String::new(),
                validation_ok: true,
                validation_message: validation_message.clone(),
                audit_warnings: audit_warnings.clone(),
                key_imports: vec![key_import.clone()],
            };

            let output = json!({
                "proposal_created": true,
                "key_import": key_import,
                "target_identity_file": target_tilde,
                "validation_ok": true,
                "validation_message": validation_message,
                "note": "已将私钥复制操作加入待确认提案（尚未实际复制到磁盘，需用户按 Ctrl+Y 确认后执行）。如果你还需要配置 Host，请接着调用 propose_upsert_host 并将 IdentityFile 设为 target_identity_file。"
            });

            ToolExecution {
                output: serde_json::to_string_pretty(&output).unwrap_or_default(),
                ok: true,
                proposal: Some(proposal),
                bootstrap_prefill: None,
            }
        }
        "request_host_bootstrap" => {
            let Some(alias) = args.get("alias").and_then(Value::as_str) else {
                return err_exec("缺少参数 `alias`");
            };
            let Some(hostname) = args.get("hostname").and_then(Value::as_str) else {
                return err_exec("缺少参数 `hostname`");
            };
            let Some(user) = args.get("user").and_then(Value::as_str) else {
                return err_exec("缺少参数 `user`");
            };
            let port = args
                .get("port")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("22")
                .to_string();
            let proxy_jump = args
                .get("proxy_jump")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned);
            let note = args
                .get("note")
                .and_then(Value::as_str)
                .map(truncate_host_note)
                .filter(|s| !s.is_empty());
            let setup_ed25519_key = args.get("setup_ed25519_key").and_then(Value::as_bool);
            let save_to_keychain = args.get("save_to_keychain").and_then(Value::as_bool);

            let prefill = BootstrapPrefill {
                alias: alias.to_string(),
                hostname: hostname.to_string(),
                port,
                user: user.to_string(),
                proxy_jump,
                note,
                setup_ed25519_key,
                save_to_keychain,
            };
            ToolExecution {
                output: serde_json::json!({
                    "wizard_opened": true,
                    "prefill": prefill,
                    "note": "已在 TUI 中弹出安全引导向导并预填好上述参数。请告知用户在掩码密码框中输入密码，并在表单中按需勾选或取消『存入 macOS 钥匙串』、『生成独立 ed25519 密钥并 ssh-copy-id』、『同步 Terminfo』等选项，提交后系统仅会执行用户实际勾选的操作（切勿声称必然会生成密钥或写入 UseKeychain）。"
                })
                .to_string(),
                ok: true,
                proposal: None,
                bootstrap_prefill: Some(prefill),
            }
        }
        other => err_exec(format!("未知工具 `{other}`")),
    }
}

fn build_proposal(
    summary: String,
    sample_host: &str,
    before_content: &str,
    after_doc: &ConfigDocument,
    pending_key_paths: &[PathBuf],
) -> ToolExecution {
    let after_content = after_doc.to_config_string();
    let diff = unified_diff(before_content, &after_content, "ssh/config");
    let audit_warnings = after_doc.audit_warnings_with_pending_keys(pending_key_paths);

    let (validation_ok, validation_message) = match validate_config_str(&after_content, sample_host)
    {
        Ok(eff) => (
            true,
            format!(
                "ssh -G 校验通过 (hostname={}, user={}, port={})",
                eff.first("hostname").unwrap_or("-"),
                eff.first("user").unwrap_or("-"),
                eff.first("port").unwrap_or("22"),
            ),
        ),
        Err(e) => (false, format!("ssh -G 校验失败: {e}")),
    };

    let proposal = ChangeProposal {
        summary,
        target_host: sample_host.to_string(),
        before_content: before_content.to_string(),
        after_content,
        unified_diff: diff.clone(),
        validation_ok,
        validation_message: validation_message.clone(),
        audit_warnings: audit_warnings.clone(),
        key_imports: Vec::new(),
    };

    let output = json!({
        "proposal_created": true,
        "validation_ok": validation_ok,
        "validation_message": validation_message,
        "audit_warnings": audit_warnings,
        "unified_diff": diff,
        "note": if validation_ok {
            "提案已生成并等待用户在 TUI 中确认写入，请简洁向用户说明本次变更。"
        } else {
            "OpenSSH 校验未通过，请根据 validation_message 修正指令后重新调用 propose_* 工具。"
        }
    });

    ToolExecution {
        output: serde_json::to_string_pretty(&output).unwrap_or_default(),
        ok: validation_ok,
        proposal: Some(proposal),
        bootstrap_prefill: None,
    }
}

fn ok_exec(output: String) -> ToolExecution {
    ToolExecution {
        output,
        ok: true,
        proposal: None,
        bootstrap_prefill: None,
    }
}

fn err_exec(msg: impl Into<String>) -> ToolExecution {
    ToolExecution {
        output: msg.into(),
        ok: false,
        proposal: None,
        bootstrap_prefill: None,
    }
}
