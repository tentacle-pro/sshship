//! `ssh-config-core`: Lossless OpenSSH `~/.ssh/config` engine for `sshship`.

pub mod bootstrap;
pub mod cst;
pub mod diagnose;
pub mod diff;
pub mod edit;
pub mod jump;
pub mod keychain;
pub mod safe_io;
pub mod validator;
pub mod view;

pub use bootstrap::{
    ASKPASS_ACCOUNT_ENV, AuthStrategy, BootstrapError, KeyGenOutcome, KeyImportReceipt,
    KeyRenameOutcome, PermissionIssue, audit_startup_permissions, copy_public_key_with_askpass,
    ensure_ed25519_key, expand_tilde, import_key_to_dir, import_key_to_managed_dir,
    rename_or_copy_managed_key, rename_or_copy_managed_key_in_dir, resolve_auth_strategy,
    sanitize_alias_for_key, sshship_keys_dir, sync_terminfo, to_tilde_path,
    validate_managed_key_name,
};
pub use cst::{
    Block, ConfigDocument, DirectiveLine, HostBlock, HostSummary, LineItem, MAX_HOST_NOTE_CHARS,
    MatchBlock, NOTE_COMMENT_PREFIX, truncate_host_note,
};
pub use diagnose::{
    ConnectionDiagnosis, IdentityFileCheck, ProbeResult, diagnose_host_connection,
    diagnose_host_connection_str, diagnose_host_connection_with_options,
    extract_handshake_key_lines,
};
pub use diff::unified_diff;
pub use edit::{AuditWarning, DirectiveSpec, EditError, is_multi_value_directive};
pub use jump::{JumpChain, JumpHop};
pub use keychain::{
    KEYCHAIN_SERVICE, KeychainError, delete_password, get_password, has_password,
    keychain_account, set_password,
};
pub use safe_io::{SafeIoError, WriteReceipt, check_permissions, list_backups, restore_backup, write_config_safely};
pub use validator::{
    EffectiveConfig, FullConfigCheck, ValidationError, check_config_full,
    inspect_effective_config, validate_config_str,
};
pub use view::{
    AffectedHostInfo, ConfigEntry, EntryKind, MatchedBlockOverlay, OverlayDirective,
    ResolvedConfigView,
};

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CONFIG: &str = "\
# Global header comment
Include config.d/*

Host bastion-hk
  HostName 203.0.113.10 # HK jump box
  User ops
  Port=2222
  IdentityFile ~/.ssh/id_ed25519_bastion

Match host *.internal exec \"true\"
  User corp

Host \"My Server\" alias2
    HostName 10.0.0.5
    LocalForward 8080 127.0.0.1:80
    LocalForward 5432 127.0.0.1:5432

Host *
  ServerAliveInterval 60
  AddKeysToAgent yes
";

    #[test]
    fn lossless_round_trip_preserves_every_byte() {
        let doc = ConfigDocument::parse(SAMPLE_CONFIG);
        assert_eq!(doc.to_config_string(), SAMPLE_CONFIG);
    }

    #[test]
    fn lossless_round_trip_crlf_and_no_trailing_newline() {
        let crlf = "# win\r\nHost demo\r\n  HostName 1.2.3.4";
        let doc = ConfigDocument::parse(crlf);
        assert_eq!(doc.to_config_string(), crlf);
    }

    #[test]
    fn list_hosts_extracts_metadata_and_skips_match() {
        let doc = ConfigDocument::parse(SAMPLE_CONFIG);
        let hosts = doc.list_hosts();
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].alias, "bastion-hk");
        assert_eq!(hosts[0].hostname.as_deref(), Some("203.0.113.10"));
        assert_eq!(hosts[0].port.as_deref(), Some("2222"));
        assert_eq!(hosts[1].alias, "My Server");
        assert_eq!(hosts[1].patterns, vec!["My Server", "alias2"]);
        assert!(hosts[2].is_wildcard);
    }

    #[test]
    fn upsert_new_host_inserts_before_host_star() {
        let mut doc = ConfigDocument::parse(SAMPLE_CONFIG);
        doc.upsert_host(
            "prod-db",
            &[
                DirectiveSpec::new("HostName", "10.0.1.25"),
                DirectiveSpec::new("User", "deploy"),
                DirectiveSpec::new("ProxyJump", "bastion-hk"),
            ],
        )
        .unwrap();

        let rendered = doc.to_config_string();
        let prod_pos = rendered.find("Host prod-db").unwrap();
        let star_pos = rendered.find("Host *").unwrap();
        assert!(prod_pos < star_pos, "new host must be placed before Host *");
        // Comments & Match block remain untouched
        assert!(rendered.contains("# HK jump box"));
        assert!(rendered.contains("Match host *.internal"));
    }

    #[test]
    fn upsert_existing_host_preserves_indent_inline_comment_and_multivalue() {
        let mut doc = ConfigDocument::parse(SAMPLE_CONFIG);
        doc.upsert_host(
            "bastion-hk",
            &[
                DirectiveSpec::new("Port", "2200"),
                DirectiveSpec::new("IdentityFile", "~/.ssh/id_ed25519_backup"),
            ],
        )
        .unwrap();

        let rendered = doc.to_config_string();
        assert!(rendered.contains("  Port=2200"));
        assert!(rendered.contains("  HostName 203.0.113.10 # HK jump box"));
        assert!(rendered.contains("  IdentityFile ~/.ssh/id_ed25519_bastion"));
        assert!(rendered.contains("  IdentityFile ~/.ssh/id_ed25519_backup"));
    }

    #[test]
    fn audit_catches_host_star_at_top_and_forward_agent() {
        let bad = "Host *\n  ForwardAgent yes\n\nHost prod\n  HostName 10.0.0.1\n  StrictHostKeyChecking no\n";
        let doc = ConfigDocument::parse(bad);
        let warnings = doc.audit_warnings();
        let codes: Vec<&str> = warnings.iter().map(|w| w.code.as_str()).collect();
        assert!(codes.contains(&"GLOBAL_FORWARD_AGENT"));
        assert!(codes.contains(&"HOST_WILDCARD_PRECEDENCE"));
        assert!(codes.contains(&"STRICT_HOST_KEY_DISABLED"));
    }

    #[test]
    fn unified_diff_reports_minimal_hunk() {
        let mut doc = ConfigDocument::parse(SAMPLE_CONFIG);
        doc.upsert_host("bastion-hk", &[DirectiveSpec::new("Port", "2200")])
            .unwrap();
        let diff = unified_diff(SAMPLE_CONFIG, &doc.to_config_string(), "config");
        assert!(diff.contains("-  Port=2222"));
        assert!(diff.contains("+  Port=2200"));
    }

    #[test]
    fn ssh_g_validates_valid_and_rejects_invalid_config() {
        let valid = "Host prod-db\n  HostName 10.0.1.25\n  User deploy\n  Port 2222\n";
        let eff = validate_config_str(valid, "prod-db").expect("valid config should pass ssh -G");
        assert_eq!(eff.first("hostname"), Some("10.0.1.25"));
        assert_eq!(eff.first("user"), Some("deploy"));
        assert_eq!(eff.first("port"), Some("2222"));

        let invalid = "Host broken\n  NotARealSshDirective foo\n";
        let err = validate_config_str(invalid, "broken").unwrap_err();
        assert!(
            err.to_string()
                .to_ascii_lowercase()
                .contains("notarealsshdirective"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn safe_write_creates_backup_and_0600_perms() {
        let base = std::env::temp_dir().join(format!("sshship-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let target = base.join("config");
        let backups = base.join("backups");

        let v1 = "Host demo\n  HostName 10.0.0.1\n";
        let v2 = "Host demo\n  HostName 10.0.0.2\n";

        let r1 = write_config_safely(&target, &backups, v1, "demo").unwrap();
        assert!(r1.backup_path.is_none());
        assert!(check_permissions(&target).is_none());

        let r2 = write_config_safely(&target, &backups, v2, "demo").unwrap();
        let bak = r2.backup_path.expect("second write should create backup");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), v1);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), v2);

        restore_backup(&bak, &target).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), v1);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn keychain_account_and_alias_sanitization() {
        assert_eq!(
            keychain_account("deploy", "10.0.1.25", ""),
            "deploy@10.0.1.25:22"
        );
        assert_eq!(
            keychain_account("root", "119.45.214.115", "22022"),
            "root@119.45.214.115:22022"
        );
        assert_eq!(sanitize_alias_for_key("prod web/01"), "prod_web_01");
    }

    #[test]
    fn startup_permission_audit_detects_and_fixes_sshship_files() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let base = std::env::temp_dir().join(format!("sshship-perm-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let app_dir = base.join("sshship");
            let keys_dir = app_dir.join("keys");
            std::fs::create_dir_all(&keys_dir).unwrap();

            let key_file = keys_dir.join("id_ed25519_demo");
            std::fs::write(&key_file, "dummy").unwrap();
            std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o644)).unwrap();

            let ssh_cfg = base.join("ssh_config");
            std::fs::write(&ssh_cfg, "Host demo\n").unwrap();
            std::fs::set_permissions(&ssh_cfg, std::fs::Permissions::from_mode(0o644)).unwrap();

            let issues = audit_startup_permissions(&ssh_cfg, &app_dir, &[]);
            assert!(issues.iter().any(|i| i.path == key_file && i.auto_fixed));
            assert!(issues.iter().any(|i| i.path == ssh_cfg && !i.auto_fixed));

            let fixed_mode = std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(fixed_mode, 0o600);

            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn import_key_creates_dir_enforces_perms_and_blocks_traversal() {
        assert!(validate_managed_key_name("../evil").is_err());
        assert!(validate_managed_key_name("a/b").is_err());
        assert!(validate_managed_key_name(".hidden").is_err());
        assert!(validate_managed_key_name("").is_err());
        assert_eq!(validate_managed_key_name("id_luzhua").unwrap(), "id_luzhua");

        let base = std::env::temp_dir().join(format!("sshship-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let keys_dir = base.join("sshship").join("keys");
        std::fs::create_dir_all(&src_dir).unwrap();

        let src_key = src_dir.join("luzhua");
        let src_pub = src_dir.join("luzhua.pub");
        std::fs::write(&src_key, "PRIVATE-KEY-CONTENT").unwrap();
        std::fs::write(&src_pub, "ssh-ed25519 AAAA demo").unwrap();

        let receipt = import_key_to_dir(&src_key, &keys_dir, "id_luzhua", false).unwrap();
        assert!(receipt.copied_pub);
        assert_eq!(receipt.target_path, keys_dir.join("id_luzhua"));
        assert_eq!(
            std::fs::read_to_string(&receipt.target_path).unwrap(),
            "PRIVATE-KEY-CONTENT"
        );
        assert_eq!(
            std::fs::read_to_string(keys_dir.join("id_luzhua.pub")).unwrap(),
            "ssh-ed25519 AAAA demo"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&keys_dir).unwrap().permissions().mode() & 0o777;
            let key_mode = std::fs::metadata(&receipt.target_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let pub_mode = std::fs::metadata(keys_dir.join("id_luzhua.pub"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(key_mode, 0o600);
            assert_eq!(pub_mode, 0o644);
        }

        // Second import without overwrite must fail
        assert!(import_key_to_dir(&src_key, &keys_dir, "id_luzhua", false).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn audit_warns_missing_identity_file_unless_pending() {
        let missing_path = std::env::temp_dir().join("sshship-nonexistent-key-xyz-99999");
        let cfg = format!(
            "Host luzhua\n  HostName 10.0.0.8\n  IdentityFile {}\n  IdentityFile ~/.ssh/id_%r\n",
            missing_path.display()
        );
        let doc = ConfigDocument::parse(&cfg);
        let warnings = doc.audit_warnings();
        assert!(
            warnings.iter().any(|w| w.code == "MISSING_IDENTITY_FILE"),
            "expected MISSING_IDENTITY_FILE warning, got: {warnings:?}"
        );

        let cleared = doc.audit_warnings_with_pending_keys(&[missing_path]);
        assert!(
            !cleared.iter().any(|w| w.code == "MISSING_IDENTITY_FILE"),
            "pending key should suppress MISSING_IDENTITY_FILE, got: {cleared:?}"
        );
    }

    #[test]
    fn resolve_jump_chain_handles_direct_comma_and_nested_hops() {
        let cfg = "\
Host bastion-a
  HostName 1.2.3.4
  User ops

Host bastion-b
  HostName 10.0.0.2
  User admin
  Port 2222
  ProxyJump bastion-a

Host target-nested
  HostName 10.0.1.5
  User deploy
  ProxyJump bastion-b

Host target-comma
  HostName 10.0.2.9
  ProxyJump jumpuser@bastion-a:2200,external-gw

Host target-none
  HostName 10.0.3.1
  ProxyJump none
";
        let doc = ConfigDocument::parse(cfg);

        // Direct host
        let direct = doc.resolve_jump_chain("bastion-a");
        assert!(!direct.has_jump);
        assert!(direct.cycle_error.is_none());
        assert_eq!(direct.hops.len(), 1);
        assert_eq!(direct.hops[0].alias, "bastion-a");
        assert!(direct.hops[0].is_target);

        // Nested chain: bastion-a -> bastion-b -> target-nested
        let nested = doc.resolve_jump_chain("target-nested");
        assert!(nested.has_jump);
        assert!(nested.cycle_error.is_none());
        let aliases: Vec<&str> = nested.hops.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(aliases, vec!["bastion-a", "bastion-b", "target-nested"]);
        assert_eq!(nested.hops[0].endpoint.as_deref(), Some("ops@1.2.3.4"));
        assert_eq!(nested.hops[1].endpoint.as_deref(), Some("admin@10.0.0.2:2222"));

        // Comma-separated chain with user@host:port override & undefined external hop
        let comma = doc.resolve_jump_chain("target-comma");
        let comma_aliases: Vec<&str> = comma.hops.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(comma_aliases, vec!["bastion-a", "external-gw", "target-comma"]);
        assert_eq!(
            comma.hops[0].endpoint.as_deref(),
            Some("jumpuser@1.2.3.4:2200")
        );
        assert!(!comma.hops[1].is_defined);
        assert_eq!(comma.missing_hops, vec!["external-gw"]);

        // Literal IP / FQDN hop should not be flagged as missing config alias
        let literal_cfg = "\
Host target-ip-jump
  HostName 10.0.4.5
  ProxyJump ops@198.51.100.10:2222,jump.example.com
";
        let literal_doc = ConfigDocument::parse(literal_cfg);
        let lit_chain = literal_doc.resolve_jump_chain("target-ip-jump");
        assert!(lit_chain.missing_hops.is_empty());
        assert!(lit_chain.hops[0].is_literal_host);
        assert!(lit_chain.hops[1].is_literal_host);

        // Audit catches missing ProxyJump alias
        let audit = doc.audit_warnings();
        assert!(
            audit.iter().any(|w| w.code == "MISSING_PROXY_JUMP_HOST" && w.message.contains("external-gw")),
            "expected MISSING_PROXY_JUMP_HOST for external-gw, got: {audit:?}"
        );

        // ProxyJump none
        let none_jump = doc.resolve_jump_chain("target-none");
        assert!(!none_jump.has_jump);
        assert_eq!(none_jump.hops.len(), 1);
    }

    #[test]
    fn resolve_jump_chain_detects_self_and_indirect_cycles_and_audits() {
        let cfg = "\
Host loop-self
  HostName 10.0.0.1
  ProxyJump loop-self

Host node-a
  HostName 10.0.0.2
  ProxyJump node-b

Host node-b
  HostName 10.0.0.3
  ProxyJump node-a
";
        let doc = ConfigDocument::parse(cfg);

        let self_chain = doc.resolve_jump_chain("loop-self");
        assert!(self_chain.cycle_error.is_some());
        assert!(self_chain.hops.iter().any(|h| h.is_cycle_node));

        let indirect = doc.resolve_jump_chain("node-a");
        assert!(indirect.cycle_error.is_some());
        assert!(indirect.hops.iter().any(|h| h.is_cycle_node));

        let warnings = doc.audit_warnings();
        assert!(
            warnings.iter().any(|w| w.code == "PROXY_JUMP_CYCLE"),
            "expected PROXY_JUMP_CYCLE audit warning, got: {warnings:?}"
        );
    }

    #[test]
    fn check_config_full_validates_syntax_and_audits() {
        let base = std::env::temp_dir().join(format!("sshship-fullcheck-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let valid_path = base.join("valid_config");
        std::fs::write(&valid_path, "Host alpha\n  HostName 10.0.0.1\n  User ops\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&valid_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let ok_report = check_config_full(&valid_path).unwrap();
        assert!(ok_report.exists);
        assert!(ok_report.syntax_ok);
        assert_eq!(ok_report.host_count, 1);
        assert!(ok_report.warnings.is_empty());
        assert!(ok_report.permission_warning.is_none());

        let bad_path = base.join("bad_config");
        std::fs::write(
            &bad_path,
            "Host broken\n  NotARealSshOption true\n  ProxyJump deleted-gw\n",
        )
        .unwrap();
        let bad_report = check_config_full(&bad_path).unwrap();
        assert!(bad_report.exists);
        assert!(!bad_report.syntax_ok);
        assert!(bad_report.syntax_error.is_some());
        assert!(
            bad_report
                .warnings
                .iter()
                .any(|w| w.code == "MISSING_PROXY_JUMP_HOST")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn host_note_round_trip_truncates_to_50_chars_and_clears() {
        let mut doc = ConfigDocument::parse("Host demo\n  HostName 10.0.0.1\n  User ops\n");
        let long_note = "12345678901234567890123456789012345678901234567890EXTRA";
        doc.set_host_note("demo", Some(long_note)).unwrap();

        let rendered = doc.to_config_string();
        assert!(rendered.contains("  # sshship:note 12345678901234567890123456789012345678901234567890\n"));
        assert!(!rendered.contains("EXTRA"));

        let reparsed = ConfigDocument::parse(&rendered);
        let hosts = reparsed.list_hosts();
        assert_eq!(hosts[0].note.as_deref().unwrap().chars().count(), 50);
        assert_eq!(reparsed.to_config_string(), rendered);

        // Clear note
        let mut cleared = reparsed;
        cleared.set_host_note("demo", None).unwrap();
        assert!(cleared.list_hosts()[0].note.is_none());
        assert!(!cleared.to_config_string().contains("sshship:note"));
    }

    #[test]
    fn explicit_identity_files_ignores_hosts_without_identity_file() {
        let cfg = "\
Host bwh01
  HostName 104.243.19.22
  User root
  Port 22022

Host key-host
  HostName 10.0.0.5
  IdentityFile ~/.config/sshship/keys/id_key_host
";
        let doc = ConfigDocument::parse(cfg);
        assert!(
            doc.explicit_identity_files("bwh01").is_empty(),
            "password-only host must not inherit implicit default ~/.ssh/id_* keys"
        );
        assert_eq!(
            doc.explicit_identity_files("key-host"),
            vec!["~/.config/sshship/keys/id_key_host"]
        );
    }

    #[test]
    fn extract_handshake_key_lines_filters_and_truncates() {
        let noisy = "\
debug1: Reading configuration data /tmp/cfg
debug1: /tmp/cfg line 1: Applying options for demo
debug2: load_server_config: filename /etc/ssh/ssh_config
debug1: Connecting to 10.0.0.1 [10.0.0.1] port 22.
debug1: Connection established.
debug1: identity file /tmp/id_ed25519 type 3
debug1: Authentications that can continue: publickey,password
debug1: Authentications that can continue: publickey,password
debug1: Next authentication method: publickey
debug1: Offering public key: /tmp/id_ed25519 ED25519 SHA256:abc
debug2: we sent a publickey packet, wait for reply
debug1: No more authentication methods to try.
root@10.0.0.1: Permission denied (publickey,password).
";
        let lines = extract_handshake_key_lines(noisy);
        assert!(!lines.iter().any(|l| l.contains("Reading configuration data")));
        assert!(!lines.iter().any(|l| l.contains("we sent a publickey packet")));
        assert!(lines.iter().any(|l| l.contains("Connecting to 10.0.0.1")));
        assert!(lines.iter().any(|l| l.contains("Authentications that can continue: publickey,password")));
        assert!(lines.iter().any(|l| l.contains("Permission denied (publickey,password).")));
        // Consecutive duplicate `Authentications that can continue` should be collapsed
        let auth_count = lines
            .iter()
            .filter(|l| l.contains("Authentications that can continue"))
            .count();
        assert_eq!(auth_count, 1);

        let long_err = format!("Permission denied: {}", "x".repeat(300));
        let clipped = extract_handshake_key_lines(&long_err);
        assert_eq!(clipped.len(), 1);
        assert!(clipped[0].ends_with("..."));
        assert!(clipped[0].chars().count() <= 203);
    }

    #[test]
    fn diagnose_host_connection_inspects_effective_config_keys_perms_and_jumps() {
        let base = std::env::temp_dir().join(format!("sshship-diag-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let good_key = base.join("id_good");
        let loose_key = base.join("id_loose");
        let missing_key = base.join("id_missing");
        std::fs::write(&good_key, "GOOD-KEY").unwrap();
        std::fs::write(&loose_key, "LOOSE-KEY").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&good_key, std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::set_permissions(&loose_key, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        let cfg_path = base.join("config");
        let cfg = format!(
            "\
Host good-host
  HostName 10.0.0.10
  User deploy
  Port 2222
  IdentitiesOnly yes
  IdentityFile {}
  IdentityFile {}
  IdentityFile {}
  ProxyJump missing-bastion

Host loop-a
  HostName 10.0.0.11
  ProxyJump loop-b

Host loop-b
  HostName 10.0.0.12
  ProxyJump loop-a
",
            good_key.display(),
            loose_key.display(),
            missing_key.display()
        );
        std::fs::write(&cfg_path, &cfg).unwrap();

        let broken_cfg_path = base.join("broken_config");
        std::fs::write(
            &broken_cfg_path,
            "Host broken-host\n  NotARealSshOption yes\n",
        )
        .unwrap();

        // 1. Valid host with mixed key perms + missing ProxyJump hop
        let diag = diagnose_host_connection_with_options(&cfg_path, "good-host", false);
        assert!(diag.config_exists);
        assert!(diag.config_syntax_ok, "unexpected config_error: {:?}", diag.config_error);
        assert_eq!(diag.hostname.as_deref(), Some("10.0.0.10"));
        assert_eq!(diag.user.as_deref(), Some("deploy"));
        assert_eq!(diag.port.as_deref(), Some("2222"));
        assert_eq!(diag.identities_only.as_deref(), Some("yes"));
        assert_eq!(diag.keychain_account.as_deref(), Some("deploy@10.0.0.10:2222"));
        assert_eq!(diag.jump_chain.missing_hops, vec!["missing-bastion"]);
        assert_eq!(diag.explicit_identity_files.len(), 3);
        assert!(diag.explicit_identity_files[0].exists);
        assert!(diag.explicit_identity_files[0].permissions_ok);
        #[cfg(unix)]
        {
            assert_eq!(diag.explicit_identity_files[0].mode_octal.as_deref(), Some("0600"));
            assert!(diag.explicit_identity_files[1].exists);
            assert!(!diag.explicit_identity_files[1].permissions_ok);
            assert_eq!(diag.explicit_identity_files[1].mode_octal.as_deref(), Some("0644"));
        }
        assert!(!diag.explicit_identity_files[2].exists);
        assert!(!diag.explicit_identity_files[2].permissions_ok);
        assert!(!diag.probe.attempted);

        // 2. Cyclic ProxyJump skips live probe cleanly even when run_probe = true
        let cyclic = diagnose_host_connection(&cfg_path, "loop-a");
        assert!(cyclic.jump_chain.cycle_error.is_some());
        assert!(!cyclic.probe.attempted);
        assert!(
            cyclic
                .probe
                .skipped_reason
                .as_deref()
                .unwrap_or("")
                .contains("cycle")
        );

        // 3. Broken syntax skips live probe cleanly
        let broken = diagnose_host_connection(&broken_cfg_path, "broken-host");
        assert!(!broken.config_syntax_ok);
        assert!(!broken.probe.attempted);

        // 4. Flag-injection alias is rejected safely
        let bad_alias = diagnose_host_connection(&cfg_path, "-oProxyCommand=evil");
        assert!(!bad_alias.config_syntax_ok);
        assert!(!bad_alias.probe.attempted);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rename_host_enforces_uniqueness_and_updates_proxy_jump_refs() {
        let cfg = "\
Host web-old
  HostName 10.0.0.1
  User ops
  IdentityFile ~/.config/sshship/keys/id_ed25519_web-old

Host db
  HostName 10.0.0.2
  ProxyJump web-old

Host multi-a multi-b
  HostName 10.0.0.3
";
        let mut doc = ConfigDocument::parse(cfg);
        assert!(doc.has_host_alias("web-old"));
        assert!(doc.has_host_alias("multi-b"));
        assert!(!doc.has_host_alias("web-new"));

        // Duplicate target must be rejected
        assert!(matches!(
            doc.rename_host("web-old", "db"),
            Err(EditError::DuplicateAlias(_))
        ));
        // Multi-pattern block cannot be implicitly renamed
        assert!(matches!(
            doc.rename_host("multi-a", "multi-c"),
            Err(EditError::MultiPatternHost(_, _))
        ));

        // Valid rename updates in-place without leaving old block
        doc.rename_host("web-old", "web-new").unwrap();
        assert!(!doc.has_host_alias("web-old"));
        assert!(doc.has_host_alias("web-new"));
        assert_eq!(doc.hosts_referencing_proxy_jump("web-old", "web-new"), vec!["db"]);

        let old_key = expand_tilde("~/.config/sshship/keys/id_ed25519_web-old");
        assert!(doc.hosts_referencing_identity(&old_key, "web-new").is_empty());
        assert!(
            doc.replace_identity_file(
                "web-new",
                &old_key,
                "~/.config/sshship/keys/id_ed25519_web-new"
            )
            .unwrap()
        );
        assert!(
            doc.to_config_string()
                .contains("IdentityFile ~/.config/sshship/keys/id_ed25519_web-new")
        );
    }

    #[test]
    fn rename_or_copy_managed_key_handles_rename_shared_copy_and_conflict() {
        let base = std::env::temp_dir().join(format!("sshship-key-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let keys_dir = base.join("keys");
        std::fs::create_dir_all(&keys_dir).unwrap();

        let old_key = keys_dir.join("id_ed25519_old");
        let old_pub = keys_dir.join("id_ed25519_old.pub");
        std::fs::write(&old_key, "PRIV").unwrap();
        std::fs::write(&old_pub, "PUB").unwrap();

        // Shared copy keeps old key and creates new key
        let copied = rename_or_copy_managed_key_in_dir(&old_key, &keys_dir, "shared", true).unwrap();
        assert!(matches!(copied, KeyRenameOutcome::Copied(_)));
        assert!(old_key.is_file());
        assert!(old_pub.is_file());
        assert!(keys_dir.join("id_ed25519_shared").is_file());
        assert!(keys_dir.join("id_ed25519_shared.pub").is_file());

        // Conflict when target already exists
        let conflict = rename_or_copy_managed_key_in_dir(&old_key, &keys_dir, "shared", false);
        assert!(matches!(conflict, Err(BootstrapError::ManagedKeyConflict(_))));

        // Exclusive rename moves both private and .pub
        let renamed = rename_or_copy_managed_key_in_dir(&old_key, &keys_dir, "new", false).unwrap();
        assert!(matches!(renamed, KeyRenameOutcome::Renamed(_)));
        assert!(!old_key.exists());
        assert!(!old_pub.exists());
        assert!(keys_dir.join("id_ed25519_new").is_file());
        assert!(keys_dir.join("id_ed25519_new.pub").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resolved_view_preserves_include_order_overlay_and_reverse_impact() {
        let base = std::env::temp_dir().join(format!("sshship-view-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let conf_d = base.join("config.d");
        std::fs::create_dir_all(&conf_d).unwrap();

        let inc_a = conf_d.join("01-work.conf");
        std::fs::write(
            &inc_a,
            "\
Host prod-api
  HostName 10.1.0.10
  User deploy
  IdentityFile ~/.ssh/id_work

Host github-work
  HostName github.com
  User git
",
        )
        .unwrap();

        let inc_b = conf_d.join("02-tunnel.conf");
        std::fs::write(
            &inc_b,
            "\
Host dev-tunnel
  HostName 10.1.0.20
  SessionType none
  LocalForward 5432 127.0.0.1:5432
",
        )
        .unwrap();

        // Main config interleaves Include, concrete Host, wildcard HostRule, MatchRule, and Host *
        let main_cfg = base.join("config");
        std::fs::write(
            &main_cfg,
            "\
Include config.d/*.conf

Host prod-db
  HostName 10.1.0.30

Host prod-*
  User ops
  Port 2222
  IdentityFile ~/.ssh/id_prod_common

Match host prod-* exec \"true\"
  ForwardAgent no

Host *
  ServerAliveInterval 60
  User fallback
",
        )
        .unwrap();

        let view = ResolvedConfigView::load(&main_cfg);
        let labels: Vec<&str> = view.entries.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "prod-api",
                "github-work",
                "dev-tunnel",
                "prod-db",
                "Host prod-*",
                "Match host prod-* exec \"true\"",
                "Host *",
            ]
        );

        // Verify source metadata & UX tags
        assert!(view.entries[0].is_included);
        assert_eq!(view.entries[0].source_label, "config.d/01-work.conf");
        assert_eq!(view.entries[1].tags, vec!["git"]);
        assert_eq!(view.entries[2].tags, vec!["tunnel"]);
        assert!(!view.entries[3].is_included);
        assert_eq!(view.entries[4].kind, EntryKind::HostRule);
        assert_eq!(view.entries[5].kind, EntryKind::MatchRule);
        assert_eq!(view.entries[6].kind, EntryKind::HostRule);

        // Forward overlay for `prod-api`: matches prod-api, Host prod-*, Match prod-*, Host *
        let overlays = view.matched_blocks_for_host("prod-api");
        let overlay_labels: Vec<&str> = overlays.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(
            overlay_labels,
            vec![
                "prod-api",
                "Host prod-*",
                "Match host prod-* exec \"true\"",
                "Host *",
            ]
        );
        // `User ops` in `Host prod-*` is shadowed by `User deploy` in `prod-api`,
        // while `Port 2222` is active and `IdentityFile` is multi-value (not shadowed).
        let prod_rule_overlay = &overlays[1];
        assert!(
            prod_rule_overlay
                .directives
                .iter()
                .any(|d| d.key == "User" && d.shadowed)
        );
        assert!(
            prod_rule_overlay
                .directives
                .iter()
                .any(|d| d.key == "Port" && !d.shadowed)
        );
        assert!(
            prod_rule_overlay
                .directives
                .iter()
                .any(|d| d.key == "IdentityFile" && d.multi_value && !d.shadowed)
        );

        // Reverse impact for `Host prod-*`: affects `prod-api` (overrides User) and `prod-db` (no overrides)
        let prod_rule_id = &view.entries[4].id;
        assert_eq!(view.entries[4].affected_host_count, 2);
        let affected = view.affected_hosts_for_rule(prod_rule_id);
        let affected_names: Vec<&str> = affected.iter().map(|a| a.alias.as_str()).collect();
        assert_eq!(affected_names, vec!["prod-api", "prod-db"]);
        assert_eq!(affected[0].overridden_keys, vec!["User"]);
        assert!(affected[1].overridden_keys.is_empty());

        // Pin context formatting
        let pin_host = view.format_pin_context(&view.entries[0].id).unwrap();
        assert!(pin_host.contains("[HOST] prod-api"));
        assert!(pin_host.contains("Host prod-*"));
        let pin_rule = view.format_pin_context(prod_rule_id).unwrap();
        assert!(pin_rule.contains("[RULE] Host prod-*"));
        assert!(pin_rule.contains("Affects 2 host(s): prod-api, prod-db"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
