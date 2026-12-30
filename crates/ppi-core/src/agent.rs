use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::StreamExt;
use futures::future::join_all;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::error::{CoreError, ToolError};
use crate::event::AgentEvent;
use crate::provider::{ChatRequest, LlmProvider, ModelSpec};
use crate::stream_assembler::{AssembledToolCall, AssembledTurn, StreamAssembler};
use crate::tool::{PolicyDecision, ToolContext, ToolPolicy, ToolRegistry};
use crate::types::{Message, StopReason, ToolOutput, Usage};

/// Runtime configuration for [`AgentLoop`].
#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub model: ModelSpec,
    pub cwd: PathBuf,
    pub max_turns: usize,
    pub parallel_tools: bool,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
}

/// Summary returned when [`AgentLoop::run`] completes normally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRunResult {
    pub final_text: String,
    pub stop_reason: StopReason,
    pub total_usage: Usage,
    pub turns: usize,
}

/// Provider- and UI-agnostic multi-turn agent loop.
pub struct AgentLoop {
    provider: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
    policy: Arc<dyn ToolPolicy>,
    config: AgentConfig,
    steer_queue: Mutex<VecDeque<String>>,
    follow_up_queue: Mutex<VecDeque<String>>,
}

impl AgentLoop {
    /// Construct a new agent loop with injected provider, tools, policy, and config.
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        tools: ToolRegistry,
        policy: Arc<dyn ToolPolicy>,
        config: AgentConfig,
    ) -> Self {
        Self {
            provider,
            tools,
            policy,
            config,
            steer_queue: Mutex::new(VecDeque::new()),
            follow_up_queue: Mutex::new(VecDeque::new()),
        }
    }

    /// Queue a steering message injected immediately after the current turn completes.
    pub fn steer(&self, message: impl Into<String>) {
        let mut queue = self
            .steer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push_back(message.into());
    }

    /// Queue a follow-up message drained once the agent completes a turn with no tool calls.
    pub fn follow_up(&self, message: impl Into<String>) {
        let mut queue = self
            .follow_up_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push_back(message.into());
    }

    /// Run the multi-turn agent loop, mutating `messages` in place and streaming [`AgentEvent`]s.
    pub async fn run(
        &self,
        messages: &mut Vec<Message>,
        event_tx: mpsc::UnboundedSender<AgentEvent>,
        cancel: CancellationToken,
    ) -> Result<AgentRunResult, CoreError> {
        let _ = event_tx.send(AgentEvent::AgentStart);

        let mut total_usage = Usage::default();
        let mut turns = 0usize;

        loop {
            if cancel.is_cancelled() {
                let _ = event_tx.send(AgentEvent::AgentEnd {
                    total_usage,
                    stop_reason: StopReason::Aborted,
                });
                return Err(CoreError::Cancelled);
            }

            if turns >= self.config.max_turns {
                let msg = format!("max turns reached ({})", self.config.max_turns);
                let _ = event_tx.send(AgentEvent::Error { message: msg });
                let _ = event_tx.send(AgentEvent::AgentEnd {
                    total_usage,
                    stop_reason: StopReason::Error,
                });
                return Err(CoreError::MaxTurnsReached(self.config.max_turns));
            }

            turns += 1;
            debug!(turn = turns, provider = self.provider.id(), "starting turn");
            let _ = event_tx.send(AgentEvent::TurnStart { turn: turns });

            let assembled = match self.stream_turn(messages, &event_tx, &cancel).await {
                Ok(turn) => turn,
                Err(err) => {
                    let stop_reason = self.report_turn_error(&err, turns, &event_tx);
                    let _ = event_tx.send(AgentEvent::AgentEnd {
                        total_usage,
                        stop_reason,
                    });
                    return Err(err);
                }
            };

            total_usage += assembled.usage;
            let final_text = assembled.message.text_content();
            let stop_reason = assembled.stop_reason;

            messages.push(assembled.message.clone());
            let _ = event_tx.send(AgentEvent::MessageEnd {
                message: assembled.message,
                stop_reason,
                usage: assembled.usage,
            });

            let had_tool_calls = !assembled.tool_calls.is_empty();
            if had_tool_calls {
                match self
                    .execute_tool_calls(&assembled.tool_calls, &event_tx, &cancel)
                    .await
                {
                    Ok(tool_messages) => messages.extend(tool_messages),
                    Err(err) => {
                        let stop_reason = self.report_turn_error(&err, turns, &event_tx);
                        let _ = event_tx.send(AgentEvent::AgentEnd {
                            total_usage,
                            stop_reason,
                        });
                        return Err(err);
                    }
                }
            }

            let _ = event_tx.send(AgentEvent::TurnEnd { turn: turns });

            let steered = self.drain_queue(&self.steer_queue, messages);
            if had_tool_calls || steered || self.drain_queue(&self.follow_up_queue, messages) {
                continue;
            }

            let _ = event_tx.send(AgentEvent::AgentEnd {
                total_usage,
                stop_reason,
            });
            return Ok(AgentRunResult {
                final_text,
                stop_reason,
                total_usage,
                turns,
            });
        }
    }

    async fn stream_turn(
        &self,
        messages: &[Message],
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
        cancel: &CancellationToken,
    ) -> Result<AssembledTurn, CoreError> {
        let req = ChatRequest {
            model: self.config.model.clone(),
            messages: messages.to_vec(),
            tools: self.tools.specs(),
            temperature: self.config.temperature,
            max_tokens: self.config.max_tokens,
        };

        let mut stream = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CoreError::Cancelled),
            res = self.provider.stream(req, cancel.clone()) => res?,
        };

        let mut assembler = StreamAssembler::new();
        loop {
            let next_item = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(CoreError::Cancelled),
                item = stream.next() => item,
            };

            match next_item {
                Some(Ok(event)) => assembler.push(event, event_tx),
                Some(Err(err)) => return Err(CoreError::Provider(err)),
                None => break,
            }
        }

        Ok(assembler.finish(event_tx))
    }

    async fn execute_tool_calls(
        &self,
        calls: &[AssembledToolCall],
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Message>, CoreError> {
        if self.config.parallel_tools && calls.len() > 1 {
            let futures = calls
                .iter()
                .map(|call| self.execute_single_tool(call, event_tx, cancel));
            let results = join_all(futures).await;
            results.into_iter().collect()
        } else {
            let mut results = Vec::with_capacity(calls.len());
            for call in calls {
                results.push(self.execute_single_tool(call, event_tx, cancel).await?);
            }
            Ok(results)
        }
    }

    async fn execute_single_tool(
        &self,
        assembled: &AssembledToolCall,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
        cancel: &CancellationToken,
    ) -> Result<Message, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }

        let call = &assembled.call;
        let _ = event_tx.send(AgentEvent::ToolExecStart {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });

        let output = if let Some(parse_err) = &assembled.parse_error {
            warn!(tool = %call.name, error = %parse_err, "malformed tool arguments");
            ToolOutput::error(parse_err.clone())
        } else {
            match self.policy.before_call(&call.name, &call.arguments).await {
                PolicyDecision::Deny { reason } => {
                    debug!(tool = %call.name, %reason, "tool call denied by policy");
                    ToolOutput::error(format!("Tool call denied by policy: {reason}"))
                }
                PolicyDecision::Allow => {
                    let raw_output = match self.tools.get(&call.name) {
                        None => ToolOutput::error(format!("Tool not found: {}", call.name)),
                        Some(tool) => {
                            let ctx = ToolContext {
                                cwd: self.config.cwd.clone(),
                                cancel: cancel.clone(),
                            };
                            let exec_result = tokio::select! {
                                biased;
                                () = cancel.cancelled() => Err(ToolError::Cancelled),
                                res = tool.execute(&ctx, call.arguments.clone()) => res,
                            };
                            match exec_result {
                                Ok(out) => out,
                                Err(ToolError::Cancelled) => return Err(CoreError::Cancelled),
                                Err(err) => ToolOutput::error(err.to_string()),
                            }
                        }
                    };
                    self.policy.after_call(&call.name, raw_output).await
                }
            }
        };

        let _ = event_tx.send(AgentEvent::ToolExecEnd {
            id: call.id.clone(),
            name: call.name.clone(),
            output: output.clone(),
        });

        Ok(Message::tool_result(
            call.id.clone(),
            call.name.clone(),
            output.content,
            output.is_error,
        ))
    }

    fn drain_queue(&self, queue: &Mutex<VecDeque<String>>, messages: &mut Vec<Message>) -> bool {
        let mut guard = queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let had_items = !guard.is_empty();
        while let Some(text) = guard.pop_front() {
            messages.push(Message::user(text));
        }
        had_items
    }

    fn report_turn_error(
        &self,
        err: &CoreError,
        turn: usize,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
    ) -> StopReason {
        let stop_reason = match err {
            CoreError::Cancelled => StopReason::Aborted,
            _ => {
                let _ = event_tx.send(AgentEvent::Error {
                    message: err.to_string(),
                });
                StopReason::Error
            }
        };
        let _ = event_tx.send(AgentEvent::TurnEnd { turn });
        stop_reason
    }
}
