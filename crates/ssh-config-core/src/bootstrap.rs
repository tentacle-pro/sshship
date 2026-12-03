//! Authentication priority resolution and new-host bootstrap (`ssh-keygen` + `ssh-copy-id`).
//!
//! Auth priority chain:
//! 1. Existing private key file from `ssh -G <alias>` (`IdentityFile`)
//! 2. Stored password in macOS Keychain (`sshship.ssh.password` / `<user>@<hostname>:<port>`)
//! 3. Interactive terminal password prompt

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use thiserror::Error;

use crate::keychain::{KeychainError, get_password, keychain_account};
use crate::validator::{ValidationError, inspect_effective_config};

pub const ASKPASS_ACCOUNT_ENV: &str = "SSHSHIP_ASKPASS_ACCOUNT";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthStrategy {
    /// At least one effective `IdentityFile` exists on disk.
    PrivateKey { key_path: PathBuf },
    /// No local private key found, but a matching password exists in macOS Keychain.
    KeychainPassword { account: String },
    /// Fall back to normal interactive `ssh` prompt.
    InteractivePrompt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyGenOutcome {
    Created(PathBuf),
    Reused(PathBuf),
}

impl KeyGenOutcome {
    pub fn private_key_path(&self) -> &Path {
        match self {
            KeyGenOutcome::Created(p) | KeyGenOutcome::Reused(p) => p,
        }
    }

    pub fn tilde_path(&self) -> String {
        let p = self.private_key_path();
        if let Ok(home) = env::var("HOME")
            && let Ok(rel) = p.strip_prefix(&home)
        {
            return format!("~/{}", rel.display());
        }
        p.display().to_string()
    }
}

#[derive(Debug, Error)]
pub enum BootstrapError {
    #[error("ssh -G inspection failed: {0}")]
    Validation(#[from] ValidationError),
    #[error("keychain error: {0}")]
    Keychain(#[from] KeychainError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ssh-keygen failed: {0}")]
    KeyGenFailed(String),
    #[error("ssh-copy-id failed: {0}")]
    CopyIdFailed(String),
    #[error("terminfo sync failed: {0}")]
    TerminfoFailed(String),
}

/// Resolve the authentication strategy for `alias` using the 3-tier priority chain:
/// PrivateKey -> macOS Keychain -> InteractivePrompt.
pub fn resolve_auth_strategy(
    config_path: &Path,
    alias: &str,
) -> Result<AuthStrategy, BootstrapError> {
    let eff = inspect_effective_config(config_path, alias)?;

    // Tier 1: Check effective IdentityFile paths on disk
    for raw_key in eff.all("identityfile") {
        let expanded = expand_tilde(raw_key);
        if expanded.is_file() {
            return Ok(AuthStrategy::PrivateKey { key_path: expanded });
        }
    }

    // Tier 2: Check macOS Keychain for `<user>@<hostname>:<port>`
    if let (Some(user), Some(hostname)) = (eff.first("user"), eff.first("hostname")) {
        let port = eff.first("port").unwrap_or("22");
        let account = keychain_account(user, hostname, port);
        if get_password(&account)?.is_some() {
            return Ok(AuthStrategy::KeychainPassword { account });
        }
    }

    // Tier 3: Interactive terminal prompt
    Ok(AuthStrategy::InteractivePrompt)
}

/// Sanitize a host alias for safe filename usage (e.g. `prod-db` -> `prod-db`).
pub fn sanitize_alias_for_key(alias: &str) -> String {
    let cleaned: String = alias
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "host".to_string()
    } else {
        cleaned
    }
}

/// Ensure a dedicated per-host ed25519 key exists at `~/.ssh/id_ed25519_<alias>`.
/// Never overwrites an existing key file.
pub fn ensure_ed25519_key(alias: &str) -> Result<KeyGenOutcome, BootstrapError> {
    let ssh_dir = expand_tilde("~/.ssh");
    fs::create_dir_all(&ssh_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&ssh_dir, fs::Permissions::from_mode(0o700));
    }

    let safe_name = sanitize_alias_for_key(alias);
    let key_path = ssh_dir.join(format!("id_ed25519_{safe_name}"));
    if key_path.exists() {
        return Ok(KeyGenOutcome::Reused(key_path));
    }

    let output = Command::new("ssh-keygen")
        .arg("-t")
        .arg("ed25519")
        .arg("-f")
        .arg(&key_path)
        .arg("-C")
        .arg(format!("sshship:{alias}"))
        .arg("-N")
        .arg("")
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(BootstrapError::KeyGenFailed(stderr));
    }

    Ok(KeyGenOutcome::Created(key_path))
}

/// Deploy `<private_key>.pub` to `<user>@<hostname>:<port>` via `ssh-copy-id`,
/// using `sshship` itself as `SSH_ASKPASS` to supply the password from macOS Keychain.
pub fn copy_public_key_with_askpass(
    private_key_path: &Path,
    user: &str,
    hostname: &str,
    port: &str,
    proxy_jump: Option<&str>,
    askpass_exe: &Path,
    keychain_acc: &str,
) -> Result<String, BootstrapError> {
    let pub_path = PathBuf::from(format!("{}.pub", private_key_path.display()));
    let mut cmd = Command::new("ssh-copy-id");
    cmd.arg("-i")
        .arg(&pub_path)
        .arg("-p")
        .arg(if port.trim().is_empty() { "22" } else { port.trim() })
        .arg("-o")
        .arg("StrictHostKeyChecking=accept-new")
        .arg("-o")
        .arg("ConnectTimeout=10");

    if let Some(pj) = proxy_jump
        && !pj.trim().is_empty()
    {
        cmd.arg("-o").arg(format!("ProxyJump={}", pj.trim()));
    }

    cmd.arg(format!("{}@{}", user.trim(), hostname.trim()))
        .env("SSH_ASKPASS", askpass_exe)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env(ASKPASS_ACCOUNT_ENV, keychain_acc)
        .env("DISPLAY", ":0");

    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(BootstrapError::CopyIdFailed(detail));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Export local `$TERM` via `infocmp -x` and install it on `alias` via `ssh ... -- tic -x -`,
/// automatically using the 3-tier auth chain (PrivateKey -> Keychain SSH_ASKPASS -> Interactive).
pub fn sync_terminfo(
    config_path: &Path,
    alias: &str,
    askpass_exe: &Path,
) -> Result<String, BootstrapError> {
    let term = env::var("TERM").unwrap_or_else(|_| "xterm-ghostty".to_string());
    let term = if term.trim().is_empty() {
        "xterm-ghostty".to_string()
    } else {
        term
    };

    let infocmp = Command::new("infocmp")
        .arg("-x")
        .arg(&term)
        .output()?;
    if !infocmp.status.success() {
        let err = String::from_utf8_lossy(&infocmp.stderr).trim().to_string();
        return Err(BootstrapError::TerminfoFailed(format!(
            "infocmp -x {term} failed: {err}"
        )));
    }

    let strategy = resolve_auth_strategy(config_path, alias)?;
    let mut ssh_cmd = Command::new("ssh");
    ssh_cmd
        .arg("-F")
        .arg(config_path)
        .arg("-o")
        .arg("ConnectTimeout=10")
        .arg("-o")
        .arg("StrictHostKeyChecking=accept-new")
        .arg(alias)
        .arg("--")
        .arg("tic")
        .arg("-x")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let AuthStrategy::KeychainPassword { account } = &strategy {
        ssh_cmd
            .env("SSH_ASKPASS", askpass_exe)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ASKPASS_ACCOUNT_ENV, account)
            .env("DISPLAY", ":0");
    }

    let mut child = ssh_cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&infocmp.stdout)?;
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(BootstrapError::TerminfoFailed(detail));
    }

    Ok(term)
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(raw)
    }
}
