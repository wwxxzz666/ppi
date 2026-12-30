use futures::StreamExt;
use ppi_core::{
    ChatRequest, ContentBlock, LlmProvider, Message, ModelSpec, ProviderError, Role, StopReason,
    StreamEvent,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::SessionError;
use crate::format::{EntryPayload, SessionEntry};
use crate::store::Session;

const COMPACTION_SYSTEM_PROMPT: &str = "You are a precise technical summarizer for a coding \
agent session. Produce a concise markdown summary of the conversation so work can continue \
seamlessly. Preserve user goals, key decisions, touched file paths, important error/test findings, \
and remaining TODOs. Output only the summary.";

const MAX_COMPACTION_OUTPUT_TOKENS: u32 = 2048;

/// Fast character-based token estimate (`chars / 4`, rounded up) across text, thinking, and tool calls.
pub fn estimate_tokens(messages: &[Message]) -> u64 {
    let mut chars: u64 = 0;
    for msg in messages {
        if let Some(tool_name) = &msg.tool_name {
            chars += tool_name.chars().count() as u64;
        }
        for block in &msg.content {
            match block {
                ContentBlock::Text { text } | ContentBlock::Thinking { text } => {
                    chars += text.chars().count() as u64;
                }
                ContentBlock::ToolCall(call) => {
                    chars += call.name.chars().count() as u64;
                    chars += call.arguments.to_string().chars().count() as u64;
                }
            }
        }
    }
    chars.div_ceil(4)
}

/// Summary metadata returned after compacting a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionResult {
    pub entry_id: String,
    pub summary: String,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub kept_messages: usize,
}

/// Summarize older active-branch messages via `provider.stream`, append a [`EntryPayload::Compaction`]
/// entry without deleting original tree entries, and keep up to `keep_recent` recent messages verbatim.
pub async fn compact_session(
    session: &mut Session,
    provider: &dyn LlmProvider,
    model: &ModelSpec,
    keep_recent: usize,
    cancel: CancellationToken,
) -> Result<CompactionResult, SessionError> {
    if cancel.is_cancelled() {
        return Err(SessionError::Provider(ProviderError::Stream(
            "compaction cancelled".to_string(),
        )));
    }

    let current_messages = session.build_messages();
    if current_messages.is_empty() {
        return Err(SessionError::EmptySession);
    }
    let tokens_before = estimate_tokens(&current_messages);

    let (older_messages, first_kept_entry_id, kept_messages) =
        partition_for_compaction(session, keep_recent);

    let transcript = render_transcript(&older_messages);
    let req = ChatRequest {
        model: model.clone(),
        messages: vec![
            Message::system(COMPACTION_SYSTEM_PROMPT),
            Message::user(format!(
                "Summarize the following conversation history:\n\n{transcript}"
            )),
        ],
        tools: Vec::new(),
        temperature: Some(0.2),
        max_tokens: Some(model.max_output_tokens.min(MAX_COMPACTION_OUTPUT_TOKENS)),
    };

    let mut stream = provider.stream(req, cancel).await?;
    let mut summary = String::new();
    while let Some(item) = stream.next().await {
        match item? {
            StreamEvent::TextDelta(delta) => summary.push_str(&delta),
            StreamEvent::Done(StopReason::Aborted) => {
                return Err(SessionError::Provider(ProviderError::Stream(
                    "compaction aborted".to_string(),
                )));
            }
            StreamEvent::Done(_) => break,
            StreamEvent::ThinkingDelta(_)
            | StreamEvent::ToolCallDelta { .. }
            | StreamEvent::Usage(_) => {}
        }
    }

    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return Err(SessionError::Provider(ProviderError::Stream(
            "compaction produced an empty summary".to_string(),
        )));
    }

    let entry_id =
        session.append_compaction(summary.clone(), first_kept_entry_id, Some(tokens_before))?;
    let tokens_after = estimate_tokens(&session.build_messages());

    Ok(CompactionResult {
        entry_id,
        summary,
        tokens_before,
        tokens_after,
        kept_messages,
    })
}

fn partition_for_compaction(
    session: &Session,
    keep_recent: usize,
) -> (Vec<Message>, Option<String>, usize) {
    let branch = session.active_branch();
    let latest_compaction = branch
        .iter()
        .rposition(|e| matches!(e.payload, EntryPayload::Compaction { .. }));

    let mut prior_summary: Option<Message> = None;
    let mut active_msg_entries: Vec<(&SessionEntry, &Message)> = Vec::new();

    match latest_compaction {
        None => collect_non_system_entries(&branch, &mut active_msg_entries),
        Some(comp_idx) => {
            if let EntryPayload::Compaction {
                summary,
                first_kept_entry_id,
                ..
            } = &branch[comp_idx].payload
            {
                prior_summary = Some(Message::user(format!(
                    "[Previous conversation summary]\n{summary}"
                )));
                if let Some(first_id) = first_kept_entry_id
                    && let Some(start_idx) =
                        branch[..comp_idx].iter().position(|e| e.id == *first_id)
                {
                    collect_non_system_entries(
                        &branch[start_idx..comp_idx],
                        &mut active_msg_entries,
                    );
                }
                collect_non_system_entries(&branch[comp_idx + 1..], &mut active_msg_entries);
            }
        }
    }

    let total = active_msg_entries.len();
    if keep_recent == 0 || (keep_recent >= total && prior_summary.is_none()) {
        let mut to_summarize = Vec::with_capacity(total + usize::from(prior_summary.is_some()));
        if let Some(prev) = prior_summary {
            to_summarize.push(prev);
        }
        to_summarize.extend(active_msg_entries.iter().map(|(_, msg)| (*msg).clone()));
        return (to_summarize, None, 0);
    }

    let mut split = total.saturating_sub(keep_recent);
    while split > 0 && active_msg_entries[split].1.role == Role::Tool {
        split -= 1;
    }

    if split == 0 && prior_summary.is_none() {
        let to_summarize = active_msg_entries
            .iter()
            .map(|(_, msg)| (*msg).clone())
            .collect();
        return (to_summarize, None, 0);
    }

    let mut to_summarize = Vec::with_capacity(split + usize::from(prior_summary.is_some()));
    if let Some(prev) = prior_summary {
        to_summarize.push(prev);
    }
    to_summarize.extend(
        active_msg_entries[..split]
            .iter()
            .map(|(_, msg)| (*msg).clone()),
    );

    let first_kept_id = active_msg_entries
        .get(split)
        .map(|(entry, _)| entry.id.clone());
    let kept_count = total - split;
    (to_summarize, first_kept_id, kept_count)
}

fn collect_non_system_entries<'a>(
    slice: &[&'a SessionEntry],
    out: &mut Vec<(&'a SessionEntry, &'a Message)>,
) {
    for entry in slice {
        if let EntryPayload::Message { message } = &entry.payload
            && message.role != Role::System
        {
            out.push((entry, message));
        }
    }
}

fn render_transcript(messages: &[Message]) -> String {
    let mut out = String::new();
    for msg in messages {
        let label = match msg.role {
            Role::System => "SYSTEM",
            Role::User => "USER",
            Role::Assistant => "ASSISTANT",
            Role::Tool => "TOOL",
        };
        out.push_str(label);
        if let Some(tool_name) = &msg.tool_name {
            out.push('(');
            out.push_str(tool_name);
            out.push(')');
        }
        out.push_str(": ");

        let mut parts = Vec::new();
        for block in &msg.content {
            match block {
                ContentBlock::Text { text } if !text.is_empty() => parts.push(text.clone()),
                ContentBlock::Thinking { .. } => {}
                ContentBlock::ToolCall(call) => {
                    parts.push(format!("[tool_call {}({})]", call.name, call.arguments));
                }
                ContentBlock::Text { .. } => {}
            }
        }
        out.push_str(&parts.join("\n"));
        out.push_str("\n\n");
    }
    out
}
