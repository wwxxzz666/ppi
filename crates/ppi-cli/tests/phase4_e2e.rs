use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use clap::Parser;
use futures::stream;
use ppi_cli::args::CliArgs;
use ppi_cli::commands::{CommandOutcome, ReplContext, dispatch_command};
use ppi_cli::modes::json::run_json;
use ppi_cli::modes::print::run_print_with_session;
use ppi_cli::modes::repl::run_repl_io;
use ppi_cli::modes::rpc::run_rpc_io;
use ppi_cli::open_or_create_session;
use ppi_cli::prompt::build_system_prompt;
use ppi_cli::skills::discover_skills;
use ppi_core::{
    AgentConfig, AgentEvent, ChatRequest, EventStream, LlmProvider, ModelSpec, ProviderCompat,
    ProviderError, StopReason, StreamEvent, ToolCall, ToolRegistry, Usage,
};
use ppi_providers::{Catalog, MockProvider, MockTurn, ResolvedModel};
use ppi_session::Session;
use ppi_tools::{ShellKind, ToolsConfig, default_registry};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn test_model() -> ModelSpec {
    ModelSpec {
        id: "mock-model".to_string(),
        provider: "mock".to_string(),
        name: "Mock Model".to_string(),
        context_window: 128_000,
        max_output_tokens: 4_096,
        supports_thinking: true,
        compat: ProviderCompat::deepseek_default(),
    }
}

fn test_agent_config(cwd: &Path) -> AgentConfig {
    AgentConfig {
        model: test_model(),
        cwd: cwd.to_path_buf(),
        max_turns: 8,
        parallel_tools: false,
        temperature: None,
        max_tokens: None,
    }
}

fn make_repl_context(
    cwd: &Path,
    home: &Path,
    provider: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
    session: Option<Session>,
) -> ReplContext {
    let catalog = Catalog::builtin();
    let resolved = ResolvedModel {
        model: test_model(),
        base_url: "https://mock.local/v1".to_string(),
        api_key_env: "MOCK_API_KEY".to_string(),
        requires_api_key: true,
    };
    let factory_provider = Arc::clone(&provider);
    let skills = discover_skills(cwd, Some(home));

    ReplContext {
        session,
        ephemeral_messages: Vec::new(),
        catalog,
        resolved,
        provider,
        provider_factory: Arc::new(move |_, _, _| Ok(Arc::clone(&factory_provider))),
        provider_store: ppi_providers::ProviderStore::default(),
        auth_store: ppi_cli::auth::AuthStore::default(),
        has_api_key: true,
        base_url_override: None,
        api_key_override: None,
        tools,
        skills,
        context_docs: Vec::new(),
        total_usage: Usage::default(),
        show_thinking: false,
        cwd: cwd.to_path_buf(),
        ppi_home: Some(home.to_path_buf()),
        shell: ShellKind::Auto,
        max_turns: 8,
        temperature: None,
        max_tokens: None,
    }
}

/// Deterministic provider that signals when turn 1 starts and waits for either
/// `release` or `cancel`, enabling non-flaky tests of mid-turn `abort` and `steer`.
struct GatedProvider {
    started: Arc<Notify>,
    release: Arc<Notify>,
    calls: AtomicUsize,
    recorded: Mutex<Vec<ChatRequest>>,
}

#[async_trait]
impl LlmProvider for GatedProvider {
    fn id(&self) -> &str {
        "gated-mock"
    }

    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError> {
        self.recorded.lock().unwrap().push(req);
        let turn = self.calls.fetch_add(1, Ordering::SeqCst);
        if turn == 0 {
            self.started.notify_one();
            tokio::select! {
                () = cancel.cancelled() => {
                    return Err(ProviderError::Stream("cancelled".to_string()));
                }
                () = self.release.notified() => {}
            }
            let events = vec![
                Ok(StreamEvent::TextDelta("turn-1-done".to_string())),
                Ok(StreamEvent::Done(StopReason::Stop)),
            ];
            return Ok(Box::pin(stream::iter(events)));
        }

        let events = vec![
            Ok(StreamEvent::TextDelta("turn-2-steered".to_string())),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ];
        Ok(Box::pin(stream::iter(events)))
    }
}

#[test]
fn skill_discovery_precedence_and_system_prompt_injection() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("project");

    // Global skill (lowest precedence)
    let global_shared = home.join("skills").join("shared-skill");
    let global_only = home.join("skills").join("global-only");
    fs::create_dir_all(&global_shared).unwrap();
    fs::create_dir_all(&global_only).unwrap();
    fs::write(
        global_shared.join("SKILL.md"),
        "---\nname: shared-skill\ndescription: Global version\n---\n# Body\n",
    )
    .unwrap();
    fs::write(
        global_only.join("SKILL.md"),
        "---\nname: global-only\ndescription: \"Only in ppi_home\"\n---\n# Body\n",
    )
    .unwrap();

    // .agents/skills (middle precedence)
    let agents_shared = cwd.join(".agents").join("skills").join("shared-skill");
    let agents_only = cwd.join(".agents").join("skills").join("agents-only");
    fs::create_dir_all(&agents_shared).unwrap();
    fs::create_dir_all(&agents_only).unwrap();
    fs::write(
        agents_shared.join("SKILL.md"),
        "---\nname: shared-skill\ndescription: Agents version\n---\n# Body\n",
    )
    .unwrap();
    fs::write(
        agents_only.join("SKILL.md"),
        "---\nname: agents-only\ndescription: From .agents/skills\n---\n",
    )
    .unwrap();

    // .ppi/skills (innermost / highest precedence)
    let local_shared = cwd.join(".ppi").join("skills").join("shared-skill");
    fs::create_dir_all(&local_shared).unwrap();
    fs::write(
        local_shared.join("SKILL.md"),
        "---\nname: shared-skill\ndescription: Local project override\n---\n# Body\n",
    )
    .unwrap();

    let skills = discover_skills(&cwd, Some(&home));
    assert_eq!(skills.len(), 3);

    let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["agents-only", "global-only", "shared-skill"]);

    let shared = skills.iter().find(|s| s.name == "shared-skill").unwrap();
    assert_eq!(shared.description, "Local project override");
    assert_eq!(shared.path, local_shared.join("SKILL.md"));

    let prompt = build_system_prompt(&cwd, ShellKind::Auto, &ToolRegistry::new(), &[], &skills);
    assert!(prompt.contains("<skills>"));
    assert!(prompt.contains("shared-skill: Local project override"));
    assert!(prompt.contains("global-only: Only in ppi_home"));
    assert!(prompt.contains("agents-only: From .agents/skills"));
    assert!(prompt.contains("`read`"));
    assert!(prompt.contains("</skills>"));
}

#[tokio::test]
async fn session_persistence_and_continue_across_turns() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("repo");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    // Turn 1: create default session and run print mode
    let args1 = CliArgs::parse_from(["ppi", "-p", "Remember token ZEBRA-99"]);
    let mut sess1 = open_or_create_session(&args1, Some(&home), &cwd).unwrap();
    assert!(sess1.is_some());
    let sess1_id = sess1.as_ref().unwrap().id().to_string();

    let provider1 = Arc::new(MockProvider::new(vec![MockTurn::text(
        "Got it, remembered ZEBRA-99.",
    )]));
    let mut out = Vec::new();
    let mut err = Vec::new();
    run_print_with_session(
        provider1,
        ToolRegistry::new(),
        test_agent_config(&cwd),
        "System".to_string(),
        "Remember token ZEBRA-99".to_string(),
        false,
        &mut sess1,
        &mut out,
        &mut err,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    // Turn 2: `-c` continues the latest session for cwd
    let args2 = CliArgs::parse_from(["ppi", "-c", "-p", "What was the token?"]);
    let mut sess2 = open_or_create_session(&args2, Some(&home), &cwd).unwrap();
    assert_eq!(sess2.as_ref().unwrap().id(), sess1_id);

    let provider2 = Arc::new(MockProvider::new(vec![MockTurn::text("It was ZEBRA-99.")]));
    out.clear();
    err.clear();
    run_print_with_session(
        provider2.clone(),
        ToolRegistry::new(),
        test_agent_config(&cwd),
        "System".to_string(),
        "What was the token?".to_string(),
        false,
        &mut sess2,
        &mut out,
        &mut err,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let requests = provider2.recorded_requests();
    assert_eq!(requests.len(), 1);
    let history_texts: Vec<String> = requests[0]
        .messages
        .iter()
        .map(|m| m.text_content())
        .collect();
    assert!(
        history_texts
            .iter()
            .any(|t| t.contains("Remember token ZEBRA-99")),
        "continued session must include turn 1 user message: {history_texts:?}"
    );
    assert!(
        history_texts
            .iter()
            .any(|t| t.contains("Got it, remembered ZEBRA-99.")),
        "continued session must include turn 1 assistant message: {history_texts:?}"
    );
    assert_eq!(history_texts.last().unwrap(), "What was the token?");
}

#[tokio::test]
async fn json_mode_emits_valid_jsonl_agent_events() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(cwd.join("data.txt"), "hello-json-mode\n").unwrap();

    let provider = Arc::new(MockProvider::new(vec![
        MockTurn::tool_calls(vec![ToolCall {
            id: "call_j1".to_string(),
            name: "read".to_string(),
            arguments: json!({ "path": "data.txt" }),
        }]),
        MockTurn::text("Read complete."),
    ]));

    let mut session = Some(Session::create(&home, &cwd).unwrap());
    let tools = default_registry(ToolsConfig::default());
    let mut out = Vec::new();

    let res = run_json(
        provider,
        tools,
        test_agent_config(&cwd),
        "Use tools.".to_string(),
        "Read data.txt".to_string(),
        &mut session,
        &mut out,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(res.turns, 2);

    let raw = String::from_utf8(out).unwrap();
    let mut event_types = Vec::new();
    for line in raw.lines() {
        let parsed: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("Invalid JSONL line '{line}': {e}"));
        let _: AgentEvent = serde_json::from_value(parsed.clone())
            .unwrap_or_else(|e| panic!("Line does not deserialize as AgentEvent '{line}': {e}"));
        event_types.push(parsed["type"].as_str().unwrap().to_string());
    }

    assert!(event_types.contains(&"agent_start".to_string()));
    assert!(event_types.contains(&"tool_exec_start".to_string()));
    assert!(event_types.contains(&"tool_exec_end".to_string()));
    assert!(event_types.contains(&"text_delta".to_string()));
    assert!(event_types.contains(&"agent_end".to_string()));
    assert_eq!(event_types.first().unwrap(), "agent_start");
    assert_eq!(event_types.last().unwrap(), "agent_end");

    // Verify messages persisted to session
    let saved_msgs = session.unwrap().build_messages();
    assert!(saved_msgs.len() >= 4);
}

#[tokio::test]
async fn rpc_mode_full_lifecycle_tool_compact_new_session_shutdown() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(cwd.join("item.txt"), "rpc-file-payload\n").unwrap();

    // Turn 1: tool call -> Turn 2: answer -> Turn 3: compaction summary
    let provider = Arc::new(MockProvider::new(vec![
        MockTurn::tool_calls(vec![ToolCall {
            id: "rpc_call_1".to_string(),
            name: "read".to_string(),
            arguments: json!({ "path": "item.txt" }),
        }]),
        MockTurn::text("Found rpc-file-payload."),
        MockTurn::text("Summary: read item.txt and found rpc-file-payload."),
    ]));

    let session = Session::create(&home, &cwd).unwrap();
    let first_session_id = session.id().to_string();
    let tools = default_registry(ToolsConfig::default());
    let mut ctx = make_repl_context(&cwd, &home, provider, tools, Some(session));

    let (mut client_in, server_in) = tokio::io::duplex(16 * 1024);
    let (server_out, client_out) = tokio::io::duplex(16 * 1024);

    let server = tokio::spawn(async move {
        run_rpc_io(BufReader::new(server_in), server_out, &mut ctx).await
    });

    let mut out_lines = BufReader::new(client_out).lines();

    // 1. Send prompt
    client_in
        .write_all(b"{\"id\":\"1\",\"type\":\"prompt\",\"message\":\"Read item.txt\"}\n")
        .await
        .unwrap();
    client_in.flush().await.unwrap();

    let mut saw_prompt_resp = false;
    let mut saw_tool_start = false;
    let mut saw_agent_end = false;
    while !saw_agent_end {
        let line = out_lines.next_line().await.unwrap().unwrap();
        let val: Value = serde_json::from_str(&line).unwrap();
        if val["type"] == "response" && val["id"] == "1" {
            assert_eq!(val["success"], true);
            saw_prompt_resp = true;
        } else if val["type"] == "event" {
            match val["event"]["type"].as_str() {
                Some("tool_exec_start") => saw_tool_start = true,
                Some("agent_end") => saw_agent_end = true,
                _ => {}
            }
        }
    }
    assert!(saw_prompt_resp && saw_tool_start && saw_agent_end);

    // 2. get_state
    client_in
        .write_all(b"{\"id\":\"2\",\"type\":\"get_state\"}\n")
        .await
        .unwrap();
    client_in.flush().await.unwrap();
    let state_val: Value =
        serde_json::from_str(&out_lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(state_val["type"], "response");
    assert_eq!(state_val["id"], "2");
    assert_eq!(state_val["success"], true);
    assert_eq!(state_val["data"]["is_running"], false);
    assert_eq!(state_val["data"]["session_id"], first_session_id);
    assert!(state_val["data"]["message_count"].as_u64().unwrap() >= 4);

    // 3. compact
    client_in
        .write_all(b"{\"id\":\"3\",\"type\":\"compact\",\"keep_recent\":1}\n")
        .await
        .unwrap();
    client_in.flush().await.unwrap();
    let compact_val: Value =
        serde_json::from_str(&out_lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(compact_val["success"], true, "compact failed: {compact_val}");
    assert!(
        compact_val["data"]["summary"]
            .as_str()
            .unwrap()
            .contains("Summary:")
    );

    // 4. new_session
    client_in
        .write_all(b"{\"id\":\"4\",\"type\":\"new_session\"}\n")
        .await
        .unwrap();
    client_in.flush().await.unwrap();
    let new_sess_val: Value =
        serde_json::from_str(&out_lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(new_sess_val["success"], true);
    assert_ne!(new_sess_val["data"]["session_id"], first_session_id);

    // 5. shutdown
    client_in
        .write_all(b"{\"id\":\"5\",\"type\":\"shutdown\"}\n")
        .await
        .unwrap();
    client_in.flush().await.unwrap();
    let shut_val: Value =
        serde_json::from_str(&out_lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(shut_val["command"], "shutdown");
    assert_eq!(shut_val["success"], true);

    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn rpc_mode_mid_turn_abort_and_steer() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    // Part A: mid-turn abort
    {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let provider = Arc::new(GatedProvider {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            calls: AtomicUsize::new(0),
            recorded: Mutex::new(Vec::new()),
        });
        let mut ctx = make_repl_context(&cwd, &home, provider, ToolRegistry::new(), None);
        let (mut client_in, server_in) = tokio::io::duplex(16 * 1024);
        let (server_out, client_out) = tokio::io::duplex(16 * 1024);

        let server = tokio::spawn(async move {
            run_rpc_io(BufReader::new(server_in), server_out, &mut ctx).await
        });
        let mut out_lines = BufReader::new(client_out).lines();

        client_in
            .write_all(b"{\"id\":\"a1\",\"type\":\"prompt\",\"message\":\"long task\"}\n")
            .await
            .unwrap();
        client_in.flush().await.unwrap();

        started.notified().await;

        client_in
            .write_all(b"{\"id\":\"a2\",\"type\":\"abort\"}\n")
            .await
            .unwrap();
        client_in.flush().await.unwrap();

        let mut saw_abort_ok = false;
        let mut saw_aborted_end = false;
        while !(saw_abort_ok && saw_aborted_end) {
            let line = out_lines.next_line().await.unwrap().unwrap();
            let val: Value = serde_json::from_str(&line).unwrap();
            if val["type"] == "response" && val["id"] == "a2" {
                assert_eq!(val["success"], true);
                assert_eq!(val["data"]["aborted"], true);
                saw_abort_ok = true;
            } else if val["type"] == "event" && val["event"]["type"] == "agent_end" {
                assert_eq!(val["event"]["stop_reason"], "aborted");
                saw_aborted_end = true;
            }
        }

        client_in
            .write_all(b"{\"id\":\"a3\",\"type\":\"shutdown\"}\n")
            .await
            .unwrap();
        client_in.flush().await.unwrap();
        server.await.unwrap().unwrap();
    }

    // Part B: mid-turn steer
    {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let provider = Arc::new(GatedProvider {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            calls: AtomicUsize::new(0),
            recorded: Mutex::new(Vec::new()),
        });
        let provider_ref = Arc::clone(&provider);
        let mut ctx = make_repl_context(&cwd, &home, provider, ToolRegistry::new(), None);
        let (mut client_in, server_in) = tokio::io::duplex(16 * 1024);
        let (server_out, client_out) = tokio::io::duplex(16 * 1024);

        let server = tokio::spawn(async move {
            run_rpc_io(BufReader::new(server_in), server_out, &mut ctx).await
        });
        let mut out_lines = BufReader::new(client_out).lines();

        client_in
            .write_all(b"{\"id\":\"s1\",\"type\":\"prompt\",\"message\":\"first goal\"}\n")
            .await
            .unwrap();
        client_in.flush().await.unwrap();

        started.notified().await;

        client_in
            .write_all(b"{\"id\":\"s2\",\"type\":\"steer\",\"message\":\"pivot to plan B\"}\n")
            .await
            .unwrap();
        client_in.flush().await.unwrap();

        // Wait until steer response arrives before releasing turn 1
        loop {
            let line = out_lines.next_line().await.unwrap().unwrap();
            let val: Value = serde_json::from_str(&line).unwrap();
            if val["type"] == "response" && val["id"] == "s2" {
                assert_eq!(val["success"], true);
                break;
            }
        }
        release.notify_one();

        let mut saw_steered_text = false;
        let mut saw_end = false;
        while !saw_end {
            let line = out_lines.next_line().await.unwrap().unwrap();
            let val: Value = serde_json::from_str(&line).unwrap();
            if val["type"] == "event" {
                if val["event"]["type"] == "text_delta"
                    && val["event"]["delta"] == "turn-2-steered"
                {
                    saw_steered_text = true;
                } else if val["event"]["type"] == "agent_end" {
                    saw_end = true;
                }
            }
        }
        assert!(saw_steered_text);

        {
            let recorded = provider_ref.recorded.lock().unwrap();
            assert_eq!(recorded.len(), 2);
            assert!(
                recorded[1]
                    .messages
                    .iter()
                    .any(|m| m.text_content().contains("pivot to plan B"))
            );
        }

        client_in
            .write_all(b"{\"id\":\"s3\",\"type\":\"shutdown\"}\n")
            .await
            .unwrap();
        client_in.flush().await.unwrap();
        server.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn slash_commands_and_repl_io_flow() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(cwd.join(".ppi").join("skills").join("lint-check")).unwrap();
    fs::write(
        cwd.join(".ppi")
            .join("skills")
            .join("lint-check")
            .join("SKILL.md"),
        "---\nname: lint-check\ndescription: Run workspace lints\n---\n",
    )
    .unwrap();

    // Turns: 1) prompt 1, 2) prompt 2, 3) compaction summary
    let provider = Arc::new(MockProvider::new(vec![
        MockTurn::text("Reply one."),
        MockTurn::text("Reply two."),
        MockTurn::text("Compact summary of turns 1 and 2."),
    ]));
    let session = Session::create(&home, &cwd).unwrap();
    let tools = default_registry(ToolsConfig::default());
    let mut ctx = make_repl_context(&cwd, &home, provider, tools, Some(session));

    // Drive REPL with 2 user prompts + /help + /tools + /cost + /skills + /exit
    let script = "First question\nSecond question\n/help\n/tools\n/cost\n/skills\n/exit\n";
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    run_repl_io(
        BufReader::new(script.as_bytes()),
        &mut stdout,
        &mut stderr,
        &mut ctx,
        false,
    )
    .await
    .unwrap();

    let out_str = String::from_utf8(stdout).unwrap();
    let err_str = String::from_utf8(stderr).unwrap();
    assert!(out_str.contains("Reply one."));
    assert!(out_str.contains("Reply two."));
    assert!(err_str.contains("Available commands:"));
    assert!(err_str.contains("read"));
    assert!(err_str.contains("Estimated active context:"));
    assert!(err_str.contains("lint-check"));

    // Test /branch listing & branching to first entry
    let mut cmd_out = Vec::new();
    let outcome = dispatch_command("/branch", &mut ctx, &mut cmd_out, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(outcome, CommandOutcome::Continue);
    let branch_listing = String::from_utf8(cmd_out).unwrap();
    assert!(branch_listing.contains("First question"));

    let first_entry_id = ctx.session.as_ref().unwrap().active_branch()[0].id.clone();
    let mut cmd_out = Vec::new();
    dispatch_command(
        &format!("/branch {first_entry_id}"),
        &mut ctx,
        &mut cmd_out,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        ctx.session.as_ref().unwrap().head_id(),
        Some(first_entry_id.as_str())
    );

    // Branch back to latest entry and test /compact
    let last_entry_id = ctx.session.as_ref().unwrap().entries().last().unwrap().id.clone();
    let mut cmd_out = Vec::new();
    dispatch_command(
        &format!("/branch {last_entry_id}"),
        &mut ctx,
        &mut cmd_out,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let mut cmd_out = Vec::new();
    dispatch_command(
        "/compact 1",
        &mut ctx,
        &mut cmd_out,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let compact_text = String::from_utf8(cmd_out).unwrap();
    assert!(compact_text.contains("Compacted session:"));

    // Test /model switching
    let mut cmd_out = Vec::new();
    dispatch_command(
        "/model mimo/mimo-v2.6-pro",
        &mut ctx,
        &mut cmd_out,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let model_text = String::from_utf8(cmd_out).unwrap();
    assert!(model_text.contains("mimo/mimo-v2.6-pro"));
    assert_eq!(ctx.resolved.model.id, "mimo-v2.6-pro");

    // Test /new creates a fresh session
    let old_id = ctx.session.as_ref().unwrap().id().to_string();
    let mut cmd_out = Vec::new();
    dispatch_command("/new", &mut ctx, &mut cmd_out, CancellationToken::new())
        .await
        .unwrap();
    let new_id = ctx.session.as_ref().unwrap().id().to_string();
    assert_ne!(old_id, new_id);
}

#[test]
fn cli_binary_rpc_shutdown_smoke_without_api_key() {
    let tmp = TempDir::new().unwrap();
    let bin = env!("CARGO_BIN_EXE_ppi");

    let mut child = Command::new(bin)
        .args(["--mode", "rpc", "--no-session"])
        .env("PPI_HOME", tmp.path())
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("PPI_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn ppi --mode rpc");

    {
        use std::io::Write as _;
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, "{{\"id\":\"smoke\",\"type\":\"shutdown\"}}").unwrap();
    }

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().next().expect("expected JSONL response line");
    let resp: Value = serde_json::from_str(line).unwrap();
    assert_eq!(resp["type"], "response");
    assert_eq!(resp["id"], "smoke");
    assert_eq!(resp["command"], "shutdown");
    assert_eq!(resp["success"], true);
}
