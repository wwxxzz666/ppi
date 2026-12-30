use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use clap::Parser;
use futures::stream;
use ppi_cli::args::CliArgs;
use ppi_cli::auth::{AuthStore, mask_secret};
use ppi_cli::build_runtime_context;
use ppi_cli::commands::ReplContext;
use ppi_cli::config::{AppConfig, resolve_api_key_from_store_with, resolve_base_url};
use ppi_cli::modes::tui::{run_tui_controller, tui_slash_commands};
use ppi_core::{
    AgentEvent, ChatRequest, EventStream, LlmProvider, ModelSpec, ProviderCompat, ProviderError,
    StopReason, StreamEvent, ToolCall, ToolRegistry, Usage,
};
use ppi_providers::{Catalog, MockProvider, MockTurn, ResolvedModel};
use ppi_session::Session;
use ppi_tools::{ShellKind, ToolsConfig, default_registry};
use ppi_tui::{NoticeKind, TuiAction, TuiUpdate};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::{Notify, mpsc};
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

fn make_ctx(
    cwd: &Path,
    home: &Path,
    provider: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
    session: Option<Session>,
) -> ReplContext {
    let factory_provider = Arc::clone(&provider);
    ReplContext {
        session,
        ephemeral_messages: Vec::new(),
        catalog: Catalog::builtin(),
        resolved: ResolvedModel {
            model: test_model(),
            base_url: "https://mock.local/v1".to_string(),
            api_key_env: "MOCK_API_KEY".to_string(),
            requires_api_key: true,
        },
        provider,
        provider_factory: Arc::new(move |_, _, _| Ok(Arc::clone(&factory_provider))),
        provider_store: ppi_providers::ProviderStore::default(),
        auth_store: AuthStore::default(),
        has_api_key: true,
        base_url_override: None,
        api_key_override: None,
        tools,
        skills: Vec::new(),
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

struct GatedProvider {
    started: Arc<Notify>,
    release: Arc<Notify>,
    calls: AtomicUsize,
    recorded: Mutex<Vec<ChatRequest>>,
}

#[async_trait]
impl LlmProvider for GatedProvider {
    fn id(&self) -> &str {
        "gated-tui-mock"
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
            return Ok(Box::pin(stream::iter(vec![
                Ok(StreamEvent::TextDelta("first-turn".to_string())),
                Ok(StreamEvent::Done(StopReason::Stop)),
            ])));
        }

        Ok(Box::pin(stream::iter(vec![
            Ok(StreamEvent::TextDelta("steered-turn".to_string())),
            Ok(StreamEvent::Done(StopReason::Stop)),
        ])))
    }
}

#[test]
fn auth_store_persistence_precedence_masking_and_config_preservation() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");

    let mut store = AuthStore::default();
    store
        .set(
            "mimo",
            "tp-supersecretkey9876i6".to_string(),
            Some("https://custom.mimo.local/v1".to_string()),
        )
        .unwrap();
    let saved_path = store.save(&home).unwrap();
    assert!(saved_path.is_file());

    let loaded = AuthStore::load(Some(&home)).unwrap();
    assert_eq!(loaded, store);

    // Resolution precedence: CLI > env > auth.json
    let from_cli = resolve_api_key_from_store_with(
        Some("cli-key"),
        "MIMO_API_KEY",
        "mimo",
        &loaded,
        |_| Some("env-key".to_string()),
    )
    .unwrap();
    assert_eq!(from_cli, "cli-key");

    let from_env =
        resolve_api_key_from_store_with(None, "MIMO_API_KEY", "mimo", &loaded, |name| {
            (name == "MIMO_API_KEY").then(|| "env-key".to_string())
        })
        .unwrap();
    assert_eq!(from_env, "env-key");

    let from_store =
        resolve_api_key_from_store_with(None, "MIMO_API_KEY", "mimo", &loaded, |_| None).unwrap();
    assert_eq!(from_store, "tp-supersecretkey9876i6");

    // Base URL precedence: CLI > auth.json > default
    assert_eq!(
        resolve_base_url(Some("https://cli/v1"), "mimo", &loaded, "https://default/v1"),
        "https://cli/v1"
    );
    assert_eq!(
        resolve_base_url(None, "mimo", &loaded, "https://default/v1"),
        "https://custom.mimo.local/v1"
    );
    assert_eq!(
        resolve_base_url(None, "deepseek", &loaded, "https://default/v1"),
        "https://default/v1"
    );

    // Masking never leaks full key
    let masked = mask_secret("tp-supersecretkey9876i6");
    assert_eq!(masked, "tp-••••6i6");
    assert!(!masked.contains("supersecret"));
    assert_eq!(mask_secret("short123"), "••••");

    // AppConfig::save_default_model preserves existing config.toml fields
    fs::write(
        home.join("config.toml"),
        "shell = \"powershell\"\nshell_timeout_secs = 120\nmax_turns = 20\n",
    )
    .unwrap();
    AppConfig::save_default_model(&home, "mimo", "mimo-v2.6-pro").unwrap();
    let cfg = AppConfig::load(Some(&home), tmp.path()).unwrap();
    assert_eq!(cfg.default_provider.as_deref(), Some("mimo"));
    assert_eq!(cfg.default_model.as_deref(), Some("mimo-v2.6-pro"));
    assert_eq!(cfg.shell, ShellKind::PowerShell);
    assert_eq!(cfg.shell_timeout_secs, 120);
    assert_eq!(cfg.max_turns, 20);
}

#[tokio::test]
async fn tui_no_key_startup_save_auth_select_model_and_modal_triggers() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    // Build context starting with no key configured for an isolated custom provider or mimo
    let mut ctx = make_ctx(
        &cwd,
        &home,
        Arc::new(MockProvider::new(vec![])),
        ToolRegistry::new(),
        None,
    );
    // Use real default_provider_factory so SaveAuth verifies OpenAiCompatProvider creation!
    ctx.provider_factory = ppi_cli::default_provider_factory(None, None);
    ctx.resolved = ctx.catalog.resolve(Some("mimo"), Some("mimo-v2.6-flash")).unwrap();
    ctx.has_api_key = false;

    let (action_tx, action_rx) = mpsc::unbounded_channel();
    let (update_tx, mut update_rx) = mpsc::unbounded_channel();

    let ctrl = tokio::spawn(async move {
        run_tui_controller(&mut ctx, action_rx, update_tx)
            .await
            .unwrap();
        ctx
    });

    // 1. Bare /model -> OpenModelPicker
    action_tx
        .send(TuiAction::SlashCommand("/model".to_string()))
        .unwrap();
    let mut saw_picker = false;
    while !saw_picker {
        if matches!(update_rx.recv().await.unwrap(), TuiUpdate::OpenModelPicker) {
            saw_picker = true;
        }
    }

    // 2. Bare /login -> OpenAuthModal
    action_tx
        .send(TuiAction::SlashCommand("/login".to_string()))
        .unwrap();
    match update_rx.recv().await.unwrap() {
        TuiUpdate::OpenAuthModal {
            provider,
            pending_model,
            ..
        } => {
            assert_eq!(provider, "mimo");
            assert!(pending_model.is_none());
        }
        other => panic!("expected OpenAuthModal, got {other:?}"),
    }

    // 3. SaveAuth writes auth.json, switches model, updates config.toml, masks secret in notice
    let raw_secret = "tp-verysecretkeyvalue999xyz";
    action_tx
        .send(TuiAction::SaveAuth {
            provider: "mimo".to_string(),
            api_key: raw_secret.to_string(),
            base_url: None,
            switch_model: Some("mimo-v2.6-pro".to_string()),
        })
        .unwrap();

    let mut saw_meta_ready = false;
    let mut saw_catalog_ready = false;
    let mut saw_masked_success = false;
    while !(saw_meta_ready && saw_catalog_ready && saw_masked_success) {
        match update_rx.recv().await.unwrap() {
            TuiUpdate::Meta(meta) => {
                assert_eq!(meta.provider, "mimo");
                assert_eq!(meta.model, "mimo-v2.6-pro");
                assert!(meta.has_api_key);
                saw_meta_ready = true;
            }
            TuiUpdate::ModelsCatalog(models) => {
                let pro = models
                    .iter()
                    .find(|m| m.provider == "mimo" && m.model == "mimo-v2.6-pro")
                    .unwrap();
                assert!(pro.has_key);
                saw_catalog_ready = true;
            }
            TuiUpdate::Notice { kind, text } => {
                assert_eq!(kind, NoticeKind::Success);
                assert!(!text.contains(raw_secret), "raw API key leaked in notice: {text}");
                assert!(text.contains("tp-••••xyz"), "expected masked key in: {text}");
                saw_masked_success = true;
            }
            _ => {}
        }
    }

    // Verify files written on disk
    let saved_auth = AuthStore::load(Some(&home)).unwrap();
    assert_eq!(saved_auth.get("mimo").unwrap().api_key, raw_secret);
    let saved_cfg = AppConfig::load(Some(&home), &cwd).unwrap();
    assert_eq!(saved_cfg.default_provider.as_deref(), Some("mimo"));
    assert_eq!(saved_cfg.default_model.as_deref(), Some("mimo-v2.6-pro"));

    // 4. SelectModel switches model and persists to config.toml
    action_tx
        .send(TuiAction::SelectModel {
            provider: "mimo".to_string(),
            model: "mimo-v2.6-flash".to_string(),
        })
        .unwrap();
    let mut saw_selected_meta = false;
    let mut saw_selected_notice = false;
    while !(saw_selected_meta && saw_selected_notice) {
        match update_rx.recv().await.unwrap() {
            TuiUpdate::Meta(meta) if meta.model == "mimo-v2.6-flash" => {
                assert!(meta.has_api_key);
                saw_selected_meta = true;
            }
            TuiUpdate::Notice { kind, text } if text.contains("mimo/mimo-v2.6-flash") => {
                assert_eq!(kind, NoticeKind::Success);
                saw_selected_notice = true;
            }
            _ => {}
        }
    }

    let updated_cfg = AppConfig::load(Some(&home), &cwd).unwrap();
    assert_eq!(updated_cfg.default_model.as_deref(), Some("mimo-v2.6-flash"));

    action_tx.send(TuiAction::Quit).unwrap();
    let _ = ctrl.await.unwrap();
}

#[tokio::test]
async fn tui_submit_prompt_tool_call_and_slash_commands() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(cwd.join("hello.txt"), "tui-tool-content\n").unwrap();

    assert!(tui_slash_commands().iter().any(|(c, _)| c == "/help"));
    assert!(tui_slash_commands().iter().any(|(c, _)| c == "/login"));
    assert!(tui_slash_commands().iter().any(|(c, _)| c == "/compact"));

    let provider = Arc::new(MockProvider::new(vec![
        MockTurn::tool_calls(vec![ToolCall {
            id: "tui_call_1".to_string(),
            name: "read".to_string(),
            arguments: json!({ "path": "hello.txt" }),
        }]),
        MockTurn::text("Read hello.txt successfully."),
    ]));

    let session = Session::create(&home, &cwd).unwrap();
    let initial_session_id = session.id().to_string();
    let tools = default_registry(ToolsConfig::default());
    let mut ctx = make_ctx(&cwd, &home, provider, tools, Some(session));

    let (action_tx, action_rx) = mpsc::unbounded_channel();
    let (update_tx, mut update_rx) = mpsc::unbounded_channel();

    let ctrl = tokio::spawn(async move {
        run_tui_controller(&mut ctx, action_rx, update_tx)
            .await
            .unwrap();
        ctx
    });

    // 1. SubmitPrompt with real read tool call
    action_tx
        .send(TuiAction::SubmitPrompt("Read hello.txt".to_string()))
        .unwrap();

    let mut saw_tool_start = false;
    let mut saw_tool_end = false;
    let mut saw_text = false;
    let mut saw_finished = false;
    while !saw_finished {
        match update_rx.recv().await.unwrap() {
            TuiUpdate::Agent(AgentEvent::ToolExecStart { name, .. }) if name == "read" => {
                saw_tool_start = true;
            }
            TuiUpdate::Agent(AgentEvent::ToolExecEnd { name, output, .. })
                if name == "read" && output.content.contains("tui-tool-content") =>
            {
                saw_tool_end = true;
            }
            TuiUpdate::Agent(AgentEvent::TextDelta { delta })
                if delta.contains("Read hello.txt successfully.") =>
            {
                saw_text = true;
            }
            TuiUpdate::RunFinished { error } => {
                assert!(error.is_none(), "unexpected error: {error:?}");
                saw_finished = true;
            }
            _ => {}
        }
    }
    assert!(saw_tool_start && saw_tool_end && saw_text);

    // 2. /help and /cost -> Info Notice
    action_tx
        .send(TuiAction::SlashCommand("/help".to_string()))
        .unwrap();
    let mut saw_help = false;
    while !saw_help {
        if let TuiUpdate::Notice { kind, text } = update_rx.recv().await.unwrap()
            && text.contains("Available commands:")
        {
            assert_eq!(kind, NoticeKind::Info);
            saw_help = true;
        }
    }

    action_tx
        .send(TuiAction::SlashCommand("/cost".to_string()))
        .unwrap();
    let mut saw_cost = false;
    while !saw_cost {
        if let TuiUpdate::Notice { kind, text } = update_rx.recv().await.unwrap()
            && text.contains("Estimated active context:")
        {
            assert_eq!(kind, NoticeKind::Info);
            saw_cost = true;
        }
    }

    // 2b. Bare /branch lists entries via Info Notice WITHOUT emitting HistoryReset
    action_tx
        .send(TuiAction::SlashCommand("/branch".to_string()))
        .unwrap();
    let mut saw_branch_list = false;
    while !saw_branch_list {
        match update_rx.recv().await.unwrap() {
            TuiUpdate::HistoryReset(_) => {
                panic!("bare /branch must not emit HistoryReset and wipe its own listing");
            }
            TuiUpdate::Notice { kind, text } if text.contains("Active branch entries") => {
                assert_eq!(kind, NoticeKind::Info);
                saw_branch_list = true;
            }
            _ => {}
        }
    }

    // 2c. Prompt error emits RunFinished { error: Some(...) } without duplicate Notice
    action_tx
        .send(TuiAction::SubmitPrompt("check @missing_file.rs".to_string()))
        .unwrap();
    match update_rx.recv().await.unwrap() {
        TuiUpdate::RunFinished { error: Some(msg) } => {
            assert!(msg.contains("Prompt error:"));
        }
        other => panic!("expected single RunFinished error update, got {other:?}"),
    }

    // 3. /clear -> HistoryReset(empty) strictly BEFORE Notice + fresh session ID
    action_tx
        .send(TuiAction::SlashCommand("/clear".to_string()))
        .unwrap();
    let mut saw_reset_empty = false;
    let mut saw_clear_notice = false;
    let mut saw_new_session_id = false;
    while !(saw_reset_empty && saw_clear_notice && saw_new_session_id) {
        match update_rx.recv().await.unwrap() {
            TuiUpdate::HistoryReset(msgs) => {
                assert!(msgs.is_empty());
                assert!(
                    !saw_clear_notice,
                    "HistoryReset must arrive before Notice so notice is not wiped"
                );
                saw_reset_empty = true;
            }
            TuiUpdate::Notice { kind, text } if text.contains("Cleared") => {
                assert_eq!(kind, NoticeKind::Success);
                assert!(saw_reset_empty, "Notice must arrive after HistoryReset");
                saw_clear_notice = true;
            }
            TuiUpdate::Meta(meta)
                if meta.session_id.as_deref() != Some(initial_session_id.as_str()) =>
            {
                saw_new_session_id = true;
            }
            _ => {}
        }
    }

    // 4. /exit -> TuiUpdate::Exit
    action_tx
        .send(TuiAction::SlashCommand("/exit".to_string()))
        .unwrap();
    let mut saw_exit = false;
    while !saw_exit {
        if matches!(update_rx.recv().await.unwrap(), TuiUpdate::Exit) {
            saw_exit = true;
        }
    }

    let final_ctx = ctrl.await.unwrap();
    let original = Session::find_for_cwd(&home, &cwd, &initial_session_id).unwrap();
    assert!(original.build_messages().len() >= 4);
    assert_ne!(
        final_ctx.session.as_ref().unwrap().id(),
        initial_session_id
    );
}

#[tokio::test]
async fn tui_mid_turn_abort_and_steer() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    // Part A: mid-turn Abort
    {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let provider = Arc::new(GatedProvider {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            calls: AtomicUsize::new(0),
            recorded: Mutex::new(Vec::new()),
        });
        let mut ctx = make_ctx(&cwd, &home, provider, ToolRegistry::new(), None);
        let (action_tx, action_rx) = mpsc::unbounded_channel();
        let (update_tx, mut update_rx) = mpsc::unbounded_channel();

        let ctrl = tokio::spawn(async move {
            run_tui_controller(&mut ctx, action_rx, update_tx)
                .await
                .unwrap();
        });

        action_tx
            .send(TuiAction::SubmitPrompt("slow request".to_string()))
            .unwrap();
        started.notified().await;
        action_tx.send(TuiAction::Abort).unwrap();

        let mut saw_aborted = false;
        while !saw_aborted {
            if let TuiUpdate::RunFinished { error } = update_rx.recv().await.unwrap() {
                assert_eq!(error.as_deref(), Some("Aborted"));
                saw_aborted = true;
            }
        }

        action_tx.send(TuiAction::Quit).unwrap();
        ctrl.await.unwrap();
    }

    // Part B: mid-turn Steer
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
        let mut ctx = make_ctx(&cwd, &home, provider, ToolRegistry::new(), None);
        let (action_tx, action_rx) = mpsc::unbounded_channel();
        let (update_tx, mut update_rx) = mpsc::unbounded_channel();

        let ctrl = tokio::spawn(async move {
            run_tui_controller(&mut ctx, action_rx, update_tx)
                .await
                .unwrap();
        });

        action_tx
            .send(TuiAction::SubmitPrompt("plan A".to_string()))
            .unwrap();
        started.notified().await;
        action_tx
            .send(TuiAction::Steer("switch to plan B".to_string()))
            .unwrap();

        loop {
            if let TuiUpdate::Notice { text, .. } = update_rx.recv().await.unwrap()
                && text.contains("steering")
            {
                break;
            }
        }
        release.notify_one();

        let mut saw_steered = false;
        let mut saw_finished = false;
        while !saw_finished {
            match update_rx.recv().await.unwrap() {
                TuiUpdate::Agent(AgentEvent::TextDelta { delta }) if delta == "steered-turn" => {
                    saw_steered = true;
                }
                TuiUpdate::RunFinished { error } => {
                    assert!(error.is_none());
                    saw_finished = true;
                }
                _ => {}
            }
        }
        assert!(saw_steered);

        {
            let recorded = provider_ref.recorded.lock().unwrap();
            assert_eq!(recorded.len(), 2);
            assert!(
                recorded[1]
                    .messages
                    .iter()
                    .any(|m| m.text_content().contains("switch to plan B"))
            );
        }

        action_tx.send(TuiAction::Quit).unwrap();
        ctrl.await.unwrap();
    }
}

#[test]
fn cli_binary_help_and_no_key_repl_launch_smoke() {
    let tmp = TempDir::new().unwrap();
    let bin = env!("CARGO_BIN_EXE_ppi");

    let out = Command::new(bin)
        .arg("--help")
        .env("PPI_HOME", tmp.path())
        .output()
        .expect("failed to run ppi --help");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("--no-tui"), "stdout:\n{stdout}");
    assert!(stdout.contains("repl"), "stdout:\n{stdout}");

    // Verify interactive REPL launches cleanly with ZERO API key env vars set
    let mut child = Command::new(bin)
        .args(["--mode", "repl", "--no-session"])
        .env("PPI_HOME", tmp.path())
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("MIMO_API_KEY")
        .env_remove("PPI_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn ppi --mode repl");

    {
        use std::io::Write as _;
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, "/model").unwrap();
        writeln!(stdin, "/exit").unwrap();
    }

    let repl_out = child.wait_with_output().unwrap();
    assert!(
        repl_out.status.success(),
        "REPL failed without API keys; stderr: {}",
        String::from_utf8_lossy(&repl_out.stderr)
    );
    let repl_err = String::from_utf8_lossy(&repl_out.stderr);
    assert!(repl_err.contains("no key"), "expected [no key] status in:\n{repl_err}");

    // Also verify build_runtime_context with defer_missing_key=true succeeds when no key exists
    let args = CliArgs::parse_from(["ppi", "--provider", "deepseek", "--no-session"]);
    let ctx = build_runtime_context(&args, Some(tmp.path()), tmp.path(), Catalog::builtin(), true)
        .unwrap();
    assert_eq!(ctx.resolved.model.provider, "deepseek");
}
