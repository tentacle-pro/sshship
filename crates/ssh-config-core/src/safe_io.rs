//! Safe config persistence: permission checks, timestamped backups, atomic rename, and rollback.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;

use crate::validator::{ValidationError, validate_config_str};

#[derive(Debug, Error)]
pub enum SafeIoError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config rejected by ssh -G validation: {0}")]
    Validation(#[from] ValidationError),
    #[error("target path has no parent directory: {0}")]
    NoParent(PathBuf),
}

#[derive(Debug, Clone)]
pub struct WriteReceipt {
    pub backup_path: Option<PathBuf>,
    pub target_path: PathBuf,
}

/// Check if a config file has overly permissive Unix permissions (group/other bits set).
/// Returns `Some(warning_message)` if insecure, or `None` if safe (e.g. `0600`).
pub fn check_permissions(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Some(format!(
                    "{} has permissions {:04o}; OpenSSH recommends 0600 (chmod 600).",
                    path.display(),
                    mode
                ));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;

    None
}

/// Validate with `ssh -G -F`, create a timestamped backup, and atomically replace `target_path` with `0600` perms.
pub fn write_config_safely(
    target_path: &Path,
    backup_dir: &Path,
    new_content: &str,
    sample_host: &str,
) -> Result<WriteReceipt, SafeIoError> {
    // 1. Validate with real OpenSSH before touching disk
    validate_config_str(new_content, sample_host)?;

    let parent = target_path
        .parent()
        .ok_or_else(|| SafeIoError::NoParent(target_path.to_path_buf()))?;
    fs::create_dir_all(parent)?;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    // 2. Backup existing file if present
    let backup_path = if target_path.exists() {
        ensure_private_dir(backup_dir)?;
        let fname = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config");
        let backup = backup_dir.join(format!("{fname}.bak.{ts}"));
        fs::copy(target_path, &backup)?;
        set_mode_0600(&backup)?;
        Some(backup)
    } else {
        None
    };

    // 3. Atomic write in the same directory with 0600 permissions
    let tmp_path = parent.join(format!(".sshship.tmp.{}.{ts}", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(new_content.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(SafeIoError::Io(e));
    }

    fs::rename(&tmp_path, target_path)?;
    Ok(WriteReceipt {
        backup_path,
        target_path: target_path.to_path_buf(),
    })
}

/// List backup files in `backup_dir` sorted newest-first.
pub fn list_backups(backup_dir: &Path) -> Result<Vec<PathBuf>, std::io::Error> {
    if !backup_dir.exists() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(backup_dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    entries.reverse();
    Ok(entries)
}

/// Restore a backup file atomically onto `target_path`.
pub fn restore_backup(backup_path: &Path, target_path: &Path) -> Result<(), SafeIoError> {
    let content = fs::read_to_string(backup_path)?;
    validate_config_str(&content, "localhost")?;
    let parent = target_path
        .parent()
        .ok_or_else(|| SafeIoError::NoParent(target_path.to_path_buf()))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_path = parent.join(format!(".sshship.restore.{}.{ts}", std::process::id()));
    fs::write(&tmp_path, content.as_bytes())?;
    set_mode_0600(&tmp_path)?;
    fs::rename(&tmp_path, target_path)?;
    Ok(())
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn set_mode_0600(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
