use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream;
use ppi_core::{
    AgentConfig, AgentEvent, AgentLoop, AllowAllPolicy, ChatRequest, ContentBlock, CoreError,
    EventStream, LlmProvider, Message, ModelSpec, PolicyDecision, ProviderCompat, ProviderError,
    Role, StopReason, StreamEvent, Tool, ToolCall, ToolContext, ToolError, ToolOutput, ToolPolicy,
    ToolRegistry, ToolSpec, Usage,
};
use serde_json::json;
use tokio::sync::{Barrier, mpsc};
use tokio_util::sync::CancellationToken;

fn test_model() -> ModelSpec {
    ModelSpec {
        id: "test-model".to_string(),
        provider: "mock".to_string(),
        name: "Test Model".to_string(),
        context_window: 128_000,
        max_output_tokens: 4_096,
        supports_thinking: true,
        compat: ProviderCompat::deepseek_default(),
    }
}

fn test_config(max_turns: usize, parallel_tools: bool) -> AgentConfig {
    AgentConfig {
        model: test_model(),
        cwd: PathBuf::from("."),
        max_turns,
        parallel_tools,
        temperature: Some(0.0),
        max_tokens: Some(1024),
    }
}

struct ScriptedProvider {
    turns: Mutex<VecDeque<Vec<Result<StreamEvent, ProviderError>>>>,
    recorded: Mutex<Vec<ChatRequest>>,
    per_event_delay: Option<Duration>,
}

impl ScriptedProvider {
    fn new(turns: Vec<Vec<Result<StreamEvent, ProviderError>>>) -> Self {
        Self {
            turns: Mutex::new(turns.into()),
            recorded: Mutex::new(Vec::new()),
            per_event_delay: None,
        }
    }

    fn with_delay(mut self, delay: Duration) -> Self {
        self.per_event_delay = Some(delay);
        self
    }

    fn recorded_requests(&self) -> Vec<ChatRequest> {
        self.recorded.lock().unwrap().clone()
    }
}

#[async_trait]
impl LlmProvider for ScriptedProvider {
    fn id(&self) -> &str {
        "scripted"
    }

    async fn stream(
        &self,
        req: ChatRequest,
        _cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError> {
        self.recorded.lock().unwrap().push(req);
        let events = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| ProviderError::Stream("no scripted turn left".to_string()))?;

        if let Some(delay) = self.per_event_delay {
            let s = stream::unfold(events.into_iter(), move |mut iter| async move {
                let item = iter.next()?;
                tokio::time::sleep(delay).await;
                Some((item, iter))
            });
            Ok(Box::pin(s))
        } else {
            Ok(Box::pin(stream::iter(events)))
        }
    }
}

struct EchoTool {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for EchoTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "echo".to_string(),
            description: "Echo input text".to_string(),
            parameters: json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            }),
        }
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::InvalidArgs("missing required 'text' field".to_string()))?;
        Ok(ToolOutput::ok(format!("echo:{text}")))
    }
}

struct FailingTool;

#[async_trait]
impl Tool for FailingTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "fail".to_string(),
            description: "Always fails".to_string(),
            parameters: json!({"type": "object"}),
        }
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        _args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::Execution("boom".to_string()))
    }
}

struct BarrierTool {
    name: &'static str,
    barrier: Arc<Barrier>,
}

#[async_trait]
impl Tool for BarrierTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.to_string(),
            description: "Synchronizes concurrent callers".to_string(),
            parameters: json!({"type": "object"}),
        }
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        _args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        self.barrier.wait().await;
        Ok(ToolOutput::ok(format!("done:{}", self.name)))
    }
}

struct BlockingTool {
    started: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl Tool for BlockingTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "block".to_string(),
            description: "Waits until cancelled".to_string(),
            parameters: json!({"type": "object"}),
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        _args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        self.started.notify_one();
        ctx.cancel.cancelled().await;
        Err(ToolError::Cancelled)
    }
}

struct CustomPolicy {
    denied_tool: String,
}

#[async_trait]
impl ToolPolicy for CustomPolicy {
    async fn before_call(&self, name: &str, _args: &serde_json::Value) -> PolicyDecision {
        if name == self.denied_tool {
            PolicyDecision::Deny {
                reason: "blocked by security rule".to_string(),
            }
        } else {
            PolicyDecision::Allow
        }
    }

    async fn after_call(&self, _name: &str, mut output: ToolOutput) -> ToolOutput {
        output.content.push_str(" [audited]");
        output
    }
}

fn drain_events(rx: &mut mpsc::UnboundedReceiver<AgentEvent>) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    events
}

#[tokio::test]
async fn multi_turn_tool_call_and_streaming_assembly() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        // Turn 1: thinking + text + chunked tool call + Done + trailing Usage
        vec![
            Ok(StreamEvent::ThinkingDelta("Let me ".into())),
            Ok(StreamEvent::ThinkingDelta("call echo.".into())),
            Ok(StreamEvent::TextDelta("Calling tool...".into())),
            Ok(StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("call_1".into()),
                name: Some("echo".into()),
                arguments_delta: "{\"te".into(),
            }),
            Ok(StreamEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_delta: "xt\":\"hello\"}".into(),
            }),
            Ok(StreamEvent::Done(StopReason::ToolUse)),
            Ok(StreamEvent::Usage(Usage {
                input_tokens: 100,
                output_tokens: 25,
                cache_read_tokens: 40,
                cache_write_tokens: 0,
            })),
        ],
        // Turn 2: final answer
        vec![
            Ok(StreamEvent::TextDelta("Result: ".into())),
            Ok(StreamEvent::TextDelta("echo:hello".into())),
            Ok(StreamEvent::Usage(Usage {
                input_tokens: 140,
                output_tokens: 15,
                cache_read_tokens: 80,
                cache_write_tokens: 0,
            })),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ],
    ]));

    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool {
        calls: Arc::clone(&calls),
    }));

    let agent = AgentLoop::new(
        provider.clone(),
        registry,
        Arc::new(AllowAllPolicy),
        test_config(5, false),
    );

    let mut messages = vec![Message::system("sys"), Message::user("say hi")];
    let (tx, mut rx) = mpsc::unbounded_channel();
    let result = agent
        .run(&mut messages, tx, CancellationToken::new())
        .await
        .expect("run should succeed");

    assert_eq!(result.final_text, "Result: echo:hello");
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(result.turns, 2);
    assert_eq!(
        result.total_usage,
        Usage {
            input_tokens: 240,
            output_tokens: 40,
            cache_read_tokens: 120,
            cache_write_tokens: 0,
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Messages: system, user, assistant(thinking+text+tool_call), tool_result, assistant(text)
    assert_eq!(messages.len(), 5);
    assert_eq!(
        messages[2].thinking_content().as_deref(),
        Some("Let me call echo.")
    );
    assert_eq!(messages[2].text_content(), "Calling tool...");
    assert_eq!(messages[2].tool_calls().len(), 1);
    assert_eq!(messages[2].tool_calls()[0].id, "call_1");
    assert_eq!(messages[3].role, Role::Tool);
    assert_eq!(messages[3].tool_call_id.as_deref(), Some("call_1"));
    assert_eq!(messages[3].text_content(), "echo:hello");
    assert!(!messages[3].is_error);

    let events = drain_events(&mut rx);
    assert!(matches!(events.first(), Some(AgentEvent::AgentStart)));
    assert!(matches!(
        events.last(),
        Some(AgentEvent::AgentEnd {
            stop_reason: StopReason::Stop,
            ..
        })
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::ToolCallReady { call } if call.name == "echo"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::ToolExecEnd { id, name, output }
        if id == "call_1" && name == "echo" && output.content == "echo:hello" && !output.is_error
    )));
}

#[tokio::test]
async fn tool_error_unknown_tool_and_malformed_json_recover_cleanly() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        // Turn 1: malformed JSON + unknown tool + failing tool
        vec![
            Ok(StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("c_bad_json".into()),
                name: Some("echo".into()),
                arguments_delta: "{\"text\": ".into(),
            }),
            Ok(StreamEvent::ToolCallDelta {
                index: 1,
                id: Some("c_missing".into()),
                name: Some("nonexistent".into()),
                arguments_delta: "{}".into(),
            }),
            Ok(StreamEvent::ToolCallDelta {
                index: 2,
                id: Some("c_fail".into()),
                name: Some("fail".into()),
                arguments_delta: "{}".into(),
            }),
            Ok(StreamEvent::Done(StopReason::ToolUse)),
        ],
        // Turn 2: model sees all 3 error tool results and recovers
        vec![
            Ok(StreamEvent::TextDelta("Recovered from errors.".into())),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ],
    ]));

    let echo_calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool {
        calls: Arc::clone(&echo_calls),
    }));
    registry.register(Arc::new(FailingTool));

    let agent = AgentLoop::new(
        provider.clone(),
        registry,
        Arc::new(AllowAllPolicy),
        test_config(5, false),
    );

    let mut messages = vec![Message::user("try tools")];
    let (tx, _rx) = mpsc::unbounded_channel();
    let result = agent
        .run(&mut messages, tx, CancellationToken::new())
        .await
        .expect("agent should recover from tool errors");

    assert_eq!(result.final_text, "Recovered from errors.");
    assert_eq!(result.turns, 2);
    assert_eq!(echo_calls.load(Ordering::SeqCst), 0);

    let tool_results: Vec<&Message> = messages.iter().filter(|m| m.role == Role::Tool).collect();
    assert_eq!(tool_results.len(), 3);
    assert!(tool_results[0].is_error);
    assert!(tool_results[0].text_content().contains("Malformed JSON"));
    assert!(tool_results[1].is_error);
    assert!(tool_results[1].text_content().contains("Tool not found"));
    assert!(tool_results[2].is_error);
    assert!(tool_results[2].text_content().contains("boom"));
}

#[tokio::test]
async fn policy_denies_blocked_tool_and_transforms_allowed_output() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        vec![
            Ok(StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("c1".into()),
                name: Some("fail".into()),
                arguments_delta: "{}".into(),
            }),
            Ok(StreamEvent::ToolCallDelta {
                index: 1,
                id: Some("c2".into()),
                name: Some("echo".into()),
                arguments_delta: "{\"text\":\"ok\"}".into(),
            }),
            Ok(StreamEvent::Done(StopReason::ToolUse)),
        ],
        vec![
            Ok(StreamEvent::TextDelta("Done".into())),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ],
    ]));

    let echo_calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(FailingTool));
    registry.register(Arc::new(EchoTool {
        calls: Arc::clone(&echo_calls),
    }));

    let policy = Arc::new(CustomPolicy {
        denied_tool: "fail".to_string(),
    });
    let agent = AgentLoop::new(provider, registry, policy, test_config(5, false));

    let mut messages = vec![Message::user("run both")];
    let (tx, _rx) = mpsc::unbounded_channel();
    let result = agent
        .run(&mut messages, tx, CancellationToken::new())
        .await
        .expect("run should complete");

    assert_eq!(result.final_text, "Done");
    assert_eq!(echo_calls.load(Ordering::SeqCst), 1);

    let tool_results: Vec<&Message> = messages.iter().filter(|m| m.role == Role::Tool).collect();
    assert_eq!(tool_results.len(), 2);
    assert!(tool_results[0].is_error);
    assert!(
        tool_results[0]
            .text_content()
            .contains("blocked by security rule")
    );
    assert!(!tool_results[1].is_error);
    assert_eq!(tool_results[1].text_content(), "echo:ok [audited]");
}

#[tokio::test]
async fn parallel_tools_execute_concurrently_and_preserve_order() {
    let barrier = Arc::new(Barrier::new(2));
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(BarrierTool {
        name: "t1",
        barrier: Arc::clone(&barrier),
    }));
    registry.register(Arc::new(BarrierTool {
        name: "t2",
        barrier: Arc::clone(&barrier),
    }));

    let provider = Arc::new(ScriptedProvider::new(vec![
        vec![
            Ok(StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("id1".into()),
                name: Some("t1".into()),
                arguments_delta: "{}".into(),
            }),
            Ok(StreamEvent::ToolCallDelta {
                index: 1,
                id: Some("id2".into()),
                name: Some("t2".into()),
                arguments_delta: "{}".into(),
            }),
            Ok(StreamEvent::Done(StopReason::ToolUse)),
        ],
        vec![
            Ok(StreamEvent::TextDelta("both finished".into())),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ],
    ]));

    let agent = AgentLoop::new(
        provider,
        registry,
        Arc::new(AllowAllPolicy),
        test_config(5, true),
    );

    let mut messages = vec![Message::user("parallel")];
    let (tx, _rx) = mpsc::unbounded_channel();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        agent.run(&mut messages, tx, CancellationToken::new()),
    )
    .await
    .expect("parallel tools must not deadlock on barrier")
    .expect("run should succeed");

    assert_eq!(result.final_text, "both finished");
    let tool_results: Vec<&Message> = messages.iter().filter(|m| m.role == Role::Tool).collect();
    assert_eq!(tool_results.len(), 2);
    assert_eq!(tool_results[0].tool_call_id.as_deref(), Some("id1"));
    assert_eq!(tool_results[0].text_content(), "done:t1");
    assert_eq!(tool_results[1].tool_call_id.as_deref(), Some("id2"));
    assert_eq!(tool_results[1].text_content(), "done:t2");
}

#[tokio::test]
async fn cancellation_stops_stream_and_tool_execution() {
    // 1. Pre-cancelled token
    let provider = Arc::new(ScriptedProvider::new(vec![]));
    let agent = AgentLoop::new(
        provider,
        ToolRegistry::new(),
        Arc::new(AllowAllPolicy),
        test_config(5, false),
    );
    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut messages = vec![Message::user("hi")];
    let (tx, mut rx) = mpsc::unbounded_channel();
    let err = agent.run(&mut messages, tx, cancel).await.unwrap_err();
    assert!(matches!(err, CoreError::Cancelled));
    let events = drain_events(&mut rx);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::AgentEnd {
            stop_reason: StopReason::Aborted,
            ..
        })
    ));

    // 2. Cancel mid-stream
    let slow_provider = Arc::new(
        ScriptedProvider::new(vec![vec![
            Ok(StreamEvent::TextDelta("a".into())),
            Ok(StreamEvent::TextDelta("b".into())),
            Ok(StreamEvent::TextDelta("c".into())),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ]])
        .with_delay(Duration::from_millis(80)),
    );
    let agent = AgentLoop::new(
        slow_provider,
        ToolRegistry::new(),
        Arc::new(AllowAllPolicy),
        test_config(5, false),
    );
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel_clone.cancel();
    });
    let mut messages = vec![Message::user("slow")];
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = agent.run(&mut messages, tx, cancel).await.unwrap_err();
    assert!(matches!(err, CoreError::Cancelled));

    // 3. Cancel mid-tool execution
    let started = Arc::new(tokio::sync::Notify::new());
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(BlockingTool {
        started: Arc::clone(&started),
    }));
    let provider = Arc::new(ScriptedProvider::new(vec![vec![
        Ok(StreamEvent::ToolCallDelta {
            index: 0,
            id: Some("blk".into()),
            name: Some("block".into()),
            arguments_delta: "{}".into(),
        }),
        Ok(StreamEvent::Done(StopReason::ToolUse)),
    ]]));
    let agent = AgentLoop::new(
        provider,
        registry,
        Arc::new(AllowAllPolicy),
        test_config(5, false),
    );
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();
    tokio::spawn(async move {
        started.notified().await;
        cancel_clone.cancel();
    });
    let mut messages = vec![Message::user("block")];
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = agent.run(&mut messages, tx, cancel).await.unwrap_err();
    assert!(matches!(err, CoreError::Cancelled));
}

#[tokio::test]
async fn steer_injects_after_current_turn_and_follow_up_waits_for_idle() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        // Turn 1: requests a tool call
        vec![
            Ok(StreamEvent::ToolCallDelta {
                index: 0,
                id: Some("c1".into()),
                name: Some("echo".into()),
                arguments_delta: "{\"text\":\"v1\"}".into(),
            }),
            Ok(StreamEvent::Done(StopReason::ToolUse)),
        ],
        // Turn 2: responds to tool result + steering message (no tool calls)
        vec![
            Ok(StreamEvent::TextDelta("steered answer".into())),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ],
        // Turn 3: responds to drained follow-up message
        vec![
            Ok(StreamEvent::TextDelta("follow-up answer".into())),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ],
    ]));

    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool {
        calls: Arc::new(AtomicUsize::new(0)),
    }));

    let agent = AgentLoop::new(
        provider.clone(),
        registry,
        Arc::new(AllowAllPolicy),
        test_config(6, false),
    );

    agent.steer("focus on brevity");
    agent.follow_up("now summarize");

    let mut messages = vec![Message::user("initial")];
    let (tx, _rx) = mpsc::unbounded_channel();
    let result = agent
        .run(&mut messages, tx, CancellationToken::new())
        .await
        .expect("run should finish after follow-up");

    assert_eq!(result.turns, 3);
    assert_eq!(result.final_text, "follow-up answer");

    let requests = provider.recorded_requests();
    assert_eq!(requests.len(), 3);

    // Turn 2 must have seen tool result + steer, NOT follow_up yet.
    let turn2_msgs = &requests[1].messages;
    assert!(
        turn2_msgs
            .iter()
            .any(|m| m.role == Role::User && m.text_content() == "focus on brevity")
    );
    assert!(
        !turn2_msgs
            .iter()
            .any(|m| m.role == Role::User && m.text_content() == "now summarize")
    );

    // Turn 3 must have received the drained follow_up message.
    let turn3_msgs = &requests[2].messages;
    assert_eq!(
        turn3_msgs.last().map(Message::text_content).as_deref(),
        Some("now summarize")
    );
}

#[tokio::test]
async fn max_turns_guard_terminates_infinite_tool_loop() {
    let looping_turn = vec![
        Ok(StreamEvent::ToolCallDelta {
            index: 0,
            id: Some("loop".into()),
            name: Some("echo".into()),
            arguments_delta: "{\"text\":\"again\"}".into(),
        }),
        Ok(StreamEvent::Done(StopReason::ToolUse)),
    ];

    let provider = Arc::new(ScriptedProvider::new(vec![
        looping_turn.clone(),
        looping_turn.clone(),
        looping_turn,
    ]));

    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool {
        calls: Arc::new(AtomicUsize::new(0)),
    }));

    let agent = AgentLoop::new(
        provider,
        registry,
        Arc::new(AllowAllPolicy),
        test_config(2, false),
    );

    let mut messages = vec![Message::user("loop forever")];
    let (tx, mut rx) = mpsc::unbounded_channel();
    let err = agent
        .run(&mut messages, tx, CancellationToken::new())
        .await
        .unwrap_err();

    assert!(matches!(err, CoreError::MaxTurnsReached(2)));
    let events = drain_events(&mut rx);
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Error { .. })));
    assert!(matches!(
        events.last(),
        Some(AgentEvent::AgentEnd {
            stop_reason: StopReason::Error,
            ..
        })
    ));
}

#[test]
fn types_serde_and_registry_filtering() {
    let block = ContentBlock::ToolCall(ToolCall {
        id: "call_1".into(),
        name: "read".into(),
        arguments: json!({"path": "Cargo.toml"}),
    });
    let serialized = serde_json::to_value(&block).unwrap();
    assert_eq!(serialized["type"], "tool_call");
    assert_eq!(serialized["id"], "call_1");
    let roundtrip: ContentBlock = serde_json::from_value(serialized).unwrap();
    assert_eq!(roundtrip, block);

    let event = AgentEvent::TextDelta {
        delta: "hello".into(),
    };
    let ev_json = serde_json::to_value(&event).unwrap();
    assert_eq!(ev_json["type"], "text_delta");
    assert_eq!(ev_json["delta"], "hello");

    let mut reg = ToolRegistry::new();
    reg.register(Arc::new(EchoTool {
        calls: Arc::new(AtomicUsize::new(0)),
    }));
    reg.register(Arc::new(FailingTool));
    assert_eq!(reg.names(), vec!["echo".to_string(), "fail".to_string()]);

    let filtered = reg.filter_by_names(&["fail".to_string()]);
    assert_eq!(filtered.names(), vec!["fail".to_string()]);
    assert!(filtered.get("echo").is_none());
    assert!(filtered.get("fail").is_some());
}
