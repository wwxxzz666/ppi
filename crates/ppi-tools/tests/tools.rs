use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use ppi_core::{Tool, ToolContext, ToolError};
use ppi_tools::common::{resolve_path, truncate_output};
use ppi_tools::{
    EditTool, FindTool, GrepTool, LsTool, ReadTool, ShellKind, ShellTool, ToolsConfig, WriteTool,
    default_registry,
};
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn ctx_for(dir: &TempDir) -> ToolContext {
    ToolContext {
        cwd: dir.path().to_path_buf(),
        cancel: CancellationToken::new(),
    }
}

#[test]
fn common_resolve_path_and_truncate_utf8() {
    let dir = TempDir::new().unwrap();
    assert_eq!(resolve_path(dir.path(), ""), dir.path());
    assert_eq!(resolve_path(dir.path(), "."), dir.path());
    assert_eq!(resolve_path(dir.path(), "a/b.txt"), dir.path().join("a/b.txt"));

    let abs = dir.path().join("abs.txt");
    assert_eq!(resolve_path(Path::new("other"), abs.to_str().unwrap()), abs);

    assert_eq!(truncate_output("hello", 10), "hello");
    assert_eq!(truncate_output("hello", 0), "");

    // Multi-byte UTF-8 characters (3 bytes each) must never panic or split mid-char.
    let utf8_text = "你好世界".repeat(100);
    let truncated = truncate_output(&utf8_text, 120);
    assert!(truncated.len() <= 120);
    assert!(truncated.contains("truncated"));
    assert!(truncated.starts_with("你好"));
    assert!(truncated.ends_with("世界"));
}

#[test]
fn registry_registers_all_seven_tools() {
    let reg = default_registry(ToolsConfig::default());
    let mut names = reg.names();
    names.sort();
    assert_eq!(
        names,
        vec!["edit", "find", "grep", "ls", "read", "shell", "write"]
    );
}

#[tokio::test]
async fn read_supports_offset_limit_and_rejects_binary() {
    let dir = TempDir::new().unwrap();
    let content = (1..=10)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(dir.path().join("notes.txt"), &content).unwrap();
    fs::write(dir.path().join("bin.dat"), b"hello\0world").unwrap();

    let ctx = ctx_for(&dir);
    let tool = ReadTool;

    let out = tool
        .execute(&ctx, json!({ "path": "notes.txt", "offset": 3, "limit": 4 }))
        .await
        .unwrap();
    assert!(!out.is_error);
    assert!(out.content.contains("L3: line-3"));
    assert!(out.content.contains("L6: line-6"));
    assert!(!out.content.contains("L2: line-2"));
    assert!(!out.content.contains("L7: line-7"));
    assert!(out.content.contains("4 more lines"));

    let err = tool
        .execute(&ctx, json!({ "path": "bin.dat" }))
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::Execution(msg) if msg.contains("binary")));

    let err_zero = tool
        .execute(&ctx, json!({ "path": "notes.txt", "offset": 0 }))
        .await
        .unwrap_err();
    assert!(matches!(err_zero, ToolError::InvalidArgs(_)));
}

#[tokio::test]
async fn write_creates_nested_directories_and_reports_counts() {
    let dir = TempDir::new().unwrap();
    let ctx = ctx_for(&dir);
    let tool = WriteTool;

    let out = tool
        .execute(
            &ctx,
            json!({
                "path": "nested/deep/file.txt",
                "content": "alpha\nbeta\ngamma\n"
            }),
        )
        .await
        .unwrap();

    assert!(!out.is_error);
    assert!(out.content.contains("17 bytes"));
    assert!(out.content.contains("3 lines"));

    let saved = fs::read_to_string(dir.path().join("nested/deep/file.txt")).unwrap();
    assert_eq!(saved, "alpha\nbeta\ngamma\n");
}

#[tokio::test]
async fn edit_handles_unique_ambiguous_missing_empty_and_replace_all() {
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("sample.rs");
    fs::write(&file_path, "fn a() {}\nfn b() {}\nfn a_dup() {}\n").unwrap();

    let ctx = ctx_for(&dir);
    let tool = EditTool;

    // Empty old_text fails with InvalidArgs.
    let err = tool
        .execute(
            &ctx,
            json!({ "path": "sample.rs", "old_text": "", "new_text": "x" }),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::InvalidArgs(_)));

    // Missing old_text fails clearly.
    let err = tool
        .execute(
            &ctx,
            json!({ "path": "sample.rs", "old_text": "nonexistent", "new_text": "x" }),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::Execution(msg) if msg.contains("not found")));

    // Ambiguous old_text fails without modifying file.
    let err = tool
        .execute(
            &ctx,
            json!({ "path": "sample.rs", "old_text": "fn ", "new_text": "pub fn " }),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::Execution(msg) if msg.contains("ambiguous")));

    // Unique edit succeeds and produces unified diff.
    let out = tool
        .execute(
            &ctx,
            json!({
                "path": "sample.rs",
                "old_text": "fn b() {}",
                "new_text": "pub fn b() -> i32 { 42 }"
            }),
        )
        .await
        .unwrap();
    assert!(!out.is_error);
    assert!(out.content.contains("--- a/sample.rs"));
    assert!(out.content.contains("+++ b/sample.rs"));
    assert!(out.content.contains("-fn b() {}"));
    assert!(out.content.contains("+pub fn b() -> i32 { 42 }"));

    // replace_all updates every occurrence.
    let out_all = tool
        .execute(
            &ctx,
            json!({
                "path": "sample.rs",
                "old_text": "fn ",
                "new_text": "async fn ",
                "replace_all": true
            }),
        )
        .await
        .unwrap();
    assert!(!out_all.is_error);
    let updated = fs::read_to_string(&file_path).unwrap();
    assert_eq!(updated.matches("async fn ").count(), 3);
}

#[tokio::test]
async fn grep_supports_regex_glob_ignore_case_and_gitignore() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(".gitignore"), "ignored/\n*.log\n").unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::create_dir_all(dir.path().join("ignored")).unwrap();

    fs::write(
        dir.path().join("src/main.rs"),
        "fn main() {\n    let token = \"Needle123\";\n}\n",
    )
    .unwrap();
    fs::write(dir.path().join("src/readme.md"), "needle123 in docs\n").unwrap();
    fs::write(dir.path().join("ignored/secret.rs"), "Needle123 ignored\n").unwrap();
    fs::write(dir.path().join("app.log"), "Needle123 in log\n").unwrap();
    fs::write(dir.path().join("src/bin.dat"), b"Needle123\0binary").unwrap();

    let ctx = ctx_for(&dir);
    let tool = GrepTool;

    // Regex + gitignore respected + binary skipped.
    let out = tool
        .execute(&ctx, json!({ "pattern": "Needle\\d+" }))
        .await
        .unwrap();
    assert!(out.content.contains("src/main.rs:2:"));
    assert!(!out.content.contains("ignored/secret.rs"));
    assert!(!out.content.contains("app.log"));
    assert!(!out.content.contains("bin.dat"));

    // ignore_case + glob filter.
    let out_ci = tool
        .execute(
            &ctx,
            json!({ "pattern": "needle\\d+", "ignore_case": true, "glob": "*.md" }),
        )
        .await
        .unwrap();
    assert!(out_ci.content.contains("src/readme.md:1:"));
    assert!(!out_ci.content.contains("src/main.rs"));
}

#[tokio::test]
async fn find_matches_globs_and_respects_gitignore() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(".gitignore"), "target/\n").unwrap();
    fs::create_dir_all(dir.path().join("src/sub")).unwrap();
    fs::create_dir_all(dir.path().join("target")).unwrap();

    fs::write(dir.path().join("src/lib.rs"), "").unwrap();
    fs::write(dir.path().join("src/sub/mod.rs"), "").unwrap();
    fs::write(dir.path().join("src/notes.txt"), "").unwrap();
    fs::write(dir.path().join("target/gen.rs"), "").unwrap();

    let ctx = ctx_for(&dir);
    let tool = FindTool;

    let out = tool
        .execute(&ctx, json!({ "pattern": "*.rs" }))
        .await
        .unwrap();
    assert!(out.content.contains("src/lib.rs"));
    assert!(out.content.contains("src/sub/mod.rs"));
    assert!(!out.content.contains("notes.txt"));
    assert!(!out.content.contains("target/gen.rs"));
}

#[tokio::test]
async fn ls_lists_sorted_dirs_and_files_with_sizes() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("zeta_dir")).unwrap();
    fs::create_dir_all(dir.path().join("alpha_dir")).unwrap();
    fs::write(dir.path().join("beta.txt"), "hello world").unwrap();

    let ctx = ctx_for(&dir);
    let tool = LsTool;

    let out = tool.execute(&ctx, json!({})).await.unwrap();
    let lines: Vec<&str> = out.content.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].starts_with("[dir]") && lines[0].contains("alpha_dir"));
    assert!(lines[1].starts_with("[file]") && lines[1].contains("beta.txt") && lines[1].contains("11 B"));
    assert!(lines[2].starts_with("[dir]") && lines[2].contains("zeta_dir"));
}

#[tokio::test]
async fn shell_executes_command_and_enforces_timeout() {
    let dir = TempDir::new().unwrap();
    let ctx = ctx_for(&dir);
    let tool = ShellTool::new(ShellKind::Auto, 10);

    // Basic command execution (works on Windows PowerShell & Unix sh).
    let out = tool
        .execute(&ctx, json!({ "command": "echo ppi-shell-ok" }))
        .await
        .unwrap();
    assert!(!out.is_error);
    assert!(out.content.contains("Exit code: 0"));
    assert!(out.content.contains("ppi-shell-ok"));

    // Non-zero exit code sets is_error = true.
    #[cfg(windows)]
    let fail_cmd = "Write-Error 'boom'; exit 7";
    #[cfg(not(windows))]
    let fail_cmd = "echo boom >&2; exit 7";

    let fail_out = tool
        .execute(&ctx, json!({ "command": fail_cmd }))
        .await
        .unwrap();
    assert!(fail_out.is_error);
    assert!(fail_out.content.contains("Exit code: 7"));
    assert!(fail_out.content.contains("boom"));

    // Timeout kills process tree promptly.
    #[cfg(windows)]
    let sleep_cmd = "Start-Sleep -Seconds 30";
    #[cfg(not(windows))]
    let sleep_cmd = "sleep 30";

    let started = Instant::now();
    let timeout_err = tool
        .execute(&ctx, json!({ "command": sleep_cmd, "timeout_secs": 1 }))
        .await
        .unwrap_err();
    assert!(matches!(timeout_err, ToolError::Timeout(1)));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "timed-out shell command should terminate promptly"
    );

    // Cancellation terminates running command promptly.
    let cancel = CancellationToken::new();
    let cancel_ctx = ToolContext {
        cwd: dir.path().to_path_buf(),
        cancel: cancel.clone(),
    };
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel_trigger.cancel();
    });

    let cancel_start = Instant::now();
    let cancel_err = tool
        .execute(&cancel_ctx, json!({ "command": sleep_cmd, "timeout_secs": 30 }))
        .await
        .unwrap_err();
    assert!(matches!(cancel_err, ToolError::Cancelled));
    assert!(
        cancel_start.elapsed() < Duration::from_secs(10),
        "cancelled shell command should terminate promptly"
    );
}
