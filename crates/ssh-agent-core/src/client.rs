//! Local-only OpenAI-compatible HTTP client (LM Studio / llama-server / Ollama / mlx_lm).

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:1234/v1";

#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    /// Safety guard: defaults to `false` so private SSH configs never leave localhost unintentionally.
    pub allow_remote: bool,
}

impl Default for LlmConfig {
    fn default() -> Self {
        let api_key = std::env::var("SSHSHIP_API_KEY")
            .ok()
            .or_else(|| std::env::var("LM_API_TOKEN").ok())
            .filter(|s| !s.trim().is_empty());
        Self {
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key,
            model: String::new(),
            allow_remote: false,
        }
    }
}

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("refusing to connect to non-loopback endpoint `{0}` while local-only mode is active")]
    RemoteEndpointBlocked(String),
    #[error("invalid endpoint URL `{0}`")]
    InvalidUrl(String),
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("LLM server returned HTTP {status}: {body}")]
    ApiStatus { status: u16, body: String },
    #[error("unexpected empty response from LLM server")]
    EmptyChoices,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolFunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolFunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub struct OpenAiClient {
    http: reqwest::Client,
    config: LlmConfig,
}

impl OpenAiClient {
    pub fn new(config: LlmConfig) -> Result<Self, ClientError> {
        validate_endpoint(&config.base_url, config.allow_remote)?;
        let http = reqwest::Client::builder().build()?;
        Ok(Self { http, config })
    }

    pub fn config(&self) -> &LlmConfig {
        &self.config
    }

    pub fn set_model(&mut self, model: impl Into<String>) {
        self.config.model = model.into();
    }

    /// Fetch available models from `GET /v1/models` and filter out embedding-only models.
    pub async fn list_chat_models(&self) -> Result<Vec<String>, ClientError> {
        let url = format!("{}/models", self.config.base_url.trim_end_matches('/'));
        let resp = self
            .http
            .get(&url)
            .headers(self.headers())
            .send()
            .await?;

        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ClientError::ApiStatus { status, body });
        }

        #[derive(Deserialize)]
        struct ModelsResp {
            data: Vec<ModelItem>,
        }
        #[derive(Deserialize)]
        struct ModelItem {
            id: String,
        }

        let parsed: ModelsResp = resp.json().await?;
        Ok(parsed
            .data
            .into_iter()
            .map(|m| m.id)
            .filter(|id| !is_embedding_model_id(id))
            .collect())
    }

    /// Execute a chat completion request with tool definitions.
    pub async fn chat_completion(
        &self,
        messages: &[ChatMessage],
        tools: &[Value],
    ) -> Result<ChatMessage, ClientError> {
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );

        let body = serde_json::json!({
            "model": self.config.model,
            "temperature": 0.1,
            "messages": messages,
            "tools": tools,
            "tool_choice": "auto",
        });

        let resp = self
            .http
            .post(&url)
            .headers(self.headers())
            .json(&body)
            .send()
            .await?;

        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ClientError::ApiStatus { status, body });
        }

        #[derive(Deserialize)]
        struct ChatResp {
            choices: Vec<Choice>,
        }
        #[derive(Deserialize)]
        struct Choice {
            message: ChatMessage,
        }

        let parsed: ChatResp = resp.json().await?;
        parsed
            .choices
            .into_iter()
            .next()
            .map(|c| c.message)
            .ok_or(ClientError::EmptyChoices)
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(key) = &self.config.api_key
            && let Ok(val) = HeaderValue::from_str(&format!("Bearer {key}"))
        {
            headers.insert(AUTHORIZATION, val);
        }
        headers
    }
}

pub fn is_embedding_model_id(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.contains("embed") || lower.contains("bge-") || lower.contains("e5-")
}

/// Ensure the configured URL points to localhost/loopback unless `allow_remote` is explicitly enabled.
pub fn validate_endpoint(base_url: &str, allow_remote: bool) -> Result<(), ClientError> {
    let parsed = reqwest::Url::parse(base_url)
        .map_err(|_| ClientError::InvalidUrl(base_url.to_string()))?;
    if allow_remote {
        return Ok(());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ClientError::InvalidUrl(base_url.to_string()))?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]");
    if !is_loopback {
        return Err(ClientError::RemoteEndpointBlocked(base_url.to_string()));
    }
    Ok(())
}
