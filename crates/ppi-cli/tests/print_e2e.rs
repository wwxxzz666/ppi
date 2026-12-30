use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use ppi_cli::build_tool_registry;
use ppi_cli::config::{AppConfig, ppi_home_from, resolve_api_key_with};
use ppi_cli::context::discover_context;
use ppi_cli::print::run_print;
use ppi_cli::prompt::{build_system_prompt, build_user_prompt};
use ppi_core::{AgentConfig, ModelSpec, ProviderCompat, StopReason, ToolCall, ToolRegistry};
use ppi_providers::{MockProvider, MockTurn};
use ppi_tools::{ShellKind, ToolsConfig, default_registry};
use serde_json::json;
use tempfile::TempDir;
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

#[tokio::test]
async fn print_mode_text_only_and_thinking() {
    let tmp = TempDir::new().unwrap();
    let provider = Arc::new(MockProvider::new(vec![MockTurn::thinking_and_text(
        "checking the greeting",
        "Hello from ppi!",
    )]));

    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = run_print(
        provider.clone(),
        ToolRegistry::new(),
        test_agent_config(tmp.path()),
        "You are a test assistant.".to_string(),
        "Say hello".to_string(),
        true,
        &mut out,
        &mut err,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(result.turns, 1);

    let stdout = String::from_utf8(out).unwrap();
    let stderr = String::from_utf8(err).unwrap();
    assert_eq!(stdout, "Hello from ppi!\n");
    assert!(stderr.contains("[thinking]"));
    assert!(stderr.contains("checking the greeting"));
    assert!(stderr.contains("[usage]"));

    let requests = provider.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].messages.len(), 2);
    assert_eq!(requests[0].messages[1].text_content(), "Say hello");
}

#[tokio::test]
async fn print_mode_multi_turn_tool_call_reads_temp_file() {
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join("secret.txt"), "alpha\nbeta-42\ngamma\n").unwrap();

    let provider = Arc::new(MockProvider::new(vec![
        MockTurn::tool_calls(vec![ToolCall {
            id: "call_read_1".to_string(),
            name: "read".to_string(),
            arguments: json!({ "path": "secret.txt" }),
        }]),
        MockTurn::text("The file contains beta-42."),
    ]));

    let tools = default_registry(ToolsConfig::default());
    let mut out = Vec::new();
    let mut err = Vec::new();

    let result = run_print(
        provider.clone(),
        tools,
        test_agent_config(tmp.path()),
        "Use tools when asked.".to_string(),
        "Read secret.txt".to_string(),
        false,
        &mut out,
        &mut err,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(result.turns, 2);

    let stdout = String::from_utf8(out).unwrap();
    let stderr = String::from_utf8(err).unwrap();
    assert_eq!(stdout, "The file contains beta-42.\n");
    assert!(stderr.contains("[tool] read path=secret.txt"));

    let requests = provider.recorded_requests();
    assert_eq!(requests.len(), 2);
    let tool_msg = requests[1]
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call_read_1"))
        .expect("tool result message must be sent on second turn");
    assert!(!tool_msg.is_error);
    assert!(tool_msg.text_content().contains("beta-42"));
}

#[tokio::test]
async fn at_file_expansion_and_agents_md_discovery() {
    let tmp = TempDir::new().unwrap();
    let repo_root = tmp.path().join("repo");
    let sub_dir = repo_root.join("nested").join("pkg");
    fs::create_dir_all(repo_root.join(".git")).unwrap();
    fs::create_dir_all(sub_dir.join(".ppi")).unwrap();

    // Outside git root: MUST NOT be discovered
    fs::write(tmp.path().join("AGENTS.md"), "OUTSIDE_GIT_ROOT").unwrap();
    // Inside git root: discovered outermost to innermost
    fs::write(repo_root.join("AGENTS.md"), "ROOT_AGENT_RULE").unwrap();
    fs::write(sub_dir.join("AGENTS.md"), "PKG_AGENT_RULE").unwrap();
    fs::write(
        sub_dir.join(".ppi").join("instructions.md"),
        "LOCAL_PPI_INSTRUCTIONS",
    )
    .unwrap();
    fs::write(sub_dir.join("notes.txt"), "Important note content").unwrap();

    let docs = discover_context(&sub_dir).unwrap();
    assert_eq!(docs.len(), 3);
    assert!(docs[0].content.contains("ROOT_AGENT_RULE"));
    assert!(docs[1].content.contains("PKG_AGENT_RULE"));
    assert!(docs[2].content.contains("LOCAL_PPI_INSTRUCTIONS"));
    assert!(!docs.iter().any(|d| d.content.contains("OUTSIDE_GIT_ROOT")));

    let tools = build_tool_registry(ToolsConfig::default(), false, Some(&["read".into()])).unwrap();
    let system_prompt = build_system_prompt(&sub_dir, ShellKind::Auto, &tools, &docs, &[]);
    assert!(system_prompt.contains("ROOT_AGENT_RULE"));
    assert!(system_prompt.contains("PKG_AGENT_RULE"));
    assert!(system_prompt.contains("LOCAL_PPI_INSTRUCTIONS"));
    assert!(system_prompt.contains("`read`"));
    assert!(!system_prompt.contains("`shell`"));

    let root_idx = system_prompt.find("ROOT_AGENT_RULE").unwrap();
    let pkg_idx = system_prompt.find("PKG_AGENT_RULE").unwrap();
    let local_idx = system_prompt.find("LOCAL_PPI_INSTRUCTIONS").unwrap();
    assert!(root_idx < pkg_idx && pkg_idx < local_idx);

    let prompt_args = vec!["Explain".to_string(), "@notes.txt".to_string()];
    let user_prompt = build_user_prompt(&prompt_args, Some("Extra stdin context"), &sub_dir).unwrap();
    assert!(user_prompt.contains("Explain @notes.txt"));
    assert!(user_prompt.contains("<stdin>\nExtra stdin context\n</stdin>"));
    assert!(user_prompt.contains("<file path=\"notes.txt\">"));
    assert!(user_prompt.contains("Important note content"));

    let provider = Arc::new(MockProvider::new(vec![MockTurn::text("Explained.")]));
    let mut out = Vec::new();
    let mut err = Vec::new();
    run_print(
        provider.clone(),
        tools,
        test_agent_config(&sub_dir),
        system_prompt,
        user_prompt,
        false,
        &mut out,
        &mut err,
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let requests = provider.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].messages[0].text_content().contains("ROOT_AGENT_RULE"));
    assert!(requests[0].messages[1].text_content().contains("Important note content"));
}

#[test]
fn config_merging_and_api_key_resolution() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("ppi_home");
    let project = tmp.path().join("proj");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(project.join(".ppi")).unwrap();

    fs::write(
        home.join("config.toml"),
        r#"
default_provider = "deepseek"
default_model = "deepseek-reasoner"
shell = "powershell"
shell_timeout_secs = 90
max_turns = 25
temperature = 0.2
"#,
    )
    .unwrap();

    fs::write(
        project.join(".ppi").join("config.toml"),
        r#"
default_model = "deepseek-chat"
max_turns = 12
"#,
    )
    .unwrap();

    let cfg = AppConfig::load(Some(&home), &project).unwrap();
    assert_eq!(cfg.default_provider.as_deref(), Some("deepseek"));
    assert_eq!(cfg.default_model.as_deref(), Some("deepseek-chat"));
    assert_eq!(cfg.shell, ShellKind::PowerShell);
    assert_eq!(cfg.shell_timeout_secs, 90);
    assert_eq!(cfg.max_turns, 12);
    assert_eq!(cfg.temperature, Some(0.2));

    let resolved_home = ppi_home_from(Some(OsStr::new("/custom/ppi")), Some(Path::new("/home/u")));
    assert_eq!(resolved_home.as_deref(), Some(Path::new("/custom/ppi")));

    let key = resolve_api_key_with(Some("cli-key"), "DEEPSEEK_API_KEY", "deepseek", |_| {
        Some("env-key".to_string())
    })
    .unwrap();
    assert_eq!(key, "cli-key");

    let key_from_env =
        resolve_api_key_with(None, "DEEPSEEK_API_KEY", "deepseek", |name| {
            (name == "DEEPSEEK_API_KEY").then(|| "env-key".to_string())
        })
        .unwrap();
    assert_eq!(key_from_env, "env-key");

    let err = resolve_api_key_with(None, "DEEPSEEK_API_KEY", "deepseek", |_| None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("DEEPSEEK_API_KEY"));
    assert!(err.contains("deepseek"));
}

#[test]
fn cli_binary_list_models_and_help() {
    let tmp = TempDir::new().unwrap();
    let bin = env!("CARGO_BIN_EXE_ppi");

    let list_out = Command::new(bin)
        .arg("--list-models")
        .env("PPI_HOME", tmp.path())
        .output()
        .expect("failed to execute ppi --list-models");

    assert!(
        list_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(stdout.contains("deepseek-chat"), "stdout was:\n{stdout}");
    assert!(stdout.contains("deepseek-reasoner"), "stdout was:\n{stdout}");
    assert!(stdout.contains("gpt-4o"), "stdout was:\n{stdout}");
    assert!(stdout.contains("mimo-v2.6-pro"), "stdout was:\n{stdout}");

    let help_out = Command::new(bin)
        .arg("--help")
        .env("PPI_HOME", tmp.path())
        .output()
        .expect("failed to execute ppi --help");
    assert!(help_out.status.success());
    let help_stdout = String::from_utf8_lossy(&help_out.stdout);
    assert!(help_stdout.contains("--list-models"));
    assert!(help_stdout.contains("--show-thinking"));
    assert!(help_stdout.contains("--stdin"));
}

#[test]
fn cli_binary_does_not_hang_on_open_non_tty_stdin_with_prompt() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let tmp = TempDir::new().unwrap();
    let bin = env!("CARGO_BIN_EXE_ppi");

    let mut child = Command::new(bin)
        .args(["--provider", "deepseek", "-p", "hello"])
        .env("PPI_HOME", tmp.path())
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("PPI_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn ppi");

    // Deliberately keep child.stdin open (non-TTY pipe with no EOF)
    let _open_stdin = child.stdin.take();

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait failed") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("ppi hung waiting on open non-TTY stdin when positional prompt was given");
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    assert!(!status.success(), "expected missing API key error");
}
