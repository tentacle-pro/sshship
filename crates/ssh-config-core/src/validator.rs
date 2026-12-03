//! Real OpenSSH validation and effective config inspection via `ssh -G -F`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EffectiveConfig {
    pub host: String,
    pub directives: BTreeMap<String, Vec<String>>,
}

impl EffectiveConfig {
    pub fn first(&self, key: &str) -> Option<&str> {
        self.directives
            .get(&key.to_ascii_lowercase())
            .and_then(|vals| vals.first())
            .map(String::as_str)
    }

    pub fn all(&self, key: &str) -> &[String] {
        self.directives
            .get(&key.to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

#[derive(Debug, Error)]
pub enum ValidationError {
    #[error("failed to create temporary config for ssh -G validation: {0}")]
    Io(#[from] std::io::Error),
    #[error("ssh -G validation failed (exit {code:?}): {stderr}")]
    SshRejected { code: Option<i32>, stderr: String },
}

/// Inspect effective OpenSSH configuration for `host` using an existing config file on disk.
pub fn inspect_effective_config(
    config_path: &Path,
    host: &str,
) -> Result<EffectiveConfig, ValidationError> {
    let output = Command::new("ssh")
        .arg("-G")
        .arg("-F")
        .arg(config_path)
        .arg(host)
        .output()?;

    if !output.status.success() {
        return Err(ValidationError::SshRejected {
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut directives: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once(' ') {
            directives
                .entry(k.to_ascii_lowercase())
                .or_default()
                .push(v.to_string());
        }
    }

    Ok(EffectiveConfig {
        host: host.to_string(),
        directives,
    })
}

/// Validate candidate config text by writing it to a `0600` temp file and running `ssh -G -F`.
pub fn validate_config_str(
    candidate_content: &str,
    sample_host: &str,
) -> Result<EffectiveConfig, ValidationError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = std::env::temp_dir().join(format!(
        "sshship-validate-{}-{seq}-{nanos}.conf",
        std::process::id()
    ));

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(candidate_content.as_bytes())?;
        file.flush()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(ValidationError::Io(e));
    }

    let result = inspect_effective_config(&tmp_path, sample_host);
    let _ = fs::remove_file(&tmp_path);
    result
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FullConfigCheck {
    pub exists: bool,
    pub host_count: usize,
    pub syntax_ok: bool,
    pub syntax_error: Option<String>,
    pub warnings: Vec<crate::edit::AuditWarning>,
    pub permission_warning: Option<String>,
}

/// Perform an `nginx -t`-style full config check on `config_path`:
/// 1. Real OpenSSH syntax & directive parsing (`ssh -G -F <path> localhost`)
/// 2. Full static audit (missing `IdentityFile`, `ProxyJump` cycles/missing hops, `Host *` precedence, `ForwardAgent`, etc.)
/// 3. File permission check (`0600`)
pub fn check_config_full(config_path: &Path) -> Result<FullConfigCheck, std::io::Error> {
    if !config_path.exists() {
        return Ok(FullConfigCheck {
            exists: false,
            host_count: 0,
            syntax_ok: true,
            syntax_error: None,
            warnings: Vec::new(),
            permission_warning: None,
        });
    }

    let content = fs::read_to_string(config_path)?;
    let doc = crate::cst::ConfigDocument::parse(&content);
    let host_count = doc.list_hosts().len();
    let warnings = doc.audit_warnings();
    let permission_warning = crate::safe_io::check_permissions(config_path);

    let (syntax_ok, syntax_error) = match inspect_effective_config(config_path, "localhost") {
        Ok(_) => (true, None),
        Err(e) => (false, Some(e.to_string())),
    };

    Ok(FullConfigCheck {
        exists: true,
        host_count,
        syntax_ok,
        syntax_error,
        warnings,
        permission_warning,
    })
}
