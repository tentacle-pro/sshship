//! Stateful local Agent session with parallel Tool Calling loop and proposal confirmation.

use std::path::{Path, PathBuf};

use ssh_config_core::{
    BootstrapError, ConfigDocument, KeyImportReceipt, SafeIoError, WriteReceipt,
    import_key_to_managed_dir, write_config_safely,
};
use thiserror::Error;

use crate::client::{ChatMessage, ClientError, OpenAiClient};
use crate::skills::build_system_prompt;
use crate::tools::{
    BootstrapPrefill, ChangeProposal, execute_tool_with_pending_keys, tool_definitions,
};

const MAX_TOOL_ROUNDS: usize = 6;

#[derive(Debug, Clone)]
pub enum AgentEvent {
    ToolCall { name: String, arguments: String },
    ToolResult { name: String, ok: bool },
    ProposalReady(ChangeProposal),
    BootstrapRequested(BootstrapPrefill),
    AssistantMessage(String),
}

#[derive(Debug, Clone)]
pub struct AgentTurnResult {
    pub reply: String,
    pub proposal: Option<ChangeProposal>,
}

#[derive(Debug, Clone)]
pub struct ConfirmReceipt {
    pub config_receipt: Option<WriteReceipt>,
    pub imported_keys: Vec<KeyImportReceipt>,
}

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("LLM client error: {0}")]
    Client(#[from] ClientError),
    #[error("no pending proposal to confirm")]
    NoPendingProposal,
    #[error("pending proposal failed ssh -G validation: {0}")]
    InvalidProposal(String),
    #[error("safe write failed: {0}")]
    SafeIo(#[from] SafeIoError),
    #[error("managed key import failed: {0}")]
    KeyImport(#[from] BootstrapError),
    #[error("agent exceeded maximum tool rounds ({MAX_TOOL_ROUNDS}) without final response")]
    MaxToolRoundsExceeded,
}

pub struct AgentSession {
    client: OpenAiClient,
    config_path: PathBuf,
    current_content: String,
    messages: Vec<ChatMessage>,
    pending_proposal: Option<ChangeProposal>,
}

impl AgentSession {
    pub fn new(client: OpenAiClient, config_path: PathBuf, current_content: String) -> Self {
        Self {
            client,
            config_path,
            current_content,
            messages: vec![ChatMessage::system(build_system_prompt())],
            pending_proposal: None,
        }
    }

    pub fn client_mut(&mut self) -> &mut OpenAiClient {
        &mut self.client
    }

    pub fn pending_proposal(&self) -> Option<&ChangeProposal> {
        self.pending_proposal.as_ref()
    }

    pub fn sync_config_content(&mut self, latest_content: String) {
        self.current_content = latest_content;
    }

    /// Send a user message and run the tool-calling loop until the model returns a final reply.
    pub async fn send_user_message<F>(
        &mut self,
        user_input: impl Into<String>,
        mut on_event: F,
    ) -> Result<AgentTurnResult, AgentError>
    where
        F: FnMut(AgentEvent),
    {
        self.messages.push(ChatMessage::user(user_input));
        let tools = tool_definitions();

        for _round in 0..MAX_TOOL_ROUNDS {
            let assistant_msg = self.client.chat_completion(&self.messages, &tools).await?;
            let tool_calls = assistant_msg.tool_calls.clone().unwrap_or_default();
            self.messages.push(assistant_msg.clone());

            if tool_calls.is_empty() {
                let reply = assistant_msg.content.unwrap_or_default();
                on_event(AgentEvent::AssistantMessage(reply.clone()));
                return Ok(AgentTurnResult {
                    reply,
                    proposal: self.pending_proposal.clone(),
                });
            }

            for call in tool_calls {
                on_event(AgentEvent::ToolCall {
                    name: call.function.name.clone(),
                    arguments: call.function.arguments.clone(),
                });

                // Apply cumulative edits on top of the latest proposal if one exists in this session
                let working_base = self
                    .pending_proposal
                    .as_ref()
                    .map(|p| p.after_content.as_str())
                    .unwrap_or(self.current_content.as_str());

                let pending_key_paths: Vec<PathBuf> = self
                    .pending_proposal
                    .as_ref()
                    .map(|p| {
                        p.key_imports
                            .iter()
                            .map(|k| PathBuf::from(&k.target_path))
                            .collect()
                    })
                    .unwrap_or_default();

                let exec = execute_tool_with_pending_keys(
                    &call.function.name,
                    &call.function.arguments,
                    working_base,
                    &pending_key_paths,
                );
                on_event(AgentEvent::ToolResult {
                    name: call.function.name.clone(),
                    ok: exec.ok,
                });

                if let Some(new_prop) = exec.proposal {
                    let merged = merge_proposals(
                        self.pending_proposal.as_ref(),
                        new_prop,
                        &self.current_content,
                    );
                    on_event(AgentEvent::ProposalReady(merged.clone()));
                    self.pending_proposal = Some(merged);
                }

                if let Some(prefill) = exec.bootstrap_prefill {
                    on_event(AgentEvent::BootstrapRequested(prefill));
                }

                self.messages
                    .push(ChatMessage::tool_result(call.id, exec.output));
            }
        }

        Err(AgentError::MaxToolRoundsExceeded)
    }

    /// Persist the pending validated proposal safely after explicit user confirmation.
    /// Executes queued managed key imports first (`0700` dir, `0600` private key), then writes `~/.ssh/config` if modified.
    pub fn confirm_proposal(&mut self, backup_dir: &Path) -> Result<ConfirmReceipt, AgentError> {
        let proposal = self
            .pending_proposal
            .as_ref()
            .ok_or(AgentError::NoPendingProposal)?;

        if !proposal.validation_ok {
            return Err(AgentError::InvalidProposal(
                proposal.validation_message.clone(),
            ));
        }

        let mut imported_keys = Vec::with_capacity(proposal.key_imports.len());
        for ki in &proposal.key_imports {
            let receipt = import_key_to_managed_dir(
                Path::new(&ki.source_path),
                &ki.target_name,
                ki.overwrite,
            )?;
            imported_keys.push(receipt);
        }

        let config_receipt = if proposal.after_content != self.current_content {
            let receipt = write_config_safely(
                &self.config_path,
                backup_dir,
                &proposal.after_content,
                &proposal.target_host,
            )?;
            self.current_content = proposal.after_content.clone();
            Some(receipt)
        } else {
            None
        };

        self.pending_proposal = None;
        Ok(ConfirmReceipt {
            config_receipt,
            imported_keys,
        })
    }

    /// Discard the pending proposal when the user rejects it.
    pub fn reject_proposal(&mut self) {
        if self.pending_proposal.take().is_some() {
            self.messages.push(ChatMessage::user(
                "[系统通知] 用户已拒绝上述变更提案，未修改磁盘文件。",
            ));
        }
    }
}

/// Merge an incoming `ChangeProposal` with an existing pending proposal in the same session,
/// keeping cumulative `key_imports`, full net Unified Diff against on-disk content, and
/// accurate `audit_warnings` (suppressing `MISSING_IDENTITY_FILE` for queued key imports).
fn merge_proposals(
    existing: Option<&ChangeProposal>,
    mut incoming: ChangeProposal,
    on_disk_content: &str,
) -> ChangeProposal {
    let mut merged_keys = existing
        .map(|p| p.key_imports.clone())
        .unwrap_or_default();
    for ki in incoming.key_imports.drain(..) {
        if let Some(slot) = merged_keys
            .iter_mut()
            .find(|k| k.target_name == ki.target_name)
        {
            *slot = ki;
        } else {
            merged_keys.push(ki);
        }
    }

    if let Some(prev) = existing {
        let incoming_only_key_import =
            incoming.after_content == prev.after_content && !merged_keys.is_empty();
        if incoming_only_key_import {
            incoming.target_host = prev.target_host.clone();
            incoming.validation_ok = prev.validation_ok;
            if prev.after_content != on_disk_content {
                incoming.validation_message = prev.validation_message.clone();
            }
        }
        if !prev.summary.is_empty() && !incoming.summary.is_empty() && prev.summary != incoming.summary {
            incoming.summary = format!("{} + {}", prev.summary, incoming.summary);
        }
    }

    incoming.before_content = on_disk_content.to_string();
    incoming.unified_diff = if incoming.after_content != on_disk_content {
        ssh_config_core::unified_diff(on_disk_content, &incoming.after_content, "ssh/config")
    } else {
        String::new()
    };

    let pending_key_paths: Vec<PathBuf> = merged_keys
        .iter()
        .map(|k| PathBuf::from(&k.target_path))
        .collect();
    let doc = ConfigDocument::parse(&incoming.after_content);
    incoming.audit_warnings = doc.audit_warnings_with_pending_keys(&pending_key_paths);
    incoming.key_imports = merged_keys;
    incoming
}
