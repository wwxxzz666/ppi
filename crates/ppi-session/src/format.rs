use std::path::PathBuf;

use chrono::{DateTime, Utc};
use ppi_core::Message;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Current JSONL session format version.
pub const SESSION_VERSION: u32 = 1;

const HEADER_RECORD_TYPE: &str = "session";

/// First JSONL line in every session file. Serialized with `"type": "session"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHeader {
    pub version: u32,
    pub id: String,
    pub timestamp: DateTime<Utc>,
    pub cwd: PathBuf,
    pub parent_session: Option<PathBuf>,
}

#[derive(Serialize)]
struct SessionHeaderWireRef<'a> {
    #[serde(rename = "type")]
    record_type: &'static str,
    version: u32,
    id: &'a str,
    timestamp: &'a DateTime<Utc>,
    cwd: &'a PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_session: &'a Option<PathBuf>,
}

#[derive(Deserialize)]
struct SessionHeaderWireOwned {
    #[serde(rename = "type")]
    record_type: String,
    version: u32,
    id: String,
    timestamp: DateTime<Utc>,
    cwd: PathBuf,
    #[serde(default)]
    parent_session: Option<PathBuf>,
}

impl Serialize for SessionHeader {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let wire = SessionHeaderWireRef {
            record_type: HEADER_RECORD_TYPE,
            version: self.version,
            id: &self.id,
            timestamp: &self.timestamp,
            cwd: &self.cwd,
            parent_session: &self.parent_session,
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SessionHeader {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = SessionHeaderWireOwned::deserialize(deserializer)?;
        if wire.record_type != HEADER_RECORD_TYPE {
            return Err(de::Error::custom(format!(
                "expected session header type '{HEADER_RECORD_TYPE}', got '{}'",
                wire.record_type
            )));
        }
        Ok(Self {
            version: wire.version,
            id: wire.id,
            timestamp: wire.timestamp,
            cwd: wire.cwd,
            parent_session: wire.parent_session,
        })
    }
}

/// Typed payload stored inside each [`SessionEntry`] JSONL line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryPayload {
    Message {
        message: Message,
    },
    Compaction {
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_kept_entry_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens_before: Option<u64>,
    },
    ModelChange {
        provider: String,
        model: String,
    },
    Metadata {
        key: String,
        value: serde_json::Value,
    },
}

/// Single append-only node in a session's parent-linked JSONL tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub timestamp: DateTime<Utc>,
    #[serde(flatten)]
    pub payload: EntryPayload,
}

/// Lightweight metadata summary for listing sessions in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub updated_at: DateTime<Utc>,
    pub message_count: usize,
    pub preview: String,
}
