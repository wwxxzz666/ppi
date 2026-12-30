use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use ppi_core::{Message, Role};
use uuid::Uuid;

use crate::error::SessionError;
use crate::format::{
    EntryPayload, SESSION_VERSION, SessionEntry, SessionHeader, SessionSummary,
};
use crate::jsonl::{
    append_entry_line, collapse_and_truncate, read_session_file, sanitize_cwd, write_new_header,
};

const PREVIEW_MAX_CHARS: usize = 80;

/// Compute the per-workspace session storage directory:
/// `<ppi_home>/sessions/--<sanitized-cwd>--/`.
pub fn sessions_dir_for_cwd(ppi_home: &Path, cwd: &Path) -> PathBuf {
    let sanitized = sanitize_cwd(cwd);
    ppi_home.join("sessions").join(format!("--{sanitized}--"))
}

/// Append-only JSONL tree session store supporting in-place branching and compaction.
#[derive(Debug, Clone)]
pub struct Session {
    path: PathBuf,
    header: SessionHeader,
    entries: Vec<SessionEntry>,
    index_by_id: HashMap<String, usize>,
    head_id: Option<String>,
    corrupt_tail_offset: Option<u64>,
    valid_ends_with_newline: bool,
}

impl Session {
    /// Create a new session file inside `<ppi_home>/sessions/--<sanitized-cwd>--/`.
    pub fn create(ppi_home: &Path, cwd: &Path) -> Result<Self, SessionError> {
        let dir = sessions_dir_for_cwd(ppi_home, cwd);
        let id = Uuid::new_v4().to_string();
        let timestamp = Utc::now();
        let filename = format!("{}_{}.jsonl", timestamp.format("%Y%m%dT%H%M%S%.3fZ"), id);
        let path = dir.join(filename);
        Self::create_with_header(
            &path,
            SessionHeader {
                version: SESSION_VERSION,
                id,
                timestamp,
                cwd: cwd.to_path_buf(),
                parent_session: None,
            },
        )
    }

    /// Create a new session file at an explicit path and write its header line.
    pub fn create_at(path: &Path, cwd: &Path) -> Result<Self, SessionError> {
        let header = SessionHeader {
            version: SESSION_VERSION,
            id: Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            cwd: cwd.to_path_buf(),
            parent_session: None,
        };
        Self::create_with_header(path, header)
    }

    fn create_with_header(path: &Path, header: SessionHeader) -> Result<Self, SessionError> {
        write_new_header(path, &header)?;
        Ok(Self {
            path: path.to_path_buf(),
            header,
            entries: Vec::new(),
            index_by_id: HashMap::new(),
            head_id: None,
            corrupt_tail_offset: None,
            valid_ends_with_newline: true,
        })
    }

    /// Open an existing JSONL session file, tolerating a crash-truncated trailing line.
    pub fn open(path: &Path) -> Result<Self, SessionError> {
        let loaded = read_session_file(path)?;
        let index_by_id = loaded
            .entries
            .iter()
            .enumerate()
            .map(|(idx, e)| (e.id.clone(), idx))
            .collect();
        let head_id = loaded.entries.last().map(|entry| entry.id.clone());

        Ok(Self {
            path: path.to_path_buf(),
            header: loaded.header,
            entries: loaded.entries,
            index_by_id,
            head_id,
            corrupt_tail_offset: loaded.corrupt_tail_offset,
            valid_ends_with_newline: loaded.valid_ends_with_newline,
        })
    }

    /// Open the most recently updated session for `cwd`, if any exists.
    pub fn latest_for_cwd(ppi_home: &Path, cwd: &Path) -> Result<Option<Self>, SessionError> {
        let summaries = Self::list_for_cwd(ppi_home, cwd)?;
        let Some(latest) = summaries.first() else {
            return Ok(None);
        };
        Ok(Some(Self::open(&latest.path)?))
    }

    /// List all valid sessions for `cwd`, ordered newest first.
    pub fn list_for_cwd(ppi_home: &Path, cwd: &Path) -> Result<Vec<SessionSummary>, SessionError> {
        let dir = sessions_dir_for_cwd(ppi_home, cwd);
        if !dir.exists() {
            return Ok(Vec::new());
        }

        let mut summaries = Vec::new();
        for dir_entry in fs::read_dir(&dir)? {
            let path = dir_entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") || !path.is_file() {
                continue;
            }
            match Self::open(&path) {
                Ok(session) => summaries.push(session.to_summary()),
                Err(err) => {
                    tracing::warn!(path = %path.display(), error = %err, "skipping unreadable session");
                }
            }
        }

        summaries.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.path.cmp(&a.path))
        });
        Ok(summaries)
    }

    /// Find and open a session by exact file path or by unique session ID prefix for `cwd`.
    pub fn find_for_cwd(
        ppi_home: &Path,
        cwd: &Path,
        id_or_path: &str,
    ) -> Result<Self, SessionError> {
        let trimmed = id_or_path.trim();
        if trimmed.is_empty() {
            return Err(SessionError::NotFound(id_or_path.to_string()));
        }

        for candidate in [
            PathBuf::from(trimmed),
            cwd.join(trimmed),
            sessions_dir_for_cwd(ppi_home, cwd).join(trimmed),
        ] {
            if candidate.is_file() {
                return Self::open(&candidate);
            }
        }

        let summaries = Self::list_for_cwd(ppi_home, cwd)?;
        if let Some(exact) = summaries.iter().find(|s| s.id == trimmed) {
            return Self::open(&exact.path);
        }

        let matches: Vec<&SessionSummary> = summaries
            .iter()
            .filter(|s| s.id.starts_with(trimmed))
            .collect();
        match matches.as_slice() {
            [single] => Self::open(&single.path),
            [] => Err(SessionError::NotFound(trimmed.to_string())),
            _ => Err(SessionError::NotFound(format!(
                "ambiguous session id prefix '{trimmed}' matched {} sessions",
                matches.len()
            ))),
        }
    }

    pub fn id(&self) -> &str {
        &self.header.id
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn header(&self) -> &SessionHeader {
        &self.header
    }

    pub fn head_id(&self) -> Option<&str> {
        self.head_id.as_deref()
    }

    pub fn entries(&self) -> &[SessionEntry] {
        &self.entries
    }

    /// Append a conversation message, flush immediately to disk, and return its 8-char hex ID.
    pub fn append_message(&mut self, message: Message) -> Result<String, SessionError> {
        self.append_payload(EntryPayload::Message { message })
    }

    /// Append a compaction summary node, flush immediately to disk, and return its 8-char hex ID.
    pub fn append_compaction(
        &mut self,
        summary: String,
        first_kept_entry_id: Option<String>,
        tokens_before: Option<u64>,
    ) -> Result<String, SessionError> {
        self.append_payload(EntryPayload::Compaction {
            summary,
            first_kept_entry_id,
            tokens_before,
        })
    }

    /// Append a model-switch marker entry and return its 8-char hex ID.
    pub fn append_model_change(
        &mut self,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<String, SessionError> {
        self.append_payload(EntryPayload::ModelChange {
            provider: provider.into(),
            model: model.into(),
        })
    }

    /// Append arbitrary structured metadata and return its 8-char hex ID.
    pub fn append_metadata(
        &mut self,
        key: impl Into<String>,
        value: serde_json::Value,
    ) -> Result<String, SessionError> {
        self.append_payload(EntryPayload::Metadata {
            key: key.into(),
            value,
        })
    }

    fn append_payload(&mut self, payload: EntryPayload) -> Result<String, SessionError> {
        let id = self.next_entry_id();
        let entry = SessionEntry {
            id: id.clone(),
            parent_id: self.head_id.clone(),
            timestamp: Utc::now(),
            payload,
        };
        append_entry_line(
            &self.path,
            &entry,
            &mut self.corrupt_tail_offset,
            &mut self.valid_ends_with_newline,
        )?;
        self.index_by_id.insert(id.clone(), self.entries.len());
        self.entries.push(entry);
        self.head_id = Some(id.clone());
        Ok(id)
    }

    fn next_entry_id(&self) -> String {
        loop {
            let candidate = Uuid::new_v4().simple().to_string()[..8].to_string();
            if !self.index_by_id.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    /// Move `head_id` to an existing entry (exact ID or unique prefix) for in-place branching.
    pub fn branch_to(&mut self, entry_id: &str) -> Result<(), SessionError> {
        let target = entry_id.trim();
        if target.is_empty() {
            return Err(SessionError::InvalidBranch(
                "entry id cannot be empty".to_string(),
            ));
        }
        if self.index_by_id.contains_key(target) {
            self.head_id = Some(target.to_string());
            return Ok(());
        }

        let matches: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| e.id.starts_with(target))
            .map(|e| e.id.as_str())
            .collect();
        match matches.as_slice() {
            [single] => {
                self.head_id = Some((*single).to_string());
                Ok(())
            }
            [] => Err(SessionError::InvalidBranch(format!(
                "entry '{target}' not found in session"
            ))),
            _ => Err(SessionError::InvalidBranch(format!(
                "ambiguous entry id prefix '{target}' matched {} entries",
                matches.len()
            ))),
        }
    }

    /// Return entries along the active branch ordered from root to current head.
    pub fn active_branch(&self) -> Vec<&SessionEntry> {
        let mut chain = Vec::new();
        let mut visited = HashSet::new();
        let mut cursor = self.head_id.as_deref();

        while let Some(id) = cursor {
            if !visited.insert(id) {
                break;
            }
            let Some(&idx) = self.index_by_id.get(id) else {
                break;
            };
            let entry = &self.entries[idx];
            chain.push(entry);
            cursor = entry.parent_id.as_deref();
        }

        chain.reverse();
        chain
    }

    /// Reconstruct model messages along the active branch, respecting the latest compaction node
    /// and stripping `Role::System` messages so callers always control the fresh system prompt.
    pub fn build_messages(&self) -> Vec<Message> {
        let branch = self.active_branch();
        let latest_compaction = branch
            .iter()
            .rposition(|e| matches!(e.payload, EntryPayload::Compaction { .. }));

        let mut messages = Vec::new();
        match latest_compaction {
            None => push_non_system_messages(&branch, &mut messages),
            Some(comp_idx) => {
                if let EntryPayload::Compaction {
                    summary,
                    first_kept_entry_id,
                    ..
                } = &branch[comp_idx].payload
                {
                    messages.push(Message::user(format!(
                        "[Conversation summary from earlier turns]\n{summary}"
                    )));
                    if let Some(first_kept_id) = first_kept_entry_id
                        && let Some(start_idx) = branch[..comp_idx]
                            .iter()
                            .position(|e| e.id == *first_kept_id)
                    {
                        push_non_system_messages(&branch[start_idx..comp_idx], &mut messages);
                    }
                    push_non_system_messages(&branch[comp_idx + 1..], &mut messages);
                }
            }
        }
        messages
    }

    fn to_summary(&self) -> SessionSummary {
        let branch = self.active_branch();
        let message_count = branch
            .iter()
            .filter(|e| matches!(e.payload, EntryPayload::Message { .. }))
            .count();

        let preview_raw = first_message_text(&branch, Some(Role::User))
            .or_else(|| first_message_text(&branch, None))
            .unwrap_or_default();

        let updated_at = self
            .entries
            .last()
            .map(|e| e.timestamp)
            .unwrap_or(self.header.timestamp);

        SessionSummary {
            id: self.header.id.clone(),
            path: self.path.clone(),
            cwd: self.header.cwd.clone(),
            updated_at,
            message_count,
            preview: collapse_and_truncate(&preview_raw, PREVIEW_MAX_CHARS),
        }
    }
}

fn push_non_system_messages(entries: &[&SessionEntry], out: &mut Vec<Message>) {
    for entry in entries {
        if let EntryPayload::Message { message } = &entry.payload
            && message.role != Role::System
        {
            out.push(message.clone());
        }
    }
}

fn first_message_text(branch: &[&SessionEntry], role_filter: Option<Role>) -> Option<String> {
    branch.iter().find_map(|e| match &e.payload {
        EntryPayload::Message { message }
            if role_filter.is_none_or(|r| message.role == r) =>
        {
            let text = message.text_content();
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    })
}
