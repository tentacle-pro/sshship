//! Background Tokio worker hosting `AgentSession`, provider persistence, and config I/O.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use ssh_agent_core::{AgentEvent, AgentSession, BootstrapPrefill, ChangeProposal, LlmConfig, OpenAiClient};
use ssh_config_core::{
    ConfigDocument, DirectiveSpec, HostSummary, KeyGenOutcome, KeyRenameOutcome,
    ResolvedConfigView, audit_startup_permissions, check_config_full,
    copy_public_key_with_askpass, delete_password, ensure_ed25519_key, expand_tilde, has_password,
    inspect_effective_config, keychain_account, list_backups, rename_or_copy_managed_key,
    restore_backup, sanitize_alias_for_key, set_password, sshship_keys_dir, sync_terminfo,
    write_config_safely,
};

use crate::cli::CliOptions;
use crate::config::{AppConfig, ProviderProfile, save_config};
use crate::i18n::{Lang, current_lang, t};

#[derive(Debug, Clone)]
pub struct BootstrapRequest {
    pub original_alias: Option<String>,
    pub alias: String,
    pub hostname: String,
    pub port: String,
    pub user: String,
    pub proxy_jump: Option<String>,
    pub note: String,
    pub password: String,
    pub save_to_keychain: bool,
    pub setup_ed25519_key: bool,
    pub sync_terminfo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAuthInfo {
    pub alias: String,
    pub keychain_account: Option<String>,
    pub has_keychain_password: bool,
    pub explicit_key: Option<String>,
    pub explicit_key_exists: bool,
}

#[derive(Debug)]
pub enum WorkerCmd {
    SwitchProvider(usize),
    SaveProviders {
        providers: Vec<ProviderProfile>,
        active_idx: usize,
    },
    BootstrapHost(BootstrapRequest),
    SyncTerminfo(String),
    DiscoverModels,
    SelectModel(String),
    SendMessage {
        text: String,
        pinned_context: Option<String>,
    },
    ConfirmProposal,
    RejectProposal,
    ReloadConfig,
    CheckConfig,
    QueryHostAuth(String),
    RecordRuntimeEvent(String),
    #[allow(dead_code)]
    RollbackLatest,
}

#[derive(Debug, Clone)]
pub enum WorkerEvent {
    ProvidersUpdated {
        providers: Vec<ProviderProfile>,
        active_idx: usize,
    },
    ProviderChanged {
        provider_name: String,
        provider_idx: usize,
        connected: bool,
        models: Vec<String>,
        active_model: String,
    },
    ModelsLoaded {
        models: Vec<String>,
        active: String,
    },
    ConfigLoaded {
        hosts: Vec<HostSummary>,
        resolved_view: ResolvedConfigView,
        raw_content: String,
        audit_lines: Vec<String>,
        perm_warning: Option<String>,
    },
    BootstrapOpened(BootstrapPrefill),
    HostAuthStatus(HostAuthInfo),
    AssistantReply(String),
    ToolLog(String),
    SystemLog(String),
    SuccessLog(String),
    Busy(bool),
    ProposalChanged(Option<ChangeProposal>),
    ProposalWritten {
        hosts: Vec<HostSummary>,
        resolved_view: ResolvedConfigView,
        raw_content: String,
        backup_note: String,
    },
    DiagnosableError {
        message: String,
        alias: Option<String>,
    },
    Error(String),
}

pub struct WorkerHandle {
    pub tx: Sender<WorkerCmd>,
    pub rx: Receiver<WorkerEvent>,
}

pub fn spawn_worker(opts: CliOptions) -> WorkerHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let (evt_tx, evt_rx) = mpsc::channel::<WorkerEvent>();

    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("failed to build tokio runtime");

        rt.block_on(worker_loop(opts, cmd_rx, evt_tx));
    });

    WorkerHandle {
        tx: cmd_tx,
        rx: evt_rx,
    }
}

fn build_client_for_provider(p: &ProviderProfile) -> Result<OpenAiClient, String> {
    let llm_cfg = LlmConfig {
        base_url: p.base_url.clone(),
        api_key: p.resolved_api_key(),
        model: p.default_model.clone().unwrap_or_default(),
        allow_remote: false,
    };
    OpenAiClient::new(llm_cfg).map_err(|e| e.to_string())
}

async fn worker_loop(opts: CliOptions, cmd_rx: Receiver<WorkerCmd>, evt_tx: Sender<WorkerEvent>) {
    if let Some(warn) = &opts.config_warning {
        let _ = evt_tx.send(WorkerEvent::Error(warn.clone()));
    }

    let initial_content = read_config_or_empty(&opts.config_path);
    let app_cfg_dir = opts
        .app_config_path
        .parent()
        .unwrap_or_else(|| Path::new("."));
    emit_config_snapshot(&opts.config_path, app_cfg_dir, &initial_content, &evt_tx);

    let mut providers = opts.providers.clone();
    let mut active_idx = opts.active_provider_idx;

    let initial_client = build_client_for_provider(&providers[active_idx]).unwrap_or_else(|_| {
        OpenAiClient::new(LlmConfig::default()).expect("default localhost client is valid")
    });

    let mut session = AgentSession::new(initial_client, opts.config_path.clone(), initial_content);
    let mut discovered_models: Vec<String> = Vec::new();

    discover_and_select(
        &mut session,
        &mut discovered_models,
        &providers[active_idx],
        active_idx,
        &evt_tx,
    )
    .await;

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            WorkerCmd::SwitchProvider(new_idx) => {
                if let Some(profile) = providers.get(new_idx).cloned() {
                    let new_cfg = AppConfig {
                        default_provider: profile.name.clone(),
                        ssh_config_path: opts.saved_ssh_config_path.clone(),
                        exit_on_disconnect: opts.exit_on_disconnect,
                        providers: providers.clone(),
                    };
                    if let Err(e) = save_config(&opts.app_config_path, &new_cfg) {
                        let _ = evt_tx.send(WorkerEvent::Error(e));
                    } else {
                        let _ = evt_tx.send(WorkerEvent::ProvidersUpdated {
                            providers: providers.clone(),
                            active_idx: new_idx,
                        });
                    }
                    switch_to_provider(
                        &mut session,
                        &mut discovered_models,
                        &profile,
                        new_idx,
                        &mut active_idx,
                        &evt_tx,
                    )
                    .await;
                }
            }
            WorkerCmd::SaveProviders {
                providers: next_providers,
                active_idx: next_idx,
            } => {
                if next_providers.is_empty() {
                    let _ = evt_tx.send(WorkerEvent::Error(
                        t(
                            "At least one provider profile is required.",
                            "至少需要保留一个后端配置。",
                        )
                        .to_string(),
                    ));
                    continue;
                }
                let safe_idx = next_idx.min(next_providers.len() - 1);
                let default_provider = next_providers[safe_idx].name.clone();
                let new_cfg = AppConfig {
                    default_provider,
                    ssh_config_path: opts.saved_ssh_config_path.clone(),
                    exit_on_disconnect: opts.exit_on_disconnect,
                    providers: next_providers.clone(),
                };
                match save_config(&opts.app_config_path, &new_cfg) {
                    Ok(()) => {
                        providers = next_providers;
                        let _ = evt_tx.send(WorkerEvent::ProvidersUpdated {
                            providers: providers.clone(),
                            active_idx: safe_idx,
                        });
                        let msg = match current_lang() {
                            Lang::Zh => format!("已保存后端配置至 {}", opts.app_config_path.display()),
                            Lang::En => format!(
                                "Saved provider config to {}",
                                opts.app_config_path.display()
                            ),
                        };
                        let _ = evt_tx.send(WorkerEvent::SuccessLog(msg));
                        let profile = providers[safe_idx].clone();
                        switch_to_provider(
                            &mut session,
                            &mut discovered_models,
                            &profile,
                            safe_idx,
                            &mut active_idx,
                            &evt_tx,
                        )
                        .await;
                    }
                    Err(e) => {
                        let _ = evt_tx.send(WorkerEvent::Error(e));
                    }
                }
            }
            WorkerCmd::BootstrapHost(req) => {
                run_host_bootstrap(&opts, &mut session, req, &evt_tx);
            }
            WorkerCmd::SyncTerminfo(alias) => {
                if let Ok(exe) = std::env::current_exe() {
                    let start_msg = match current_lang() {
                        Lang::Zh => format!("正在同步本地 Terminfo 至 `{alias}` ..."),
                        Lang::En => format!("Syncing local Terminfo to `{alias}` ..."),
                    };
                    let _ = evt_tx.send(WorkerEvent::SystemLog(start_msg));
                    match sync_terminfo(&opts.config_path, &alias, &exe) {
                        Ok(term) => {
                            let ok_msg = match current_lang() {
                                Lang::Zh => format!("已同步 `{term}` terminfo 至 `{alias}`（~/.terminfo）"),
                                Lang::En => format!("Synced `{term}` terminfo to `{alias}` (~/.terminfo)"),
                            };
                            let _ = evt_tx.send(WorkerEvent::SuccessLog(ok_msg));
                        }
                        Err(e) => {
                            session.record_runtime_event(&format!(
                                "sync_terminfo failed for `{alias}`: {e}"
                            ));
                            let err_msg = match current_lang() {
                                Lang::Zh => format!("同步 Terminfo 到 `{alias}` 失败: {e}"),
                                Lang::En => format!("Failed to sync Terminfo to `{alias}`: {e}"),
                            };
                            let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                                message: err_msg,
                                alias: Some(alias),
                            });
                        }
                    }
                }
            }
            WorkerCmd::DiscoverModels => {
                discover_and_select(
                    &mut session,
                    &mut discovered_models,
                    &providers[active_idx],
                    active_idx,
                    &evt_tx,
                )
                .await;
            }
            WorkerCmd::SelectModel(model) => {
                session.client_mut().set_model(model.clone());
                if let Some(p) = providers.get_mut(active_idx) {
                    p.default_model = Some(model.clone());
                    let new_cfg = AppConfig {
                        default_provider: p.name.clone(),
                        ssh_config_path: opts.saved_ssh_config_path.clone(),
                        exit_on_disconnect: opts.exit_on_disconnect,
                        providers: providers.clone(),
                    };
                    let _ = save_config(&opts.app_config_path, &new_cfg);
                    let _ = evt_tx.send(WorkerEvent::ProvidersUpdated {
                        providers: providers.clone(),
                        active_idx,
                    });
                }
                let _ = evt_tx.send(WorkerEvent::ModelsLoaded {
                    models: discovered_models.clone(),
                    active: model.clone(),
                });
                let msg = match current_lang() {
                    Lang::Zh => format!("已切换模型: {model}"),
                    Lang::En => format!("Switched model: {model}"),
                };
                let _ = evt_tx.send(WorkerEvent::SystemLog(msg));
            }
            WorkerCmd::ReloadConfig => {
                let content = read_config_or_empty(&opts.config_path);
                session.sync_config_content(content.clone());
                let app_cfg_dir = opts
                    .app_config_path
                    .parent()
                    .unwrap_or_else(|| Path::new("."));
                emit_config_snapshot(&opts.config_path, app_cfg_dir, &content, &evt_tx);
                let _ = evt_tx.send(WorkerEvent::SystemLog(
                    t("Reloaded SSH config from disk.", "已重新加载配置文件。").to_string(),
                ));
            }
            WorkerCmd::CheckConfig => match check_config_full(&opts.config_path) {
                Ok(report) => {
                    if !report.exists {
                        let _ = evt_tx.send(WorkerEvent::SystemLog(format!(
                            "{}: {}",
                            t("Config file does not exist yet", "配置文件尚不存在"),
                            opts.config_path.display()
                        )));
                        continue;
                    }
                    let mut lines = Vec::new();
                    if report.syntax_ok {
                        let header = match current_lang() {
                            Lang::Zh => format!(
                                "✓ 全量语法检查通过 ({}, {} 个 Host 块)",
                                opts.config_path.display(),
                                report.host_count
                            ),
                            Lang::En => format!(
                                "✓ Full syntax check passed ({}, {} Host blocks)",
                                opts.config_path.display(),
                                report.host_count
                            ),
                        };
                        lines.push(header);
                    } else {
                        let err_msg = report.syntax_error.as_deref().unwrap_or("unknown error");
                        let header = match current_lang() {
                            Lang::Zh => format!(
                                "✕ 全量语法检查失败 ({}):\n  {err_msg}",
                                opts.config_path.display()
                            ),
                            Lang::En => format!(
                                "✕ Full syntax check failed ({}):\n  {err_msg}",
                                opts.config_path.display()
                            ),
                        };
                        lines.push(header);
                    }

                    if let Some(perm) = &report.permission_warning {
                        lines.push(format!("  ! [PERMISSIONS] {perm}"));
                    }
                    for w in &report.warnings {
                        lines.push(format!("  ! [{}] {}", w.code, w.message));
                    }

                    if report.syntax_ok && report.warnings.is_empty() && report.permission_warning.is_none() {
                        lines.push(
                            t(
                                "  No audit warnings or permission issues found.",
                                "  未发现配置审计警告或权限问题。",
                            )
                            .to_string(),
                        );
                    }

                    let summary = lines.join("\n");
                    if report.syntax_ok {
                        let _ = evt_tx.send(WorkerEvent::SystemLog(summary));
                    } else {
                        session.record_runtime_event(&format!(
                            "check_config syntax failed: {}",
                            report.syntax_error.as_deref().unwrap_or("unknown")
                        ));
                        let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                            message: summary,
                            alias: None,
                        });
                    }
                }
                Err(e) => {
                    session.record_runtime_event(&format!("check_config failed: {e}"));
                    let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                        message: format!(
                            "{}: {e}",
                            t("Failed to run config check", "执行全量配置检查失败")
                        ),
                        alias: None,
                    });
                }
            }
            WorkerCmd::SendMessage {
                text,
                pinned_context,
            } => {
                if session.client_mut().config().model.is_empty() {
                    let _ = evt_tx.send(WorkerEvent::Busy(false));
                    let _ = evt_tx.send(WorkerEvent::Error(
                        t(
                            "No local model connected: press Ctrl+P to configure Base URL / API Key.",
                            "尚未连接本地模型：按 Ctrl+P 打开后端配置填入 Base URL / API Key。",
                        )
                        .to_string(),
                    ));
                    continue;
                }
                let _ = evt_tx.send(WorkerEvent::Busy(true));
                let res = session
                    .send_user_message_with_pin(text, pinned_context.as_deref(), |ev| match ev {
                        AgentEvent::ToolCall { name, arguments } => {
                            let short_args = if arguments.len() > 72 {
                                format!("{}...", &arguments[..72])
                            } else {
                                arguments
                            };
                            let _ = evt_tx.send(WorkerEvent::ToolLog(format!(
                                "⚙ {name} {short_args}"
                            )));
                        }
                        AgentEvent::ToolResult { name, ok } => {
                            if !ok {
                                let msg = match current_lang() {
                                    Lang::Zh => format!("⚠ {name} 返回校验提示，模型正在修正..."),
                                    Lang::En => format!("⚠ {name} returned validation hint, model retrying..."),
                                };
                                let _ = evt_tx.send(WorkerEvent::ToolLog(msg));
                            }
                        }
                        AgentEvent::ProposalReady(proposal) => {
                            let _ = evt_tx.send(WorkerEvent::ProposalChanged(Some(proposal)));
                        }
                        AgentEvent::BootstrapRequested(prefill) => {
                            let _ = evt_tx.send(WorkerEvent::BootstrapOpened(prefill));
                        }
                        AgentEvent::AssistantMessage(reply) => {
                            if !reply.trim().is_empty() {
                                let _ = evt_tx.send(WorkerEvent::AssistantReply(reply));
                            }
                        }
                    })
                    .await;
                let _ = evt_tx.send(WorkerEvent::Busy(false));
                if let Err(e) = res {
                    let msg = match current_lang() {
                        Lang::Zh => format!("AI 请求失败: {e}"),
                        Lang::En => format!("AI request failed: {e}"),
                    };
                    let _ = evt_tx.send(WorkerEvent::Error(msg));
                }
            }
            WorkerCmd::ConfirmProposal => match session.confirm_proposal(&opts.backup_dir) {
                Ok(receipt) => {
                    let content = read_config_or_empty(&opts.config_path);
                    let hosts = ConfigDocument::parse(&content).list_hosts();
                    let resolved_view =
                        ResolvedConfigView::from_content(&opts.config_path, &content);
                    let mut notes = Vec::new();
                    for ki in &receipt.imported_keys {
                        let pub_note = if ki.copied_pub { " (+ .pub)" } else { "" };
                        match current_lang() {
                            Lang::Zh => notes.push(format!(
                                "已导入密钥 {} (0600{pub_note})",
                                ki.target_tilde_path
                            )),
                            Lang::En => notes.push(format!(
                                "Imported key {} (0600{pub_note})",
                                ki.target_tilde_path
                            )),
                        }
                    }
                    if let Some(cfg) = receipt.config_receipt {
                        match (cfg.backup_path, current_lang()) {
                            (Some(p), Lang::Zh) => {
                                notes.push(format!("已写入配置（备份：{}）", p.display()))
                            }
                            (Some(p), Lang::En) => {
                                notes.push(format!("Config written (backup: {})", p.display()))
                            }
                            (None, Lang::Zh) => notes.push("已写入新配置文件（0600 权限）".to_string()),
                            (None, Lang::En) => {
                                notes.push("Created new config file (0600 perms)".to_string())
                            }
                        }
                    }
                    let backup_note = if notes.is_empty() {
                        t("No changes written.", "无变更写入。").to_string()
                    } else {
                        notes.join(" · ")
                    };
                    let _ = evt_tx.send(WorkerEvent::ProposalChanged(None));
                    let _ = evt_tx.send(WorkerEvent::ProposalWritten {
                        hosts,
                        resolved_view,
                        raw_content: content,
                        backup_note,
                    });
                }
                Err(e) => {
                    let msg = match current_lang() {
                        Lang::Zh => format!("写入失败: {e}"),
                        Lang::En => format!("Write failed: {e}"),
                    };
                    let _ = evt_tx.send(WorkerEvent::Error(msg));
                }
            },
            WorkerCmd::RejectProposal => {
                session.reject_proposal();
                let _ = evt_tx.send(WorkerEvent::ProposalChanged(None));
                let _ = evt_tx.send(WorkerEvent::SystemLog(
                    t(
                        "Proposal rejected; disk untouched.",
                        "已拒绝变更提案，未修改磁盘文件。",
                    )
                    .to_string(),
                ));
            }
            WorkerCmd::QueryHostAuth(alias) => {
                let raw = read_config_or_empty(&opts.config_path);
                let doc = ConfigDocument::parse(&raw);
                let explicit_keys = doc.explicit_identity_files(&alias);
                let explicit_key = explicit_keys.first().cloned();
                let explicit_key_exists = explicit_keys
                    .iter()
                    .any(|k| expand_tilde(k).is_file());

                let (keychain_acc, has_keychain_password) =
                    if let Ok(eff) = inspect_effective_config(&opts.config_path, &alias)
                        && let (Some(user), Some(hostname)) =
                            (eff.first("user"), eff.first("hostname"))
                    {
                        let port = eff.first("port").unwrap_or("22");
                        let acc = keychain_account(user, hostname, port);
                        let has_pw = has_password(&acc).unwrap_or(false);
                        (Some(acc), has_pw)
                    } else {
                        (None, false)
                    };

                let _ = evt_tx.send(WorkerEvent::HostAuthStatus(HostAuthInfo {
                    alias,
                    keychain_account: keychain_acc,
                    has_keychain_password,
                    explicit_key,
                    explicit_key_exists,
                }));
            }
            WorkerCmd::RecordRuntimeEvent(summary) => {
                session.record_runtime_event(&summary);
            }
            WorkerCmd::RollbackLatest => match list_backups(&opts.backup_dir) {
                Ok(backups) if !backups.is_empty() => {
                    let latest = &backups[0];
                    match restore_backup(latest, &opts.config_path) {
                        Ok(()) => {
                            let content = read_config_or_empty(&opts.config_path);
                            session.sync_config_content(content.clone());
                            let app_cfg_dir = opts
                                .app_config_path
                                .parent()
                                .unwrap_or_else(|| Path::new("."));
                            emit_config_snapshot(&opts.config_path, app_cfg_dir, &content, &evt_tx);
                            let msg = match current_lang() {
                                Lang::Zh => format!("已回滚至备份：{}", latest.display()),
                                Lang::En => format!("Rolled back to backup: {}", latest.display()),
                            };
                            let _ = evt_tx.send(WorkerEvent::SuccessLog(msg));
                        }
                        Err(e) => {
                            let msg = match current_lang() {
                                Lang::Zh => format!("回滚失败: {e}"),
                                Lang::En => format!("Rollback failed: {e}"),
                            };
                            let _ = evt_tx.send(WorkerEvent::Error(msg));
                        }
                    }
                }
                Ok(_) => {
                    let _ = evt_tx.send(WorkerEvent::SystemLog(
                        t("No backup snapshots available.", "暂无可回滚的备份快照。").to_string(),
                    ));
                }
                Err(e) => {
                    let msg = match current_lang() {
                        Lang::Zh => format!("读取备份目录失败: {e}"),
                        Lang::En => format!("Failed to read backup dir: {e}"),
                    };
                    let _ = evt_tx.send(WorkerEvent::Error(msg));
                }
            },
        }
    }
}

async fn switch_to_provider(
    session: &mut AgentSession,
    discovered_models: &mut Vec<String>,
    profile: &ProviderProfile,
    new_idx: usize,
    active_idx: &mut usize,
    evt_tx: &Sender<WorkerEvent>,
) {
    match build_client_for_provider(profile) {
        Ok(new_client) => {
            *active_idx = new_idx;
            *session.client_mut() = new_client;
            discovered_models.clear();
            let msg = match current_lang() {
                Lang::Zh => format!("正在连接 [{}] ({}) ...", profile.name, profile.base_url),
                Lang::En => format!("Connecting [{}] ({}) ...", profile.name, profile.base_url),
            };
            let _ = evt_tx.send(WorkerEvent::SystemLog(msg));
            discover_and_select(session, discovered_models, profile, new_idx, evt_tx).await;
        }
        Err(e) => {
            let msg = match current_lang() {
                Lang::Zh => format!("后端 [{}] 配置无效: {e}", profile.name),
                Lang::En => format!("Invalid provider [{}] config: {e}", profile.name),
            };
            let _ = evt_tx.send(WorkerEvent::Error(msg));
        }
    }
}

async fn discover_and_select(
    session: &mut AgentSession,
    discovered: &mut Vec<String>,
    profile: &ProviderProfile,
    provider_idx: usize,
    evt_tx: &Sender<WorkerEvent>,
) {
    match session.client_mut().list_chat_models().await {
        Ok(models) if !models.is_empty() => {
            *discovered = models.clone();
            let chosen = profile
                .default_model
                .as_deref()
                .and_then(|p| models.iter().find(|m| m.as_str() == p).cloned());

            if let Some(chosen) = chosen {
                session.client_mut().set_model(chosen.clone());
                let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                    provider_name: profile.name.clone(),
                    provider_idx,
                    connected: true,
                    models,
                    active_model: chosen.clone(),
                });
                let msg = match current_lang() {
                    Lang::Zh => format!("已连接 [{}] · 模型: {chosen}", profile.name),
                    Lang::En => format!("Connected [{}] · Model: {chosen}", profile.name),
                };
                let _ = evt_tx.send(WorkerEvent::SuccessLog(msg));
            } else {
                session.client_mut().set_model(String::new());
                let count = models.len();
                let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                    provider_name: profile.name.clone(),
                    provider_idx,
                    connected: true,
                    models,
                    active_model: String::new(),
                });
                let msg = match current_lang() {
                    Lang::Zh => format!(
                        "已连接 [{}]（拉取到 {count} 个模型），请在下方列表勾选一个模型。",
                        profile.name
                    ),
                    Lang::En => format!(
                        "Connected [{}] ({count} models fetched) — please select a model in the list.",
                        profile.name
                    ),
                };
                let _ = evt_tx.send(WorkerEvent::SystemLog(msg));
            }
        }
        Ok(_) => {
            let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                provider_name: profile.name.clone(),
                provider_idx,
                connected: false,
                models: Vec::new(),
                active_model: t("No chat model", "无对话模型").to_string(),
            });
            let msg = match current_lang() {
                Lang::Zh => format!("后端 [{}] 已连接，但未发现可用对话模型。", profile.name),
                Lang::En => format!(
                    "Provider [{}] connected, but no chat models found.",
                    profile.name
                ),
            };
            let _ = evt_tx.send(WorkerEvent::Error(msg));
        }
        Err(e) => {
            let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                provider_name: profile.name.clone(),
                provider_idx,
                connected: false,
                models: Vec::new(),
                active_model: t("Disconnected", "未连接").to_string(),
            });
            let msg = match current_lang() {
                Lang::Zh => format!(
                    "未连接 [{}] ({}) — 按 Ctrl+P 可在界面直接配置 API: {e}",
                    profile.name, profile.base_url
                ),
                Lang::En => format!(
                    "Not connected [{}] ({}) — press Ctrl+P to configure API: {e}",
                    profile.name, profile.base_url
                ),
            };
            let _ = evt_tx.send(WorkerEvent::Error(msg));
        }
    }
}

fn run_host_bootstrap(
    opts: &CliOptions,
    session: &mut AgentSession,
    req: BootstrapRequest,
    evt_tx: &Sender<WorkerEvent>,
) {
    let new_alias = req.alias.trim().to_string();
    let original_alias = req
        .original_alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let is_rename = original_alias
        .as_deref()
        .is_some_and(|orig| orig != new_alias);

    let current = read_config_or_empty(&opts.config_path);
    let mut doc = ConfigDocument::parse(&current);

    if (original_alias.is_none() || is_rename) && doc.has_host_alias(&new_alias) {
        let msg = match current_lang() {
            Lang::Zh => format!(
                "主机别名 `{new_alias}` 已存在，禁止重名覆盖（请换一个别名）。"
            ),
            Lang::En => format!(
                "Host alias `{new_alias}` already exists; refusing to overwrite."
            ),
        };
        let _ = evt_tx.send(WorkerEvent::Error(msg));
        return;
    }

    if is_rename {
        let old_alias = original_alias.as_deref().unwrap();
        if let Err(e) = doc.rename_host(old_alias, &new_alias) {
            session.record_runtime_event(&format!(
                "rename_host `{old_alias}` -> `{new_alias}` failed: {e}"
            ));
            let msg = match current_lang() {
                Lang::Zh => format!("重命名主机 `{old_alias}` -> `{new_alias}` 失败: {e}"),
                Lang::En => format!("Failed to rename host `{old_alias}` -> `{new_alias}`: {e}"),
            };
            let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                message: msg,
                alias: Some(old_alias.to_string()),
            });
            return;
        }

        let expected_old_key =
            sshship_keys_dir().join(format!("id_ed25519_{}", sanitize_alias_for_key(old_alias)));
        let has_old_managed_key = doc
            .explicit_identity_files(&new_alias)
            .into_iter()
            .any(|raw| expand_tilde(&raw) == expected_old_key);

        if has_old_managed_key && expected_old_key.is_file() {
            let shared_by = doc.hosts_referencing_identity(&expected_old_key, &new_alias);
            match rename_or_copy_managed_key(&expected_old_key, &new_alias, !shared_by.is_empty())
            {
                Ok(outcome) => {
                    let new_tilde = outcome.tilde_path();
                    let _ = doc.replace_identity_file(&new_alias, &expected_old_key, &new_tilde);
                    let log_msg = match (&outcome, current_lang()) {
                        (KeyRenameOutcome::Renamed(_), Lang::Zh) => {
                            format!("已同步重命名受管密钥至 {new_tilde}")
                        }
                        (KeyRenameOutcome::Renamed(_), Lang::En) => {
                            format!("Renamed managed key to {new_tilde}")
                        }
                        (KeyRenameOutcome::Copied(_), Lang::Zh) => format!(
                            "受管密钥仍被 [{}] 引用，已复制为 {new_tilde}（保留原密钥）",
                            shared_by.join(", ")
                        ),
                        (KeyRenameOutcome::Copied(_), Lang::En) => format!(
                            "Old key is still referenced by [{}]; copied to {new_tilde} (kept original)",
                            shared_by.join(", ")
                        ),
                    };
                    let _ = evt_tx.send(WorkerEvent::SuccessLog(log_msg));
                }
                Err(e) => {
                    let warn_msg = match current_lang() {
                        Lang::Zh => format!(
                            "受管密钥同步改名未执行（已保留原 IdentityFile 防止覆盖）: {e}"
                        ),
                        Lang::En => format!(
                            "Skipped renaming managed key (kept original IdentityFile): {e}"
                        ),
                    };
                    let _ = evt_tx.send(WorkerEvent::Error(warn_msg));
                }
            }
        }

        let pj_refs = doc.hosts_referencing_proxy_jump(old_alias, &new_alias);
        if !pj_refs.is_empty() {
            let pj_msg = match current_lang() {
                Lang::Zh => format!(
                    "提示：主机 [{}] 的 ProxyJump 仍引用旧别名 `{old_alias}`，请按需同步更新。",
                    pj_refs.join(", ")
                ),
                Lang::En => format!(
                    "Note: ProxyJump in [{}] still references old alias `{old_alias}`; update if needed.",
                    pj_refs.join(", ")
                ),
            };
            let _ = evt_tx.send(WorkerEvent::SystemLog(pj_msg));
        }
    }

    let port = if req.port.trim().is_empty() {
        "22".to_string()
    } else {
        req.port.trim().to_string()
    };
    let account = keychain_account(&req.user, &req.hostname, &port);
    let has_password = !req.password.is_empty();
    let mut temp_keychain_stored = false;

    if has_password && (req.save_to_keychain || req.setup_ed25519_key) {
        match set_password(&account, &req.password) {
            Ok(()) => {
                if req.save_to_keychain {
                    let msg = match current_lang() {
                        Lang::Zh => format!(
                            "已将密码安全存入 macOS 钥匙串 (sshship.ssh.password / {account})"
                        ),
                        Lang::En => format!(
                            "Saved password to macOS Keychain (sshship.ssh.password / {account})"
                        ),
                    };
                    let _ = evt_tx.send(WorkerEvent::SuccessLog(msg));
                } else {
                    temp_keychain_stored = true;
                }
            }
            Err(e) => {
                session.record_runtime_event(&format!(
                    "keychain write failed for `{}` ({account}): {e}",
                    req.alias
                ));
                let msg = match current_lang() {
                    Lang::Zh => format!("写入钥匙串失败: {e}"),
                    Lang::En => format!("Failed to save to Keychain: {e}"),
                };
                let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                    message: msg,
                    alias: Some(req.alias.clone()),
                });
                return;
            }
        }
    }

    let mut identity_tilde: Option<String> = None;
    if req.setup_ed25519_key {
        match ensure_ed25519_key(&req.alias) {
            Ok(outcome) => {
                let tilde = outcome.tilde_path();
                let ok_msg = match (&outcome, current_lang()) {
                    (KeyGenOutcome::Created(_), Lang::Zh) => format!("已生成独立 ed25519 密钥: {tilde}"),
                    (KeyGenOutcome::Created(_), Lang::En) => format!("Generated dedicated ed25519 key: {tilde}"),
                    (KeyGenOutcome::Reused(_), Lang::Zh) => format!("复用已有独立密钥: {tilde}"),
                    (KeyGenOutcome::Reused(_), Lang::En) => format!("Reused existing dedicated key: {tilde}"),
                };
                let _ = evt_tx.send(WorkerEvent::SuccessLog(ok_msg));

                let mut key_deployed = false;
                if has_password {
                    if let Ok(exe) = std::env::current_exe() {
                        let copy_msg = match current_lang() {
                            Lang::Zh => format!(
                                "正在通过 SSH_ASKPASS 执行 ssh-copy-id 部署公钥至 {}@{}:{port} ...",
                                req.user, req.hostname
                            ),
                            Lang::En => format!(
                                "Deploying public key via ssh-copy-id (SSH_ASKPASS) to {}@{}:{port} ...",
                                req.user, req.hostname
                            ),
                        };
                        let _ = evt_tx.send(WorkerEvent::SystemLog(copy_msg));
                        match copy_public_key_with_askpass(
                            outcome.private_key_path(),
                            &req.user,
                            &req.hostname,
                            &port,
                            req.proxy_jump.as_deref(),
                            &exe,
                            &account,
                        ) {
                            Ok(_) => {
                                key_deployed = true;
                                let _ = evt_tx.send(WorkerEvent::SuccessLog(
                                    t("ssh-copy-id succeeded!", "ssh-copy-id 公钥部署成功！")
                                        .to_string(),
                                ));
                            }
                            Err(e) => {
                                session.record_runtime_event(&format!(
                                    "ssh-copy-id failed for `{}` ({}@{}:{}): {e}",
                                    req.alias, req.user, req.hostname, port
                                ));
                                let msg = match current_lang() {
                                    Lang::Zh => format!(
                                        "ssh-copy-id 失败（未写入未部署的 IdentityFile，请检查密码或服务器是否开启密码登录）: {e}"
                                    ),
                                    Lang::En => format!(
                                        "ssh-copy-id failed (skipped writing undeployed IdentityFile; check password or server PasswordAuthentication): {e}"
                                    ),
                                };
                                let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                                    message: msg,
                                    alias: Some(req.alias.clone()),
                                });
                            }
                        }
                    }
                } else {
                    key_deployed = true;
                    let _ = evt_tx.send(WorkerEvent::SystemLog(
                        t(
                            "No password entered; skipped ssh-copy-id.",
                            "未填写密码，已跳过 ssh-copy-id（可稍后手动复制公钥）。",
                        )
                        .to_string(),
                    ));
                }

                if key_deployed {
                    identity_tilde = Some(tilde);
                }
            }
            Err(e) => {
                session.record_runtime_event(&format!(
                    "ssh-keygen failed for `{}`: {e}",
                    req.alias
                ));
                let msg = match current_lang() {
                    Lang::Zh => format!("生成独立密钥失败: {e}"),
                    Lang::En => format!("Failed to generate ed25519 key: {e}"),
                };
                let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                    message: msg,
                    alias: Some(req.alias.clone()),
                });
                if temp_keychain_stored {
                    let _ = delete_password(&account);
                }
                return;
            }
        }
    }

    if temp_keychain_stored {
        let _ = delete_password(&account);
    }

    let mut directives = vec![
        DirectiveSpec::new("HostName", req.hostname.trim()),
        DirectiveSpec::new("User", req.user.trim()),
    ];
    if port != "22" {
        directives.push(DirectiveSpec::new("Port", &port));
    }
    if let Some(pj) = &req.proxy_jump
        && !pj.trim().is_empty()
    {
        directives.push(DirectiveSpec::new("ProxyJump", pj.trim()));
    }
    if let Some(id_path) = identity_tilde {
        directives.push(DirectiveSpec::new("IdentityFile", id_path));
        directives.push(DirectiveSpec::new("IdentitiesOnly", "yes"));
    }
    directives.push(DirectiveSpec::new("StrictHostKeyChecking", "accept-new"));

    if let Err(e) = doc.upsert_host(req.alias.trim(), &directives) {
        session.record_runtime_event(&format!(
            "bootstrap upsert_host failed for `{}`: {e}",
            req.alias
        ));
        let msg = match current_lang() {
            Lang::Zh => format!("构建 Host 配置失败: {e}"),
            Lang::En => format!("Failed to build host block: {e}"),
        };
        let _ = evt_tx.send(WorkerEvent::DiagnosableError {
            message: msg,
            alias: Some(req.alias.clone()),
        });
        return;
    }
    if !req.note.trim().is_empty() {
        let _ = doc.set_host_note(req.alias.trim(), Some(&req.note));
    }

    let next_content = doc.to_config_string();
    match write_config_safely(&opts.config_path, &opts.backup_dir, &next_content, req.alias.trim()) {
        Ok(receipt) => {
            session.sync_config_content(next_content.clone());
            session.record_runtime_event(&format!(
                "bootstrap updated host `{}` ({}@{}:{}, setup_key={}, save_keychain={})",
                req.alias.trim(),
                req.user.trim(),
                req.hostname.trim(),
                port,
                req.setup_ed25519_key,
                req.save_to_keychain
            ));
            let app_cfg_dir = opts
                .app_config_path
                .parent()
                .unwrap_or_else(|| Path::new("."));
            emit_config_snapshot(&opts.config_path, app_cfg_dir, &next_content, evt_tx);
            let action_zh = if req.setup_ed25519_key {
                "接入完成并已写入配置"
            } else {
                "配置已更新"
            };
            let action_en = if req.setup_ed25519_key {
                "bootstrapped & saved"
            } else {
                "config saved"
            };
            let msg = match (receipt.backup_path, current_lang()) {
                (Some(p), Lang::Zh) => {
                    format!("主机 `{}` {action_zh}（备份：{}）", req.alias, p.display())
                }
                (Some(p), Lang::En) => {
                    format!("Host `{}` {action_en} (backup: {})", req.alias, p.display())
                }
                (None, Lang::Zh) => format!("主机 `{}` {action_zh}", req.alias),
                (None, Lang::En) => format!("Host `{}` {action_en}", req.alias),
            };
            let _ = evt_tx.send(WorkerEvent::SuccessLog(msg));
            if req.sync_terminfo
                && let Ok(exe) = std::env::current_exe()
            {
                match sync_terminfo(&opts.config_path, req.alias.trim(), &exe) {
                    Ok(term) => {
                        let tmsg = match current_lang() {
                            Lang::Zh => format!("已同步 `{term}` terminfo 至 `{}`", req.alias),
                            Lang::En => format!("Synced `{term}` terminfo to `{}`", req.alias),
                        };
                        let _ = evt_tx.send(WorkerEvent::SuccessLog(tmsg));
                    }
                    Err(e) => {
                        session.record_runtime_event(&format!(
                            "sync_terminfo failed for `{}`: {e}",
                            req.alias.trim()
                        ));
                        let tmsg = match current_lang() {
                            Lang::Zh => format!("Terminfo 同步未成功（不影响 SSH 连接）: {e}"),
                            Lang::En => format!("Terminfo sync skipped/failed (SSH still works): {e}"),
                        };
                        let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                            message: tmsg,
                            alias: Some(req.alias.clone()),
                        });
                    }
                }
            }
        }
        Err(e) => {
            session.record_runtime_event(&format!(
                "write_config_safely failed for `{}`: {e}",
                req.alias.trim()
            ));
            let msg = match current_lang() {
                Lang::Zh => format!("写入配置失败: {e}"),
                Lang::En => format!("Failed to write config: {e}"),
            };
            let _ = evt_tx.send(WorkerEvent::DiagnosableError {
                message: msg,
                alias: Some(req.alias),
            });
        }
    }
}

fn read_config_or_empty(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn emit_config_snapshot(
    path: &PathBuf,
    app_cfg_dir: &Path,
    content: &str,
    evt_tx: &Sender<WorkerEvent>,
) {
    let doc = ConfigDocument::parse(content);
    let hosts = doc.list_hosts();
    let resolved_view = ResolvedConfigView::from_content(path, content);
    let audit_lines = doc
        .audit_warnings()
        .into_iter()
        .map(|w| format!("⚠ [{}] {}", w.code, w.message))
        .collect();

    let id_files: Vec<String> = resolved_view
        .entries
        .iter()
        .flat_map(|e| e.identity_files.iter().cloned())
        .collect();
    let perm_issues = audit_startup_permissions(path, app_cfg_dir, &id_files);
    let perm_warning = if perm_issues.is_empty() {
        None
    } else {
        let lines: Vec<String> = perm_issues
            .into_iter()
            .map(|issue| {
                if issue.auto_fixed {
                    match current_lang() {
                        Lang::Zh => format!(
                            "{} 权限过宽 ({:04o})，已自动收紧为 {:04o}",
                            issue.path.display(),
                            issue.actual_mode,
                            issue.expected_mode
                        ),
                        Lang::En => format!(
                            "{} had loose perms ({:04o}); auto-fixed to {:04o}",
                            issue.path.display(),
                            issue.actual_mode,
                            issue.expected_mode
                        ),
                    }
                } else {
                    match current_lang() {
                        Lang::Zh => format!(
                            "{} 权限为 {:04o}，请执行 `chmod {:o} {}`",
                            issue.path.display(),
                            issue.actual_mode,
                            issue.expected_mode,
                            issue.path.display()
                        ),
                        Lang::En => format!(
                            "{} has perms {:04o}; run `chmod {:o} {}`",
                            issue.path.display(),
                            issue.actual_mode,
                            issue.expected_mode,
                            issue.path.display()
                        ),
                    }
                }
            })
            .collect();
        Some(lines.join("\n  "))
    };

    let _ = evt_tx.send(WorkerEvent::ConfigLoaded {
        hosts,
        resolved_view,
        raw_content: content.to_string(),
        audit_lines,
        perm_warning,
    });
}
