//! Pure, IO-free core protocol types, traits, and multi-turn agent loop for `ppi`.

pub mod agent;
pub mod error;
pub mod event;
pub mod provider;
mod stream_assembler;
pub mod tool;
pub mod types;

pub use agent::{AgentConfig, AgentLoop, AgentRunResult};
pub use error::{CoreError, ProviderError, ToolError};
pub use event::AgentEvent;
pub use provider::{ChatRequest, EventStream, LlmProvider, ModelSpec, ProviderCompat, StreamEvent};
pub use tool::{AllowAllPolicy, PolicyDecision, Tool, ToolContext, ToolPolicy, ToolRegistry};
pub use types::{ContentBlock, Message, Role, StopReason, ToolCall, ToolOutput, ToolSpec, Usage};
