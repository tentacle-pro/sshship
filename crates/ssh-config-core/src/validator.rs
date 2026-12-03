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
