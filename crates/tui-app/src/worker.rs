//! Background Tokio worker hosting `AgentSession`, provider persistence, and config I/O.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use ssh_agent_core::{
    AgentEvent, AgentSession, BootstrapPrefill, ChangeProposal, LlmConfig, OpenAiClient,
};
use ssh_config_core::{
    ConfigDocument, DirectiveSpec, HostSummary, KeyGenOutcome, check_permissions,
    copy_public_key_with_askpass, delete_password, ensure_ed25519_key, inspect_effective_config,
    keychain_account, list_backups, restore_backup, set_password, sync_terminfo,
    write_config_safely,
};

use crate::cli::CliOptions;
use crate::config::{AppConfig, ProviderProfile, save_config};

#[derive(Debug, Clone)]
pub struct BootstrapRequest {
    pub alias: String,
    pub hostname: String,
    pub port: String,
    pub user: String,
    pub proxy_jump: Option<String>,
    pub password: String,
    pub save_to_keychain: bool,
    pub setup_ed25519_key: bool,
    pub sync_terminfo: bool,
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
    SendMessage(String),
    ConfirmProposal,
    RejectProposal,
    ReloadConfig,
    InspectHost(String),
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
        raw_content: String,
        audit_lines: Vec<String>,
        perm_warning: Option<String>,
    },
    BootstrapOpened(BootstrapPrefill),
    AssistantReply(String),
    ToolLog(String),
    SystemLog(String),
    SuccessLog(String),
    Busy(bool),
    ProposalChanged(Option<ChangeProposal>),
    ProposalWritten {
        hosts: Vec<HostSummary>,
        raw_content: String,
        backup_note: String,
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
    emit_config_snapshot(&opts.config_path, &initial_content, &evt_tx);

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
                    let _ = evt_tx.send(WorkerEvent::Error("至少需要保留一个后端配置。".to_string()));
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
                        let _ = evt_tx.send(WorkerEvent::SuccessLog(format!(
                            "已保存后端配置至 {}",
                            opts.app_config_path.display()
                        )));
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
                    let _ = evt_tx.send(WorkerEvent::SystemLog(format!(
                        "正在同步本地 Terminfo 至 `{alias}` ..."
                    )));
                    match sync_terminfo(&opts.config_path, &alias, &exe) {
                        Ok(term) => {
                            let _ = evt_tx.send(WorkerEvent::SuccessLog(format!(
                                "已同步 `{term}` terminfo 至 `{alias}`（~/.terminfo）"
                            )));
                        }
                        Err(e) => {
                            let _ = evt_tx.send(WorkerEvent::Error(format!(
                                "同步 Terminfo 到 `{alias}` 失败: {e}"
                            )));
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
                let _ = evt_tx.send(WorkerEvent::ModelsLoaded {
                    models: discovered_models.clone(),
                    active: model.clone(),
                });
                let _ = evt_tx.send(WorkerEvent::SystemLog(format!("已切换模型: {model}")));
            }
            WorkerCmd::ReloadConfig => {
                let content = read_config_or_empty(&opts.config_path);
                session.sync_config_content(content.clone());
                emit_config_snapshot(&opts.config_path, &content, &evt_tx);
                let _ = evt_tx.send(WorkerEvent::SystemLog("已重新加载配置文件。".to_string()));
            }
            WorkerCmd::InspectHost(alias) => {
                match inspect_effective_config(&opts.config_path, &alias) {
                    Ok(eff) => {
                        let msg = format!(
                            "[ssh -G {alias}]\n  HostName: {}\n  User: {}\n  Port: {}\n  ProxyJump: {}\n  IdentityFile: {}\n  IdentitiesOnly: {}",
                            eff.first("hostname").unwrap_or("-"),
                            eff.first("user").unwrap_or("-"),
                            eff.first("port").unwrap_or("22"),
                            eff.first("proxyjump").unwrap_or("none"),
                            eff.all("identityfile").join(", "),
                            eff.first("identitiesonly").unwrap_or("no"),
                        );
                        let _ = evt_tx.send(WorkerEvent::SystemLog(msg));
                    }
                    Err(e) => {
                        let _ =
                            evt_tx.send(WorkerEvent::Error(format!("ssh -G {alias} 失败: {e}")));
                    }
                }
            }
            WorkerCmd::SendMessage(text) => {
                if session.client_mut().config().model.is_empty() {
                    let _ = evt_tx.send(WorkerEvent::Error(
                        "尚未连接本地模型：按 Ctrl+P 打开后端配置填入 Base URL / API Key。".to_string(),
                    ));
                    continue;
                }
                let _ = evt_tx.send(WorkerEvent::Busy(true));
                let res = session
                    .send_user_message(text, |ev| match ev {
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
                                let _ = evt_tx.send(WorkerEvent::ToolLog(format!(
                                    "⚠ {name} 返回校验提示，模型正在修正..."
                                )));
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
                    let _ = evt_tx.send(WorkerEvent::Error(format!("AI 请求失败: {e}")));
                }
            }
            WorkerCmd::ConfirmProposal => match session.confirm_proposal(&opts.backup_dir) {
                Ok(receipt) => {
                    let content = read_config_or_empty(&opts.config_path);
                    let hosts = ConfigDocument::parse(&content).list_hosts();
                    let backup_note = receipt
                        .backup_path
                        .map(|p| format!("已写入配置（备份：{}）", p.display()))
                        .unwrap_or_else(|| "已写入新配置文件（0600 权限）。".to_string());
                    let _ = evt_tx.send(WorkerEvent::ProposalChanged(None));
                    let _ = evt_tx.send(WorkerEvent::ProposalWritten {
                        hosts,
                        raw_content: content,
                        backup_note,
                    });
                }
                Err(e) => {
                    let _ = evt_tx.send(WorkerEvent::Error(format!("写入失败: {e}")));
                }
            },
            WorkerCmd::RejectProposal => {
                session.reject_proposal();
                let _ = evt_tx.send(WorkerEvent::ProposalChanged(None));
                let _ = evt_tx.send(WorkerEvent::SystemLog(
                    "已拒绝变更提案，未修改磁盘文件。".to_string(),
                ));
            }
            WorkerCmd::RollbackLatest => match list_backups(&opts.backup_dir) {
                Ok(backups) if !backups.is_empty() => {
                    let latest = &backups[0];
                    match restore_backup(latest, &opts.config_path) {
                        Ok(()) => {
                            let content = read_config_or_empty(&opts.config_path);
                            session.sync_config_content(content.clone());
                            emit_config_snapshot(&opts.config_path, &content, &evt_tx);
                            let _ = evt_tx.send(WorkerEvent::SuccessLog(format!(
                                "已回滚至备份：{}",
                                latest.display()
                            )));
                        }
                        Err(e) => {
                            let _ = evt_tx.send(WorkerEvent::Error(format!("回滚失败: {e}")));
                        }
                    }
                }
                Ok(_) => {
                    let _ = evt_tx.send(WorkerEvent::SystemLog("暂无可回滚的备份快照。".to_string()));
                }
                Err(e) => {
                    let _ = evt_tx.send(WorkerEvent::Error(format!("读取备份目录失败: {e}")));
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
            let _ = evt_tx.send(WorkerEvent::SystemLog(format!(
                "正在连接 [{}] ({}) ...",
                profile.name, profile.base_url
            )));
            discover_and_select(session, discovered_models, profile, new_idx, evt_tx).await;
        }
        Err(e) => {
            let _ = evt_tx.send(WorkerEvent::Error(format!(
                "后端 [{}] 配置无效: {e}",
                profile.name
            )));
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
                .and_then(|p| models.iter().find(|m| m.as_str() == p).cloned())
                .unwrap_or_else(|| models[0].clone());
            session.client_mut().set_model(chosen.clone());
            let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                provider_name: profile.name.clone(),
                provider_idx,
                connected: true,
                models,
                active_model: chosen.clone(),
            });
            let _ = evt_tx.send(WorkerEvent::SuccessLog(format!(
                "已连接 [{}] · 模型: {chosen}",
                profile.name
            )));
        }
        Ok(_) => {
            let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                provider_name: profile.name.clone(),
                provider_idx,
                connected: false,
                models: Vec::new(),
                active_model: "无对话模型".to_string(),
            });
            let _ = evt_tx.send(WorkerEvent::Error(format!(
                "后端 [{}] 已连接，但未发现可用对话模型。",
                profile.name
            )));
        }
        Err(e) => {
            let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                provider_name: profile.name.clone(),
                provider_idx,
                connected: false,
                models: Vec::new(),
                active_model: "未连接".to_string(),
            });
            let _ = evt_tx.send(WorkerEvent::Error(format!(
                "未连接 [{}] ({}) — 按 Ctrl+P 可在界面直接配置 API: {e}",
                profile.name, profile.base_url
            )));
        }
    }
}

fn run_host_bootstrap(
    opts: &CliOptions,
    session: &mut AgentSession,
    req: BootstrapRequest,
    evt_tx: &Sender<WorkerEvent>,
) {
    let port = if req.port.trim().is_empty() {
        "22".to_string()
    } else {
        req.port.trim().to_string()
    };
    let account = keychain_account(&req.user, &req.hostname, &port);
    let has_password = !req.password.is_empty();
    let mut temp_keychain_stored = false;

    // 1. Store password in macOS Keychain if requested (or temporarily for ssh-copy-id)
    if has_password && (req.save_to_keychain || req.setup_ed25519_key) {
        match set_password(&account, &req.password) {
            Ok(()) => {
                if req.save_to_keychain {
                    let _ = evt_tx.send(WorkerEvent::SuccessLog(format!(
                        "已将密码安全存入 macOS 钥匙串 (sshship.ssh.password / {account})"
                    )));
                } else {
                    temp_keychain_stored = true;
                }
            }
            Err(e) => {
                let _ = evt_tx.send(WorkerEvent::Error(format!("写入钥匙串失败: {e}")));
                return;
            }
        }
    }

    // 2. Generate independent ed25519 key & deploy via ssh-copy-id using SSH_ASKPASS
    let mut identity_tilde: Option<String> = None;
    if req.setup_ed25519_key {
        match ensure_ed25519_key(&req.alias) {
            Ok(outcome) => {
                let tilde = outcome.tilde_path();
                let action = match &outcome {
                    KeyGenOutcome::Created(_) => "已生成独立 ed25519 密钥",
                    KeyGenOutcome::Reused(_) => "复用已有独立密钥",
                };
                let _ = evt_tx.send(WorkerEvent::SuccessLog(format!("{action}: {tilde}")));

                if has_password {
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = evt_tx.send(WorkerEvent::SystemLog(format!(
                            "正在通过 SSH_ASKPASS 执行 ssh-copy-id 部署公钥至 {}@{}:{port} ...",
                            req.user, req.hostname
                        )));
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
                                let _ = evt_tx.send(WorkerEvent::SuccessLog(
                                    "ssh-copy-id 公钥部署成功！".to_string(),
                                ));
                            }
                            Err(e) => {
                                let _ = evt_tx.send(WorkerEvent::Error(format!(
                                    "ssh-copy-id 失败（仍将继续写入配置）: {e}"
                                )));
                            }
                        }
                    }
                } else {
                    let _ = evt_tx.send(WorkerEvent::SystemLog(
                        "未填写密码，已跳过 ssh-copy-id（可稍后手动复制公钥）。".to_string(),
                    ));
                }

                identity_tilde = Some(tilde);
            }
            Err(e) => {
                let _ = evt_tx.send(WorkerEvent::Error(format!("生成独立密钥失败: {e}")));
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

    // 3. Upsert host into ~/.ssh/config safely (ssh -G validated + backup + 0600 atomic write)
    let current = read_config_or_empty(&opts.config_path);
    let mut doc = ConfigDocument::parse(&current);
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
        let _ = evt_tx.send(WorkerEvent::Error(format!("构建 Host 配置失败: {e}")));
        return;
    }

    let next_content = doc.to_config_string();
    match write_config_safely(&opts.config_path, &opts.backup_dir, &next_content, req.alias.trim()) {
        Ok(receipt) => {
            session.sync_config_content(next_content.clone());
            emit_config_snapshot(&opts.config_path, &next_content, evt_tx);
            let bak = receipt
                .backup_path
                .map(|p| format!("（备份：{}）", p.display()))
                .unwrap_or_default();
            let _ = evt_tx.send(WorkerEvent::SuccessLog(format!(
                "主机 `{}` 接入完成并已写入配置{bak}",
                req.alias
            )));
            if req.sync_terminfo
                && let Ok(exe) = std::env::current_exe()
            {
                match sync_terminfo(&opts.config_path, req.alias.trim(), &exe) {
                    Ok(term) => {
                        let _ = evt_tx.send(WorkerEvent::SuccessLog(format!(
                            "已同步 `{term}` terminfo 至 `{}`",
                            req.alias
                        )));
                    }
                    Err(e) => {
                        let _ = evt_tx.send(WorkerEvent::Error(format!(
                            "Terminfo 同步未成功（不影响 SSH 连接）: {e}"
                        )));
                    }
                }
            }
        }
        Err(e) => {
            let _ = evt_tx.send(WorkerEvent::Error(format!("写入配置失败: {e}")));
        }
    }
}

fn read_config_or_empty(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn emit_config_snapshot(path: &PathBuf, content: &str, evt_tx: &Sender<WorkerEvent>) {
    let doc = ConfigDocument::parse(content);
    let hosts = doc.list_hosts();
    let audit_lines = doc
        .audit_warnings()
        .into_iter()
        .map(|w| format!("⚠ [{}] {}", w.code, w.message))
        .collect();
    let perm_warning = check_permissions(path);
    let _ = evt_tx.send(WorkerEvent::ConfigLoaded {
        hosts,
        raw_content: content.to_string(),
        audit_lines,
        perm_warning,
    });
}
