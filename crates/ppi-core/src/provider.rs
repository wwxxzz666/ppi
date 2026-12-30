use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::ProviderError;
use crate::types::{Message, StopReason, ToolSpec, Usage};

fn default_true() -> bool {
    true
}

/// Compatibility flags controlling OpenAI-compatible wire behavior per provider/model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCompat {
    /// Delta/message field name carrying reasoning text (e.g. `"reasoning_content"`).
    #[serde(default)]
    pub reasoning_field: Option<String>,
    /// Whether assistant tool-call turns must replay prior reasoning content back to the API.
    #[serde(default)]
    pub replay_reasoning_in_tool_turns: bool,
    /// Whether to include `"stream_options": {"include_usage": true}` in streaming requests.
    #[serde(default = "default_true")]
    pub send_stream_options_usage: bool,
    /// Whether to emit `"max_completion_tokens"` instead of `"max_tokens"`.
    #[serde(default)]
    pub use_max_completion_tokens: bool,
}

impl ProviderCompat {
    /// Default compatibility profile for standard OpenAI-compatible endpoints.
    pub fn openai_default() -> Self {
        Self {
            reasoning_field: None,
            replay_reasoning_in_tool_turns: false,
            send_stream_options_usage: true,
            use_max_completion_tokens: false,
        }
    }

    /// Default compatibility profile for DeepSeek chat and reasoning models.
    pub fn deepseek_default() -> Self {
        Self {
            reasoning_field: Some("reasoning_content".to_string()),
            replay_reasoning_in_tool_turns: true,
            send_stream_options_usage: true,
            use_max_completion_tokens: false,
        }
    }
}

impl Default for ProviderCompat {
    fn default() -> Self {
        Self::openai_default()
    }
}

/// Dynamic metadata describing a model served by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub context_window: u32,
    pub max_output_tokens: u32,
    #[serde(default)]
    pub supports_thinking: bool,
    #[serde(default)]
    pub compat: ProviderCompat,
}

/// Provider-agnostic chat completion request sent by [`crate::AgentLoop`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: ModelSpec,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
}

/// Incremental event emitted by an [`LlmProvider`] stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StreamEvent {
    ThinkingDelta(String),
    TextDelta(String),
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments_delta: String,
    },
    Usage(Usage),
    Done(StopReason),
}

/// Boxed asynchronous stream of [`StreamEvent`] items.
pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, ProviderError>> + Send>>;

/// Abstraction over streaming chat-completion backends.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Stable provider identifier (e.g. `"deepseek"`, `"openai"`, `"mock"`).
    fn id(&self) -> &str;

    /// Initiate a streaming chat completion request.
    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError>;
}
