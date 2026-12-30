use thiserror::Error;

/// Top-level error returned by [`crate::AgentLoop`].
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),

    #[error("tool error: {0}")]
    Tool(#[from] ToolError),

    #[error("operation cancelled")]
    Cancelled,

    #[error("max turns reached ({0})")]
    MaxTurnsReached(usize),

    #[error("invalid state: {0}")]
    InvalidState(String),
}

/// Errors produced by an [`crate::LlmProvider`] implementation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProviderError {
    #[error("http error: {0}")]
    Http(String),

    #[error("api error ({status}): {message}")]
    Api { status: u16, message: String },

    #[error("stream error: {0}")]
    Stream(String),

    #[error("invalid provider config: {0}")]
    InvalidConfig(String),

    #[error("serialization error: {0}")]
    Serialization(String),
}

/// Errors produced by a [`crate::Tool`] implementation.
#[derive(Debug, Error)]
pub enum ToolError {
    #[error("tool not found: {0}")]
    NotFound(String),

    #[error("invalid tool arguments: {0}")]
    InvalidArgs(String),

    #[error("tool execution error: {0}")]
    Execution(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("tool timed out after {0}s")]
    Timeout(u64),

    #[error("tool cancelled")]
    Cancelled,
}
