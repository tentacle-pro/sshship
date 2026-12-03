//! Pure Rust NSH TUI root component for `sshship`.
//!
//! Preserves UI state across SSH TTY handoff & re-entry via `UiSnapshot`.

use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use nsh_base::theme;
use nsh_core::element::input;
use nsh_core::prelude::*;
use ssh_agent_core::ChangeProposal;
use ssh_config_core::HostSummary;

use crate::worker::{WorkerCmd, WorkerEvent};

#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub hosts: Vec<HostSummary>,
    pub filter_query: String,
    pub selected_alias: Option<String>,
    pub provider_names: Vec<String>,
    pub provider_idx: usize,
    pub active_provider: String,
    pub models: Vec<String>,
    pub active_model: String,
    pub logs: Vec<String>,
    pub proposal: Option<ChangeProposal>,
}

/// Shared bridge between the NSH UI and the `main()` terminal/SSH loop.
pub struct AppBridge {
    pub config_display: Mutex<String>,
    pub exit_requested: AtomicBool,
    pub pending_ssh_alias: Mutex<Option<String>>,
    pub cmd_tx: Mutex<Option<Sender<WorkerCmd>>>,
    pub evt_rx: Mutex<Option<Receiver<WorkerEvent>>>,
    pub snapshot: Mutex<UiSnapshot>,
}

static BRIDGE: OnceLock<AppBridge> = OnceLock::new();

pub fn bridge() -> &'static AppBridge {
    BRIDGE.get_or_init(|| AppBridge {
        config_display: Mutex::new("~/.ssh/config".to_string()),
        exit_requested: AtomicBool::new(false),
        pending_ssh_alias: Mutex::new(None),
        cmd_tx: Mutex::new(None),
        evt_rx: Mutex::new(None),
        snapshot: Mutex::new(UiSnapshot {
            hosts: Vec::new(),
            filter_query: String::new(),
            selected_alias: None,
            provider_names: Vec::new(),
            provider_idx: 0,
            active_provider: "lm-studio".to_string(),
            models: Vec::new(),
            active_model: "未连接".to_string(),
            logs: Vec::new(),
            proposal: None,
        }),
    })
}

pub fn init_bridge(
    config_display: String,
    app_config_display: String,
    provider_names: Vec<String>,
    provider_idx: usize,
    tx: Sender<WorkerCmd>,
    rx: Receiver<WorkerEvent>,
) {
    let b = bridge();
    *b.config_display.lock().unwrap() = config_display;
    *b.cmd_tx.lock().unwrap() = Some(tx);
    *b.evt_rx.lock().unwrap() = Some(rx);
    b.exit_requested.store(false, Ordering::SeqCst);
    *b.pending_ssh_alias.lock().unwrap() = None;

    let active_provider = provider_names
        .get(provider_idx)
        .cloned()
        .unwrap_or_else(|| "lm-studio".to_string());

    *b.snapshot.lock().unwrap() = UiSnapshot {
        hosts: Vec::new(),
        filter_query: String::new(),
        selected_alias: None,
        provider_names,
        provider_idx,
        active_provider,
        models: Vec::new(),
        active_model: "连接中...".to_string(),
        logs: vec![
            "欢迎使用 sshship（纯 Rust 本地优先 ~/.ssh/config 维护与直连工具）".to_string(),
            format!("• 应用配置：{app_config_display}（支持多组本地推理后端与 API Key）"),
            "• 左侧可搜索/点击 Host，按 Ctrl+S 直连 SSH（断开自动返回）；右侧可直接用中文维护配置。".to_string(),
        ],
        proposal: None,
    };
}

pub fn push_host_log(line: String) {
    bridge().snapshot.lock().unwrap().logs.push(line);
}

pub fn reset_exit_flags() {
    let b = bridge();
    b.exit_requested.store(false, Ordering::SeqCst);
    *b.pending_ssh_alias.lock().unwrap() = None;
}

fn send_cmd(cmd: WorkerCmd) {
    if let Some(tx) = bridge().cmd_tx.lock().unwrap().as_ref() {
        let _ = tx.send(cmd);
    }
}

fn drain_events() -> Vec<WorkerEvent> {
    let mut out = Vec::new();
    if let Some(rx) = bridge().evt_rx.lock().unwrap().as_ref() {
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
    }
    out
}

fn fuzzy_matches(host: &HostSummary, query: &str) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {} {} {}",
        host.alias,
        host.patterns.join(" "),
        host.hostname.as_deref().unwrap_or(""),
        host.user.as_deref().unwrap_or(""),
        host.proxy_jump.as_deref().unwrap_or(""),
    )
    .to_ascii_lowercase();
    q.split_whitespace().all(|tok| hay.contains(tok))
}

fn format_host_subtitle(h: &HostSummary) -> String {
    let target = match (&h.user, &h.hostname, &h.port) {
        (Some(u), Some(hn), Some(p)) => format!("{u}@{hn}:{p}"),
        (Some(u), Some(hn), None) => format!("{u}@{hn}"),
        (None, Some(hn), Some(p)) => format!("{hn}:{p}"),
        (None, Some(hn), None) => hn.clone(),
        _ => "(inherit)".to_string(),
    };
    match &h.proxy_jump {
        Some(pj) => format!("{target} via {pj}"),
        None => target,
    }
}

#[component]
pub fn SshshipApp() -> impl IntoElement {
    let snap = bridge().snapshot.lock().unwrap().clone();

    let hosts = signal(snap.hosts);
    let filter_query = signal(snap.filter_query);
    let selected_alias = signal(snap.selected_alias);

    let provider_names = snap.provider_names;
    let provider_idx = signal(snap.provider_idx);
    let active_provider = signal(snap.active_provider);

    let models = signal(snap.models);
    let active_model = signal(snap.active_model);
    let busy = signal(false);

    let chat_draft = signal(String::new());
    let logs = signal(snap.logs);
    let proposal = signal(snap.proposal);

    let config_label = bridge().config_display.lock().unwrap().clone();

    let save_snapshot = move || {
        let mut s = bridge().snapshot.lock().unwrap();
        s.hosts = hosts.get();
        s.filter_query = filter_query.get();
        s.selected_alias = selected_alias.get();
        s.provider_idx = provider_idx.get();
        s.active_provider = active_provider.get();
        s.models = models.get();
        s.active_model = active_model.get();
        s.logs = logs.get();
        s.proposal = proposal.get();
    };

    // Poll background worker events smoothly without blocking UI
    spawn(async move {
        loop {
            for ev in drain_events() {
                match ev {
                    WorkerEvent::ProviderChanged {
                        provider_name,
                        provider_idx: pidx,
                        models: list,
                        active_model: am,
                    } => {
                        active_provider.set(provider_name);
                        provider_idx.set(pidx);
                        models.set(list);
                        active_model.set(am);
                    }
                    WorkerEvent::ModelsLoaded {
                        models: list,
                        active,
                    } => {
                        models.set(list);
                        active_model.set(active);
                    }
                    WorkerEvent::ConfigLoaded {
                        hosts: list,
                        audit_lines,
                        perm_warning,
                    } => {
                        if selected_alias.get().is_none()
                            && let Some(first) = list.iter().find(|h| !h.is_wildcard)
                        {
                            selected_alias.set(Some(first.alias.clone()));
                        }
                        hosts.set(list);
                        if let Some(pw) = perm_warning {
                            logs.update(|l| l.push(format!("⚠️ 权限提示: {pw}")));
                        }
                        for line in audit_lines {
                            logs.update(|l| l.push(line));
                        }
                    }
                    WorkerEvent::Log(line) => {
                        logs.update(|l| l.push(line));
                    }
                    WorkerEvent::Busy(is_busy) => {
                        busy.set(is_busy);
                    }
                    WorkerEvent::ProposalChanged(p) => {
                        proposal.set(p);
                    }
                    WorkerEvent::ProposalWritten {
                        hosts: list,
                        backup_note,
                    } => {
                        hosts.set(list);
                        logs.update(|l| l.push(format!("✅ {backup_note}")));
                    }
                    WorkerEvent::Error(err) => {
                        logs.update(|l| l.push(format!("❌ {err}")));
                    }
                }
            }
            timer(Duration::from_millis(60)).await;
        }
    });

    // Actions
    let connect_selected = move || {
        let alias = selected_alias.get().or_else(|| {
            hosts
                .get()
                .into_iter()
                .find(|h| !h.is_wildcard && fuzzy_matches(h, &filter_query.get()))
                .map(|h| h.alias)
        });
        if let Some(target) = alias {
            save_snapshot();
            *bridge().pending_ssh_alias.lock().unwrap() = Some(target);
            bridge().exit_requested.store(true, Ordering::SeqCst);
        } else {
            logs.update(|l| l.push("请先在左侧选择一个具体的 Host 再直连。".to_string()));
        }
    };

    let inspect_selected = move || {
        if let Some(alias) = selected_alias.get() {
            send_cmd(WorkerCmd::InspectHost(alias));
        } else {
            logs.update(|l| l.push("请先在左侧选择一个 Host。".to_string()));
        }
    };

    let provider_count = provider_names.len();
    let cycle_provider = move || {
        if provider_count > 1 {
            let next = (provider_idx.get() + 1) % provider_count;
            send_cmd(WorkerCmd::SwitchProvider(next));
        } else {
            send_cmd(WorkerCmd::DiscoverModels);
        }
    };

    let cycle_model = move || {
        let list = models.get();
        if list.is_empty() {
            send_cmd(WorkerCmd::DiscoverModels);
            return;
        }
        let cur = active_model.get();
        let idx = list.iter().position(|m| m == &cur).unwrap_or(0);
        let next = list[(idx + 1) % list.len()].clone();
        send_cmd(WorkerCmd::SelectModel(next));
    };

    let confirm_proposal = move || {
        if proposal.get().is_some() {
            send_cmd(WorkerCmd::ConfirmProposal);
        }
    };

    let reject_proposal = move || {
        if proposal.get().is_some() {
            send_cmd(WorkerCmd::RejectProposal);
        }
    };

    on_key("ctrl+q", move |_| {
        bridge().exit_requested.store(true, Ordering::SeqCst);
    });
    on_key("ctrl+s", move |_| connect_selected());
    on_key("ctrl+y", move |_| confirm_proposal());
    on_key("ctrl+n", move |_| reject_proposal());
    on_key("ctrl+r", move |_| send_cmd(WorkerCmd::ReloadConfig));

    view()
        .flex_1()
        .flex_col()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .child(
            // Header bar
            view()
                .flex_row()
                .justify_between()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(move || theme().border)
                .child(text(format!("sshship · {config_label}")))
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(text(move || {
                            let state = if busy.get() { "思考中..." } else { "就绪" };
                            format!("[{}] {} ({state})", active_provider.get(), active_model.get())
                        }))
                        .child(
                            view()
                                .px_1()
                                .bg(move || theme().secondary)
                                .text_color(move || theme().secondary_foreground)
                                .on_press(cycle_provider)
                                .child(text("[切换后端]")),
                        )
                        .child(
                            view()
                                .px_1()
                                .bg(move || theme().secondary)
                                .text_color(move || theme().secondary_foreground)
                                .on_press(cycle_model)
                                .child(text("[切换模型]")),
                        ),
                ),
        )
        .child(
            // Main split pane
            view()
                .flex_1()
                .flex_row()
                .child(
                    // Left pane: Search + Host list + Quick actions
                    view()
                        .w(px(34.0))
                        .flex_col()
                        .border_r_1()
                        .border_color(move || theme().border)
                        .p_1()
                        .gap_1()
                        .child(
                            input()
                                .value(move || filter_query.get())
                                .placeholder("过滤 Host 别名/IP...")
                                .on_change(move |s: &str| filter_query.set(s.to_owned())),
                        )
                        .child(
                            scroll().flex_1().child(
                                view().flex_col().gap_1().child(each(
                                    move || {
                                        let q = filter_query.get();
                                        hosts
                                            .get()
                                            .into_iter()
                                            .filter(|h| fuzzy_matches(h, &q))
                                            .collect::<Vec<_>>()
                                    },
                                    |h| format!("{}:{}", h.alias, h.line_number),
                                    move |item, _| {
                                        let alias_for_click = item.get().alias.clone();
                                        let alias_for_bg = item.get().alias.clone();
                                        let alias_for_fg = item.get().alias.clone();
                                        view()
                                            .flex_col()
                                            .px_1()
                                            .bg(move || {
                                                if selected_alias.get().as_deref()
                                                    == Some(alias_for_bg.as_str())
                                                {
                                                    theme().primary
                                                } else {
                                                    theme().background
                                                }
                                            })
                                            .text_color(move || {
                                                if selected_alias.get().as_deref()
                                                    == Some(alias_for_fg.as_str())
                                                {
                                                    theme().primary_foreground
                                                } else {
                                                    theme().foreground
                                                }
                                            })
                                            .on_press(move || {
                                                selected_alias.set(Some(alias_for_click.clone()));
                                            })
                                            .child(text(move || {
                                                let h = item.get();
                                                if h.is_wildcard {
                                                    format!("* {}", h.alias)
                                                } else {
                                                    h.alias
                                                }
                                            }))
                                            .child(text(move || format_host_subtitle(&item.get())))
                                    },
                                )),
                            ),
                        )
                        .child(
                            view()
                                .border_t_1()
                                .border_color(move || theme().border)
                                .pt_1()
                                .flex_col()
                                .gap_1()
                                .child(
                                    view()
                                        .px_1()
                                        .bg(move || theme().primary)
                                        .text_color(move || theme().primary_foreground)
                                        .on_press(connect_selected)
                                        .child(text("[直连 SSH (Ctrl+S)]")),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .gap_1()
                                        .child(
                                            view()
                                                .px_1()
                                                .bg(move || theme().secondary)
                                                .text_color(move || theme().secondary_foreground)
                                                .on_press(inspect_selected)
                                                .child(text("[ssh -G]")),
                                        )
                                        .child(
                                            view()
                                                .px_1()
                                                .bg(move || theme().secondary)
                                                .text_color(move || theme().secondary_foreground)
                                                .on_press(move || {
                                                    send_cmd(WorkerCmd::RollbackLatest)
                                                })
                                                .child(text("[回滚备份]")),
                                        ),
                                ),
                        ),
                )
                .child(
                    // Right pane: Chat log + Proposal Diff Approval + Input
                    view()
                        .flex_1()
                        .flex_col()
                        .p_1()
                        .gap_1()
                        .child(
                            scroll().flex_1().child(
                                view().flex_col().gap_1().child(each(
                                    move || {
                                        logs.get()
                                            .into_iter()
                                            .enumerate()
                                            .collect::<Vec<_>>()
                                    },
                                    |(i, _)| *i,
                                    move |item, _| text(move || item.get().1),
                                )),
                            ),
                        )
                        .child(when(
                            move || proposal.get().is_some(),
                            move || {
                                let p = proposal.get().unwrap();
                                let badge = if p.validation_ok {
                                    format!("✅ {}", p.validation_message)
                                } else {
                                    format!("❌ {}", p.validation_message)
                                };
                                let diff_text = if p.unified_diff.trim().is_empty() {
                                    "(无文本差异)".to_string()
                                } else {
                                    p.unified_diff.clone()
                                };
                                view()
                                    .flex_col()
                                    .border_t_1()
                                    .border_color(move || theme().border)
                                    .pt_1()
                                    .gap_1()
                                    .child(text(format!("待确认变更提案：{}", p.summary)))
                                    .child(text(badge))
                                    .child(scroll().h(px(10.0)).child(text(diff_text)))
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_2()
                                            .child(
                                                view()
                                                    .px_1()
                                                    .bg(move || theme().primary)
                                                    .text_color(move || theme().primary_foreground)
                                                    .on_press(confirm_proposal)
                                                    .child(text("[确认写入 Ctrl+Y]")),
                                            )
                                            .child(
                                                view()
                                                    .px_1()
                                                    .bg(move || theme().secondary)
                                                    .text_color(move || {
                                                        theme().secondary_foreground
                                                    })
                                                    .on_press(reject_proposal)
                                                    .child(text("[拒绝 Ctrl+N]")),
                                            ),
                                    )
                            },
                        ))
                        .child(
                            view()
                                .border_t_1()
                                .border_color(move || theme().border)
                                .pt_1()
                                .flex_col()
                                .gap_1()
                                .child(text("AI 对话维护（Enter 发送 | Ctrl+Q 退出）："))
                                .child(
                                    input()
                                        .auto_focus(true)
                                        .value(move || chat_draft.get())
                                        .placeholder(
                                            "例如：新增 prod-db，IP 10.0.1.25，用户 deploy，跳板 bastion-hk...",
                                        )
                                        .on_change(move |s: &str| chat_draft.set(s.to_owned()))
                                        .on_submit(move |s: &str| {
                                            let trimmed = s.trim().to_string();
                                            if !trimmed.is_empty() && !busy.get() {
                                                logs.update(|l| l.push(format!("你: {trimmed}")));
                                                chat_draft.set(String::new());
                                                send_cmd(WorkerCmd::SendMessage(trimmed));
                                            }
                                        }),
                                ),
                        ),
                ),
        )
}
