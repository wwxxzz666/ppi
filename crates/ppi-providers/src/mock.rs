use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use ppi_core::{
    ChatRequest, EventStream, LlmProvider, ProviderError, StopReason, StreamEvent, ToolCall, Usage,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// A single scripted LLM response turn for [`MockProvider`].
#[derive(Debug)]
pub struct MockTurn {
    pub events: Vec<Result<StreamEvent, ProviderError>>,
}

impl MockTurn {
    /// Creates a turn from explicit raw stream events.
    pub fn with_events(events: Vec<Result<StreamEvent, ProviderError>>) -> Self {
        Self { events }
    }

    /// Creates a simple text-only turn ending with `StopReason::Stop`.
    pub fn text(text: &str) -> Self {
        let mut events = Vec::new();
        if !text.is_empty() {
            events.push(Ok(StreamEvent::TextDelta(text.to_string())));
        }
        events.push(Ok(StreamEvent::Done(StopReason::Stop)));
        Self { events }
    }

    /// Creates a turn emitting reasoning text followed by response text.
    pub fn thinking_and_text(thinking: &str, text: &str) -> Self {
        let mut events = Vec::new();
        if !thinking.is_empty() {
            events.push(Ok(StreamEvent::ThinkingDelta(thinking.to_string())));
        }
        if !text.is_empty() {
            events.push(Ok(StreamEvent::TextDelta(text.to_string())));
        }
        events.push(Ok(StreamEvent::Done(StopReason::Stop)));
        Self { events }
    }

    /// Creates a turn emitting one or more tool calls and ending with `StopReason::ToolUse`.
    pub fn tool_calls(calls: Vec<ToolCall>) -> Self {
        let mut events = Vec::with_capacity(calls.len() + 1);
        for (index, call) in calls.into_iter().enumerate() {
            let arguments_delta = match &call.arguments {
                Value::String(raw) => raw.clone(),
                other => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
            };
            events.push(Ok(StreamEvent::ToolCallDelta {
                index,
                id: Some(call.id),
                name: Some(call.name),
                arguments_delta,
            }));
        }
        events.push(Ok(StreamEvent::Done(StopReason::ToolUse)));
        Self { events }
    }

    /// Inserts a `StreamEvent::Usage` event immediately before the trailing `Done` event (if any).
    pub fn with_usage(mut self, usage: Usage) -> Self {
        let insert_idx = self
            .events
            .iter()
            .position(|ev| matches!(ev, Ok(StreamEvent::Done(_))))
            .unwrap_or(self.events.len());
        self.events.insert(insert_idx, Ok(StreamEvent::Usage(usage)));
        self
    }
}

/// Deterministic offline [`LlmProvider`] for unit and E2E tests.
#[derive(Debug)]
pub struct MockProvider {
    id: String,
    turns: Mutex<VecDeque<MockTurn>>,
    recorded: Mutex<Vec<ChatRequest>>,
}

impl MockProvider {
    pub fn new(turns: Vec<MockTurn>) -> Self {
        Self {
            id: "mock".to_string(),
            turns: Mutex::new(VecDeque::from(turns)),
            recorded: Mutex::new(Vec::new()),
        }
    }

    /// Returns a snapshot of all [`ChatRequest`]s sent to this provider so far.
    pub fn recorded_requests(&self) -> Vec<ChatRequest> {
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl LlmProvider for MockProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError> {
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(req);

        let turn = self
            .turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .ok_or_else(|| {
                ProviderError::InvalidConfig("MockProvider has no more scripted turns".to_string())
            })?;

        let stream = futures::stream::unfold(
            (VecDeque::from(turn.events), cancel, false),
            |(mut events, cancel, mut finished)| async move {
                if finished {
                    return None;
                }
                if cancel.is_cancelled() {
                    finished = true;
                    return Some((
                        Ok(StreamEvent::Done(StopReason::Aborted)),
                        (events, cancel, finished),
                    ));
                }
                events.pop_front().map(|item| (item, (events, cancel, finished)))
            },
        );

        Ok(Box::pin(stream))
    }
}
