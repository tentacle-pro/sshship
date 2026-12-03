//! Stateful local Agent session with parallel Tool Calling loop and proposal confirmation.

use std::path::{Path, PathBuf};

use ssh_config_core::{SafeIoError, WriteReceipt, write_config_safely};
use thiserror::Error;

use crate::client::{ChatMessage, ClientError, OpenAiClient};
use crate::skills::build_system_prompt;
use crate::tools::{BootstrapPrefill, ChangeProposal, execute_tool, tool_definitions};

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

                let exec = execute_tool(&call.function.name, &call.function.arguments, working_base);
                on_event(AgentEvent::ToolResult {
                    name: call.function.name.clone(),
                    ok: exec.ok,
                });

                if let Some(mut proposal) = exec.proposal {
                    // Always diff against the real on-disk `current_content` so the user sees the full net diff
                    proposal.before_content = self.current_content.clone();
                    proposal.unified_diff = ssh_config_core::unified_diff(
                        &self.current_content,
                        &proposal.after_content,
                        "ssh/config",
                    );
                    on_event(AgentEvent::ProposalReady(proposal.clone()));
                    self.pending_proposal = Some(proposal);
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
    pub fn confirm_proposal(&mut self, backup_dir: &Path) -> Result<WriteReceipt, AgentError> {
        let proposal = self
            .pending_proposal
            .as_ref()
            .ok_or(AgentError::NoPendingProposal)?;

        if !proposal.validation_ok {
            return Err(AgentError::InvalidProposal(
                proposal.validation_message.clone(),
            ));
        }

        let receipt = write_config_safely(
            &self.config_path,
            backup_dir,
            &proposal.after_content,
            &proposal.target_host,
        )?;

        self.current_content = proposal.after_content.clone();
        self.pending_proposal = None;
        Ok(receipt)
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
