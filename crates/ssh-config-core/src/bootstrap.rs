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

use crate::keychain::{KeychainError, has_password, keychain_account};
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
        to_tilde_path(self.private_key_path())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyImportReceipt {
    pub source_path: PathBuf,
    pub target_path: PathBuf,
    pub target_tilde_path: String,
    pub copied_pub: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRenameOutcome {
    Renamed(PathBuf),
    Copied(PathBuf),
}

impl KeyRenameOutcome {
    pub fn private_key_path(&self) -> &Path {
        match self {
            KeyRenameOutcome::Renamed(p) | KeyRenameOutcome::Copied(p) => p,
        }
    }

    pub fn tilde_path(&self) -> String {
        to_tilde_path(self.private_key_path())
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
    #[error("invalid managed key filename `{0}` (must be a single filename with [A-Za-z0-9._-])")]
    InvalidKeyName(String),
    #[error("source key file not found or not a regular file: {0}")]
    SourceKeyNotFound(PathBuf),
    #[error("managed key already exists at {0} (pass overwrite=true to replace)")]
    TargetKeyExists(PathBuf),
    #[error("target managed key already exists at {0}; refusing to overwrite")]
    ManagedKeyConflict(PathBuf),
}

/// Resolve the authentication strategy for `alias` using the 3-tier priority chain:
/// Explicit PrivateKey -> macOS Keychain -> InteractivePrompt.
///
/// Important: Tier 1 only checks `IdentityFile` entries explicitly configured in `config_path`
/// (ignoring OpenSSH's implicit `~/.ssh/id_*` defaults such as a GitHub key), so password-only
/// hosts stored in macOS Keychain are never misclassified as key-authenticated.
pub fn resolve_auth_strategy(
    config_path: &Path,
    alias: &str,
) -> Result<AuthStrategy, BootstrapError> {
    let eff = inspect_effective_config(config_path, alias)?;

    // Tier 1: Check only explicitly configured IdentityFile paths in config_path
    let explicit_keys = fs::read_to_string(config_path)
        .map(|raw| crate::cst::ConfigDocument::parse(&raw).explicit_identity_files(alias))
        .unwrap_or_default();
    for raw_key in &explicit_keys {
        let expanded = expand_tilde(raw_key);
        if expanded.is_file() {
            return Ok(AuthStrategy::PrivateKey { key_path: expanded });
        }
    }

    // Tier 2: Check macOS Keychain for `<user>@<hostname>:<port>` (attribute-only, no popup)
    if let (Some(user), Some(hostname)) = (eff.first("user"), eff.first("hostname")) {
        let port = eff.first("port").unwrap_or("22");
        let account = keychain_account(user, hostname, port);
        if has_password(&account)? {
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

/// Directory for `sshship`-managed per-host key pairs (`~/.config/sshship/keys`).
pub fn sshship_keys_dir() -> PathBuf {
    let config_root = env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| expand_tilde("~/.config"));
    config_root.join("sshship").join("keys")
}

/// Validate a single-segment filename for `~/.config/sshship/keys/<name>`.
/// Rejects path traversal (`..`, `/`, `\`), whitespace, and control characters.
pub fn validate_managed_key_name(name: &str) -> Result<String, BootstrapError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.starts_with('.')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(BootstrapError::InvalidKeyName(name.to_string()));
    }
    Ok(trimmed.to_string())
}

/// Safely copy an existing private key (and optional `.pub` companion) into `~/.config/sshship/keys/<target_name>`.
/// Automatically creates parent directories with `0700` and enforces `0600` on the private key (`0644` on `.pub`).
pub fn import_key_to_managed_dir(
    source_path: &Path,
    target_name: &str,
    overwrite: bool,
) -> Result<KeyImportReceipt, BootstrapError> {
    let keys_dir = sshship_keys_dir();
    import_key_to_dir(source_path, &keys_dir, target_name, overwrite)
}

/// Lower-level helper for importing a key into an explicit target directory (useful for tests).
pub fn import_key_to_dir(
    source_path: &Path,
    keys_dir: &Path,
    target_name: &str,
    overwrite: bool,
) -> Result<KeyImportReceipt, BootstrapError> {
    let safe_name = validate_managed_key_name(target_name)?;
    if !source_path.is_file() {
        return Err(BootstrapError::SourceKeyNotFound(source_path.to_path_buf()));
    }

    if let Some(parent) = keys_dir.parent() {
        fs::create_dir_all(parent)?;
        set_mode(parent, 0o700);
    }
    fs::create_dir_all(keys_dir)?;
    set_mode(keys_dir, 0o700);

    let target_path = keys_dir.join(&safe_name);
    if target_path.exists() && !overwrite {
        return Err(BootstrapError::TargetKeyExists(target_path));
    }

    // Read then write (or copy) and strictly enforce 0600 on the destination private key
    fs::copy(source_path, &target_path)?;
    set_mode(&target_path, 0o600);

    let source_pub = PathBuf::from(format!("{}.pub", source_path.display()));
    let mut copied_pub = false;
    if source_pub.is_file() {
        let target_pub = PathBuf::from(format!("{}.pub", target_path.display()));
        fs::copy(&source_pub, &target_pub)?;
        set_mode(&target_pub, 0o644);
        copied_pub = true;
    }

    Ok(KeyImportReceipt {
        source_path: source_path.to_path_buf(),
        target_tilde_path: to_tilde_path(&target_path),
        target_path,
        copied_pub,
    })
}

/// Ensure a dedicated per-host ed25519 key exists at `~/.config/sshship/keys/id_ed25519_<alias>`.
/// Never overwrites an existing key file.
pub fn ensure_ed25519_key(alias: &str) -> Result<KeyGenOutcome, BootstrapError> {
    let keys_dir = sshship_keys_dir();
    if let Some(parent) = keys_dir.parent() {
        fs::create_dir_all(parent)?;
        set_mode(parent, 0o700);
    }
    fs::create_dir_all(&keys_dir)?;
    set_mode(&keys_dir, 0o700);

    let safe_name = sanitize_alias_for_key(alias);
    let key_path = keys_dir.join(format!("id_ed25519_{safe_name}"));
    if key_path.exists() {
        set_mode(&key_path, 0o600);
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

    set_mode(&key_path, 0o600);
    let pub_path = PathBuf::from(format!("{}.pub", key_path.display()));
    if pub_path.exists() {
        set_mode(&pub_path, 0o644);
    }

    Ok(KeyGenOutcome::Created(key_path))
}

/// Rename (or copy when `keep_old_if_shared` is true) a `sshship`-managed key pair
/// (`~/.config/sshship/keys/id_ed25519_<old>`) to `id_ed25519_<new_alias>`.
/// Refuses to overwrite if the destination key already exists.
pub fn rename_or_copy_managed_key(
    old_key_path: &Path,
    new_alias: &str,
    keep_old_if_shared: bool,
) -> Result<KeyRenameOutcome, BootstrapError> {
    let keys_dir = sshship_keys_dir();
    rename_or_copy_managed_key_in_dir(old_key_path, &keys_dir, new_alias, keep_old_if_shared)
}

/// Lower-level helper for renaming/copying a managed key inside an explicit `keys_dir` (useful for tests).
pub fn rename_or_copy_managed_key_in_dir(
    old_key_path: &Path,
    keys_dir: &Path,
    new_alias: &str,
    keep_old_if_shared: bool,
) -> Result<KeyRenameOutcome, BootstrapError> {
    if !old_key_path.is_file() {
        return Err(BootstrapError::SourceKeyNotFound(old_key_path.to_path_buf()));
    }
    if old_key_path.parent() != Some(keys_dir) {
        return Err(BootstrapError::InvalidKeyName(
            old_key_path.display().to_string(),
        ));
    }

    let safe_name = sanitize_alias_for_key(new_alias);
    let new_key_path = keys_dir.join(format!("id_ed25519_{safe_name}"));
    if new_key_path == old_key_path {
        set_mode(&new_key_path, 0o600);
        return Ok(KeyRenameOutcome::Renamed(new_key_path));
    }
    if new_key_path.exists() {
        return Err(BootstrapError::ManagedKeyConflict(new_key_path));
    }

    let old_pub = PathBuf::from(format!("{}.pub", old_key_path.display()));
    let new_pub = PathBuf::from(format!("{}.pub", new_key_path.display()));

    if keep_old_if_shared {
        fs::copy(old_key_path, &new_key_path)?;
        set_mode(&new_key_path, 0o600);
        if old_pub.is_file() {
            fs::copy(&old_pub, &new_pub)?;
            set_mode(&new_pub, 0o644);
        }
        Ok(KeyRenameOutcome::Copied(new_key_path))
    } else {
        fs::rename(old_key_path, &new_key_path)?;
        set_mode(&new_key_path, 0o600);
        if old_pub.is_file() {
            fs::rename(&old_pub, &new_pub)?;
            set_mode(&new_pub, 0o644);
        }
        Ok(KeyRenameOutcome::Renamed(new_key_path))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionIssue {
    pub path: PathBuf,
    pub actual_mode: u32,
    pub expected_mode: u32,
    pub auto_fixed: bool,
}

/// Audit Unix permissions on `~/.ssh/config`, `~/.ssh/`, `~/.config/sshship/**`,
/// and all referenced `IdentityFile` private keys.
/// Automatically tightens permissions under `sshship`'s own config/keys directory.
pub fn audit_startup_permissions(
    ssh_config_path: &Path,
    app_config_dir: &Path,
    identity_files: &[String],
) -> Vec<PermissionIssue> {
    let mut issues = Vec::new();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let check_readonly = |path: &Path, expected: u32, out: &mut Vec<PermissionIssue>| {
            if let Ok(meta) = fs::metadata(path) {
                let mode = meta.permissions().mode() & 0o777;
                if mode & 0o077 != 0 {
                    out.push(PermissionIssue {
                        path: path.to_path_buf(),
                        actual_mode: mode,
                        expected_mode: expected,
                        auto_fixed: false,
                    });
                }
            }
        };

        let check_and_fix = |path: &Path, expected: u32, out: &mut Vec<PermissionIssue>| {
            if let Ok(meta) = fs::metadata(path) {
                let mode = meta.permissions().mode() & 0o777;
                if mode & 0o077 != 0 {
                    let fixed = fs::set_permissions(path, fs::Permissions::from_mode(expected)).is_ok();
                    out.push(PermissionIssue {
                        path: path.to_path_buf(),
                        actual_mode: mode,
                        expected_mode: expected,
                        auto_fixed: fixed,
                    });
                }
            }
        };

        // 1. ~/.ssh directory & ~/.ssh/config
        if let Some(ssh_dir) = ssh_config_path.parent() {
            check_readonly(ssh_dir, 0o700, &mut issues);
        }
        check_readonly(ssh_config_path, 0o600, &mut issues);

        // 2. ~/.config/sshship, config.toml, and keys/
        check_and_fix(app_config_dir, 0o700, &mut issues);
        check_and_fix(&app_config_dir.join("config.toml"), 0o600, &mut issues);

        let keys_dir = app_config_dir.join("keys");
        check_and_fix(&keys_dir, 0o700, &mut issues);
        if let Ok(entries) = fs::read_dir(&keys_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() && p.extension().and_then(|e| e.to_str()) != Some("pub") {
                    check_and_fix(&p, 0o600, &mut issues);
                }
            }
        }

        // 3. Any IdentityFile referenced in ssh_config (excluding .pub pointers)
        for raw in identity_files {
            let expanded = expand_tilde(raw);
            if expanded.is_file()
                && expanded.extension().and_then(|e| e.to_str()) != Some("pub")
                && !expanded.starts_with(&keys_dir)
            {
                check_readonly(&expanded, 0o600, &mut issues);
            }
        }
    }

    #[cfg(not(unix))]
    let _ = (ssh_config_path, app_config_dir, identity_files);

    issues
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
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
        .arg("ConnectTimeout=10")
        .arg("-o")
        .arg("PubkeyAuthentication=no")
        .arg("-o")
        .arg("PreferredAuthentications=password,keyboard-interactive")
        .arg("-o")
        .arg("NumberOfPasswordPrompts=1");

    if let Some(pj) = proxy_jump
        && !pj.trim().is_empty()
    {
        cmd.arg("-o").arg(format!("ProxyJump={}", pj.trim()));
    }

    cmd.arg(format!("{}@{}", user.trim(), hostname.trim()))
        .stdin(Stdio::null())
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
        .arg("-o")
        .arg("NumberOfPasswordPrompts=1");

    match &strategy {
        AuthStrategy::KeychainPassword { account } => {
            ssh_cmd
                .env("SSH_ASKPASS", askpass_exe)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env(ASKPASS_ACCOUNT_ENV, account)
                .env("DISPLAY", ":0");
        }
        AuthStrategy::PrivateKey { .. } | AuthStrategy::InteractivePrompt => {
            // Never allow background `ssh` to open `/dev/tty` and corrupt the active TUI screen.
            ssh_cmd.arg("-o").arg("BatchMode=yes");
        }
    }

    ssh_cmd
        .arg(alias)
        .arg("--")
        .arg("tic")
        .arg("-x")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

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

/// Expand a leading `~/` against `$HOME`.
pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(raw)
    }
}

/// Convert an absolute path under `$HOME` back to a `~/...` display string.
pub fn to_tilde_path(p: &Path) -> String {
    if let Ok(home) = env::var("HOME")
        && let Ok(rel) = p.strip_prefix(&home)
    {
        return format!("~/{}", rel.display());
    }
    p.display().to_string()
}
