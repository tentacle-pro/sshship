//! Pure Rust NSH TUI root component for `sshship`.
//!
//! Features:
//! - Pure keyboard navigation (`Tab`, Vim `Ctrl+W h/l/w`, `j/k` host select, `/` search, `Enter` connect)
//! - Clean 2-row multiline chat input (`Enter` sends, `Shift+Enter` inserts newline)
//! - Decorated user message cards vs clean unboxed AI long-form output
//! - In-TUI OpenAI-compatible provider settings panel (`Ctrl+P`) persisted to `~/.config/sshship/config.toml`
//! - Context-aware dynamic footer bar

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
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
use ssh_config_core::{ConfigDocument, ConfigEntry, EntryKind, HostSummary, ResolvedConfigView};

use crate::config::ProviderProfile;
use crate::i18n::{Lang, set_current_lang, tr};
use crate::worker::{BootstrapRequest, HostAuthInfo, WorkerCmd, WorkerEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePane {
    Hosts,
    Search,
    Chat,
    Settings,
    Bootstrap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEntryKind {
    User,
    Assistant,
    Tool,
    System,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatEntry {
    pub id: u64,
    pub kind: ChatEntryKind,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub lang: Lang,
    pub hosts: Vec<HostSummary>,
    pub resolved_view: ResolvedConfigView,
    pub raw_config: String,
    pub filter_query: String,
    pub selected_alias: Option<String>,
    pub selected_entry_id: Option<String>,
    pub pinned_entry_id: Option<String>,
    pub providers: Vec<ProviderProfile>,
    pub provider_idx: usize,
    pub active_provider: String,
    pub connected: bool,
    pub models: Vec<String>,
    pub active_model: String,
    pub entries: Vec<ChatEntry>,
    pub next_entry_id: u64,
    pub proposal: Option<ChangeProposal>,
    pub latest_diagnosable_error: Option<(Option<String>, String)>,
}

/// Shared bridge between the NSH UI and the `main()` terminal/SSH loop.
pub struct AppBridge {
    pub config_display: Mutex<String>,
    pub app_config_display: Mutex<String>,
    pub exit_requested: AtomicBool,
    pub has_pending_proposal: AtomicBool,
    pub esc_to_hosts_requested: AtomicBool,
    pub in_hosts_pane: AtomicBool,
    pub pending_ssh_alias: Mutex<Option<String>>,
    pub pending_editor_target: Mutex<Option<(PathBuf, usize)>>,
    pub cmd_tx: Mutex<Option<Sender<WorkerCmd>>>,
    pub evt_rx: Mutex<Option<Receiver<WorkerEvent>>>,
    pub snapshot: Mutex<UiSnapshot>,
}

static BRIDGE: OnceLock<AppBridge> = OnceLock::new();

pub fn bridge() -> &'static AppBridge {
        BRIDGE.get_or_init(|| AppBridge {
        config_display: Mutex::new("~/.ssh/config".to_string()),
        app_config_display: Mutex::new("~/.config/sshship/config.toml".to_string()),
        exit_requested: AtomicBool::new(false),
        has_pending_proposal: AtomicBool::new(false),
        esc_to_hosts_requested: AtomicBool::new(false),
        in_hosts_pane: AtomicBool::new(false),
        pending_ssh_alias: Mutex::new(None),
        pending_editor_target: Mutex::new(None),
        cmd_tx: Mutex::new(None),
        evt_rx: Mutex::new(None),
        snapshot: Mutex::new(UiSnapshot {
            lang: Lang::En,
            hosts: Vec::new(),
            resolved_view: ResolvedConfigView {
                root_path: PathBuf::new(),
                entries: Vec::new(),
                included_files: Vec::new(),
            },
            raw_config: String::new(),
            filter_query: String::new(),
            selected_alias: None,
            selected_entry_id: None,
            pinned_entry_id: None,
            providers: Vec::new(),
            provider_idx: 0,
            active_provider: "lm-studio".to_string(),
            connected: false,
            models: Vec::new(),
            active_model: tr(Lang::from_env(), "Disconnected", "未连接").to_string(),
            entries: Vec::new(),
            next_entry_id: 1,
            proposal: None,
            latest_diagnosable_error: None,
        }),
    })
}

pub fn init_bridge(
    config_display: String,
    app_config_display: String,
    providers: Vec<ProviderProfile>,
    provider_idx: usize,
    tx: Sender<WorkerCmd>,
    rx: Receiver<WorkerEvent>,
) {
    let b = bridge();
    *b.config_display.lock().unwrap() = config_display;
    *b.app_config_display.lock().unwrap() = app_config_display.clone();
    *b.cmd_tx.lock().unwrap() = Some(tx);
    *b.evt_rx.lock().unwrap() = Some(rx);
    b.exit_requested.store(false, Ordering::SeqCst);
    b.has_pending_proposal.store(false, Ordering::SeqCst);
    b.esc_to_hosts_requested.store(false, Ordering::SeqCst);
    b.in_hosts_pane.store(false, Ordering::SeqCst);
    *b.pending_ssh_alias.lock().unwrap() = None;
    *b.pending_editor_target.lock().unwrap() = None;

    let active_provider = providers
        .get(provider_idx)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "lm-studio".to_string());

    let lang = Lang::from_env();
    let welcome = match lang {
        Lang::Zh => vec![
            ChatEntry {
                id: 1,
                kind: ChatEntryKind::System,
                text: format!("欢迎使用 sshship · 配置文件: {app_config_display}"),
            },
            ChatEntry {
                id: 2,
                kind: ChatEntryKind::System,
                text: "提示：Esc 切换 HOSTS区 · Tab 切换 CHAT区 · Ctrl+P 配置模型 API".to_string(),
            },
        ],
        Lang::En => vec![
            ChatEntry {
                id: 1,
                kind: ChatEntryKind::System,
                text: format!("Welcome to sshship · Config: {app_config_display}"),
            },
            ChatEntry {
                id: 2,
                kind: ChatEntryKind::System,
                text: "Tips: Esc -> HOSTS · Tab -> CHAT · Ctrl+P API settings".to_string(),
            },
        ],
    };

    *b.snapshot.lock().unwrap() = UiSnapshot {
        lang,
        hosts: Vec::new(),
        resolved_view: ResolvedConfigView {
            root_path: PathBuf::new(),
            entries: Vec::new(),
            included_files: Vec::new(),
        },
        raw_config: String::new(),
        filter_query: String::new(),
        selected_alias: None,
        selected_entry_id: None,
        pinned_entry_id: None,
        providers,
        provider_idx,
        active_provider,
        connected: false,
        models: Vec::new(),
        active_model: tr(lang, "Connecting...", "连接中...").to_string(),
        entries: welcome,
        next_entry_id: 3,
        proposal: None,
        latest_diagnosable_error: None,
    };
}

pub fn push_host_log(line: String) {
    let mut s = bridge().snapshot.lock().unwrap();
    let id = s.next_entry_id;
    s.next_entry_id += 1;
    let kind = if line.starts_with('⚠') || line.starts_with('❌') {
        ChatEntryKind::Error
    } else {
        ChatEntryKind::System
    };
    s.entries.push(ChatEntry {
        id,
        kind,
        text: line,
    });
}

pub fn push_host_error(line: String, alias: Option<String>) {
    let mut s = bridge().snapshot.lock().unwrap();
    let id = s.next_entry_id;
    s.next_entry_id += 1;
    s.latest_diagnosable_error = Some((alias, line.clone()));
    s.entries.push(ChatEntry {
        id,
        kind: ChatEntryKind::Error,
        text: line,
    });
}

pub fn reset_exit_flags() {
    let b = bridge();
    b.exit_requested.store(false, Ordering::SeqCst);
    *b.pending_ssh_alias.lock().unwrap() = None;
    *b.pending_editor_target.lock().unwrap() = None;
}

pub fn send_cmd(cmd: WorkerCmd) {
    if let Some(tx) = bridge().cmd_tx.lock().unwrap().as_ref() {
        let _ = tx.send(cmd);
    }
}

/// Write `text` directly to the macOS system clipboard (`pbcopy`) for copy-on-select.
pub fn copy_to_system_clipboard(text: &str) {
    if text.is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(mut child) = Command::new("pbcopy").stdin(Stdio::piped()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = text;
}

const GITHUB_URL: &str = "https://github.com/tentacle-pro/sshship";
const TWITTER_URL: &str = "https://x.com/GANDAOfoo";

const GITHUB_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" fill="currentColor" viewBox="0 0 256 256"><path d="M208.31,75.68A59.78,59.78,0,0,0,202.93,28,8,8,0,0,0,196,24a59.75,59.75,0,0,0-48,24H124A59.75,59.75,0,0,0,76,24a8,8,0,0,0-6.93,4,59.78,59.78,0,0,0-5.38,47.68A58.14,58.14,0,0,0,56,104v8a56.06,56.06,0,0,0,48.44,55.47A39.8,39.8,0,0,0,96,192v8H72a24,24,0,0,1-24-24A40,40,0,0,0,8,136a8,8,0,0,0,0,16,24,24,0,0,1,24,24,40,40,0,0,0,40,40H96v16a8,8,0,0,0,16,0V192a24,24,0,0,1,48,0v40a8,8,0,0,0,16,0V192a39.8,39.8,0,0,0-8.44-24.53A56.06,56.06,0,0,0,216,112v-8A58.14,58.14,0,0,0,208.31,75.68ZM200,112a40,40,0,0,1-40,40H112a40,40,0,0,1-40-40v-8a41.74,41.74,0,0,1,6.9-22.48A8,8,0,0,0,80,73.83a43.81,43.81,0,0,1,.79-33.58,43.88,43.88,0,0,1,32.32,20.06A8,8,0,0,0,119.82,64h32.35a8,8,0,0,0,6.74-3.69,43.87,43.87,0,0,1,32.32-20.06A43.81,43.81,0,0,1,192,73.83a8.09,8.09,0,0,0,1,7.65A41.72,41.72,0,0,1,200,104Z"></path></svg>"#;

const TWITTER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" fill="currentColor" viewBox="0 0 256 256"><path d="M247.39,68.94A8,8,0,0,0,240,64H209.57A48.66,48.66,0,0,0,168.1,40a46.91,46.91,0,0,0-33.75,13.7A47.9,47.9,0,0,0,120,88v6.09C79.74,83.47,46.81,50.72,46.46,50.37a8,8,0,0,0-13.65,4.92c-4.31,47.79,9.57,79.77,22,98.18a110.93,110.93,0,0,0,21.88,24.2c-15.23,17.53-39.21,26.74-39.47,26.84a8,8,0,0,0-3.85,11.93c.75,1.12,3.75,5.05,11.08,8.72C53.51,229.7,65.48,232,80,232c70.67,0,129.72-54.42,135.75-124.44l29.91-29.9A8,8,0,0,0,247.39,68.94Zm-45,29.41a8,8,0,0,0-2.32,5.14C196,166.58,143.28,216,80,216c-10.56,0-18-1.4-23.22-3.08,11.51-6.25,27.56-17,37.88-32.48A8,8,0,0,0,92,169.08c-.47-.27-43.91-26.34-44-96,16,13,45.25,33.17,78.67,38.79A8,8,0,0,0,136,104V88a32,32,0,0,1,9.6-22.92A30.94,30.94,0,0,1,167.9,56c12.66.16,24.49,7.88,29.44,19.21A8,8,0,0,0,204.67,80h16Z"></path></svg>"#;

/// Open an external HTTP/HTTPS URL in the system default browser without blocking the TUI.
fn open_external_url(url: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd")
            .args(["/C", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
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

fn fuzzy_matches_entry(entry: &ConfigEntry, query: &str) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {} {} {} {} {} {} {}",
        entry.label,
        entry.patterns.join(" "),
        entry.match_criteria.as_deref().unwrap_or(""),
        entry.hostname.as_deref().unwrap_or(""),
        entry.user.as_deref().unwrap_or(""),
        entry.proxy_jump.as_deref().unwrap_or(""),
        entry.note.as_deref().unwrap_or(""),
        entry.tags.join(" "),
        entry.source_label,
    )
    .to_ascii_lowercase();
    q.split_whitespace().all(|tok| hay.contains(tok))
}

fn format_entry_subtitle(entry: &ConfigEntry, lang: Lang) -> String {
    match entry.kind {
        EntryKind::Host => {
            let target = match (&entry.user, &entry.hostname, &entry.port) {
                (Some(u), Some(hn), Some(p)) => format!("{u}@{hn}:{p}"),
                (Some(u), Some(hn), None) => format!("{u}@{hn}"),
                (None, Some(hn), Some(p)) => format!("{hn}:{p}"),
                (None, Some(hn), None) => hn.clone(),
                _ => "(inherit)".to_string(),
            };
            let base = match &entry.proxy_jump {
                Some(pj) => format!("{target} via {pj}"),
                None => target,
            };
            if entry.is_included {
                format!("{base} · {}", entry.source_label)
            } else {
                base
            }
        }
        EntryKind::HostRule | EntryKind::MatchRule => {
            let n = entry.affected_host_count;
            let impact = match lang {
                Lang::Zh => format!("↳ 影响 {n} 台主机"),
                Lang::En => format!(
                    "↳ affects {n} {}",
                    if n == 1 { "host" } else { "hosts" }
                ),
            };
            if entry.is_included {
                format!("{impact} · {}", entry.source_label)
            } else {
                impact
            }
        }
    }
}

fn checkbox_badge(checked: impl Fn() -> bool + 'static) -> impl IntoElement {
    let checked = std::sync::Arc::new(checked);
    let c1 = checked.clone();
    let c2 = checked.clone();
    let c3 = checked;
    view()
        .px_1()
        .bg(move || {
            if c1() {
                theme().primary
            } else {
                theme().secondary
            }
        })
        .text_color(move || {
            if c2() {
                theme().primary_foreground
            } else {
                theme().muted_foreground
            }
        })
        .child(text(move || if c3() { "✓" } else { " " }))
}

fn truncate_line(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

fn truncate_block_lines(raw: &str, max_chars: usize) -> String {
    raw.lines()
        .map(|l| truncate_line(l, max_chars))
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_entry_badge(entry: &ConfigEntry) -> String {
    match entry.kind {
        EntryKind::Host => format!("[HOST] {}", entry.label),
        EntryKind::HostRule => format!("[RULE] {}", entry.label),
        EntryKind::MatchRule => format!("[MATCH] {}", entry.label),
    }
}

#[component]
pub fn SshshipApp() -> impl IntoElement {
    let snap = bridge().snapshot.lock().unwrap().clone();

    let lang = signal(snap.lang);
    let hosts = signal(snap.hosts);
    let resolved_view = signal(snap.resolved_view);
    let raw_config = signal(snap.raw_config);
    let filter_query = signal(snap.filter_query);
    let selected_alias = signal(snap.selected_alias);
    let selected_entry_id = signal(snap.selected_entry_id);
    let pinned_entry_id = signal(snap.pinned_entry_id);

    let providers = signal(snap.providers);
    let provider_idx = signal(snap.provider_idx);
    let active_provider = signal(snap.active_provider);
    let connected = signal(snap.connected);

    let models = signal(snap.models);
    let active_model = signal(snap.active_model);
    let busy = signal(false);

    let entries = signal(snap.entries);
    let next_id = signal(snap.next_entry_id);
    let proposal = signal(snap.proposal);
    let latest_diagnosable_error = signal(snap.latest_diagnosable_error);

    let active_pane = signal(ActivePane::Chat);

    let chat_draft = signal(String::new());

    // Provider settings form drafts
    let form_editing_name = signal(Option::<String>::None);
    let form_name = signal(String::new());
    let form_url = signal("http://127.0.0.1:1234/v1".to_string());
    let form_key = signal(String::new());
    let form_model = signal(String::new());
    let pending_delete_provider = signal(Option::<usize>::None);

    // Host bootstrap wizard drafts (password is masked & never sent to AI)
    let boot_original_alias = signal(Option::<String>::None);
    let boot_alias = signal(String::new());
    let boot_hostname = signal(String::new());
    let boot_port = signal("22".to_string());
    let boot_user = signal("root".to_string());
    let boot_proxy = signal(String::new());
    let boot_note = signal(String::new());
    let boot_password = signal(String::new());
    let boot_save_keychain = signal(true);
    let boot_setup_key = signal(true);
    let boot_sync_terminfo = signal(true);
    let boot_is_edit = signal(false);
    let host_auth_info = signal(Option::<HostAuthInfo>::None);
    let last_queried_auth_alias = signal(Option::<String>::None);

    let search_ref = element_ref();
    let chat_ref = element_ref();

    let config_label = bridge().config_display.lock().unwrap().clone();
    let app_config_label = bridge().app_config_display.lock().unwrap().clone();

    let push_entry = move |kind: ChatEntryKind, text: String| {
        let id = next_id.get();
        next_id.set(id + 1);
        entries.update(|list| list.push(ChatEntry { id, kind, text }));
    };

    let save_snapshot = move || {
        let mut s = bridge().snapshot.lock().unwrap();
        s.lang = lang.get();
        s.hosts = hosts.get();
        s.resolved_view = resolved_view.get();
        s.raw_config = raw_config.get();
        s.filter_query = filter_query.get();
        s.selected_alias = selected_alias.get();
        s.selected_entry_id = selected_entry_id.get();
        s.pinned_entry_id = pinned_entry_id.get();
        s.providers = providers.get();
        s.provider_idx = provider_idx.get();
        s.active_provider = active_provider.get();
        s.connected = connected.get();
        s.models = models.get();
        s.active_model = active_model.get();
        s.entries = entries.get();
        s.next_entry_id = next_id.get();
        s.proposal = proposal.get();
        s.latest_diagnosable_error = latest_diagnosable_error.get();
    };

    let focus_hosts = move || {
        chat_ref.blur();
        search_ref.blur();
        bridge().in_hosts_pane.store(true, Ordering::SeqCst);
        active_pane.set(ActivePane::Hosts);
    };

    let focus_search = move || {
        chat_ref.blur();
        bridge().in_hosts_pane.store(false, Ordering::SeqCst);
        active_pane.set(ActivePane::Search);
        search_ref.focus();
    };

    let focus_chat = move || {
        search_ref.blur();
        bridge().in_hosts_pane.store(false, Ordering::SeqCst);
        active_pane.set(ActivePane::Chat);
        chat_ref.focus();
    };

    let notify_busy = move || {
        push_entry(
            ChatEntryKind::System,
            tr(
                lang.get(),
                "◐ Model is responding — input and config panels are locked until it finishes.",
                "◐ 模型正在响应中，输入框与配置面板已暂时锁定，请等待完成。",
            )
            .to_string(),
        );
    };

    let toggle_settings = move || {
        if busy.get() {
            notify_busy();
            return;
        }
        pending_delete_provider.set(None);
        if active_pane.get() == ActivePane::Settings {
            focus_chat();
        } else {
            chat_ref.blur();
            search_ref.blur();
            bridge().in_hosts_pane.store(false, Ordering::SeqCst);
            active_pane.set(ActivePane::Settings);
        }
    };

    let open_new_bootstrap = move || {
        if busy.get() {
            notify_busy();
            return;
        }
        if active_pane.get() == ActivePane::Bootstrap {
            focus_chat();
        } else {
            boot_original_alias.set(None);
            boot_alias.set(String::new());
            boot_hostname.set(String::new());
            boot_port.set("22".to_string());
            boot_user.set(String::new());
            boot_proxy.set(String::new());
            boot_note.set(String::new());
            boot_password.set(String::new());
            boot_save_keychain.set(true);
            boot_setup_key.set(true);
            boot_is_edit.set(false);
            chat_ref.blur();
            search_ref.blur();
            bridge().in_hosts_pane.store(false, Ordering::SeqCst);
            active_pane.set(ActivePane::Bootstrap);
        }
    };

    let current_selected_entry = move || -> Option<ConfigEntry> {
        let view = resolved_view.get();
        if let Some(id) = selected_entry_id.get()
            && let Some(e) = view.entry_by_id(&id)
        {
            return Some(e.clone());
        }
        if let Some(alias) = selected_alias.get()
            && let Some(e) = view.entry_by_alias(&alias)
        {
            return Some(e.clone());
        }
        None
    };

    let open_selected_bootstrap = move || {
        if busy.get() {
            notify_busy();
            return;
        }
        if active_pane.get() == ActivePane::Bootstrap {
            focus_chat();
            return;
        }
        if let Some(entry) = current_selected_entry() {
            if entry.kind.is_rule() {
                let msg = tr(
                    lang.get(),
                    "Rule/Match blocks are edited via AI chat + Diff proposal (press `p` to pin it to AI).",
                    "Rule / Match 规则块不支持表单编辑，请按 `p` Pin 给 AI 对话生成 Diff 提案修改。",
                )
                .to_string();
                push_entry(ChatEntryKind::System, msg);
                return;
            }
            if entry.is_included {
                let msg = match lang.get() {
                    Lang::Zh => format!(
                        "主机 `{}` 来自 Include 子文件 `{}`（当前表单仅编辑主配置文件，可按 `p` Pin 给 AI 查看/讨论）。",
                        entry.label,
                        entry.source_path.display()
                    ),
                    Lang::En => format!(
                        "Host `{}` comes from included file `{}` (form edits main config only; press `p` to pin to AI).",
                        entry.label,
                        entry.source_path.display()
                    ),
                };
                push_entry(ChatEntryKind::System, msg);
                return;
            }
            boot_original_alias.set(Some(entry.label.clone()));
            boot_alias.set(entry.label);
            boot_hostname.set(entry.hostname.unwrap_or_default());
            boot_port.set(entry.port.unwrap_or_else(|| "22".to_string()));
            boot_user.set(entry.user.unwrap_or_default());
            boot_proxy.set(entry.proxy_jump.unwrap_or_default());
            boot_note.set(entry.note.unwrap_or_default());
            boot_password.set(String::new());
            boot_is_edit.set(true);
            chat_ref.blur();
            search_ref.blur();
            bridge().in_hosts_pane.store(false, Ordering::SeqCst);
            active_pane.set(ActivePane::Bootstrap);
        } else {
            open_new_bootstrap();
        }
    };

    let toggle_bootstrap = move || {
        if active_pane.get() == ActivePane::Hosts {
            open_selected_bootstrap();
        } else {
            open_new_bootstrap();
        }
    };

    // Poll background worker events smoothly without blocking UI
    spawn(async move {
        loop {
            if bridge().esc_to_hosts_requested.swap(false, Ordering::SeqCst) {
                focus_hosts();
            }
            for ev in drain_events() {
                match ev {
                    WorkerEvent::ProvidersUpdated {
                        providers: list,
                        active_idx,
                    } => {
                        providers.set(list);
                        provider_idx.set(active_idx);
                    }
                    WorkerEvent::ProviderChanged {
                        provider_name,
                        provider_idx: pidx,
                        connected: ok,
                        models: list,
                        active_model: am,
                    } => {
                        active_provider.set(provider_name);
                        provider_idx.set(pidx);
                        connected.set(ok);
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
                        resolved_view: rview,
                        raw_content,
                        audit_lines,
                        perm_warning,
                    } => {
                        // Preserve existing selection by id or alias, else select first connectable host (or first entry)
                        let next_sel = selected_entry_id
                            .get()
                            .and_then(|id| rview.entry_by_id(&id))
                            .or_else(|| {
                                selected_alias
                                    .get()
                                    .and_then(|a| rview.entry_by_alias(&a))
                            })
                            .or_else(|| rview.entries.iter().find(|e| e.kind == EntryKind::Host))
                            .or_else(|| rview.entries.first())
                            .cloned();
                        if let Some(sel) = next_sel {
                            selected_entry_id.set(Some(sel.id.clone()));
                            selected_alias.set(if sel.kind == EntryKind::Host {
                                Some(sel.label.clone())
                            } else {
                                None
                            });
                        } else {
                            selected_entry_id.set(None);
                            selected_alias.set(None);
                        }
                        // Clear stale pin if the pinned entry no longer exists
                        if let Some(pid) = pinned_entry_id.get()
                            && rview.entry_by_id(&pid).is_none()
                        {
                            pinned_entry_id.set(None);
                        }
                        hosts.set(list);
                        resolved_view.set(rview);
                        raw_config.set(raw_content);
                        last_queried_auth_alias.set(None);
                        if let Some(pw) = perm_warning {
                            push_entry(
                                ChatEntryKind::Error,
                                format!("{}: {pw}", tr(lang.get(), "Permission", "权限提示")),
                            );
                        }
                        for line in audit_lines {
                            push_entry(ChatEntryKind::Error, line);
                        }
                    }
                    WorkerEvent::BootstrapOpened(prefill) => {
                        let exists = hosts.get().iter().any(|h| h.alias == prefill.alias);
                        boot_is_edit.set(exists);
                        boot_original_alias.set(if exists {
                            Some(prefill.alias.clone())
                        } else {
                            None
                        });
                        boot_alias.set(prefill.alias);
                        boot_hostname.set(prefill.hostname);
                        boot_port.set(prefill.port);
                        boot_user.set(prefill.user);
                        boot_proxy.set(prefill.proxy_jump.unwrap_or_default());
                        boot_note.set(prefill.note.unwrap_or_default());
                        boot_save_keychain.set(prefill.save_to_keychain.unwrap_or(true));
                        boot_setup_key.set(prefill.setup_ed25519_key.unwrap_or(true));
                        boot_password.set(String::new());
                        chat_ref.blur();
                        search_ref.blur();
                        active_pane.set(ActivePane::Bootstrap);
                    }
                    WorkerEvent::HostAuthStatus(info) => {
                        host_auth_info.set(Some(info));
                    }
                    WorkerEvent::AssistantReply(reply) => {
                        push_entry(ChatEntryKind::Assistant, reply);
                    }
                    WorkerEvent::ToolLog(line) => {
                        push_entry(ChatEntryKind::Tool, line);
                    }
                    WorkerEvent::SystemLog(line) => {
                        push_entry(ChatEntryKind::System, line);
                    }
                    WorkerEvent::SuccessLog(line) => {
                        push_entry(ChatEntryKind::Success, line);
                    }
                    WorkerEvent::Busy(is_busy) => {
                        busy.set(is_busy);
                        if is_busy {
                            chat_ref.blur();
                        } else if active_pane.get() == ActivePane::Chat {
                            chat_ref.focus();
                        }
                        // Only arm Ctrl+Y / Ctrl+N approval once the AI turn has finished so the
                        // worker is immediately ready to process ConfirmProposal without queuing.
                        let ready = !is_busy && proposal.get().is_some();
                        bridge().has_pending_proposal.store(ready, Ordering::SeqCst);
                    }
                    WorkerEvent::ProposalChanged(p) => {
                        let ready = !busy.get() && p.is_some();
                        bridge().has_pending_proposal.store(ready, Ordering::SeqCst);
                        proposal.set(p);
                    }
                    WorkerEvent::ProposalWritten {
                        hosts: list,
                        resolved_view: rview,
                        raw_content,
                        backup_note,
                    } => {
                        bridge()
                            .has_pending_proposal
                            .store(false, Ordering::SeqCst);
                        if let Some(pid) = pinned_entry_id.get()
                            && rview.entry_by_id(&pid).is_none()
                        {
                            pinned_entry_id.set(None);
                        }
                        hosts.set(list);
                        resolved_view.set(rview);
                        raw_config.set(raw_content);
                        last_queried_auth_alias.set(None);
                        push_entry(ChatEntryKind::Success, backup_note);
                    }
                    WorkerEvent::DiagnosableError { message, alias } => {
                        latest_diagnosable_error.set(Some((alias, message.clone())));
                        push_entry(ChatEntryKind::Error, message);
                    }
                    WorkerEvent::Error(err) => {
                        push_entry(ChatEntryKind::Error, err);
                    }
                }
            }
            if let Some(alias) = selected_alias.get() {
                if last_queried_auth_alias.get().as_deref() != Some(alias.as_str()) {
                    last_queried_auth_alias.set(Some(alias.clone()));
                    let is_wc = hosts
                        .get()
                        .iter()
                        .find(|h| h.alias == alias)
                        .is_some_and(|h| h.is_wildcard);
                    if is_wc {
                        host_auth_info.set(None);
                    } else {
                        send_cmd(WorkerCmd::QueryHostAuth(alias));
                    }
                }
            } else if last_queried_auth_alias.get().is_some() {
                last_queried_auth_alias.set(None);
                host_auth_info.set(None);
            }
            timer(Duration::from_millis(60)).await;
        }
    });

    // Helper: move selection up/down along the exact OpenSSH parse-ordered list
    let move_host_selection = move |delta: isize| {
        let q = filter_query.get();
        let filtered: Vec<ConfigEntry> = resolved_view
            .get()
            .entries
            .into_iter()
            .filter(|e| fuzzy_matches_entry(e, &q))
            .collect();
        if filtered.is_empty() {
            return;
        }
        let cur_idx = selected_entry_id
            .get()
            .and_then(|sel| filtered.iter().position(|e| e.id == sel))
            .unwrap_or(0) as isize;
        let next = (cur_idx + delta).clamp(0, (filtered.len() - 1) as isize) as usize;
        let chosen = &filtered[next];
        selected_entry_id.set(Some(chosen.id.clone()));
        selected_alias.set(if chosen.kind == EntryKind::Host {
            Some(chosen.label.clone())
        } else {
            None
        });
    };

    let toggle_pin_selected = move || {
        let Some(entry) = current_selected_entry() else {
            return;
        };
        if pinned_entry_id.get().as_deref() == Some(entry.id.as_str()) {
            pinned_entry_id.set(None);
        } else {
            pinned_entry_id.set(Some(entry.id));
        }
    };

    let open_selected_in_editor = move || {
        if busy.get() {
            notify_busy();
            return;
        }
        let Some(entry) = current_selected_entry() else {
            push_entry(
                ChatEntryKind::System,
                tr(
                    lang.get(),
                    "Select a host or rule on the left first.",
                    "请先在左侧选择一个主机或规则。",
                )
                .to_string(),
            );
            return;
        };
        if !entry.source_path.is_file() {
            let msg = match lang.get() {
                Lang::Zh => format!("配置文件不存在：{}", entry.source_path.display()),
                Lang::En => format!("Config file does not exist: {}", entry.source_path.display()),
            };
            push_entry(ChatEntryKind::Error, msg);
            return;
        }
        save_snapshot();
        *bridge().pending_editor_target.lock().unwrap() =
            Some((entry.source_path, entry.line_number));
        bridge().exit_requested.store(true, Ordering::SeqCst);
    };

    let connect_selected = move || {
        let entry = current_selected_entry().or_else(|| {
            let q = filter_query.get();
            resolved_view
                .get()
                .entries
                .into_iter()
                .find(|e| e.kind == EntryKind::Host && fuzzy_matches_entry(e, &q))
        });
        if let Some(target) = entry {
            if !target.kind.is_connectable() {
                let msg = match lang.get() {
                    Lang::Zh => format!(
                        "`{}` 是配置规则块（非可直连主机），可按 `p` Pin 给 AI 分析或查看右侧影响的主机。",
                        target.label
                    ),
                    Lang::En => format!(
                        "`{}` is a rule block (not connectable). Press `p` to pin it to AI or inspect affected hosts on the right.",
                        target.label
                    ),
                };
                push_entry(ChatEntryKind::System, msg);
                return;
            }
            save_snapshot();
            *bridge().pending_ssh_alias.lock().unwrap() = Some(target.label);
            bridge().exit_requested.store(true, Ordering::SeqCst);
        } else {
            push_entry(
                ChatEntryKind::System,
                tr(
                    lang.get(),
                    "Select a specific host on the left before connecting.",
                    "请先在左侧选择一个具体的 Host 再直连。",
                )
                .to_string(),
            );
        }
    };

    let check_full_config = move || {
        send_cmd(WorkerCmd::CheckConfig);
    };

    let sync_terminfo_selected = move || {
        if let Some(alias) = selected_alias.get() {
            send_cmd(WorkerCmd::SyncTerminfo(alias));
        } else {
            push_entry(
                ChatEntryKind::System,
                tr(
                    lang.get(),
                    "Select a host on the left first.",
                    "请先在左侧选择一个 Host。",
                )
                .to_string(),
            );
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
        if !busy.get()
            && proposal.get().is_some()
            && bridge()
                .has_pending_proposal
                .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            send_cmd(WorkerCmd::ConfirmProposal);
        }
    };

    let reject_proposal = move || {
        if !busy.get()
            && proposal.get().is_some()
            && bridge()
                .has_pending_proposal
                .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            send_cmd(WorkerCmd::RejectProposal);
        }
    };

    let reset_provider_form = move || {
        form_editing_name.set(None);
        form_name.set(String::new());
        form_url.set("http://127.0.0.1:1234/v1".to_string());
        form_key.set(String::new());
        form_model.set(String::new());
    };

    let submit_new_provider = move || {
        let name = form_name.get().trim().to_string();
        let base_url = form_url.get().trim().to_string();
        if name.is_empty() || base_url.is_empty() {
            let msg = tr(
                lang.get(),
                "Provider name and Base URL cannot be empty.",
                "后端名称和 Base URL 不能为空。",
            )
            .to_string();
            push_entry(ChatEntryKind::Error, msg);
            return;
        }
        let mut list = providers.get();
        let existing_idx = list.iter().position(|p| p.name == name);

        let typed_key = form_key.get().trim().to_string();
        let (api_key, api_key_env) = if !typed_key.is_empty() {
            (Some(typed_key), None)
        } else if let Some(pos) = existing_idx {
            // Keep existing key/env when editing and leaving API Key blank
            (list[pos].api_key.clone(), list[pos].api_key_env.clone())
        } else {
            (None, None)
        };

        let default_model = {
            let m = form_model.get().trim().to_string();
            if m.is_empty() { None } else { Some(m) }
        };

        let profile = ProviderProfile {
            name: name.clone(),
            base_url,
            api_key,
            api_key_env,
            default_model,
        };
        let target_idx = if let Some(pos) = existing_idx {
            list[pos] = profile;
            pos
        } else {
            list.push(profile);
            list.len() - 1
        };

        reset_provider_form();
        send_cmd(WorkerCmd::SaveProviders {
            providers: list,
            active_idx: target_idx,
        });
    };

    let submit_bootstrap = move || {
        let original_alias = boot_original_alias.get();
        let alias = boot_alias.get().trim().to_string();
        let hostname = boot_hostname.get().trim().to_string();
        let user = boot_user.get().trim().to_string();
        if alias.is_empty() || hostname.is_empty() || user.is_empty() {
            let msg = tr(
                lang.get(),
                "Alias, HostName, and User are required.",
                "Alias、HostName 和 User 不能为空。",
            )
            .to_string();
            push_entry(ChatEntryKind::Error, msg);
            return;
        }
        let is_rename = original_alias
            .as_deref()
            .is_some_and(|orig| orig.trim() != alias);
        if original_alias.is_none() || is_rename {
            let duplicate = hosts.get().into_iter().any(|h| {
                !h.is_wildcard
                    && (h.alias == alias || h.patterns.iter().any(|p| p == &alias))
            });
            if duplicate {
                let msg = match lang.get() {
                    Lang::Zh => format!(
                        "主机别名 `{alias}` 已存在，禁止重名提交，请修改后再保存。"
                    ),
                    Lang::En => format!(
                        "Host alias `{alias}` already exists; choose a unique alias before saving."
                    ),
                };
                push_entry(ChatEntryKind::Error, msg);
                return;
            }
        }
        let port = {
            let p = boot_port.get().trim().to_string();
            if p.is_empty() { "22".to_string() } else { p }
        };
        let proxy_jump = {
            let pj = boot_proxy.get().trim().to_string();
            if pj.is_empty() { None } else { Some(pj) }
        };
        let password = boot_password.get();
        let note = ssh_config_core::truncate_host_note(&boot_note.get());
        // Immediately clear plaintext password from UI signal memory
        boot_password.set(String::new());

        if is_rename {
            selected_alias.set(Some(alias.clone()));
        }
        boot_original_alias.set(None);
        send_cmd(WorkerCmd::BootstrapHost(BootstrapRequest {
            original_alias,
            alias,
            hostname,
            port,
            user,
            proxy_jump,
            note,
            password,
            save_to_keychain: boot_save_keychain.get(),
            setup_ed25519_key: boot_setup_key.get(),
            sync_terminfo: boot_sync_terminfo.get(),
        }));
        boot_note.set(String::new());
        focus_chat();
    };

    // Global & Pane-aware keyboard shortcuts
    on_key("ctrl+q", move |_| {
        bridge().exit_requested.store(true, Ordering::SeqCst);
    });
    on_key("ctrl+g", move |_| check_full_config());
    on_key("ctrl+y", move |_| confirm_proposal());
    on_key("ctrl+n", move |_| {
        if bridge().has_pending_proposal.load(Ordering::SeqCst) {
            reject_proposal();
        } else {
            open_new_bootstrap();
        }
    });
    on_key("ctrl+r", move |_| send_cmd(WorkerCmd::ReloadConfig));
    on_key("ctrl+p", move |_| toggle_settings());
    on_key("ctrl+l", move |_| {
        let next = lang.get().toggle();
        set_current_lang(next);
        lang.set(next);
    });

    // Tab switches between Hosts list and Chat input
    on_key("tab", move |_| match active_pane.get() {
        ActivePane::Chat => focus_hosts(),
        ActivePane::Hosts | ActivePane::Search => focus_chat(),
        ActivePane::Settings | ActivePane::Bootstrap => {}
    });

    // Hosts-pane Vim navigation: j / k / ArrowDown / ArrowUp / / / n / Enter
    on_key("j", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            move_host_selection(1);
        }
    });
    on_key("k", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            move_host_selection(-1);
        }
    });
    on_key("down", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            move_host_selection(1);
        }
    });
    on_key("up", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            move_host_selection(-1);
        }
    });
    on_key("/", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            focus_search();
        }
    });
    on_key("n", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            open_new_bootstrap();
        }
    });
    on_key("e", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            open_selected_bootstrap();
        }
    });
    on_key("p", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            toggle_pin_selected();
        }
    });
    on_key("v", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            open_selected_in_editor();
        }
    });
    on_key("enter", move |_| {
        if active_pane.get() == ActivePane::Hosts {
            connect_selected();
        }
    });
    on_key("escape", move |_| match active_pane.get() {
        ActivePane::Search | ActivePane::Settings | ActivePane::Bootstrap => focus_hosts(),
        ActivePane::Chat => focus_hosts(),
        ActivePane::Hosts => {}
    });

    view()
        .flex_1()
        .flex_col()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .child(
            // Clean minimal Header Bar
            view()
                .flex_row()
                .justify_between()
                .items_center()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(move || theme().border)
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(text(concat!("⚓ sshship v", env!("CARGO_PKG_VERSION"))))
                        .child(
                            text(config_label)
                                .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .items_center()
                        .child(
                            view()
                                .px_1()
                                .items_center()
                                .justify_center()
                                .text_color(move || theme().muted_foreground)
                                .on_press(move || open_external_url(GITHUB_URL))
                                .child(
                                    svg(GITHUB_SVG)
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            view()
                                .px_1()
                                .items_center()
                                .justify_center()
                                .text_color(move || theme().muted_foreground)
                                .on_press(move || open_external_url(TWITTER_URL))
                                .child(
                                    svg(TWITTER_SVG)
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .text_color(move || theme().foreground),
                                ),
                        )
                        .child(
                            text(move || {
                                let dot = if connected.get() { "●" } else { "○" };
                                let model = active_model.get();
                                let model_label = if connected.get() && model.trim().is_empty() {
                                    tr(lang.get(), "Select model", "未选模型").to_string()
                                } else {
                                    model
                                };
                                let state = if busy.get() {
                                    tr(lang.get(), " · thinking", " · 思考中")
                                } else {
                                    ""
                                };
                                format!(
                                    "{dot} [{}] {model_label}{state}",
                                    active_provider.get(),
                                )
                            })
                            .text_color(move || {
                                if connected.get() && active_model.get().trim().is_empty() {
                                    theme().destructive
                                } else if connected.get() {
                                    theme().primary
                                } else {
                                    theme().muted_foreground
                                }
                            }),
                        )
                        .child(
                            view()
                                .px_1()
                                .bg(move || {
                                    if active_pane.get() == ActivePane::Settings {
                                        theme().primary
                                    } else {
                                        theme().secondary
                                    }
                                })
                                .text_color(move || {
                                    if active_pane.get() == ActivePane::Settings {
                                        theme().primary_foreground
                                    } else {
                                        theme().secondary_foreground
                                    }
                                })
                                .on_press(toggle_settings)
                                .child(text(move || tr(lang.get(), "[⚙ API]", "[⚙ API配置]"))),
                        ),
                ),
        )
        .child(
            // Main Body: 3-pane adaptive layout (Left HOSTS | Center flex_1 CHAT | Right INSPECTOR)
            view()
                .flex_1()
                .flex_row()
                .child(
                    // Left pane: bounded width (20..33 cols) so long labels never crush the Chat pane
                    view()
                        .flex_shrink_0()
                        .min_w(px(160.0))
                        .max_w(px(264.0))
                        .flex_col()
                        .border_r_1()
                        .border_color(move || {
                            if matches!(active_pane.get(), ActivePane::Hosts | ActivePane::Search) {
                                theme().primary
                            } else {
                                theme().border
                            }
                        })
                        .p_1()
                        .gap_1()
                        .child(
                            // Pane title + / search box
                            view()
                                .flex_col()
                                .gap_1()
                                .child(
                                    text(move || {
                                        let rv = resolved_view.get();
                                        let host_count = rv
                                            .entries
                                            .iter()
                                            .filter(|e| e.kind == EntryKind::Host)
                                            .count();
                                        let rule_count = rv.entries.len().saturating_sub(host_count);
                                        let mark = if matches!(
                                            active_pane.get(),
                                            ActivePane::Hosts | ActivePane::Search
                                        ) {
                                            "▸ "
                                        } else {
                                            "  "
                                        };
                                        if rule_count > 0 {
                                            format!("{mark}HOSTS ({host_count}) · RULES ({rule_count})")
                                        } else {
                                            format!("{mark}HOSTS ({host_count})")
                                        }
                                    })
                                    .text_color(move || {
                                        if matches!(
                                            active_pane.get(),
                                            ActivePane::Hosts | ActivePane::Search
                                        ) {
                                            theme().primary
                                        } else {
                                            theme().muted_foreground
                                        }
                                    }),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .px_1()
                                        .border_1()
                                        .border_color(move || {
                                            if active_pane.get() == ActivePane::Search {
                                                theme().primary
                                            } else {
                                                theme().border
                                            }
                                        })
                                        .child(
                                            text("/ ")
                                                .text_color(move || theme().muted_foreground),
                                        )
                                        .child(
                                            input()
                                                .element_ref(&search_ref)
                                                .flex_1()
                                                .value(move || filter_query.get())
                                                .placeholder(move || {
                                                    tr(
                                                        lang.get(),
                                                        "Filter alias / IP...",
                                                        "搜索主机别名 / IP...",
                                                    )
                                                    .to_string()
                                                })
                                                .submit_behavior(SubmitBehavior::BlurAndSubmit)
                                                .on_focus(move || {
                                                    chat_ref.blur();
                                                    bridge()
                                                        .in_hosts_pane
                                                        .store(false, Ordering::SeqCst);
                                                    active_pane.set(ActivePane::Search);
                                                })
                                                .on_change(move |s: &str| {
                                                    active_pane.set(ActivePane::Search);
                                                    filter_query.set(s.to_owned());
                                                })
                                                .on_submit(move |_: &str| {
                                                    focus_hosts();
                                                }),
                                        ),
                                ),
                        )
                        .child(
                            // Scrollable ordered Host & Rule list (exact OpenSSH parse order)
                            scroll().flex_1().child(
                                view().flex_col().gap_1().child(each(
                                    move || {
                                        let q = filter_query.get();
                                        resolved_view
                                            .get()
                                            .entries
                                            .into_iter()
                                            .filter(|e| fuzzy_matches_entry(e, &q))
                                            .collect::<Vec<_>>()
                                    },
                                    |e| e.id.clone(),
                                    move |item, _| {
                                        let entry_init = item.get();
                                        let id_click = entry_init.id.clone();
                                        let alias_click = if entry_init.kind == EntryKind::Host {
                                            Some(entry_init.label.clone())
                                        } else {
                                            None
                                        };
                                        let id_bg1 = entry_init.id.clone();
                                        let id_bg2 = entry_init.id.clone();
                                        let id_bg3 = entry_init.id.clone();
                                        let id_fg = entry_init.id.clone();
                                        let id_sub = entry_init.id.clone();
                                        let id_note = entry_init.id.clone();
                                        let is_rule = entry_init.kind.is_rule();
                                        // Paint selection `.bg(...)` on each 1-row child instead of the 3-row parent,
                                        // because nsh-platform-tui skips bandless fills on views >= CONTAINER_ROWS (3).
                                        view()
                                            .flex_col()
                                            .on_press(move || {
                                                selected_entry_id.set(Some(id_click.clone()));
                                                selected_alias.set(alias_click.clone());
                                                focus_hosts();
                                            })
                                            .child(
                                                view()
                                                    .px_1()
                                                    .bg(move || {
                                                        if selected_entry_id.get().as_deref()
                                                            == Some(id_bg1.as_str())
                                                        {
                                                            theme().primary
                                                        } else if is_rule {
                                                            theme().secondary
                                                        } else {
                                                            theme().background
                                                        }
                                                    })
                                                    .child(
                                                        text(move || {
                                                            let e = item.get();
                                                            let pin_prefix = if pinned_entry_id
                                                                .get()
                                                                .as_deref()
                                                                == Some(e.id.as_str())
                                                            {
                                                                "📌 "
                                                            } else {
                                                                ""
                                                            };
                                                            let title = match e.kind {
                                                                EntryKind::Host => {
                                                                    let tags_suffix = if e
                                                                        .tags
                                                                        .is_empty()
                                                                    {
                                                                        String::new()
                                                                    } else {
                                                                        format!(
                                                                            " [{}]",
                                                                            e.tags.join(",")
                                                                        )
                                                                    };
                                                                    format!(
                                                                        "{pin_prefix}{}{tags_suffix}",
                                                                        e.label
                                                                    )
                                                                }
                                                                EntryKind::HostRule => {
                                                                    format!(
                                                                        "{pin_prefix}§ [RULE] {}",
                                                                        e.label
                                                                    )
                                                                }
                                                                EntryKind::MatchRule => {
                                                                    format!(
                                                                        "{pin_prefix}§ [MATCH] {}",
                                                                        e.label
                                                                    )
                                                                }
                                                            };
                                                            truncate_line(&title, 28)
                                                        })
                                                        .whitespace_nowrap()
                                                        .text_color(move || {
                                                            if selected_entry_id.get().as_deref()
                                                                == Some(id_fg.as_str())
                                                            {
                                                                theme().primary_foreground
                                                            } else if is_rule {
                                                                theme().muted_foreground
                                                            } else {
                                                                theme().foreground
                                                            }
                                                        }),
                                                    ),
                                            )
                                            .child(
                                                view()
                                                    .px_1()
                                                    .bg(move || {
                                                        if selected_entry_id.get().as_deref()
                                                            == Some(id_bg2.as_str())
                                                        {
                                                            theme().primary
                                                        } else if is_rule {
                                                            theme().secondary
                                                        } else {
                                                            theme().background
                                                        }
                                                    })
                                                    .child(
                                                        text(move || {
                                                            truncate_line(
                                                                &format_entry_subtitle(
                                                                    &item.get(),
                                                                    lang.get(),
                                                                ),
                                                                30,
                                                            )
                                                        })
                                                        .whitespace_nowrap()
                                                        .text_color(move || {
                                                            if selected_entry_id.get().as_deref()
                                                                == Some(id_sub.as_str())
                                                            {
                                                                theme().primary_foreground
                                                            } else {
                                                                theme().muted_foreground
                                                            }
                                                        }),
                                                    ),
                                            )
                                            .child(when(
                                                move || item.get().note.is_some(),
                                                move || {
                                                    let id_bg3 = id_bg3.clone();
                                                    let id_note = id_note.clone();
                                                    view()
                                                        .px_1()
                                                        .bg(move || {
                                                            if selected_entry_id.get().as_deref()
                                                                == Some(id_bg3.as_str())
                                                            {
                                                                theme().primary
                                                            } else {
                                                                theme().background
                                                            }
                                                        })
                                                        .child(
                                                            text(move || {
                                                                item.get().note.unwrap_or_default()
                                                            })
                                                            .whitespace_nowrap()
                                                            .text_color(move || {
                                                                if selected_entry_id.get().as_deref()
                                                                    == Some(id_note.as_str())
                                                                {
                                                                    theme().primary_foreground
                                                                } else {
                                                                    theme().muted_foreground
                                                                }
                                                            }),
                                                        )
                                                },
                                            ))
                                    },
                                )),
                            ),
                        ),
                )
                .child(
                    // Center pane: Chat/Forms (always gets >= 30 cols and grows)
                    view()
                        .flex_1()
                        .min_w(px(240.0))
                        .flex_col()
                        .p_1()
                        .gap_1()
                        .child(when(
                            move || active_pane.get() == ActivePane::Settings,
                            move || {
                                let cfg_path_str = app_config_label.clone();
                                view()
                                    .max_h(relative(0.65))
                                    .flex_shrink_0()
                                    .flex_col()
                                    .border_1()
                                    .rounded_md()
                                    .border_color(move || theme().primary)
                                    .bg(move || theme().card)
                                    .child(
                                        view()
                                            .flex_1()
                                            .flex_col()
                                            .border_1()
                                            .border_color(move || theme().border)
                                            .bg(move || theme().card)
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .justify_between()
                                                    .items_center()
                                                    .px_1()
                                                    .bg(move || theme().primary)
                                                    .text_color(move || theme().primary_foreground)
                                                    .child(text(move || {
                                                        tr(
                                                            lang.get(),
                                                            "⚙ OpenAI-Compatible Provider Settings",
                                                            "⚙ OpenAI 兼容模型后端配置",
                                                        )
                                                    }))
                                                    .child(
                                                        view()
                                                            .px_1()
                                                            .bg(move || theme().secondary)
                                                            .text_color(move || {
                                                                theme().secondary_foreground
                                                            })
                                                            .on_press(focus_chat)
                                                            .child(text(move || {
                                                                tr(
                                                                    lang.get(),
                                                                    "[✕ Esc]",
                                                                    "[✕ 返回 Esc]",
                                                                )
                                                            })),
                                                    ),
                                            )
                                            .child(
                                                scroll().flex_1().child(
                                                    view()
                                                        .flex_col()
                                                        .gap_1()
                                                        .p_1()
                                                        .child(
                                                    text(move || {
                                                        format!(
                                                            "{}{cfg_path_str}",
                                                            tr(
                                                                lang.get(),
                                                                "Config file (0600 perms): ",
                                                                "配置文件位置（0600 权限）："
                                                            )
                                                        )
                                                    })
                                                    .text_color(move || theme().muted_foreground),
                                                )
                                                .child(each(
                                                move || {
                                                    providers
                                                        .get()
                                                        .into_iter()
                                                        .enumerate()
                                                        .collect::<Vec<_>>()
                                                },
                                                |(i, p)| format!("{i}:{}", p.name),
                                                move |item, _| {
                                                    let idx = item.get().0;
                                                    view()
                                                        .flex_col()
                                                        .border_1()
                                                        .border_color(move || {
                                                            if provider_idx.get() == idx {
                                                                theme().primary
                                                            } else {
                                                                theme().border
                                                            }
                                                        })
                                                        .child(
                                                            view()
                                                                .flex_row()
                                                                .justify_between()
                                                                .items_center()
                                                                .px_1()
                                                                .child(text(move || {
                                                            let (i, p) = item.get();
                                                            let cur = if provider_idx.get() == i {
                                                                "● "
                                                            } else {
                                                                "  "
                                                            };
                                                            let key_tag =
                                                                if p.resolved_api_key().is_some() {
                                                                    " [Key✓]"
                                                                } else {
                                                                    ""
                                                                };
                                                            format!(
                                                                "{cur}{} · {}{key_tag}",
                                                                p.name, p.base_url
                                                            )
                                                        }))
                                                        .child(
                                                            view()
                                                                .flex_row()
                                                                .gap_1()
                                                                .child(
                                                                    view()
                                                                        .px_1()
                                                                        .bg(move || theme().primary)
                                                                        .text_color(move || {
                                                                            theme()
                                                                                .primary_foreground
                                                                        })
                                                                        .on_press(move || {
                                                                            send_cmd(
                                                                                WorkerCmd::SwitchProvider(
                                                                                    idx,
                                                                                ),
                                                                            );
                                                                        })
                                                                        .child(text(move || {
                                                                            tr(
                                                                                lang.get(),
                                                                                "[Use]",
                                                                                "[启用]",
                                                                            )
                                                                        })),
                                                                )
                                                                .child(
                                                                    view()
                                                                        .px_1()
                                                                        .bg(move || {
                                                                            theme().secondary
                                                                        })
                                                                        .text_color(move || {
                                                                            theme()
                                                                                .secondary_foreground
                                                                        })
                                                                        .on_press(move || {
                                                                            if let Some(p) =
                                                                                providers
                                                                                    .get()
                                                                                    .get(idx)
                                                                                    .cloned()
                                                                            {
                                                                                form_editing_name
                                                                                    .set(Some(
                                                                                        p.name
                                                                                            .clone(
                                                                                            ),
                                                                                    ));
                                                                                form_name
                                                                                    .set(p.name);
                                                                                form_url.set(
                                                                                    p.base_url,
                                                                                );
                                                                                form_key.set(
                                                                                    String::new(),
                                                                                );
                                                                                form_model.set(
                                                                                    p.default_model
                                                                                        .unwrap_or_default(),
                                                                                );
                                                                            }
                                                                        })
                                                                        .child(text(move || {
                                                                            tr(
                                                                                lang.get(),
                                                                                "[Edit]",
                                                                                "[编辑]",
                                                                            )
                                                                        })),
                                                                )
                                                                .child(when(
                                                                    move || {
                                                                        pending_delete_provider
                                                                            .get()
                                                                            == Some(idx)
                                                                    },
                                                                    move || {
                                                                        view()
                                                                            .flex_row()
                                                                            .gap_1()
                                                                            .child(
                                                                                view()
                                                                                    .px_1()
                                                                                    .bg(move || {
                                                                                        theme().destructive
                                                                                    })
                                                                                    .text_color(move || {
                                                                                        theme().primary_foreground
                                                                                    })
                                                                                    .on_press(move || {
                                                                                        let mut list =
                                                                                            providers.get();
                                                                                        if list.len() > 1
                                                                                            && idx < list.len()
                                                                                        {
                                                                                            list.remove(idx);
                                                                                            pending_delete_provider.set(None);
                                                                                            send_cmd(
                                                                                                WorkerCmd::SaveProviders {
                                                                                                    providers: list,
                                                                                                    active_idx: 0,
                                                                                                },
                                                                                            );
                                                                                        }
                                                                                    })
                                                                                    .child(text(move || {
                                                                                        tr(
                                                                                            lang.get(),
                                                                                            "[Confirm Del?]",
                                                                                            "[确认删除?]",
                                                                                        )
                                                                                    })),
                                                                            )
                                                                            .child(
                                                                                view()
                                                                                    .px_1()
                                                                                    .bg(move || {
                                                                                        theme().secondary
                                                                                    })
                                                                                    .text_color(move || {
                                                                                        theme().secondary_foreground
                                                                                    })
                                                                                    .on_press(move || {
                                                                                        pending_delete_provider.set(None);
                                                                                    })
                                                                                    .child(text(move || {
                                                                                        tr(
                                                                                            lang.get(),
                                                                                            "[Cancel]",
                                                                                            "[取消]",
                                                                                        )
                                                                                    })),
                                                                            )
                                                                    },
                                                                ))
                                                                .child(when(
                                                                    move || {
                                                                        pending_delete_provider
                                                                            .get()
                                                                            != Some(idx)
                                                                    },
                                                                    move || {
                                                                        view()
                                                                            .px_1()
                                                                            .bg(move || {
                                                                                theme().secondary
                                                                            })
                                                                            .text_color(move || {
                                                                                theme().secondary_foreground
                                                                            })
                                                                            .on_press(move || {
                                                                                if providers.get().len() <= 1 {
                                                                                    push_entry(
                                                                                        ChatEntryKind::Error,
                                                                                        tr(
                                                                                            lang.get(),
                                                                                            "At least one provider profile must remain.",
                                                                                            "至少需要保留一个模型提供商。",
                                                                                        )
                                                                                        .to_string(),
                                                                                    );
                                                                                } else {
                                                                                    pending_delete_provider.set(Some(idx));
                                                                                }
                                                                            })
                                                                            .child(text(move || {
                                                                                tr(
                                                                                    lang.get(),
                                                                                    "[Del]",
                                                                                    "[删除]",
                                                                                )
                                                                            }))
                                                                    },
                                                                )),
                                                        ),
                                                        )
                                                        .child(when(
                                                            move || {
                                                                provider_idx.get() == idx
                                                                    && !models.get().is_empty()
                                                            },
                                                            move || {
                                                                view().flex_col().pl_3().pb_1().child(
                                                                    each(
                                                                        move || models.get(),
                                                                        |m| m.clone(),
                                                                        move |m_item, _| {
                                                                            let model_id =
                                                                                m_item.get();
                                                                            let model_click =
                                                                                model_id.clone();
                                                                            let m_check = model_id.clone();
                                                                            let m_fg = model_id.clone();
                                                                            let m_text = model_id.clone();
                                                                            view()
                                                                                .flex_row()
                                                                                .gap_1()
                                                                                .items_center()
                                                                                .px_1()
                                                                                .on_press(move || {
                                                                                    send_cmd(
                                                                                        WorkerCmd::SelectModel(
                                                                                            model_click.clone(),
                                                                                        ),
                                                                                    );
                                                                                })
                                                                                .child(checkbox_badge(move || {
                                                                                    active_model.get() == m_check
                                                                                }))
                                                                                .child(
                                                                                    text(m_text).text_color(
                                                                                        move || {
                                                                                            if active_model.get()
                                                                                                == m_fg
                                                                                            {
                                                                                                theme().foreground
                                                                                            } else {
                                                                                                theme().muted_foreground
                                                                                            }
                                                                                        },
                                                                                    ),
                                                                                )
                                                                        },
                                                                    ),
                                                                )
                                                            },
                                                        ))
                                                },
                                            ))
                                    .child(
                                        // Add/Update Provider Form
                                        view()
                                            .flex_col()
                                            .gap_1()
                                            .border_t_1()
                                            .border_color(move || theme().border)
                                            .pt_1()
                                            .child(
                                                text(move || match (lang.get(), form_editing_name.get()) {
                                                    (Lang::Zh, Some(name)) => format!(
                                                        "编辑后端 `{name}`（API Key 留空则保留原值）："
                                                    ),
                                                    (Lang::En, Some(name)) => format!(
                                                        "Editing `{name}` (leave API Key blank to keep existing):"
                                                    ),
                                                    (Lang::Zh, None) => {
                                                        "新增模型提供商（同名将覆盖）：".to_string()
                                                    }
                                                    (Lang::En, None) => {
                                                        "Add Provider (same name overwrites):".to_string()
                                                    }
                                                })
                                                .text_color(move || theme().primary),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .gap_1()
                                                    .child(text(move || {
                                                        tr(lang.get(), "Name : ", "名称: ")
                                                    }))
                                                    .child(
                                                        input()
                                                            .flex_1()
                                                            .value(move || form_name.get())
                                                            .placeholder(move || {
                                                                tr(
                                                                    lang.get(),
                                                                    "e.g. lm-studio / llama-cpp / omlx",
                                                                    "如 lm-studio / llama-cpp / omlx",
                                                                )
                                                                .to_string()
                                                            })
                                                            .on_change(move |s: &str| {
                                                                form_name.set(s.to_owned())
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .gap_1()
                                                    .child(text("URL  : "))
                                                    .child(
                                                        input()
                                                            .flex_1()
                                                            .value(move || form_url.get())
                                                            .placeholder(
                                                                "http://127.0.0.1:1234/v1",
                                                            )
                                                            .on_change(move |s: &str| {
                                                                form_url.set(s.to_owned())
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .gap_1()
                                                    .child(text("Key  : "))
                                                    .child(
                                                        input()
                                                            .flex_1()
                                                            .value(move || form_key.get())
                                                            .placeholder(move || {
                                                                tr(
                                                                    lang.get(),
                                                                    "API Key (optional)",
                                                                    "API Key（可选，留空不鉴权）",
                                                                )
                                                                .to_string()
                                                            })
                                                            .on_change(move |s: &str| {
                                                                form_key.set(s.to_owned())
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .gap_1()
                                                    .child(text(move || {
                                                        tr(lang.get(), "Model: ", "模型: ")
                                                    }))
                                                    .child(
                                                        input()
                                                            .flex_1()
                                                            .value(move || form_model.get())
                                                            .placeholder(move || {
                                                                tr(
                                                                    lang.get(),
                                                                    "Default model ID (optional, auto-detected)",
                                                                    "默认模型 ID（可选，自动发现）",
                                                                )
                                                                .to_string()
                                                            })
                                                            .on_change(move |s: &str| {
                                                                form_model.set(s.to_owned())
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .gap_2()
                                                    .child(
                                                        view()
                                                            .px_2()
                                                            .bg(move || theme().primary)
                                                            .text_color(move || {
                                                                theme().primary_foreground
                                                            })
                                                            .on_press(submit_new_provider)
                                                            .child(text(move || {
                                                                tr(
                                                                    lang.get(),
                                                                    "[Save & Connect]",
                                                                    "[保存并连接]",
                                                                )
                                                            })),
                                                    )
                                                     .child(
                                                         view()
                                                             .px_2()
                                                             .bg(move || theme().secondary)
                                                             .text_color(move || {
                                                                 theme().secondary_foreground
                                                             })
                                                             .on_press(reset_provider_form)
                                                             .child(text(move || {
                                                                 tr(
                                                                     lang.get(),
                                                                     "[Reset]",
                                                                     "[清空]",
                                                                 )
                                                             })),
                                                     ),
                                             ),
                                     )
                                                ),
                                            ),
                                    )
                            },
                        ))
                        .child(when(
                            move || active_pane.get() == ActivePane::Bootstrap,
                            move || {
                                view()
                                    .max_h(relative(0.65))
                                    .flex_shrink_0()
                                    .flex_col()
                                    .border_1()
                                    .rounded_md()
                                    .border_color(move || theme().primary)
                                    .bg(move || theme().card)
                                    .child(
                                        view()
                                            .flex_1()
                                            .flex_col()
                                            .border_1()
                                            .border_color(move || theme().border)
                                            .bg(move || theme().card)
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .justify_between()
                                                    .items_center()
                                                    .px_1()
                                                    .bg(move || theme().primary)
                                                    .text_color(move || theme().primary_foreground)
                                                    .child(text(move || {
                                                        if boot_is_edit.get() {
                                                            let alias = boot_alias.get();
                                                            let label = if alias.trim().is_empty() {
                                                                "host".to_string()
                                                            } else {
                                                                alias.trim().to_string()
                                                            };
                                                            match lang.get() {
                                                                Lang::Zh => format!(
                                                                    "🔧 编辑主机与认证 · {label}（钥匙串 / 密钥 / 配置）"
                                                                ),
                                                                Lang::En => format!(
                                                                    "🔧 Edit Host & Auth · {label} (Keychain / Key / Config)"
                                                                ),
                                                            }
                                                        } else {
                                                            tr(
                                                                lang.get(),
                                                                "🔑 New Host Secure Bootstrap (Keychain + Dedicated ed25519)",
                                                                "🔑 新主机安全接入向导（Keychain + 独立 ed25519 密钥）",
                                                            )
                                                            .to_string()
                                                        }
                                                    }))
                                                    .child(
                                                        view()
                                                            .px_1()
                                                            .bg(move || theme().secondary)
                                                            .text_color(move || {
                                                                theme().secondary_foreground
                                                            })
                                                            .on_press(focus_chat)
                                                            .child(text(move || {
                                                                tr(
                                                                    lang.get(),
                                                                    "[✕ Esc]",
                                                                    "[✕ 返回 Esc]",
                                                                )
                                                            })),
                                                    ),
                                            )
                                            .child(
                                                scroll().flex_1().child(
                                                    view()
                                                        .flex_col()
                                                        .gap_1()
                                                        .p_1()
                                                        .child(
                                        text(move || {
                                            tr(
                                                lang.get(),
                                                "Security: Password is stored locally in macOS Keychain via SSH_ASKPASS and never enters AI context.",
                                                "安全红线：此处输入的密码仅本地写入 macOS 钥匙串并通过 SSH_ASKPASS 传密，绝不进入 AI 对话上下文。",
                                            )
                                        })
                                        .text_color(move || theme().muted_foreground),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_1()
                                            .child(text(move || {
                                                tr(lang.get(), "Alias    : ", "别名 Alias : ")
                                            }))
                                            .child(
                                                input()
                                                    .flex_1()
                                                    .value(move || boot_alias.get())
                                                    .placeholder(move || {
                                                        tr(
                                                            lang.get(),
                                                            "e.g. prod-web",
                                                            "如 prod-web",
                                                        )
                                                        .to_string()
                                                    })
                                                    .on_change(move |s: &str| {
                                                        boot_alias.set(s.to_owned())
                                                    }),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_1()
                                            .child(text(move || {
                                                tr(lang.get(), "HostName : ", "地址 Host  : ")
                                            }))
                                            .child(
                                                input()
                                                    .flex_1()
                                                    .value(move || boot_hostname.get())
                                                    .placeholder(move || {
                                                        tr(
                                                            lang.get(),
                                                            "IP or domain, e.g. 10.0.1.30",
                                                            "IP 或域名，如 10.0.1.30",
                                                        )
                                                        .to_string()
                                                    })
                                                    .on_change(move |s: &str| {
                                                        boot_hostname.set(s.to_owned())
                                                    }),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_1()
                                            .child(text(move || {
                                                tr(lang.get(), "Port     : ", "端口 Port  : ")
                                            }))
                                            .child(
                                                input()
                                                    .flex_1()
                                                    .value(move || boot_port.get())
                                                    .placeholder("22")
                                                    .on_change(move |s: &str| {
                                                        boot_port.set(s.to_owned())
                                                    }),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_1()
                                            .child(text(move || {
                                                tr(lang.get(), "User     : ", "用户 User  : ")
                                            }))
                                            .child(
                                                input()
                                                    .flex_1()
                                                    .value(move || boot_user.get())
                                                    .placeholder(move || {
                                                        tr(
                                                            lang.get(),
                                                            "e.g. root / deploy",
                                                            "如 root / deploy",
                                                        )
                                                        .to_string()
                                                    })
                                                    .on_change(move |s: &str| {
                                                        boot_user.set(s.to_owned())
                                                    }),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_1()
                                            .child(text(move || {
                                                tr(lang.get(), "JumpHost : ", "跳板 Jump  : ")
                                            }))
                                            .child(
                                                input()
                                                    .flex_1()
                                                    .value(move || boot_proxy.get())
                                                    .placeholder(move || {
                                                        tr(
                                                            lang.get(),
                                                            "Optional ProxyJump alias",
                                                            "可选 ProxyJump 别名，留空直连",
                                                        )
                                                        .to_string()
                                                    })
                                                    .on_change(move |s: &str| {
                                                        boot_proxy.set(s.to_owned())
                                                    }),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_1()
                                            .child(text(move || {
                                                tr(lang.get(), "Note     : ", "备注 Note  : ")
                                            }))
                                            .child(
                                                input()
                                                    .flex_1()
                                                    .value(move || boot_note.get())
                                                    .placeholder(move || {
                                                        tr(
                                                            lang.get(),
                                                            "Optional host note (max 50 chars)",
                                                            "可选主机备注（最多 50 个字符）",
                                                        )
                                                        .to_string()
                                                    })
                                                    .on_change(move |s: &str| {
                                                        let clipped: String = s
                                                            .chars()
                                                            .take(
                                                                ssh_config_core::MAX_HOST_NOTE_CHARS,
                                                            )
                                                            .collect();
                                                        boot_note.set(clipped);
                                                    }),
                                            )
                                            .child(
                                                text(move || {
                                                    format!(
                                                        "{}/{}",
                                                        boot_note.get().chars().count(),
                                                        ssh_config_core::MAX_HOST_NOTE_CHARS
                                                    )
                                                })
                                                .text_color(move || theme().muted_foreground),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_1()
                                            .child(text(move || {
                                                tr(lang.get(), "Password : ", "密码 Pass  : ")
                                            }))
                                            .child(
                                                input()
                                                    .flex_1()
                                                    .masked(true)
                                                    .value(move || boot_password.get())
                                                    .placeholder(move || {
                                                        tr(
                                                            lang.get(),
                                                            "Initial SSH password (masked, never sent to AI)",
                                                            "初始登录密码（掩码显示，绝不发给 AI）",
                                                        )
                                                        .to_string()
                                                    })
                                                    .on_change(move |s: &str| {
                                                        boot_password.set(s.to_owned())
                                                    }),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_col()
                                            .gap_1()
                                            .pt_1()
                                             .child(
                                                 view()
                                                     .flex_row()
                                                     .gap_1()
                                                     .items_center()
                                                     .on_press(move || {
                                                         boot_save_keychain
                                                             .update(|v| *v = !*v);
                                                     })
                                                     .child(checkbox_badge(move || {
                                                         boot_save_keychain.get()
                                                     }))
                                                     .child(
                                                         text(move || {
                                                             tr(
                                                                 lang.get(),
                                                                 "Save password to macOS Keychain (sshship.ssh.password)",
                                                                 "密码存入 macOS 钥匙串 (sshship.ssh.password)",
                                                             )
                                                         })
                                                         .text_color(move || {
                                                             if boot_save_keychain.get() {
                                                                 theme().foreground
                                                             } else {
                                                                 theme().muted_foreground
                                                             }
                                                         }),
                                                     ),
                                             )
                                             .child(
                                                 view()
                                                     .flex_row()
                                                     .gap_1()
                                                     .items_center()
                                                     .on_press(move || {
                                                         boot_setup_key.update(|v| *v = !*v);
                                                     })
                                                     .child(checkbox_badge(move || {
                                                         boot_setup_key.get()
                                                     }))
                                                     .child(
                                                         text(move || {
                                                             let alias = boot_alias.get();
                                                             let suffix = if alias.trim().is_empty() {
                                                                 "<alias>"
                                                             } else {
                                                                 alias.trim()
                                                             };
                                                             match lang.get() {
                                                                 Lang::Zh => format!(
                                                                     "生成/复用独立 ed25519 密钥 (~/.config/sshship/keys/id_ed25519_{suffix}) 并 ssh-copy-id 部署公钥"
                                                                 ),
                                                                 Lang::En => format!(
                                                                     "Generate/reuse dedicated ed25519 key (~/.config/sshship/keys/id_ed25519_{suffix}) & ssh-copy-id"
                                                                 ),
                                                             }
                                                         })
                                                         .text_color(move || {
                                                             if boot_setup_key.get() {
                                                                 theme().foreground
                                                             } else {
                                                                 theme().muted_foreground
                                                             }
                                                         }),
                                                     ),
                                             )
                                             .child(
                                                 view()
                                                     .flex_row()
                                                     .gap_1()
                                                     .items_center()
                                                     .on_press(move || {
                                                         boot_sync_terminfo
                                                             .update(|v| *v = !*v);
                                                     })
                                                     .child(checkbox_badge(move || {
                                                         boot_sync_terminfo.get()
                                                     }))
                                                     .child(
                                                         text(move || {
                                                             let term = std::env::var("TERM")
                                                                 .unwrap_or_else(|_| {
                                                                     "xterm-ghostty".to_string()
                                                                 });
                                                             match lang.get() {
                                                                 Lang::Zh => format!(
                                                                     "同步本地终端 Terminfo ({term}) 到远端 ~/.terminfo"
                                                                 ),
                                                                 Lang::En => format!(
                                                                     "Sync local Terminfo ({term}) to remote ~/.terminfo"
                                                                 ),
                                                             }
                                                         })
                                                         .text_color(move || {
                                                             if boot_sync_terminfo.get() {
                                                                 theme().foreground
                                                             } else {
                                                                 theme().muted_foreground
                                                             }
                                                         }),
                                                     ),
                                             ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_2()
                                            .pt_1()
                                            .child(
                                                view()
                                                    .px_2()
                                                    .bg(move || theme().primary)
                                                    .text_color(move || {
                                                        theme().primary_foreground
                                                    })
                                                    .on_press(submit_bootstrap)
                                                    .child(text(move || {
                                                        if boot_is_edit.get() {
                                                            tr(
                                                                lang.get(),
                                                                "[Save Changes]",
                                                                "[保存修改]",
                                                            )
                                                        } else {
                                                            tr(
                                                                lang.get(),
                                                                "[Bootstrap & Save Config]",
                                                                "[执行接入并写入配置]",
                                                            )
                                                        }
                                                    })),
                                            ),
                                    )
                                                ),
                                            ),
                                    )
                            },
                        ))
                        .child(
                            view()
                                .flex_1()
                                .flex_col()
                                .gap_1()
                                .child(
                                    // Chat history with semantic styling & copy-on-select
                                    scroll().flex_1().child(
                                            view()
                                                .flex_col()
                                                .gap_1()
                                                .selectable(true)
                                                .on_text_selection_change(|ev: &TextSelectionEvent| {
                                                    if !ev.text.is_empty() {
                                                        copy_to_system_clipboard(&ev.text);
                                                    }
                                                })
                                                .child(each(
                                                move || entries.get(),
                                                |e| e.id,
                                                move |item, _| {
                                                    let entry = item.get();
                                                    let dimmed = matches!(
                                                        active_pane.get(),
                                                        ActivePane::Settings | ActivePane::Bootstrap
                                                    );
                                                    match entry.kind {
                                                        ChatEntryKind::User => view()
                                                            .flex_row()
                                                            .bg(move || {
                                                                if dimmed {
                                                                    theme().background
                                                                } else {
                                                                    theme().secondary
                                                                }
                                                            })
                                                            .px_1()
                                                            .child(
                                                                text("▎ ")
                                                                    .text_color(move || {
                                                                        if dimmed {
                                                                            theme().muted_foreground
                                                                        } else {
                                                                            theme().primary
                                                                        }
                                                                    }),
                                                            )
                                                            .child(
                                                                view()
                                                                    .flex_1()
                                                                    .flex_col()
                                                                    .child(
                                                                        text(move || {
                                                                            tr(
                                                                                lang.get(),
                                                                                "You",
                                                                                "你",
                                                                            )
                                                                        })
                                                                        .text_color(move || {
                                                                            if dimmed {
                                                                                theme().muted_foreground
                                                                            } else {
                                                                                theme().primary
                                                                            }
                                                                        }),
                                                                    )
                                                                    .child(
                                                                        text(entry.text.clone())
                                                                            .text_color(move || {
                                                                                if dimmed {
                                                                                    theme().muted_foreground
                                                                                } else {
                                                                                    theme().secondary_foreground
                                                                                }
                                                                            }),
                                                                    ),
                                                            ),
                                                        ChatEntryKind::Assistant => view()
                                                            .px_1()
                                                            .py_1()
                                                            .child(
                                                                text(entry.text.clone())
                                                                    .text_color(move || {
                                                                        if dimmed {
                                                                            theme().muted_foreground
                                                                        } else {
                                                                            theme().foreground
                                                                        }
                                                                    }),
                                                            ),
                                                        ChatEntryKind::Tool
                                                        | ChatEntryKind::System => view()
                                                            .px_1()
                                                            .child(
                                                                text(entry.text.clone())
                                                                    .text_color(move || {
                                                                        theme().muted_foreground
                                                                    }),
                                                            ),
                                                        ChatEntryKind::Success => view()
                                                            .px_1()
                                                            .child(
                                                                text(format!("✓ {}", entry.text))
                                                                    .text_color(move || {
                                                                        if dimmed {
                                                                            theme().muted_foreground
                                                                        } else {
                                                                            theme().primary
                                                                        }
                                                                    }),
                                                            ),
                                                        ChatEntryKind::Error => view()
                                                            .px_1()
                                                            .child(
                                                                text(format!("✕ {}", entry.text))
                                                                    .text_color(move || {
                                                                        theme().destructive
                                                                    }),
                                                            ),
                                                    }
                                                },
                                             )),
                                         ),
                                     )
                                    .child(when(
                                        move || !busy.get() && latest_diagnosable_error.get().is_some(),
                                        move || {
                                            let Some((err_alias, err_msg)) =
                                                latest_diagnosable_error.get()
                                            else {
                                                return view().flex_row();
                                            };
                                            let label = if let Some(ref a) = err_alias {
                                                format!("⚠ {a}")
                                            } else {
                                                let compact: String = err_msg
                                                    .split_whitespace()
                                                    .collect::<Vec<_>>()
                                                    .join(" ")
                                                    .chars()
                                                    .take(40)
                                                    .collect();
                                                format!("⚠ {compact}")
                                            };
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .justify_between()
                                                .px_1()
                                                .gap_1()
                                                .child(
                                                    text(label)
                                                        .whitespace_nowrap()
                                                        .text_color(move || theme().destructive),
                                                )
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .gap_1()
                                                        .child(
                                                            view()
                                                                .px_1()
                                                                .bg(move || theme().primary)
                                                                .text_color(move || {
                                                                    theme().primary_foreground
                                                                })
                                                                .on_press(move || {
                                                                    if busy.get() {
                                                                        return;
                                                                    }
                                                                    let Some((ea, em)) =
                                                                        latest_diagnosable_error.get()
                                                                    else {
                                                                        return;
                                                                    };
                                                                    let target_alias = ea
                                                                        .filter(|a| {
                                                                            !a.trim().is_empty()
                                                                        })
                                                                        .or_else(|| {
                                                                            selected_alias.get().filter(
                                                                                |a| {
                                                                                    !hosts
                                                                                        .get()
                                                                                        .iter()
                                                                                        .any(|h| {
                                                                                            h.alias == *a
                                                                                                && h.is_wildcard
                                                                                        })
                                                                                },
                                                                            )
                                                                        });
                                                                    let short_err: String = em
                                                                        .split_whitespace()
                                                                        .collect::<Vec<_>>()
                                                                        .join(" ")
                                                                        .chars()
                                                                        .take(180)
                                                                        .collect();
                                                                    let prompt = match (
                                                                        lang.get(),
                                                                        target_alias,
                                                                    ) {
                                                                        (Lang::Zh, Some(a)) => format!(
                                                                            "请结合刚才的错误日志（{short_err}），调用 `diagnose_host_connection` 工具排查主机 `{a}` 的连接/认证问题，并给出具体原因和修复方案。"
                                                                        ),
                                                                        (Lang::En, Some(a)) => format!(
                                                                            "Please inspect the recent error ({short_err}), call `diagnose_host_connection` for host `{a}`, and explain the root cause and fix."
                                                                        ),
                                                                        (Lang::Zh, None) => format!(
                                                                            "请结合刚才的错误日志（{short_err}），排查当前 SSH 配置问题并给出修复方案。"
                                                                        ),
                                                                        (Lang::En, None) => format!(
                                                                            "Please inspect the recent error ({short_err}), diagnose the SSH config issue, and suggest a fix."
                                                                        ),
                                                                    };
                                                                    latest_diagnosable_error.set(None);
                                                                    focus_chat();
                                                                    push_entry(
                                                                        ChatEntryKind::User,
                                                                        prompt.clone(),
                                                                    );
                                                                    busy.set(true);
                                                                    chat_ref.blur();
                                                                    send_cmd(
                                                                        WorkerCmd::SendMessage {
                                                                            text: prompt,
                                                                            pinned_context: None,
                                                                        },
                                                                    );
                                                                })
                                                                .child(text(move || {
                                                                    tr(
                                                                        lang.get(),
                                                                        "[AI Diagnose]",
                                                                        "[让 AI 诊断]",
                                                                    )
                                                                })),
                                                        )
                                                        .child(
                                                            view()
                                                                .px_1()
                                                                .bg(move || theme().secondary)
                                                                .text_color(move || {
                                                                    theme().secondary_foreground
                                                                })
                                                                .on_press(move || {
                                                                    latest_diagnosable_error
                                                                        .set(None);
                                                                })
                                                                .child(text("×")),
                                                        ),
                                                )
                                        },
                                    ))
                                     .child(when(
                                        move || !busy.get() && proposal.get().is_some(),
                                        move || {
                                            let p = proposal.get().unwrap();
                                            let badge = if p.validation_ok {
                                                format!("✓ {}", p.validation_message)
                                            } else {
                                                format!("✕ {}", p.validation_message)
                                            };
                                            let ok = p.validation_ok;
                                            let mut diff_lines: Vec<(usize, String)> = Vec::new();
                                            for ki in &p.key_imports {
                                                let pub_tag = if ki.has_pub { " + .pub" } else { "" };
                                                let line = format!(
                                                    "+ [KEY IMPORT] {} -> {} (0600{pub_tag})",
                                                    ki.source_path, ki.target_tilde_path
                                                );
                                                diff_lines.push((diff_lines.len(), line));
                                            }
                                            for w in &p.audit_warnings {
                                                let line = format!("! [{}] {}", w.code, w.message);
                                                diff_lines.push((diff_lines.len(), line));
                                            }
                                            if !p.unified_diff.trim().is_empty() {
                                                for l in p.unified_diff.lines() {
                                                    diff_lines.push((diff_lines.len(), l.to_string()));
                                                }
                                            } else if diff_lines.is_empty() {
                                                diff_lines.push((
                                                    0,
                                                    tr(
                                                        lang.get(),
                                                        "(no text diff)",
                                                        "(无文本差异)",
                                                    )
                                                    .to_string(),
                                                ));
                                            }
                                            view()
                                                .flex_col()
                                                .border_1()
                                                .border_color(move || {
                                                    if ok {
                                                        theme().primary
                                                    } else {
                                                        theme().destructive
                                                    }
                                                })
                                                .p_1()
                                                .gap_1()
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .justify_between()
                                                        .child(text(move || {
                                                            format!(
                                                                "{} · {}",
                                                                tr(
                                                                    lang.get(),
                                                                    "Pending Proposal",
                                                                    "待确认提案"
                                                                ),
                                                                p.summary
                                                            )
                                                        }))
                                                        .child(
                                                            text(badge).text_color(move || {
                                                                if ok {
                                                                    theme().primary
                                                                } else {
                                                                    theme().destructive
                                                                }
                                                            }),
                                                        ),
                                                )
                                                .child(
                                                    scroll().h(px(128.0)).child(
                                                        view()
                                                            .flex_col()
                                                            .selectable(true)
                                                            .on_text_selection_change(
                                                                |ev: &TextSelectionEvent| {
                                                                    if !ev.text.is_empty() {
                                                                        copy_to_system_clipboard(
                                                                            &ev.text,
                                                                        );
                                                                    }
                                                                },
                                                            )
                                                            .children(
                                                            diff_lines.into_iter().map(
                                                                |(_, line)| {
                                                                    let is_add =
                                                                        line.starts_with('+')
                                                                            && !line
                                                                                .starts_with("+++");
                                                                    let is_del =
                                                                        (line.starts_with('-')
                                                                            && !line
                                                                                .starts_with("---"))
                                                                            || line.starts_with("! [");
                                                                    let is_hdr =
                                                                        line.starts_with("@@");
                                                                    text(line).text_color(move || {
                                                                        if is_add {
                                                                            theme().primary
                                                                        } else if is_del {
                                                                            theme().destructive
                                                                        } else if is_hdr {
                                                                            theme().muted_foreground
                                                                        } else {
                                                                            theme().foreground
                                                                        }
                                                                    })
                                                                },
                                                            ),
                                                        ),
                                                    ),
                                                )
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .gap_2()
                                                        .child(
                                                            view()
                                                                .px_2()
                                                                .bg(move || theme().primary)
                                                                .text_color(move || {
                                                                    theme().primary_foreground
                                                                })
                                                                .on_press(confirm_proposal)
                                                                .child(text(move || {
                                                                    tr(
                                                                        lang.get(),
                                                                        "[Confirm Ctrl+Y]",
                                                                        "[确认写入 Ctrl+Y]",
                                                                    )
                                                                })),
                                                        )
                                                        .child(
                                                            view()
                                                                .px_2()
                                                                .bg(move || theme().secondary)
                                                                .text_color(move || {
                                                                    theme().secondary_foreground
                                                                })
                                                                .on_press(reject_proposal)
                                                                .child(text(move || {
                                                                    tr(
                                                                        lang.get(),
                                                                        "[Reject Ctrl+N]",
                                                                        "[拒绝 Ctrl+N]",
                                                                    )
                                                                })),
                                                        ),
                                                )
                                        },
                                    ))
                                    .child(when(
                                        move || {
                                            !matches!(
                                                active_pane.get(),
                                                ActivePane::Settings | ActivePane::Bootstrap
                                            )
                                        },
                                        move || {
                                            view()
                                                .flex_col()
                                                .gap_1()
                                                .child(
                                                    // Dynamic Context Pin Bar above chat input:
                                                    // Unpinned = AI gets no unsolicited selection context;
                                                    // Pinned = selected Host/Rule context is injected into AI turns.
                                                    dynamic(move || {
                                                        let rv = resolved_view.get();
                                                        let cur_lang = lang.get();
                                                        let pinned_entry = pinned_entry_id
                                                            .get()
                                                            .and_then(|id| {
                                                                rv.entry_by_id(&id).cloned()
                                                            });
                                                        let selected_entry =
                                                            current_selected_entry();

                                                        match (pinned_entry, selected_entry) {
                                                            (Some(pin), sel_opt) => {
                                                                let pin_badge = format!(
                                                                    "📌 {} ({}:{})",
                                                                    format_entry_badge(&pin),
                                                                    pin.source_label,
                                                                    pin.line_number
                                                                );
                                                                let switch_target = sel_opt
                                                                    .filter(|s| s.id != pin.id);
                                                                let mut actions =
                                                                    view().flex_row().gap_1();
                                                                if let Some(sw) = switch_target {
                                                                    let sw_id = sw.id.clone();
                                                                    let sw_lbl = match cur_lang {
                                                                        Lang::Zh => format!(
                                                                            "[改 Pin: {}]",
                                                                            sw.label
                                                                        ),
                                                                        Lang::En => format!(
                                                                            "[Pin {}]",
                                                                            sw.label
                                                                        ),
                                                                    };
                                                                    actions = actions.child(
                                                                        view()
                                                                            .px_1()
                                                                            .bg(move || {
                                                                                theme().secondary
                                                                            })
                                                                            .text_color(move || {
                                                                                theme()
                                                                                    .secondary_foreground
                                                                            })
                                                                            .on_press(move || {
                                                                                pinned_entry_id
                                                                                    .set(Some(
                                                                                        sw_id
                                                                                            .clone(),
                                                                                    ));
                                                                            })
                                                                            .child(
                                                                                text(sw_lbl)
                                                                                    .whitespace_nowrap(),
                                                                            ),
                                                                    );
                                                                }
                                                                actions = actions.child(
                                                                    view()
                                                                        .px_1()
                                                                        .bg(move || {
                                                                            theme().secondary
                                                                        })
                                                                        .text_color(move || {
                                                                            theme()
                                                                                .secondary_foreground
                                                                        })
                                                                        .on_press(move || {
                                                                            pinned_entry_id
                                                                                .set(None);
                                                                        })
                                                                        .child(
                                                                            text(tr(
                                                                                cur_lang,
                                                                                "[Unpin]",
                                                                                "[取消 Pin]",
                                                                            ))
                                                                            .whitespace_nowrap(),
                                                                        ),
                                                                );
                                                                view()
                                                                    .flex_row()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .px_1()
                                                                    .gap_1()
                                                                    .child(
                                                                        text(pin_badge)
                                                                            .whitespace_nowrap()
                                                                            .text_color(move || {
                                                                                theme().primary
                                                                            }),
                                                                    )
                                                                    .child(actions)
                                                            }
                                                            (None, Some(sel)) => {
                                                                let sel_id = sel.id.clone();
                                                                let hint = match cur_lang {
                                                                    Lang::Zh => format!(
                                                                        "○ 选中: {}（未 Pin，不注入 AI 上下文）",
                                                                        format_entry_badge(&sel)
                                                                    ),
                                                                    Lang::En => format!(
                                                                        "○ Selected: {} (unpinned, not sent to AI)",
                                                                        format_entry_badge(&sel)
                                                                    ),
                                                                };
                                                                view()
                                                                    .flex_row()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .px_1()
                                                                    .gap_1()
                                                                    .child(
                                                                        text(hint)
                                                                            .whitespace_nowrap()
                                                                            .text_color(move || {
                                                                                theme()
                                                                                    .muted_foreground
                                                                            }),
                                                                    )
                                                                    .child(
                                                                        view()
                                                                            .px_1()
                                                                            .bg(move || {
                                                                                theme().secondary
                                                                            })
                                                                            .text_color(move || {
                                                                                theme()
                                                                                    .secondary_foreground
                                                                            })
                                                                            .on_press(move || {
                                                                                pinned_entry_id
                                                                                    .set(Some(
                                                                                        sel_id
                                                                                            .clone(),
                                                                                    ));
                                                                            })
                                                                            .child(
                                                                                text(tr(
                                                                                    cur_lang,
                                                                                    "[📌 Pin p]",
                                                                                    "[📌 Pin 到对话]",
                                                                                ))
                                                                                .whitespace_nowrap(),
                                                                            ),
                                                                    )
                                                            }
                                                            (None, None) => view().flex_row(),
                                                        }
                                                    }),
                                                )
                                                .child(
                                                    // Clean transparent Codex / CLI-style input area:
                                                    // Putting top/bottom hairline borders directly on both the prefix and `input()`
                                                    // disables nsh-platform-tui's default raised/focus background band on `input()`,
                                                    // while `py(px(16.0))` adds a full terminal row of breathing room above & below.
                                                    view()
                                                        .flex_row()
                                                        .items_stretch()
                                                        .h(px(96.0))
                                                        .child(
                                                            view()
                                                                .border_t_1()
                                                                .border_b_1()
                                                                .border_color(move || {
                                                                    if active_pane.get()
                                                                        == ActivePane::Chat
                                                                    {
                                                                        theme().primary
                                                                    } else {
                                                                        theme().border
                                                                    }
                                                                })
                                                                .pl(px(16.0))
                                                                .pr(px(8.0))
                                                                .py(px(16.0))
                                                                .child(
                                                                    text("›").text_color(move || {
                                                                        if active_pane.get()
                                                                            == ActivePane::Chat
                                                                        {
                                                                            theme().primary
                                                                        } else {
                                                                            theme().muted_foreground
                                                                        }
                                                                    }),
                                                                ),
                                                        )
                                                        .child(when(
                                                            move || !busy.get(),
                                                            move || {
                                                                input()
                                                                    .element_ref(&chat_ref)
                                                                    .flex_1()
                                                                    .border_t_1()
                                                                    .border_b_1()
                                                                    .border_color(move || {
                                                                        if active_pane.get()
                                                                            == ActivePane::Chat
                                                                        {
                                                                            theme().primary
                                                                        } else {
                                                                            theme().border
                                                                        }
                                                                    })
                                                                    .pr(px(16.0))
                                                                    .py(px(16.0))
                                                                    .multiline(true)
                                                                    .submit_behavior(
                                                                        SubmitBehavior::Submit,
                                                                    )
                                                                    .auto_focus(
                                                                        active_pane.get()
                                                                            == ActivePane::Chat,
                                                                    )
                                                                    .value(move || chat_draft.get())
                                                                    .on_focus(move || {
                                                                        bridge()
                                                                            .in_hosts_pane
                                                                            .store(
                                                                                false,
                                                                                Ordering::SeqCst,
                                                                            );
                                                                        active_pane
                                                                            .set(ActivePane::Chat);
                                                                    })
                                                                    .on_change(move |s: &str| {
                                                                        bridge()
                                                                            .in_hosts_pane
                                                                            .store(
                                                                                false,
                                                                                Ordering::SeqCst,
                                                                            );
                                                                        active_pane
                                                                            .set(ActivePane::Chat);
                                                                        chat_draft.set(s.to_owned());
                                                                    })
                                                                    .on_submit(move |s: &str| {
                                                                        let trimmed =
                                                                            s.trim().to_string();
                                                                        if !trimmed.is_empty()
                                                                            && !busy.get()
                                                                        {
                                                                            push_entry(
                                                                                ChatEntryKind::User,
                                                                                trimmed.clone(),
                                                                            );
                                                                            chat_draft
                                                                                .set(String::new());
                                                                            busy.set(true);
                                                                            chat_ref.blur();
                                                                            let pinned_context = pinned_entry_id
                                                                                .get()
                                                                                .and_then(|pid| {
                                                                                    resolved_view
                                                                                        .get()
                                                                                        .format_pin_context(
                                                                                            &pid,
                                                                                        )
                                                                                });
                                                                            send_cmd(
                                                                                WorkerCmd::SendMessage {
                                                                                    text: trimmed,
                                                                                    pinned_context,
                                                                                },
                                                                            );
                                                                        }
                                                                    })
                                                            },
                                                        ))
                                                        .child(when(
                                                            move || busy.get(),
                                                            move || {
                                                                view()
                                                                    .flex_1()
                                                                    .border_t_1()
                                                                    .border_b_1()
                                                                    .border_color(move || {
                                                                        theme().border
                                                                    })
                                                                    .pr(px(16.0))
                                                                    .py(px(16.0))
                                                                    .child(
                                                                        text(move || {
                                                                            tr(
                                                                                lang.get(),
                                                                                "◐ Model responding — input & panels locked until done...",
                                                                                "◐ 模型响应中 — 输入框与配置面板已锁定，完成后自动解锁...",
                                                                            )
                                                                        })
                                                                        .text_color(move || {
                                                                            theme().muted_foreground
                                                                        }),
                                                                    )
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    view().px(px(16.0)).child(
                                                        text(move || {
                                                            tr(
                                                                lang.get(),
                                                                "🔒 Never enter any password here — the AI assistant will guide you to the encrypted form.",
                                                                "🔒 不要在这里输入任何密码，AI助手会引导你填写加密表单。",
                                                            )
                                                        })
                                                        .text_color(move || theme().muted_foreground),
                                                    ),
                                                )
                                        },
                                    )),
                        ),
                )
                .child(
                    // Right pane: Host Config Inspector (bounded width + truncated lines so Chat never gets crushed)
                    view()
                        .flex_shrink_0()
                        .min_w(px(224.0))
                        .max_w(px(360.0))
                        .flex_col()
                        .border_l_1()
                        .border_color(move || theme().border)
                        .p_1()
                        .gap_1()
                        .child(
                            text(move || match current_selected_entry() {
                                Some(entry) => {
                                    let inc_tag = if entry.is_included {
                                        format!(" · {}", entry.source_label)
                                    } else {
                                        String::new()
                                    };
                                    let raw_hdr = match entry.kind {
                                        EntryKind::Host => {
                                            let tags_str = if entry.tags.is_empty() {
                                                String::new()
                                            } else {
                                                format!(" [{}]", entry.tags.join(","))
                                            };
                                            format!(
                                                "CONFIG · {}{tags_str}{inc_tag}",
                                                entry.label
                                            )
                                        }
                                        EntryKind::HostRule => {
                                            format!("RULE · {}{inc_tag}", entry.label)
                                        }
                                        EntryKind::MatchRule => {
                                            format!("MATCH · {}{inc_tag}", entry.label)
                                        }
                                    };
                                    truncate_line(&raw_hdr, 40)
                                }
                                None => tr(
                                    lang.get(),
                                    "CONFIG · No item selected",
                                    "CONFIG · 未选择条目",
                                )
                                .to_string(),
                            })
                            .whitespace_nowrap()
                            .text_color(move || theme().primary),
                        )
                        .child(
                            scroll().flex_1().child(
                                view()
                                    .flex_col()
                                    .gap_1()
                                    .selectable(true)
                                    .on_text_selection_change(|ev: &TextSelectionEvent| {
                                        if !ev.text.is_empty() {
                                            copy_to_system_clipboard(&ev.text);
                                        }
                                    })
                                    .child(dynamic(move || {
                                        let cur_lang = lang.get();
                                        let Some(entry) = current_selected_entry() else {
                                            return view().flex_col().child(
                                                text(tr(
                                                    cur_lang,
                                                    "Select a host or rule on the left to inspect.",
                                                    "在左侧选择主机或规则以查看详情。",
                                                ))
                                                .whitespace_nowrap()
                                                .text_color(move || theme().muted_foreground),
                                            );
                                        };
                                        let rv = resolved_view.get();
                                        let source_hdr = truncate_line(
                                            &format!("@ {}:{}", entry.source_label, entry.line_number),
                                            42,
                                        );
                                        let mut panel = view()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                text(source_hdr)
                                                    .whitespace_nowrap()
                                                    .text_color(move || theme().muted_foreground),
                                            )
                                            .child(
                                                text(truncate_block_lines(&entry.raw_block, 42))
                                                    .whitespace_nowrap(),
                                            );

                                        if entry.kind == EntryKind::Host {
                                            let overlays = rv.matched_blocks_for_host(&entry.label);
                                            let extra: Vec<_> = overlays
                                                .into_iter()
                                                .filter(|b| b.entry_id != entry.id)
                                                .collect();
                                            if !extra.is_empty() {
                                                let title = match cur_lang {
                                                    Lang::Zh => format!(
                                                        "── 叠加规则 ({} 个相关段落) ──",
                                                        extra.len()
                                                    ),
                                                    Lang::En => format!(
                                                        "── OVERLAY ({} matched blocks) ──",
                                                        extra.len()
                                                    ),
                                                };
                                                let mut ov_rows: Vec<(String, u8)> =
                                                    vec![(title, 2)];
                                                for blk in extra {
                                                    let cond = if blk.conditional {
                                                        tr(cur_lang, " [conditional]", " [条件]")
                                                    } else {
                                                        ""
                                                    };
                                                    ov_rows.push((
                                                        format!(
                                                            "{} ({}:{}){cond}",
                                                            blk.label,
                                                            blk.source_label,
                                                            blk.line_number
                                                        ),
                                                        1,
                                                    ));
                                                    for d in blk.directives {
                                                        if d.shadowed {
                                                            let sh = tr(
                                                                cur_lang,
                                                                " [shadowed]",
                                                                " [已被覆盖]",
                                                            );
                                                            ov_rows.push((
                                                                format!(
                                                                    "  ~ {} {}{sh}",
                                                                    d.key, d.value
                                                                ),
                                                                0,
                                                            ));
                                                        } else if d.multi_value {
                                                            ov_rows.push((
                                                                format!(
                                                                    "  + {} {}",
                                                                    d.key, d.value
                                                                ),
                                                                2,
                                                            ));
                                                        } else {
                                                            ov_rows.push((
                                                                format!(
                                                                    "  • {} {}",
                                                                    d.key, d.value
                                                                ),
                                                                1,
                                                            ));
                                                        }
                                                    }
                                                }
                                                panel = panel.child(
                                                    view().flex_col().pt_1().children(
                                                        ov_rows.into_iter().map(|(line, tone)| {
                                                            text(truncate_line(&line, 42))
                                                                .whitespace_nowrap()
                                                                .text_color(move || match tone {
                                                                    2 => theme().primary,
                                                                    0 => theme().muted_foreground,
                                                                    _ => theme().foreground,
                                                                })
                                                        }),
                                                    ),
                                                );
                                            }
                                        } else {
                                            let affected = rv.affected_hosts_for_rule(&entry.id);
                                            let title = match cur_lang {
                                                Lang::Zh => format!(
                                                    "── 影响主机 ({} 台) ──",
                                                    affected.len()
                                                ),
                                                Lang::En => format!(
                                                    "── AFFECTS {} HOST(S) ──",
                                                    affected.len()
                                                ),
                                            };
                                            let mut rows: Vec<(String, u8)> = vec![(title, 2)];
                                            if affected.is_empty() {
                                                rows.push((
                                                    tr(
                                                        cur_lang,
                                                        "  (no concrete hosts matched)",
                                                        "  （未匹配到具名登录主机）",
                                                    )
                                                    .to_string(),
                                                    0,
                                                ));
                                            } else {
                                                for h in affected {
                                                    let ov = if h.overridden_keys.is_empty() {
                                                        String::new()
                                                    } else {
                                                        match cur_lang {
                                                            Lang::Zh => format!(
                                                                " [局部覆盖: {}]",
                                                                h.overridden_keys.join(", ")
                                                            ),
                                                            Lang::En => format!(
                                                                " [overrides: {}]",
                                                                h.overridden_keys.join(", ")
                                                            ),
                                                        }
                                                    };
                                                    rows.push((
                                                        format!(
                                                            "  • {} ({}:{}){ov}",
                                                            h.alias,
                                                            h.source_label,
                                                            h.line_number
                                                        ),
                                                        1,
                                                    ));
                                                }
                                            }
                                            panel = panel.child(
                                                view().flex_col().pt_1().children(
                                                    rows.into_iter().map(|(line, tone)| {
                                                        text(truncate_line(&line, 42))
                                                            .whitespace_nowrap()
                                                            .text_color(move || match tone {
                                                                2 => theme().primary,
                                                                0 => theme().muted_foreground,
                                                                _ => theme().foreground,
                                                            })
                                                    }),
                                                ),
                                            );
                                        }

                                        panel
                                    })),
                            ),
                        )
                        .child(
                            // Auth & Keychain Status section
                            view()
                                .flex_col()
                                .border_t_1()
                                .border_color(move || theme().border)
                                .pt_1()
                                .child(dynamic(move || {
                                    let Some(alias) = selected_alias.get() else {
                                        return view().flex_col();
                                    };
                                    let cur_lang = lang.get();
                                    let Some(info) = host_auth_info.get().filter(|i| i.alias == alias)
                                    else {
                                        return view().flex_col().child(
                                            text(tr(
                                                cur_lang,
                                                "AUTH · Checking Keychain...",
                                                "认证状态 · 检查中...",
                                            ))
                                            .whitespace_nowrap()
                                            .text_color(move || theme().muted_foreground),
                                        );
                                    };

                                    let mut rows: Vec<(String, u8)> = Vec::new();
                                    if info.has_keychain_password {
                                        let acc = info.keychain_account.as_deref().unwrap_or("");
                                        let line = match cur_lang {
                                            Lang::Zh => format!("🔑 钥匙串密码: 已保存 ({acc})"),
                                            Lang::En => format!("🔑 Keychain: Saved ({acc})"),
                                        };
                                        rows.push((line, 1));
                                    } else {
                                        let line = tr(
                                            cur_lang,
                                            "🔑 Keychain: Not saved",
                                            "🔑 钥匙串密码: 未保存",
                                        )
                                        .to_string();
                                        rows.push((line, 0));
                                    }

                                    if let Some(key_path) = &info.explicit_key {
                                        if info.explicit_key_exists {
                                            let line = match cur_lang {
                                                Lang::Zh => format!("🔐 显式私钥: {key_path}"),
                                                Lang::En => format!("🔐 Explicit key: {key_path}"),
                                            };
                                            rows.push((line, 1));
                                        } else {
                                            let line = match cur_lang {
                                                Lang::Zh => format!(
                                                    "✕ 显式私钥缺失: {key_path} (未找到文件)"
                                                ),
                                                Lang::En => format!(
                                                    "✕ Missing key: {key_path} (not on disk)"
                                                ),
                                            };
                                            rows.push((line, 2));
                                        }
                                    }

                                    view().flex_col().children(rows.into_iter().map(
                                        |(line, tone)| {
                                            text(line).text_color(
                                                move || match tone {
                                                    2 => theme().destructive,
                                                    1 => theme().primary,
                                                    _ => theme().muted_foreground,
                                                },
                                            )
                                        },
                                    ))
                                })),
                        )
                        .child(
                            // Jump Path & Cycle Inspector panel below config preview
                            view()
                                .flex_col()
                                .border_t_1()
                                .border_color(move || theme().border)
                                .pt_1()
                                .child(dynamic(move || {
                                    let Some(alias) = selected_alias.get() else {
                                        return view().flex_col();
                                    };
                                    let is_wc = hosts
                                        .get()
                                        .iter()
                                        .find(|h| h.alias == alias)
                                        .is_some_and(|h| h.is_wildcard);
                                    if is_wc {
                                        return view().flex_col().child(
                                            text(tr(
                                                lang.get(),
                                                "JUMP PATH · Wildcard rule (not connectable)",
                                                "跳转路径 · 通配规则（不可连接）",
                                            ))
                                            .whitespace_nowrap()
                                            .text_color(move || theme().muted_foreground),
                                        );
                                    }

                                    let raw = raw_config.get();
                                    let chain =
                                        ConfigDocument::parse(&raw).resolve_jump_chain(&alias);
                                    let cur_lang = lang.get();
                                    let has_cycle = chain.cycle_error.is_some();
                                    let has_missing = !chain.missing_hops.is_empty();
                                    let has_error = has_cycle || has_missing;
                                    let hop_count = chain.hops.len().saturating_sub(1);

                                    let header = if has_cycle {
                                        tr(
                                            cur_lang,
                                            "✕ JUMP PATH · CYCLE DETECTED",
                                            "✕ 跳转路径 · 检测到回环",
                                        )
                                        .to_string()
                                    } else if has_missing {
                                        match cur_lang {
                                            Lang::Zh => {
                                                format!("✕ 跳转路径 · {hop_count} 跳（缺失主机配置）")
                                            }
                                            Lang::En => format!(
                                                "✕ JUMP PATH · {hop_count} {} (missing host)",
                                                if hop_count == 1 { "hop" } else { "hops" }
                                            ),
                                        }
                                    } else if chain.has_jump {
                                        match cur_lang {
                                            Lang::Zh => format!("跳转路径 · {hop_count} 跳"),
                                            Lang::En => format!(
                                                "JUMP PATH · {hop_count} {}",
                                                if hop_count == 1 { "hop" } else { "hops" }
                                            ),
                                        }
                                    } else {
                                        tr(cur_lang, "JUMP PATH · Direct", "跳转路径 · 直连")
                                            .to_string()
                                    };

                                    let mut rows: Vec<(String, u8)> = Vec::new();
                                    // tone: 0 = muted, 1 = normal, 2 = primary (target), 3 = destructive (cycle / missing)
                                    rows.push((
                                        tr(cur_lang, "Local", "本机").to_string(),
                                        0,
                                    ));

                                    for (idx, hop) in chain.hops.iter().enumerate() {
                                        let indent = "  ".repeat(idx.min(6));
                                        let ep = hop
                                            .endpoint
                                            .as_deref()
                                            .map(|e| format!(" ({e})"))
                                            .unwrap_or_default();
                                        let is_missing_hop =
                                            !hop.is_target && !hop.is_defined && !hop.is_literal_host;
                                        let tag = if hop.is_cycle_node {
                                            tr(cur_lang, " [LOOP]", " [回环]")
                                        } else if hop.is_target {
                                            tr(cur_lang, " [target]", " [当前主机]")
                                        } else if is_missing_hop {
                                            tr(cur_lang, " [missing in config]", " [未在配置中找到]")
                                        } else if !hop.is_defined {
                                            tr(cur_lang, " [literal]", " [直连地址]")
                                        } else {
                                            ""
                                        };
                                        let line = format!("{indent}└─▶ {}{ep}{tag}", hop.alias);
                                        let tone = if hop.is_cycle_node || is_missing_hop {
                                            3
                                        } else if hop.is_target {
                                            2
                                        } else {
                                            1
                                        };
                                        rows.push((line, tone));
                                    }

                                    if let Some(cycle) = &chain.cycle_error {
                                        let msg = match cur_lang {
                                            Lang::Zh => format!("✕ 回环链路: {cycle}"),
                                            Lang::En => format!("✕ Cycle: {cycle}"),
                                        };
                                        rows.push((msg, 3));
                                    }

                                    if !chain.missing_hops.is_empty() {
                                        let joined = chain.missing_hops.join(", ");
                                        let msg = match cur_lang {
                                            Lang::Zh => format!(
                                                "✕ 跳板主机未在配置中找到（可能已删除）: {joined}"
                                            ),
                                            Lang::En => format!(
                                                "✕ Jump host not found in config (deleted?): {joined}"
                                            ),
                                        };
                                        rows.push((msg, 3));
                                    }

                                    if let Some(cmd) = &chain.proxy_command {
                                        rows.push((format!("ProxyCommand: {cmd}"), 0));
                                    }

                                    let is_jump = chain.has_jump;
                                    view()
                                        .flex_col()
                                        .child(
                                            text(header)
                                                .whitespace_nowrap()
                                                .text_color(move || {
                                                    if has_error {
                                                        theme().destructive
                                                    } else if is_jump {
                                                        theme().primary
                                                    } else {
                                                        theme().muted_foreground
                                                    }
                                                }),
                                        )
                                        .children(rows.into_iter().map(|(line, tone)| {
                                            text(line)
                                                .whitespace_nowrap()
                                                .text_color(move || match tone {
                                                    3 => theme().destructive,
                                                    2 => theme().primary,
                                                    0 => theme().muted_foreground,
                                                    _ => theme().foreground,
                                                })
                                        }))
                                })),
                        )
                        .child(when(
                            move || current_selected_entry().is_some(),
                            move || {
                                let is_host = current_selected_entry()
                                    .is_some_and(|e| e.kind == EntryKind::Host);
                                view()
                                    .border_t_1()
                                    .border_color(move || theme().border)
                                    .pt_1()
                                    .flex_row()
                                    .gap_1()
                                    .child(when(
                                        move || is_host,
                                        move || {
                                            view()
                                                .px_1()
                                                .bg(move || theme().secondary)
                                                .text_color(move || theme().secondary_foreground)
                                                .on_press(sync_terminfo_selected)
                                                .child(
                                                    text(move || {
                                                        tr(
                                                            lang.get(),
                                                            "[Sync Terminfo]",
                                                            "[同步 Terminfo]",
                                                        )
                                                    })
                                                    .whitespace_nowrap(),
                                                )
                                        },
                                    ))
                                    .child(
                                        view()
                                            .px_1()
                                            .bg(move || theme().secondary)
                                            .text_color(move || theme().secondary_foreground)
                                            .on_press(open_selected_in_editor)
                                            .child(
                                                text(move || {
                                                    tr(lang.get(), "[✎ Vim v]", "[✎ Vim 编辑 v]")
                                                })
                                                .whitespace_nowrap(),
                                            ),
                                    )
                            },
                        )),
                )
        )
        .child(
            // Dynamic context-aware Footer Bar
            view()
                .flex_row()
                .justify_between()
                .px_2()
                .border_t_1()
                .border_color(move || theme().border)
                .child(
                    text(move || match (lang.get(), active_pane.get()) {
                        (cur_lang, ActivePane::Hosts) => match current_selected_entry() {
                            Some(e) if e.kind.is_rule() => match cur_lang {
                                Lang::Zh => {
                                    "RULE · j/k 选择 · / 搜索 · p Pin · v Vim · n 新建 · Tab 切对话"
                                }
                                Lang::En => {
                                    "RULE · j/k select · / search · p pin · v vim · n new · Tab chat"
                                }
                            },
                            Some(e) if e.is_included => match cur_lang {
                                Lang::Zh => {
                                    "HOSTS (Include) · j/k 选择 · / 搜索 · Enter 直连 · p Pin · v Vim · Tab 切对话"
                                }
                                Lang::En => {
                                    "HOSTS (Included) · j/k select · / search · Enter ssh · p pin · v vim · Tab chat"
                                }
                            },
                            _ => match cur_lang {
                                Lang::Zh => {
                                    "HOSTS · j/k 选择 · / 搜索 · Enter 直连 · e 编辑 · v Vim · p Pin · Tab 切对话"
                                }
                                Lang::En => {
                                    "HOSTS · j/k select · / search · Enter ssh · e edit · v vim · p pin · Tab chat"
                                }
                            },
                        },
                        (Lang::Zh, ActivePane::Search) => "SEARCH · 输入过滤 · Enter/Esc 返回主机列表",
                        (Lang::En, ActivePane::Search) => "SEARCH · filter · Enter/Esc back to HOSTS",
                        (Lang::Zh, ActivePane::Chat) => {
                            "CHAT · Enter 发送 · Shift+Enter 换行 · Esc 切主机 · Ctrl+N 新建主机"
                        }
                        (Lang::En, ActivePane::Chat) => {
                            "CHAT · Enter send · Shift+Enter newline · Esc HOSTS · Ctrl+N new host"
                        }
                        (Lang::Zh, ActivePane::Settings) => {
                            "SETTINGS · 填完点击[保存并连接]写入 config.toml · Esc 返回"
                        }
                        (Lang::En, ActivePane::Settings) => {
                            "SETTINGS · Save & Connect writes config.toml · Esc back"
                        }
                        (Lang::Zh, ActivePane::Bootstrap) => {
                            "BOOTSTRAP · 掩码输入密码安全存入 Keychain + 独立密钥 ssh-copy-id · Esc 返回"
                        }
                        (Lang::En, ActivePane::Bootstrap) => {
                            "BOOTSTRAP · masked password -> Keychain + ed25519 ssh-copy-id · Esc back"
                        }
                    })
                    .text_color(move || theme().muted_foreground),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .items_center()
                        .child(
                            text(move || {
                                tr(
                                    lang.get(),
                                    "Ctrl+G Check · Ctrl+P API · Ctrl+L",
                                    "Ctrl+G 语法检查 · Ctrl+P API配置 · Ctrl+L",
                                )
                            })
                            .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            view()
                                .px_1()
                                .bg(move || theme().secondary)
                                .text_color(move || theme().secondary_foreground)
                                .on_press(move || {
                                    let next = lang.get().toggle();
                                    set_current_lang(next);
                                    lang.set(next);
                                })
                                .child(text(move || lang.get().toggle_label())),
                        )
                        .child(
                            text(move || tr(lang.get(), "Ctrl+Q Quit", "Ctrl+Q 退出"))
                                .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
}
