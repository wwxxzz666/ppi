use serde::{Deserialize, Serialize};

use crate::types::{Message, StopReason, ToolCall, ToolOutput, Usage};

/// Structured lifecycle events emitted during [`crate::AgentLoop::run`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    AgentStart,
    TurnStart {
        turn: usize,
    },
    ThinkingDelta {
        delta: String,
    },
    TextDelta {
        delta: String,
    },
    ToolCallReady {
        call: ToolCall,
    },
    MessageEnd {
        message: Message,
        stop_reason: StopReason,
        usage: Usage,
    },
    ToolExecStart {
        id: String,
        name: String,
        arguments: serde_json::Value,
    },
    ToolExecEnd {
        id: String,
        name: String,
        output: ToolOutput,
    },
    TurnEnd {
        turn: usize,
    },
    AgentEnd {
        total_usage: Usage,
        stop_reason: StopReason,
    },
    Error {
        message: String,
    },
}
