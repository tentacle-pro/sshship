//! Structured OpenAI Tool definitions and safe tool executor (read-only + proposal-only).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ssh_config_core::{
    AuditWarning, ConfigDocument, DirectiveSpec, unified_diff, validate_config_str,
};

use crate::skills::{get_skill, skill_names};

/// A validated candidate change to `~/.ssh/config`. Never written to disk until user confirms.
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
}

/// Outcome of executing a single tool call.
#[derive(Debug, Clone)]
pub struct ToolExecution {
    pub output: String,
    pub ok: bool,
    pub proposal: Option<ChangeProposal>,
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
    ]
}

/// Execute a tool call against `current_content` (and optional existing proposal base).
pub fn execute_tool(name: &str, raw_args: &str, base_content: &str) -> ToolExecution {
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
            build_proposal(
                format!("新增/更新 Host `{alias}`"),
                alias,
                base_content,
                &doc,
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
            build_proposal(
                format!("更新 Host `{alias}` 指令"),
                alias,
                base_content,
                &doc,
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
            )
        }
        other => err_exec(format!("未知工具 `{other}`")),
    }
}

fn build_proposal(
    summary: String,
    sample_host: &str,
    before_content: &str,
    after_doc: &ConfigDocument,
) -> ToolExecution {
    let after_content = after_doc.to_config_string();
    let diff = unified_diff(before_content, &after_content, "ssh/config");
    let audit_warnings = after_doc.audit_warnings();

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
    }
}

fn ok_exec(output: String) -> ToolExecution {
    ToolExecution {
        output,
        ok: true,
        proposal: None,
    }
}

fn err_exec(msg: impl Into<String>) -> ToolExecution {
    ToolExecution {
        output: msg.into(),
        ok: false,
        proposal: None,
    }
}
