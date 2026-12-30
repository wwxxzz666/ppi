use std::collections::BTreeMap;

use tokio::sync::mpsc;
use uuid::Uuid;

use crate::event::AgentEvent;
use crate::provider::StreamEvent;
use crate::types::{ContentBlock, Message, StopReason, ToolCall, Usage};

/// A finalized tool call assembled from streaming deltas, along with any JSON parse error.
#[derive(Debug, Clone)]
pub(crate) struct AssembledToolCall {
    pub call: ToolCall,
    pub parse_error: Option<String>,
}

/// Completed output of a single model turn stream.
#[derive(Debug)]
pub(crate) struct AssembledTurn {
    pub message: Message,
    pub tool_calls: Vec<AssembledToolCall>,
    pub stop_reason: StopReason,
    pub usage: Usage,
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: Option<String>,
    name: String,
    arguments_raw: String,
}

/// Incremental assembler turning [`StreamEvent`] items into a complete assistant [`Message`].
#[derive(Debug, Default)]
pub(crate) struct StreamAssembler {
    thinking: String,
    text: String,
    tool_calls: BTreeMap<usize, PartialToolCall>,
    usage: Usage,
    stop_reason: Option<StopReason>,
}

impl StreamAssembler {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn push(&mut self, event: StreamEvent, event_tx: &mpsc::UnboundedSender<AgentEvent>) {
        match event {
            StreamEvent::ThinkingDelta(delta) => {
                if !delta.is_empty() {
                    self.thinking.push_str(&delta);
                    let _ = event_tx.send(AgentEvent::ThinkingDelta { delta });
                }
            }
            StreamEvent::TextDelta(delta) => {
                if !delta.is_empty() {
                    self.text.push_str(&delta);
                    let _ = event_tx.send(AgentEvent::TextDelta { delta });
                }
            }
            StreamEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                let entry = self.tool_calls.entry(index).or_default();
                if let Some(call_id) = id
                    && !call_id.is_empty()
                {
                    entry.id = Some(call_id);
                }
                if let Some(tool_name) = name
                    && !tool_name.is_empty()
                {
                    entry.name.push_str(&tool_name);
                }
                if !arguments_delta.is_empty() {
                    entry.arguments_raw.push_str(&arguments_delta);
                }
            }
            StreamEvent::Usage(usage) => {
                self.usage += usage;
            }
            StreamEvent::Done(reason) => {
                self.stop_reason = Some(reason);
            }
        }
    }

    pub(crate) fn finish(self, event_tx: &mpsc::UnboundedSender<AgentEvent>) -> AssembledTurn {
        let mut blocks = Vec::new();
        if !self.thinking.is_empty() {
            blocks.push(ContentBlock::Thinking {
                text: self.thinking,
            });
        }
        if !self.text.is_empty() {
            blocks.push(ContentBlock::Text { text: self.text });
        }

        let mut assembled_calls = Vec::with_capacity(self.tool_calls.len());
        for partial in self.tool_calls.into_values() {
            let id = partial
                .id
                .unwrap_or_else(|| format!("call_{}", Uuid::new_v4().simple()));
            let name = partial.name;
            let raw = partial.arguments_raw;

            let (arguments, parse_error) = if name.is_empty() {
                (
                    serde_json::json!({}),
                    Some("Tool call missing tool name".to_string()),
                )
            } else if raw.trim().is_empty() {
                (serde_json::json!({}), None)
            } else {
                match serde_json::from_str::<serde_json::Value>(&raw) {
                    Ok(val) => (val, None),
                    Err(err) => (
                        serde_json::json!({}),
                        Some(format!(
                            "Malformed JSON arguments for tool '{name}': {err} (raw: {raw})"
                        )),
                    ),
                }
            };

            let call = ToolCall {
                id,
                name,
                arguments,
            };
            let _ = event_tx.send(AgentEvent::ToolCallReady { call: call.clone() });
            blocks.push(ContentBlock::ToolCall(call.clone()));
            assembled_calls.push(AssembledToolCall { call, parse_error });
        }

        let default_stop = if assembled_calls.is_empty() {
            StopReason::Stop
        } else {
            StopReason::ToolUse
        };
        let stop_reason = self.stop_reason.unwrap_or(default_stop);

        AssembledTurn {
            message: Message::assistant(blocks),
            tool_calls: assembled_calls,
            stop_reason,
            usage: self.usage,
        }
    }
}
