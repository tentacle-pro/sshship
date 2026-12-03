//! Persistent application configuration at `~/.config/sshship/config.toml`.
//!
//! Supports multiple local LLM provider profiles (LM Studio, llama.cpp, MLX, omlx, etc.),
//! each with its own `base_url`, optional `api_key` (or `api_key_env`), and `default_model`.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ssh_agent_core::DEFAULT_BASE_URL;

use crate::i18n::t;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_provider_name")]
    pub default_provider: String,
    #[serde(default)]
    pub ssh_config_path: Option<String>,
    #[serde(default)]
    pub exit_on_disconnect: bool,
    #[serde(default = "default_providers")]
    pub providers: Vec<ProviderProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfile {
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
}

impl ProviderProfile {
    /// Resolve API key: explicit `api_key` in config.toml takes priority, then `api_key_env`.
    pub fn resolved_api_key(&self) -> Option<String> {
        if let Some(k) = &self.api_key
            && !k.trim().is_empty()
        {
            return Some(k.clone());
        }
        if let Some(env_name) = &self.api_key_env
            && let Ok(val) = env::var(env_name)
            && !val.trim().is_empty()
        {
            return Some(val);
        }
        None
    }
}

fn default_provider_name() -> String {
    "lm-studio".to_string()
}

fn default_providers() -> Vec<ProviderProfile> {
    vec![
        ProviderProfile {
            name: "lm-studio".to_string(),
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: None,
            api_key_env: Some("LM_API_TOKEN".to_string()),
            default_model: None,
        },
        ProviderProfile {
            name: "llama-cpp".to_string(),
            base_url: "http://127.0.0.1:8080/v1".to_string(),
            api_key: None,
            api_key_env: None,
            default_model: None,
        },
        ProviderProfile {
            name: "mlx".to_string(),
            base_url: "http://127.0.0.1:8080/v1".to_string(),
            api_key: None,
            api_key_env: None,
            default_model: None,
        },
        ProviderProfile {
            name: "omlx".to_string(),
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            api_key: None,
            api_key_env: None,
            default_model: None,
        },
    ]
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            default_provider: default_provider_name(),
            ssh_config_path: None,
            exit_on_disconnect: false,
            providers: default_providers(),
        }
    }
}

const DEFAULT_CONFIG_TEMPLATE: &str = r#"# sshship configuration (~/.config/sshship/config.toml)
# File permissions are kept at 0600 so local API keys stay private.

default_provider = "lm-studio"
exit_on_disconnect = false
# ssh_config_path = "~/.ssh/config"

[[providers]]
name = "lm-studio"
base_url = "http://127.0.0.1:1234/v1"
# api_key = "sk-lm-..."
api_key_env = "LM_API_TOKEN"
# default_model = "qwen/qwen3.8-27b"

[[providers]]
name = "llama-cpp"
base_url = "http://127.0.0.1:8080/v1"

[[providers]]
name = "mlx"
base_url = "http://127.0.0.1:8080/v1"

[[providers]]
name = "omlx"
base_url = "http://127.0.0.1:8000/v1"
"#;

pub fn default_config_file_path() -> PathBuf {
    let base = env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(".config")
        });
    base.join("sshship").join("config.toml")
}

/// Load `~/.config/sshship/config.toml`, creating a starter template (`0600`) on first run.
pub fn load_or_init_config() -> (PathBuf, AppConfig, Option<String>) {
    let path = default_config_file_path();
    if !path.exists() {
        let _ = write_starter_config(&path);
        return (path, AppConfig::default(), None);
    }

    match fs::read_to_string(&path) {
        Ok(raw) => match toml::from_str::<AppConfig>(&raw) {
            Ok(mut cfg) => {
                if cfg.providers.is_empty() {
                    cfg.providers = default_providers();
                }
                (path, cfg, None)
            }
            Err(e) => (
                path,
                AppConfig::default(),
                Some(format!(
                    "{}: {e}",
                    t(
                        "Failed to parse config.toml, using defaults",
                        "解析 config.toml 失败，已回退默认配置"
                    )
                )),
            ),
        },
        Err(e) => (
            path,
            AppConfig::default(),
            Some(format!(
                "{}: {e}",
                t(
                    "Failed to read config.toml, using defaults",
                    "读取 config.toml 失败，已回退默认配置"
                )
            )),
        ),
    }
}

/// Save `AppConfig` back to `~/.config/sshship/config.toml` atomically with `0600` permissions.
pub fn save_config(path: &Path, cfg: &AppConfig) -> Result<(), String> {
    let serialized = toml::to_string_pretty(cfg)
        .map_err(|e| format!("{}: {e}", t("Failed to serialize config", "序列化配置失败")))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("{}: {e}", t("Failed to create config dir", "创建配置目录失败")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = path.with_extension("toml.tmp");
    let _ = fs::remove_file(&tmp);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", t("Failed to create temp config file", "创建临时配置文件失败")))?;
    f.write_all(serialized.as_bytes())
        .map_err(|e| format!("{}: {e}", t("Failed to write config", "写入配置失败")))?;
    f.sync_all()
        .map_err(|e| format!("{}: {e}", t("Failed to sync config file", "刷盘失败")))?;
    fs::rename(&tmp, path)
        .map_err(|e| format!("{}: {e}", t("Failed to replace config file", "替换配置文件失败")))?;
    Ok(())
}

fn write_starter_config(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(DEFAULT_CONFIG_TEMPLATE.as_bytes())?;
    Ok(())
}
