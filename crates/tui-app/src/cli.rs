//! Lightweight CLI argument parsing and default path resolution for `sshship`.

use std::env;
use std::path::PathBuf;

use crate::config::{AppConfig, ProviderProfile, load_or_init_config};

#[derive(Debug, Clone)]
pub struct CliOptions {
    pub app_config_path: PathBuf,
    pub config_warning: Option<String>,
    /// Preserved `ssh_config_path` from `config.toml` (never overwritten by temporary `--config` flag).
    pub saved_ssh_config_path: Option<String>,
    pub config_path: PathBuf,
    pub backup_dir: PathBuf,
    pub providers: Vec<ProviderProfile>,
    pub active_provider_idx: usize,
    pub exit_on_disconnect: bool,
}

pub enum CliAction {
    Run(CliOptions),
    PrintVersion,
    PrintHelp,
}

pub fn parse_cli() -> Result<CliAction, String> {
    let mut cli_config_path: Option<PathBuf> = None;
    let mut cli_provider: Option<String> = None;
    let mut cli_base_url: Option<String> = None;
    let mut cli_model: Option<String> = None;
    let mut cli_api_key: Option<String> = None;
    let mut cli_exit_on_disconnect = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-V" | "--version" => return Ok(CliAction::PrintVersion),
            "-h" | "--help" => return Ok(CliAction::PrintHelp),
            "-e" | "--exit-on-disconnect" => cli_exit_on_disconnect = true,
            "-c" | "--config" => {
                let val = args
                    .next()
                    .ok_or_else(|| "missing value for --config".to_string())?;
                cli_config_path = Some(expand_tilde(&val));
            }
            "-p" | "--provider" => {
                cli_provider = Some(
                    args.next()
                        .ok_or_else(|| "missing value for --provider".to_string())?,
                );
            }
            "--base-url" => {
                cli_base_url = Some(
                    args.next()
                        .ok_or_else(|| "missing value for --base-url".to_string())?,
                );
            }
            "-m" | "--model" => {
                cli_model = Some(
                    args.next()
                        .ok_or_else(|| "missing value for --model".to_string())?,
                );
            }
            "--api-key" => {
                cli_api_key = Some(
                    args.next()
                        .ok_or_else(|| "missing value for --api-key".to_string())?,
                );
            }
            other => {
                return Err(format!("unknown argument `{other}` (try `sshship --help`)"));
            }
        }
    }

    let (app_config_path, app_cfg, config_warning) = load_or_init_config();
    let home = home_dir();

    let saved_ssh_config_path = app_cfg.ssh_config_path.clone();
    let config_path = cli_config_path
        .or_else(|| saved_ssh_config_path.as_deref().map(expand_tilde))
        .unwrap_or_else(|| home.join(".ssh").join("config"));

    let backup_dir = home
        .join(".local")
        .join("state")
        .join("sshship")
        .join("backups");

    let exit_on_disconnect = cli_exit_on_disconnect || app_cfg.exit_on_disconnect;

    let (providers, active_provider_idx) = resolve_providers(
        app_cfg,
        cli_provider.as_deref(),
        cli_base_url,
        cli_model,
        cli_api_key,
    )?;

    Ok(CliAction::Run(CliOptions {
        app_config_path,
        config_warning,
        saved_ssh_config_path,
        config_path,
        backup_dir,
        providers,
        active_provider_idx,
        exit_on_disconnect,
    }))
}

fn resolve_providers(
    mut cfg: AppConfig,
    cli_provider: Option<&str>,
    cli_base_url: Option<String>,
    cli_model: Option<String>,
    cli_api_key: Option<String>,
) -> Result<(Vec<ProviderProfile>, usize), String> {
    let target_name = cli_provider.unwrap_or(&cfg.default_provider);
    let idx = cfg
        .providers
        .iter()
        .position(|p| p.name == target_name)
        .unwrap_or(0);

    if let Some(requested) = cli_provider
        && cfg.providers.get(idx).is_none_or(|p| p.name != requested)
    {
        let names: Vec<&str> = cfg.providers.iter().map(|p| p.name.as_str()).collect();
        return Err(format!(
            "unknown provider `{requested}` (available in config.toml: {})",
            names.join(", ")
        ));
    }

    // Apply CLI/env overrides on the active provider
    if let Some(active) = cfg.providers.get_mut(idx) {
        if let Some(url) = cli_base_url.or_else(|| env::var("SSHSHIP_BASE_URL").ok()) {
            active.base_url = url;
        }
        if let Some(m) = cli_model.or_else(|| env::var("SSHSHIP_MODEL").ok()) {
            active.default_model = Some(m);
        }
        if let Some(k) = cli_api_key.or_else(|| env::var("SSHSHIP_API_KEY").ok()) {
            active.api_key = Some(k);
        }
    }

    Ok((cfg.providers, idx))
}

pub fn help_text() -> &'static str {
    "\
sshship — Local-first AI-assisted ~/.ssh/config TUI manager & launcher

USAGE:
  sshship [OPTIONS]

OPTIONS:
  -c, --config <PATH>       Path to SSH config file (default: ~/.ssh/config)
  -p, --provider <NAME>     Local LLM provider profile from ~/.config/sshship/config.toml
      --base-url <URL>      Override active provider base URL
  -m, --model <MODEL>       Override active provider model ID
      --api-key <TOKEN>     Override active provider Bearer token
  -e, --exit-on-disconnect  Exit sshship after SSH disconnects (default: return to TUI)
  -V, --version             Print version information
  -h, --help                Print this help message

CONFIG FILE:
  ~/.config/sshship/config.toml (auto-created with 0600 permissions on first run)

KEYS IN TUI:
  Enter (in HOSTS)        Connect to selected Host via system `ssh`
  Ctrl+G                  Run full OpenSSH syntax & audit check (`ssh -G`)
  Tab / Esc               Switch focus between HOSTS and Chat
  Ctrl+Y / Ctrl+N         Confirm or reject pending AI proposal
  Ctrl+P                  Open local LLM provider API settings
  Ctrl+N / n (in HOSTS)   Open New Host Bootstrap wizard (Ctrl+N also rejects pending proposal)
  Ctrl+R                  Reload ~/.ssh/config from disk
  Ctrl+Q                  Quit sshship"
}

fn home_dir() -> PathBuf {
    env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        home_dir().join(rest)
    } else if path == "~" {
        home_dir()
    } else {
        PathBuf::from(path)
    }
}
