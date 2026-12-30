use thiserror::Error;

/// Errors returned by session storage, tree branching, and compaction operations.
#[derive(Debug, Error)]
pub enum SessionError {
    #[error("session io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("session json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("provider error during compaction: {0}")]
    Provider(#[from] ppi_core::ProviderError),

    #[error("session not found: {0}")]
    NotFound(String),

    #[error("invalid session header: {0}")]
    InvalidHeader(String),

    #[error("invalid branch target: {0}")]
    InvalidBranch(String),

    #[error("session is empty")]
    EmptySession,
}
