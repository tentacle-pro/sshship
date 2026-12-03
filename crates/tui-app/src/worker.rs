//! Background Tokio worker hosting `AgentSession` and config I/O so the TUI never blocks.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use ssh_agent_core::{AgentEvent, AgentSession, ChangeProposal, LlmConfig, OpenAiClient};
use ssh_config_core::{
    ConfigDocument, HostSummary, check_permissions, inspect_effective_config, list_backups,
    restore_backup,
};

use crate::cli::CliOptions;
use crate::config::ProviderProfile;

#[derive(Debug)]
pub enum WorkerCmd {
    SwitchProvider(usize),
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
    ProviderChanged {
        provider_name: String,
        provider_idx: usize,
        models: Vec<String>,
        active_model: String,
    },
    ModelsLoaded {
        models: Vec<String>,
        active: String,
    },
    ConfigLoaded {
        hosts: Vec<HostSummary>,
        audit_lines: Vec<String>,
        perm_warning: Option<String>,
    },
    Log(String),
    Busy(bool),
    ProposalChanged(Option<ChangeProposal>),
    ProposalWritten {
        hosts: Vec<HostSummary>,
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

    let mut active_idx = opts.active_provider_idx;
    let initial_provider = &opts.providers[active_idx];
    let client = match build_client_for_provider(initial_provider) {
        Ok(c) => c,
        Err(e) => {
            let _ = evt_tx.send(WorkerEvent::Error(format!(
                "后端 `{}` 初始化失败: {e}",
                initial_provider.name
            )));
            return;
        }
    };

    let mut session = AgentSession::new(client, opts.config_path.clone(), initial_content);
    let mut discovered_models: Vec<String> = Vec::new();

    discover_and_select(
        &mut session,
        &mut discovered_models,
        &opts.providers[active_idx],
        active_idx,
        &evt_tx,
    )
    .await;

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            WorkerCmd::SwitchProvider(new_idx) => {
                if let Some(profile) = opts.providers.get(new_idx) {
                    match build_client_for_provider(profile) {
                        Ok(new_client) => {
                            active_idx = new_idx;
                            *session.client_mut() = new_client;
                            discovered_models.clear();
                            let _ = evt_tx.send(WorkerEvent::Log(format!(
                                "正在切换至后端 `{}` ({}) ...",
                                profile.name, profile.base_url
                            )));
                            discover_and_select(
                                &mut session,
                                &mut discovered_models,
                                profile,
                                active_idx,
                                &evt_tx,
                            )
                            .await;
                        }
                        Err(e) => {
                            let _ = evt_tx.send(WorkerEvent::Error(format!(
                                "切换后端 `{}` 失败: {e}",
                                profile.name
                            )));
                        }
                    }
                }
            }
            WorkerCmd::DiscoverModels => {
                discover_and_select(
                    &mut session,
                    &mut discovered_models,
                    &opts.providers[active_idx],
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
                let _ = evt_tx.send(WorkerEvent::Log(format!("已切换模型: {model}")));
            }
            WorkerCmd::ReloadConfig => {
                let content = read_config_or_empty(&opts.config_path);
                session.sync_config_content(content.clone());
                emit_config_snapshot(&opts.config_path, &content, &evt_tx);
                let _ = evt_tx.send(WorkerEvent::Log("已重新加载配置文件。".to_string()));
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
                        let _ = evt_tx.send(WorkerEvent::Log(msg));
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
                        "尚未连接本地模型：请检查 ~/.config/sshship/config.toml 并确保服务已启动。"
                            .to_string(),
                    ));
                    continue;
                }
                let _ = evt_tx.send(WorkerEvent::Busy(true));
                let res = session
                    .send_user_message(text, |ev| match ev {
                        AgentEvent::ToolCall { name, arguments } => {
                            let short_args = if arguments.len() > 80 {
                                format!("{}...", &arguments[..80])
                            } else {
                                arguments
                            };
                            let _ = evt_tx.send(WorkerEvent::Log(format!(
                                "🔧 调用工具 `{name}` {short_args}"
                            )));
                        }
                        AgentEvent::ToolResult { name, ok } => {
                            if !ok {
                                let _ = evt_tx.send(WorkerEvent::Log(format!(
                                    "⚠️ 工具 `{name}` 返回校验提示，模型正在处理..."
                                )));
                            }
                        }
                        AgentEvent::ProposalReady(proposal) => {
                            let _ = evt_tx.send(WorkerEvent::ProposalChanged(Some(proposal)));
                        }
                        AgentEvent::AssistantMessage(reply) => {
                            if !reply.trim().is_empty() {
                                let _ = evt_tx.send(WorkerEvent::Log(format!("AI: {reply}")));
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
                    let _ = evt_tx.send(WorkerEvent::ProposalWritten { hosts, backup_note });
                }
                Err(e) => {
                    let _ = evt_tx.send(WorkerEvent::Error(format!("写入失败: {e}")));
                }
            },
            WorkerCmd::RejectProposal => {
                session.reject_proposal();
                let _ = evt_tx.send(WorkerEvent::ProposalChanged(None));
                let _ =
                    evt_tx.send(WorkerEvent::Log("已拒绝变更提案，未修改磁盘文件。".to_string()));
            }
            WorkerCmd::RollbackLatest => match list_backups(&opts.backup_dir) {
                Ok(backups) if !backups.is_empty() => {
                    let latest = &backups[0];
                    match restore_backup(latest, &opts.config_path) {
                        Ok(()) => {
                            let content = read_config_or_empty(&opts.config_path);
                            session.sync_config_content(content.clone());
                            emit_config_snapshot(&opts.config_path, &content, &evt_tx);
                            let _ = evt_tx.send(WorkerEvent::Log(format!(
                                "✅ 已回滚至备份：{}",
                                latest.display()
                            )));
                        }
                        Err(e) => {
                            let _ = evt_tx.send(WorkerEvent::Error(format!("回滚失败: {e}")));
                        }
                    }
                }
                Ok(_) => {
                    let _ = evt_tx.send(WorkerEvent::Log("暂无可回滚的备份快照。".to_string()));
                }
                Err(e) => {
                    let _ = evt_tx.send(WorkerEvent::Error(format!("读取备份目录失败: {e}")));
                }
            },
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
                models,
                active_model: chosen.clone(),
            });
            let _ = evt_tx.send(WorkerEvent::Log(format!(
                "✅ 已连接 [{}] ({})，当前模型: {chosen}",
                profile.name, profile.base_url
            )));
        }
        Ok(_) => {
            let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                provider_name: profile.name.clone(),
                provider_idx,
                models: Vec::new(),
                active_model: "无对话模型".to_string(),
            });
            let _ = evt_tx.send(WorkerEvent::Error(format!(
                "后端 [{}] 已连接，但未发现可用的对话模型。",
                profile.name
            )));
        }
        Err(e) => {
            let _ = evt_tx.send(WorkerEvent::ProviderChanged {
                provider_name: profile.name.clone(),
                provider_idx,
                models: Vec::new(),
                active_model: "未连接".to_string(),
            });
            let _ = evt_tx.send(WorkerEvent::Error(format!(
                "未能连接 [{}] ({})（仍可正常搜索与直连 SSH）: {e}",
                profile.name, profile.base_url
            )));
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
        .map(|w| format!("⚠️ [{}] {}", w.code, w.message))
        .collect();
    let perm_warning = check_permissions(path);
    let _ = evt_tx.send(WorkerEvent::ConfigLoaded {
        hosts,
        audit_lines,
        perm_warning,
    });
}
