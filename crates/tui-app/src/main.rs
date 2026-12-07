//! `sshship` binary entrypoint: owns terminal setup, NSH TUI loop, and TTY handoff to `ssh`.

mod cli;
mod config;
mod i18n;
mod ui;
mod worker;

use std::io;
use std::process::{Command, ExitCode};
use std::sync::{Arc, atomic::Ordering};
use std::time::Duration;

use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
        MouseButton as CtMouseButton, MouseEventKind, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use nsh_platform_tui::{
    AppOptions, AppView, Input, Modifiers, MouseButton, MouseInput, MouseKind, Root, RunEvent,
    run_app,
};
use ratatui::{Terminal, backend::CrosstermBackend};
use ssh_config_core::{ASKPASS_ACCOUNT_ENV, AuthStrategy, get_password, resolve_auth_strategy};

use crate::cli::{CliAction, help_text, parse_cli};
use crate::i18n::{Lang, current_lang, set_current_lang};
use crate::ui::{
    SshshipApp, bridge, copy_to_system_clipboard, init_bridge, push_host_error, push_host_log,
    reset_exit_flags, send_cmd,
};
use crate::worker::{WorkerCmd, spawn_worker};

struct SystemClipboard;

impl nsh_core::clipboard::ClipboardBackend for SystemClipboard {
    fn text(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            let out = Command::new("pbpaste").output().ok()?;
            if out.status.success() {
                return String::from_utf8(out.stdout).ok();
            }
        }
        None
    }

    fn set_text(&self, text: Option<String>) {
        if let Some(t) = text {
            copy_to_system_clipboard(&t);
        }
    }
}

fn enter_terminal() -> io::Result<Terminal<CrosstermBackend<io::Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    // Enable Kitty keyboard protocol on Ghostty / modern terminals so Shift+Enter is unambiguous
    let _ = execute!(
        stdout,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
    Terminal::new(CrosstermBackend::new(stdout))
}

fn leave_terminal(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> io::Result<()> {
    let _ = execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags);
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste
    )?;
    terminal.show_cursor()?;
    Ok(())
}

fn to_modifiers(m: KeyModifiers) -> Modifiers {
    Modifiers {
        ctrl: m.contains(KeyModifiers::CONTROL),
        alt: m.contains(KeyModifiers::ALT),
        shift: m.contains(KeyModifiers::SHIFT),
        cmd: m.contains(KeyModifiers::SUPER),
        alt_graph: false,
    }
}

fn key_name(code: KeyCode) -> Option<String> {
    Some(match code {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "Enter".to_string(),
        KeyCode::Esc => "Escape".to_string(),
        KeyCode::Backspace => "Backspace".to_string(),
        KeyCode::Delete => "Delete".to_string(),
        KeyCode::Tab | KeyCode::BackTab => "Tab".to_string(),
        KeyCode::Left => "ArrowLeft".to_string(),
        KeyCode::Right => "ArrowRight".to_string(),
        KeyCode::Up => "ArrowUp".to_string(),
        KeyCode::Down => "ArrowDown".to_string(),
        KeyCode::Home => "Home".to_string(),
        KeyCode::End => "End".to_string(),
        KeyCode::PageUp => "PageUp".to_string(),
        KeyCode::PageDown => "PageDown".to_string(),
        KeyCode::F(n) => format!("F{n}"),
        _ => return None,
    })
}

fn translate_event(ev: Event) -> Option<RunEvent> {
    match ev {
        Event::Resize(_, _) => Some(RunEvent::Redraw),
        Event::FocusGained => Some(RunEvent::Input(Input::Focus(true))),
        Event::FocusLost => Some(RunEvent::Input(Input::Focus(false))),
        Event::Paste(text) => Some(RunEvent::Input(Input::Paste(text))),
        Event::Key(KeyEvent {
            code,
            modifiers,
            kind,
            ..
        }) => {
            // Single Esc from any non-Hosts pane (even inside focused inputs) returns directly to Hosts.
            if code == KeyCode::Esc
                && matches!(kind, KeyEventKind::Press | KeyEventKind::Repeat)
                && !bridge().in_hosts_pane.load(Ordering::SeqCst)
            {
                bridge().esc_to_hosts_requested.store(true, Ordering::SeqCst);
                return Some(RunEvent::Redraw);
            }
            // Intercept Ctrl+Y / Ctrl+N globally when a proposal is ready for confirmation.
            // Atomically consume `has_pending_proposal` so rapid repeated presses never queue duplicates.
            if matches!(kind, KeyEventKind::Press | KeyEventKind::Repeat)
                && modifiers.contains(KeyModifiers::CONTROL)
                && !modifiers.contains(KeyModifiers::ALT)
                && !modifiers.contains(KeyModifiers::SHIFT)
            {
                if (code == KeyCode::Char('y') || code == KeyCode::Char('Y'))
                    && bridge()
                        .has_pending_proposal
                        .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                {
                    send_cmd(WorkerCmd::ConfirmProposal);
                    return Some(RunEvent::Redraw);
                }
                if (code == KeyCode::Char('n') || code == KeyCode::Char('N'))
                    && bridge()
                        .has_pending_proposal
                        .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                {
                    send_cmd(WorkerCmd::RejectProposal);
                    return Some(RunEvent::Redraw);
                }
            }
            let key = key_name(code)?;
            let mut mods = to_modifiers(modifiers);
            if code == KeyCode::BackTab {
                mods.shift = true;
            }
            match kind {
                KeyEventKind::Press => Some(RunEvent::Input(Input::Key {
                    key,
                    modifiers: mods,
                    release: false,
                })),
                KeyEventKind::Repeat => Some(RunEvent::Input(Input::KeyRepeat {
                    key,
                    modifiers: mods,
                })),
                KeyEventKind::Release => Some(RunEvent::Input(Input::Key {
                    key,
                    modifiers: mods,
                    release: true,
                })),
            }
        }
        Event::Mouse(m) => {
            let map_btn = |b: CtMouseButton| match b {
                CtMouseButton::Left => MouseButton::Left,
                CtMouseButton::Right => MouseButton::Right,
                CtMouseButton::Middle => MouseButton::Middle,
            };
            let kind = match m.kind {
                MouseEventKind::Down(b) => MouseKind::Down(map_btn(b)),
                MouseEventKind::Up(b) => MouseKind::Up(map_btn(b)),
                MouseEventKind::Moved | MouseEventKind::Drag(_) => MouseKind::Move,
                MouseEventKind::ScrollUp => MouseKind::Wheel { x: 0, y: -1 },
                MouseEventKind::ScrollDown => MouseKind::Wheel { x: 0, y: 1 },
                MouseEventKind::ScrollLeft => MouseKind::Wheel { x: -1, y: 0 },
                MouseEventKind::ScrollRight => MouseKind::Wheel { x: 1, y: 0 },
            };
            let mut mouse = MouseInput::default();
            mouse.kind = kind;
            mouse.column = m.column;
            mouse.row = m.row;
            mouse.modifiers = to_modifiers(m.modifiers);
            Some(RunEvent::Input(Input::Mouse(mouse)))
        }
    }
}

fn main() -> ExitCode {
    // Hidden SSH_ASKPASS helper mode: invoked by OpenSSH when authenticating via macOS Keychain.
    if let Ok(account) = std::env::var(ASKPASS_ACCOUNT_ENV)
        && !account.trim().is_empty()
    {
        return match get_password(&account) {
            Ok(Some(pw)) => {
                println!("{pw}");
                ExitCode::SUCCESS
            }
            _ => ExitCode::FAILURE,
        };
    }

    env_logger::init();
    set_current_lang(Lang::from_env());

    let opts = match parse_cli() {
        Ok(CliAction::PrintVersion) => {
            println!("sshship {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::PrintHelp) => {
            println!("{}", help_text());
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Run(o)) => o,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::FAILURE;
        }
    };

    let worker = spawn_worker(opts.clone());
    init_bridge(
        opts.config_path.display().to_string(),
        opts.app_config_path.display().to_string(),
        opts.providers.clone(),
        opts.active_provider_idx,
        worker.tx,
        worker.rx,
    );

    loop {
        reset_exit_flags();
        let mut terminal = match enter_terminal() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("failed to initialize terminal: {e}");
                return ExitCode::FAILURE;
            }
        };

        let mut app_opts = AppOptions::default();
        app_opts.clipboard = Some(Arc::new(SystemClipboard));
        let mut view = AppView::new(app_opts);
        if let Err(e) = view.load(Root::of::<SshshipApp>()) {
            let _ = leave_terminal(&mut terminal);
            eprintln!("failed to load sshship UI: {e}");
            return ExitCode::FAILURE;
        }

        let run_res = run_app(&mut terminal, &mut view, |timeout: Duration| {
            if bridge().exit_requested.load(Ordering::SeqCst) {
                return Ok(RunEvent::Exit);
            }
            if event::poll(timeout)? {
                let ev = event::read()?;
                if let Some(mapped) = translate_event(ev) {
                    return Ok(mapped);
                }
            }
            if bridge().exit_requested.load(Ordering::SeqCst) {
                return Ok(RunEvent::Exit);
            }
            Ok(RunEvent::Idle)
        });

        let _ = leave_terminal(&mut terminal);
        if let Err(e) = run_res {
            eprintln!("sshship TUI error: {e}");
            return ExitCode::FAILURE;
        }

        let pending = bridge().pending_ssh_alias.lock().unwrap().take();
        match pending {
            Some(alias) => {
                let strategy = resolve_auth_strategy(&opts.config_path, &alias)
                    .unwrap_or(AuthStrategy::InteractivePrompt);
                let mut cmd = Command::new("ssh");
                cmd.arg("-F").arg(&opts.config_path).arg(&alias);

                match &strategy {
                    AuthStrategy::PrivateKey { key_path } => {
                        println!(
                            "sshship: connecting to `{alias}` using private key ({}) ...",
                            key_path.display()
                        );
                    }
                    AuthStrategy::KeychainPassword { account } => {
                        println!(
                            "sshship: connecting to `{alias}` using macOS Keychain ({account}) ..."
                        );
                        if let Ok(exe) = std::env::current_exe() {
                            cmd.env("SSH_ASKPASS", exe)
                                .env("SSH_ASKPASS_REQUIRE", "force")
                                .env(ASKPASS_ACCOUNT_ENV, account)
                                .env("DISPLAY", ":0");
                        }
                    }
                    AuthStrategy::InteractivePrompt => {
                        println!("sshship: connecting to `{alias}` (interactive auth) ...");
                    }
                }

                let status = cmd.status();
                if opts.exit_on_disconnect {
                    break;
                }
                match status {
                    Ok(s) if s.success() => {
                        let note = match current_lang() {
                            Lang::Zh => format!("🔌 SSH 会话 `{alias}` 已正常断开。"),
                            Lang::En => format!("🔌 SSH session `{alias}` closed."),
                        };
                        push_host_log(note);
                    }
                    Ok(s) => {
                        send_cmd(WorkerCmd::RecordRuntimeEvent(format!(
                            "ssh session for `{alias}` exited abnormally (code: {:?})",
                            s.code()
                        )));
                        let note = match current_lang() {
                            Lang::Zh => format!(
                                "⚠️ SSH 会话 `{alias}` 异常退出 (code: {:?})，可点击下方按钮让 AI 诊断。",
                                s.code()
                            ),
                            Lang::En => format!(
                                "⚠️ SSH session `{alias}` exited with code {:?}. Click below to let AI diagnose.",
                                s.code()
                            ),
                        };
                        push_host_error(note, Some(alias));
                    }
                    Err(e) => {
                        send_cmd(WorkerCmd::RecordRuntimeEvent(format!(
                            "failed to launch ssh for `{alias}`: {e}"
                        )));
                        let note = match current_lang() {
                            Lang::Zh => format!("❌ 启动 ssh 失败: {e}"),
                            Lang::En => format!("❌ Failed to launch ssh: {e}"),
                        };
                        push_host_error(note, Some(alias));
                    }
                }
                // Return to sshship TUI preserving AI conversation & host state
            }
            None => {
                let editor_target = bridge().pending_editor_target.lock().unwrap().take();
                if let Some((path, line_no)) = editor_target {
                    let editor_raw = std::env::var("EDITOR")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "vim".to_string());
                    let mut parts = editor_raw.split_whitespace();
                    let bin = parts.next().unwrap_or("vim");
                    let mut cmd = Command::new(bin);
                    for extra in parts {
                        cmd.arg(extra);
                    }
                    let base_name = std::path::Path::new(bin)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    if matches!(base_name, "vim" | "nvim" | "vi" | "nano" | "hx" | "emacs") {
                        cmd.arg(format!("+{line_no}"));
                    }
                    cmd.arg(&path);

                    match cmd.status() {
                        Ok(s) if s.success() => {
                            send_cmd(WorkerCmd::ReloadConfig);
                            let note = match current_lang() {
                                Lang::Zh => format!(
                                    "📝 已退出编辑器并重载配置：{}",
                                    path.display()
                                ),
                                Lang::En => format!(
                                    "📝 Editor closed; reloaded config: {}",
                                    path.display()
                                ),
                            };
                            push_host_log(note);
                        }
                        Ok(s) => {
                            send_cmd(WorkerCmd::ReloadConfig);
                            let note = match current_lang() {
                                Lang::Zh => format!(
                                    "⚠️ 编辑器非零退出 (code: {:?})，已重载配置：{}",
                                    s.code(),
                                    path.display()
                                ),
                                Lang::En => format!(
                                    "⚠️ Editor exited with code {:?}; reloaded config: {}",
                                    s.code(),
                                    path.display()
                                ),
                            };
                            push_host_log(note);
                        }
                        Err(e) => {
                            let note = match current_lang() {
                                Lang::Zh => format!("❌ 启动编辑器 `{bin}` 失败: {e}"),
                                Lang::En => format!("❌ Failed to launch editor `{bin}`: {e}"),
                            };
                            push_host_log(note);
                        }
                    }
                } else {
                    break;
                }
            }
        }
    }

    ExitCode::SUCCESS
}
