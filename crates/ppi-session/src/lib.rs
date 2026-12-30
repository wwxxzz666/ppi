//! JSONL tree session persistence and context compaction for `ppi`.

pub mod compact;
pub mod error;
pub mod format;
mod jsonl;
pub mod store;

pub use compact::{CompactionResult, compact_session, estimate_tokens};
pub use error::SessionError;
pub use format::{EntryPayload, SESSION_VERSION, SessionEntry, SessionHeader, SessionSummary};
pub use store::{Session, sessions_dir_for_cwd};
