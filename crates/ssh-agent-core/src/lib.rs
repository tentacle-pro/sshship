//! `ssh-agent-core`: Local-only AI agent orchestration and embedded `ssh_config(5)` Skills for `sshship`.

pub mod agent;
pub mod client;
pub mod skills;
pub mod tools;

pub use agent::{AgentError, AgentEvent, AgentSession, AgentTurnResult, ConfirmReceipt};
pub use client::{
    ChatMessage, ClientError, DEFAULT_BASE_URL, LlmConfig, OpenAiClient, ToolCall,
    ToolFunctionCall, is_embedding_model_id, validate_endpoint,
};
pub use skills::{SKILLS, SkillEntry, build_system_prompt, get_skill, skill_names};
pub use tools::{
    BootstrapPrefill, ChangeProposal, KeyImportProposal, ToolExecution, execute_tool,
    execute_tool_with_context, execute_tool_with_pending_keys, tool_definitions,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_nine_skills_are_embedded_and_non_empty() {
        assert_eq!(SKILLS.len(), 9);
        for s in SKILLS {
            assert!(!s.content.trim().is_empty(), "skill {} is empty", s.name);
            assert!(get_skill(s.name).is_some());
        }
        let prompt = build_system_prompt();
        assert!(prompt.contains("precedence-and-matching"));
        assert!(prompt.contains("session-and-automation"));
    }

    #[test]
    fn local_only_guard_blocks_remote_hosts_by_default() {
        assert!(validate_endpoint("http://127.0.0.1:1234/v1", false).is_ok());
        assert!(validate_endpoint("http://localhost:8080/v1", false).is_ok());
        assert!(validate_endpoint("http://[::1]:1234/v1", false).is_ok());

        let err = validate_endpoint("https://api.openai.com/v1", false).unwrap_err();
        assert!(matches!(err, ClientError::RemoteEndpointBlocked(_)));
        assert!(validate_endpoint("https://api.openai.com/v1", true).is_ok());
    }

    #[test]
    fn embedding_models_are_filtered_out() {
        assert!(is_embedding_model_id("text-embedding-nomic-embed-text-v1.5"));
        assert!(is_embedding_model_id("BAAI/bge-m3"));
        assert!(!is_embedding_model_id("qwen/qwen3.8-27b"));
        assert!(!is_embedding_model_id("thinkingmachines/inkling-2-mini"));
    }

    #[test]
    fn propose_upsert_host_validates_with_ssh_g_and_generates_diff() {
        let base = "Host *\n  ServerAliveInterval 60\n";
        let args = serde_json::json!({
            "alias": "prod-db",
            "directives": [
                { "key": "HostName", "value": "10.0.1.25" },
                { "key": "User", "value": "deploy" },
                { "key": "ProxyJump", "value": "bastion-hk" }
            ]
        })
        .to_string();

        let res = execute_tool("propose_upsert_host", &args, base);
        assert!(res.ok, "expected valid proposal, got: {}", res.output);
        let proposal = res.proposal.expect("proposal should be produced");
        assert!(proposal.validation_ok);
        assert!(proposal.unified_diff.contains("+Host prod-db"));
        assert!(proposal.unified_diff.contains("+  ProxyJump bastion-hk"));
        // Inserted before `Host *`
        let prod_idx = proposal.after_content.find("Host prod-db").unwrap();
        let star_idx = proposal.after_content.find("Host *").unwrap();
        assert!(prod_idx < star_idx);
    }

    #[test]
    fn propose_invalid_directive_fails_ssh_g_validation() {
        let args = serde_json::json!({
            "alias": "bad-host",
            "directives": [
                { "key": "MadeUpOption", "value": "yes" }
            ]
        })
        .to_string();

        let res = execute_tool("propose_upsert_host", &args, "");
        assert!(!res.ok);
        let proposal = res.proposal.expect("proposal should still carry error info");
        assert!(!proposal.validation_ok);
        assert!(
            proposal
                .validation_message
                .to_ascii_lowercase()
                .contains("madeupoption")
        );
    }

    #[test]
    fn request_host_bootstrap_returns_prefill_without_password() {
        let args = serde_json::json!({
            "alias": "prod-web",
            "hostname": "10.0.1.30",
            "port": "2222",
            "user": "deploy",
            "proxy_jump": "bastion-hk",
            "setup_ed25519_key": false,
            "save_to_keychain": false
        })
        .to_string();

        let res = execute_tool("request_host_bootstrap", &args, "");
        assert!(res.ok);
        let prefill = res.bootstrap_prefill.expect("prefill should be present");
        assert_eq!(prefill.alias, "prod-web");
        assert_eq!(prefill.hostname, "10.0.1.30");
        assert_eq!(prefill.port, "2222");
        assert_eq!(prefill.user, "deploy");
        assert_eq!(prefill.proxy_jump.as_deref(), Some("bastion-hk"));
        assert_eq!(prefill.setup_ed25519_key, Some(false));
        assert_eq!(prefill.save_to_keychain, Some(false));
    }

    #[test]
    fn propose_import_key_validates_source_and_suppresses_missing_key_warning() {
        let base = std::env::temp_dir().join(format!("sshship-agent-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let src_key = base.join("luzhua");
        let src_pub = base.join("luzhua.pub");
        std::fs::write(&src_key, "PRIVATE-KEY").unwrap();
        std::fs::write(&src_pub, "PUBLIC-KEY").unwrap();

        // Missing source must fail
        let missing = execute_tool(
            "propose_import_key",
            &serde_json::json!({
                "source_path": base.join("no_such_key").display().to_string(),
                "target_name": "id_luzhua"
            })
            .to_string(),
            "",
        );
        assert!(!missing.ok);

        // Path traversal must fail
        let bad_name = execute_tool(
            "propose_import_key",
            &serde_json::json!({
                "source_path": src_key.display().to_string(),
                "target_name": "../id_evil"
            })
            .to_string(),
            "",
        );
        assert!(!bad_name.ok);

        // Valid key import proposal should succeed without touching disk yet
        let unique_name = format!("id_test_luzhua_{}", std::process::id());
        let ok_res = execute_tool(
            "propose_import_key",
            &serde_json::json!({
                "source_path": src_key.display().to_string(),
                "target_name": unique_name
            })
            .to_string(),
            "",
        );
        assert!(ok_res.ok, "unexpected error: {}", ok_res.output);
        let prop = ok_res.proposal.expect("proposal should be present");
        assert_eq!(prop.key_imports.len(), 1);
        let ki = &prop.key_imports[0];
        assert!(ki.has_pub);
        assert!(
            !std::path::Path::new(&ki.target_path).exists(),
            "proposal must never copy files before user confirmation"
        );

        // Follow-up host proposal pointing to target_tilde_path should not warn when pending key is passed
        let host_args = serde_json::json!({
            "alias": "luzhua",
            "directives": [
                { "key": "HostName", "value": "10.0.0.9" },
                { "key": "User", "value": "root" },
                { "key": "IdentityFile", "value": ki.target_tilde_path }
            ]
        })
        .to_string();

        let without_pending = execute_tool("propose_upsert_host", &host_args, "");
        assert!(
            without_pending
                .proposal
                .as_ref()
                .unwrap()
                .audit_warnings
                .iter()
                .any(|w| w.code == "MISSING_IDENTITY_FILE")
        );

        let with_pending = execute_tool_with_pending_keys(
            "propose_upsert_host",
            &host_args,
            "",
            &[std::path::PathBuf::from(&ki.target_path)],
        );
        assert!(
            !with_pending
                .proposal
                .as_ref()
                .unwrap()
                .audit_warnings
                .iter()
                .any(|w| w.code == "MISSING_IDENTITY_FILE")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn propose_upsert_host_supports_note_within_50_chars() {
        let args = serde_json::json!({
            "alias": "luzhua",
            "directives": [
                { "key": "HostName", "value": "119.45.214.115" },
                { "key": "User", "value": "root" }
            ],
            "note": "鹿爪生产机\n换行应去掉"
        })
        .to_string();

        let res = execute_tool("propose_upsert_host", &args, "");
        assert!(res.ok, "unexpected error: {}", res.output);
        let prop = res.proposal.expect("proposal should be present");
        assert!(prop.validation_ok);
        assert!(prop.after_content.contains("# sshship:note 鹿爪生产机 换行应去掉"));
        let hosts = ssh_config_core::ConfigDocument::parse(&prop.after_content).list_hosts();
        assert_eq!(hosts[0].note.as_deref(), Some("鹿爪生产机 换行应去掉"));
    }

    #[test]
    fn diagnose_tool_is_registered_and_prompt_guides_diagnosis() {
        let defs = tool_definitions();
        assert!(
            defs.iter()
                .any(|d| d["function"]["name"] == "diagnose_host_connection"),
            "diagnose_host_connection must be in tool_definitions"
        );
        let prompt = build_system_prompt();
        assert!(prompt.contains("diagnose_host_connection"));
        assert!(prompt.contains("Authentications that can continue"));
    }

    #[test]
    fn diagnose_tool_executes_safely_on_cyclic_and_broken_configs() {
        let cyclic_cfg = "\
Host loop-a
  HostName 10.0.0.1
  ProxyJump loop-b

Host loop-b
  HostName 10.0.0.2
  ProxyJump loop-a
";
        let args = serde_json::json!({ "alias": "loop-a" }).to_string();
        let res = execute_tool_with_context("diagnose_host_connection", &args, cyclic_cfg, None, &[]);
        assert!(res.ok, "unexpected error: {}", res.output);
        let parsed: serde_json::Value = serde_json::from_str(&res.output).unwrap();
        assert_eq!(parsed["alias"], "loop-a");
        assert!(parsed["jump_chain"]["cycle_error"].is_string());
        assert_eq!(parsed["probe"]["attempted"], false);

        let missing_alias = execute_tool_with_context("diagnose_host_connection", "{}", cyclic_cfg, None, &[]);
        assert!(!missing_alias.ok);
    }

    #[test]
    fn record_runtime_event_truncates_bounds_and_folds_into_next_user_turn() {
        let client = OpenAiClient::new(LlmConfig::default()).unwrap();
        let mut session = AgentSession::new(client, std::path::PathBuf::from("/tmp/nonexistent"), String::new());

        for i in 0..10 {
            let long = format!("event-{i}\n\t{}", "a".repeat(350));
            session.record_runtime_event(&long);
        }

        let queued = session.pending_runtime_events();
        assert_eq!(queued.len(), 8);
        assert!(queued[0].starts_with("event-2 "));
        assert!(queued[7].starts_with("event-9 "));
        assert!(queued[7].ends_with("..."));
        assert!(!queued[7].contains('\n'));
        assert!(queued[7].chars().count() <= 303);

        let composed = session.compose_user_message_with_events("请帮我排查".to_string());
        assert!(composed.starts_with("[近期运行日志]\n- event-2 "));
        assert!(composed.contains("请帮我排查"));
        assert!(session.pending_runtime_events().is_empty());

        // Without pending events, user message stays untouched
        let plain = session.compose_user_message_with_events("hello".to_string());
        assert_eq!(plain, "hello");

        // With pinned context, `[当前已 Pin 上下文]` is prepended; without pin, nothing is injected
        let with_pin = session.compose_user_message(
            "改成端口 2222".to_string(),
            Some("Target: [HOST] prod-db (source: config:10)"),
        );
        assert!(with_pin.starts_with("[当前已 Pin 上下文]\nTarget: [HOST] prod-db"));
        assert!(with_pin.ends_with("改成端口 2222"));

        let without_pin = session.compose_user_message("列出所有主机".to_string(), None);
        assert_eq!(without_pin, "列出所有主机");
    }
}
