//! Read-only, non-interactive SSH connection diagnostics for `sshship`.
//!
//! Collects sanitized effective config, explicit `IdentityFile` permissions,
//! Keychain existence status (boolean only, never reads plaintext passwords),
//! `ProxyJump` topology checks, and a bounded `ssh -v` handshake probe without
//! ever touching `/dev/tty` or triggering `SSH_ASKPASS`.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::bootstrap::{ASKPASS_ACCOUNT_ENV, expand_tilde};
use crate::cst::ConfigDocument;
use crate::jump::JumpChain;
use crate::keychain::{has_password, keychain_account};
use crate::validator::inspect_effective_config;

static DIAG_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

const PROBE_TIMEOUT: Duration = Duration::from_secs(12);
const PROBE_MAX_LINES: usize = 20;
const PROBE_MAX_LINE_CHARS: usize = 200;
const PROBE_MAX_TOTAL_CHARS: usize = 2000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IdentityFileCheck {
    pub configured_path: String,
    pub expanded_path: String,
    pub exists: bool,
    pub mode_octal: Option<String>,
    pub permissions_ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProbeResult {
    pub attempted: bool,
    pub succeeded: bool,
    pub exit_code: Option<i32>,
    pub key_lines: Vec<String>,
    pub skipped_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionDiagnosis {
    pub alias: String,
    pub config_exists: bool,
    pub config_syntax_ok: bool,
    pub config_error: Option<String>,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<String>,
    pub proxy_jump: Option<String>,
    pub identities_only: Option<String>,
    pub explicit_identity_files: Vec<IdentityFileCheck>,
    pub keychain_account: Option<String>,
    pub has_keychain_password: bool,
    pub jump_chain: JumpChain,
    pub probe: ProbeResult,
}

/// Run full read-only diagnostics (including a bounded non-interactive `ssh -v` probe)
/// for `alias` against `config_path`.
pub fn diagnose_host_connection(config_path: &Path, alias: &str) -> ConnectionDiagnosis {
    diagnose_host_connection_with_options(config_path, alias, true)
}

/// Run read-only diagnostics for `alias` against `config_path`, optionally skipping the live `ssh -v` probe.
pub fn diagnose_host_connection_with_options(
    config_path: &Path,
    alias: &str,
    run_probe: bool,
) -> ConnectionDiagnosis {
    let trimmed_alias = alias.trim();
    if trimmed_alias.is_empty() || trimmed_alias.starts_with('-') {
        let doc = ConfigDocument::parse("");
        return ConnectionDiagnosis {
            alias: alias.to_string(),
            config_exists: config_path.exists(),
            config_syntax_ok: false,
            config_error: Some(format!(
                "invalid host alias `{alias}`: alias must be non-empty and cannot start with '-'"
            )),
            hostname: None,
            user: None,
            port: None,
            proxy_jump: None,
            identities_only: None,
            explicit_identity_files: Vec::new(),
            keychain_account: None,
            has_keychain_password: false,
            jump_chain: doc.resolve_jump_chain(trimmed_alias),
            probe: ProbeResult {
                attempted: false,
                succeeded: false,
                exit_code: None,
                key_lines: Vec::new(),
                skipped_reason: Some("invalid host alias".to_string()),
            },
        };
    }

    let config_exists = config_path.exists();
    let raw = if config_exists {
        fs::read_to_string(config_path).unwrap_or_default()
    } else {
        String::new()
    };

    let doc = ConfigDocument::parse(&raw);
    let jump_chain = doc.resolve_jump_chain(trimmed_alias);
    let explicit_identity_files = inspect_explicit_identity_files(&doc, trimmed_alias);

    let (config_syntax_ok, config_error, hostname, user, port, proxy_jump, identities_only) =
        if config_exists {
            match inspect_effective_config(config_path, trimmed_alias) {
                Ok(eff) => (
                    true,
                    None,
                    eff.first("hostname").map(ToOwned::to_owned),
                    eff.first("user").map(ToOwned::to_owned),
                    eff.first("port").map(ToOwned::to_owned),
                    eff.first("proxyjump").map(ToOwned::to_owned),
                    eff.first("identitiesonly").map(ToOwned::to_owned),
                ),
                Err(e) => (false, Some(e.to_string()), None, None, None, None, None),
            }
        } else {
            (true, None, None, None, None, None, None)
        };

    let (keychain_account_opt, has_keychain_password) =
        if let (Some(u), Some(h)) = (user.as_deref(), hostname.as_deref()) {
            let acc = keychain_account(u, h, port.as_deref().unwrap_or("22"));
            let has_pw = has_password(&acc).unwrap_or(false);
            (Some(acc), has_pw)
        } else {
            (None, false)
        };

    let probe = if !run_probe {
        ProbeResult {
            attempted: false,
            succeeded: false,
            exit_code: None,
            key_lines: Vec::new(),
            skipped_reason: Some("probe disabled by caller".to_string()),
        }
    } else if !config_exists {
        ProbeResult {
            attempted: false,
            succeeded: false,
            exit_code: None,
            key_lines: Vec::new(),
            skipped_reason: Some(format!(
                "config file does not exist: {}",
                config_path.display()
            )),
        }
    } else if !config_syntax_ok {
        ProbeResult {
            attempted: false,
            succeeded: false,
            exit_code: None,
            key_lines: Vec::new(),
            skipped_reason: Some("skipped ssh -v probe due to config syntax/validation error".to_string()),
        }
    } else if trimmed_alias.contains('*') || trimmed_alias.contains('?') {
        ProbeResult {
            attempted: false,
            succeeded: false,
            exit_code: None,
            key_lines: Vec::new(),
            skipped_reason: Some("wildcard host pattern cannot be probed directly".to_string()),
        }
    } else if jump_chain.cycle_error.is_some() {
        ProbeResult {
            attempted: false,
            succeeded: false,
            exit_code: None,
            key_lines: Vec::new(),
            skipped_reason: Some("skipped ssh -v probe because ProxyJump cycle was detected".to_string()),
        }
    } else {
        run_ssh_verbose_probe(config_path, trimmed_alias)
    };

    ConnectionDiagnosis {
        alias: trimmed_alias.to_string(),
        config_exists,
        config_syntax_ok,
        config_error,
        hostname,
        user,
        port,
        proxy_jump,
        identities_only,
        explicit_identity_files,
        keychain_account: keychain_account_opt,
        has_keychain_password,
        jump_chain,
        probe,
    }
}

/// Run diagnostics against an in-memory SSH config string using a temporary `0600` file.
pub fn diagnose_host_connection_str(
    config_content: &str,
    alias: &str,
    run_probe: bool,
) -> ConnectionDiagnosis {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = DIAG_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = std::env::temp_dir().join(format!(
        "sshship-diag-{}-{seq}-{nanos}.conf",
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
        file.write_all(config_content.as_bytes())?;
        file.flush()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        let mut diag = diagnose_host_connection_with_options(Path::new("/nonexistent"), alias, false);
        diag.config_syntax_ok = false;
        diag.config_error = Some(format!("failed to stage temporary config: {e}"));
        return diag;
    }

    let result = diagnose_host_connection_with_options(&tmp_path, alias, run_probe);
    let _ = fs::remove_file(&tmp_path);
    result
}

fn inspect_explicit_identity_files(doc: &ConfigDocument, alias: &str) -> Vec<IdentityFileCheck> {
    doc.explicit_identity_files(alias)
        .into_iter()
        .map(|configured_path| {
            let expanded = expand_tilde(&configured_path);
            let exists = expanded.is_file();
            let (mode_octal, permissions_ok) = if exists {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    match fs::metadata(&expanded) {
                        Ok(meta) => {
                            let mode = meta.permissions().mode() & 0o777;
                            (Some(format!("{mode:04o}")), (mode & 0o077) == 0)
                        }
                        Err(_) => (None, false),
                    }
                }
                #[cfg(not(unix))]
                {
                    (None, true)
                }
            } else {
                (None, false)
            };

            IdentityFileCheck {
                configured_path,
                expanded_path: expanded.display().to_string(),
                exists,
                mode_octal,
                permissions_ok,
            }
        })
        .collect()
}

fn run_ssh_verbose_probe(config_path: &Path, alias: &str) -> ProbeResult {
    let mut cmd = Command::new("ssh");
    cmd.arg("-v")
        .arg("-F")
        .arg(config_path)
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ConnectTimeout=5")
        .arg("-o")
        .arg("StrictHostKeyChecking=accept-new")
        .arg("--")
        .arg(alias)
        .arg("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env_remove("SSH_ASKPASS")
        .env_remove("SSH_ASKPASS_REQUIRE")
        .env_remove(ASKPASS_ACCOUNT_ENV);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ProbeResult {
                attempted: true,
                succeeded: false,
                exit_code: None,
                key_lines: vec![format!("failed to spawn ssh: {e}")],
                skipped_reason: None,
            };
        }
    };

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    });

    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if start.elapsed() >= PROBE_TIMEOUT {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().ok();
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => break None,
        }
    };

    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    let mut key_lines = extract_handshake_key_lines(&stderr_text);
    if timed_out {
        key_lines.push("probe timed out after 12s".to_string());
    }

    let exit_code = status.and_then(|s| s.code());
    let succeeded = !timed_out && status.is_some_and(|s| s.success());

    ProbeResult {
        attempted: true,
        succeeded,
        exit_code,
        key_lines,
        skipped_reason: None,
    }
}

/// Filter OpenSSH `ssh -v` stderr output down to concise, relevant handshake/error lines.
pub fn extract_handshake_key_lines(verbose_output: &str) -> Vec<String> {
    const PATTERNS: &[&str] = &[
        "connecting to ",
        "connection established",
        "authentications that can continue",
        "next authentication method",
        "offering public key",
        "server accepts key",
        "trying private key",
        "identity file",
        "permissions ",
        "are too open",
        "unprotected private key",
        "permission denied",
        "connection timed out",
        "operation timed out",
        "connection refused",
        "could not resolve hostname",
        "no route to host",
        "network is unreachable",
        "too many authentication failures",
        "host key verification failed",
        "remote host identification has changed",
        "no matching ",
        "kex_exchange_identification",
        "banner exchange",
        "connection closed",
        "connection reset",
        "broken pipe",
        "stdio forwarding failed",
        "proxyjump",
        "executing proxy command",
        "bad configuration option",
        "authentication succeeded",
    ];

    let mut result = Vec::new();
    let mut total_chars = 0usize;

    for raw_line in verbose_output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let is_debug = lower.starts_with("debug1:")
            || lower.starts_with("debug2:")
            || lower.starts_with("debug3:");
        let is_relevant = !is_debug || PATTERNS.iter().any(|p| lower.contains(p));
        if !is_relevant {
            continue;
        }

        let clipped = clip_chars(line, PROBE_MAX_LINE_CHARS);
        if result.last().is_some_and(|prev| prev == &clipped) {
            continue;
        }

        let added = clipped.chars().count();
        if result.len() >= PROBE_MAX_LINES || total_chars + added > PROBE_MAX_TOTAL_CHARS {
            break;
        }
        total_chars += added;
        result.push(clipped);
    }

    result
}

fn clip_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}
