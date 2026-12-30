use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::Duration;

use ppi_core::{ContentBlock, Message, ModelSpec, ProviderCompat, Role, ToolCall};
use ppi_providers::{MockProvider, MockTurn};
use ppi_session::{
    EntryPayload, SESSION_VERSION, Session, SessionError, SessionHeader, compact_session,
    estimate_tokens, sessions_dir_for_cwd,
};
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn test_model() -> ModelSpec {
    ModelSpec {
        id: "mock-model".to_string(),
        provider: "mock".to_string(),
        name: "Mock Model".to_string(),
        context_window: 128_000,
        max_output_tokens: 4096,
        supports_thinking: true,
        compat: ProviderCompat::openai_default(),
    }
}

#[test]
fn create_append_reopen_roundtrip_all_payloads() {
    let tmp = TempDir::new().unwrap();
    let ppi_home = tmp.path().join("ppi_home");
    let cwd = tmp.path().join("workspace");
    fs::create_dir_all(&cwd).unwrap();

    let mut session = Session::create(&ppi_home, &cwd).unwrap();
    assert_eq!(session.header().version, SESSION_VERSION);
    assert_eq!(session.header().cwd, cwd);
    assert!(session.head_id().is_none());
    assert!(session.entries().is_empty());

    // Verify raw JSONL header carries `"type":"session"`.
    let raw_header = fs::read_to_string(session.path()).unwrap();
    let header_val: serde_json::Value =
        serde_json::from_str(raw_header.lines().next().unwrap()).unwrap();
    assert_eq!(header_val["type"], "session");
    assert_eq!(header_val["version"], SESSION_VERSION);

    let id1 = session.append_message(Message::user("hello agent")).unwrap();
    assert_eq!(id1.len(), 8);
    assert!(id1.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(session.head_id(), Some(id1.as_str()));

    let asst_tool = Message::assistant(vec![
        ContentBlock::Thinking {
            text: "need to inspect Cargo.toml".to_string(),
        },
        ContentBlock::Text {
            text: "Checking file.".to_string(),
        },
        ContentBlock::ToolCall(ToolCall {
            id: "call_1".to_string(),
            name: "read".to_string(),
            arguments: json!({ "path": "Cargo.toml", "limit": 20 }),
        }),
    ]);
    let id2 = session.append_message(asst_tool.clone()).unwrap();
    let id3 = session
        .append_message(Message::tool_result("call_1", "read", "[workspace]", false))
        .unwrap();
    let id4 = session
        .append_model_change("deepseek", "deepseek-reasoner")
        .unwrap();
    let id5 = session
        .append_metadata("tag", json!({ "phase": 3, "ok": true }))
        .unwrap();

    let reopened = Session::open(session.path()).unwrap();
    assert_eq!(reopened.id(), session.id());
    assert_eq!(reopened.header(), session.header());
    assert_eq!(reopened.head_id(), Some(id5.as_str()));
    assert_eq!(reopened.entries().len(), 5);

    assert_eq!(reopened.entries()[0].parent_id, None);
    assert_eq!(reopened.entries()[1].parent_id.as_deref(), Some(id1.as_str()));
    assert_eq!(reopened.entries()[2].parent_id.as_deref(), Some(id2.as_str()));
    assert_eq!(reopened.entries()[3].parent_id.as_deref(), Some(id3.as_str()));
    assert_eq!(reopened.entries()[4].parent_id.as_deref(), Some(id4.as_str()));

    match &reopened.entries()[1].payload {
        EntryPayload::Message { message } => assert_eq!(message, &asst_tool),
        other => panic!("expected message payload, got {other:?}"),
    }
    match &reopened.entries()[3].payload {
        EntryPayload::ModelChange { provider, model } => {
            assert_eq!(provider, "deepseek");
            assert_eq!(model, "deepseek-reasoner");
        }
        other => panic!("expected model_change payload, got {other:?}"),
    }
    match &reopened.entries()[4].payload {
        EntryPayload::Metadata { key, value } => {
            assert_eq!(key, "tag");
            assert_eq!(value, &json!({ "phase": 3, "ok": true }));
        }
        other => panic!("expected metadata payload, got {other:?}"),
    }
}

#[test]
fn open_tolerates_crash_truncated_trailing_line_and_repairs_on_append() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("crash.jsonl");

    let mut session = Session::create_at(&path, tmp.path()).unwrap();
    let id1 = session.append_message(Message::user("first")).unwrap();
    let id2 = session
        .append_message(Message::assistant_text("second"))
        .unwrap();

    // Simulate a crash leaving a half-written JSON line with incomplete UTF-8 bytes and no newline.
    {
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{\"id\":\"deadbeef\",\"parent_id\":\"")
            .unwrap();
        file.write_all(&[0xE4, 0xB8]).unwrap(); // truncated 3-byte UTF-8 sequence
        file.flush().unwrap();
    }

    let mut recovered = Session::open(&path).unwrap();
    assert_eq!(recovered.entries().len(), 2);
    assert_eq!(recovered.head_id(), Some(id2.as_str()));
    assert_eq!(recovered.entries()[0].id, id1);

    // Appending after recovery must truncate the corrupt tail so subsequent opens stay clean.
    let id3 = recovered
        .append_message(Message::user("after crash"))
        .unwrap();
    let reopened = Session::open(&path).unwrap();
    assert_eq!(reopened.entries().len(), 3);
    assert_eq!(reopened.head_id(), Some(id3.as_str()));
    let msgs = reopened.build_messages();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[2].text_content(), "after crash");
}

#[test]
fn open_rejects_corrupt_middle_line_and_invalid_header() {
    let tmp = TempDir::new().unwrap();

    // Invalid header type
    let bad_header = tmp.path().join("bad_header.jsonl");
    fs::write(
        &bad_header,
        r#"{"type":"not_session","version":1,"id":"x","timestamp":"2026-01-01T00:00:00Z","cwd":"."}"#,
    )
    .unwrap();
    assert!(matches!(
        Session::open(&bad_header),
        Err(SessionError::InvalidHeader(_))
    ));

    // Empty file
    let empty_file = tmp.path().join("empty.jsonl");
    fs::write(&empty_file, "   \n\n").unwrap();
    assert!(matches!(
        Session::open(&empty_file),
        Err(SessionError::InvalidHeader(_))
    ));

    // Missing file
    assert!(matches!(
        Session::open(&tmp.path().join("missing.jsonl")),
        Err(SessionError::NotFound(_))
    ));

    // Corrupt middle line (not the last line) must fail.
    let mid_corrupt = tmp.path().join("mid_corrupt.jsonl");
    let mut s = Session::create_at(&mid_corrupt, tmp.path()).unwrap();
    s.append_message(Message::user("one")).unwrap();
    let valid_line = {
        let mut s2 = Session::create_at(&tmp.path().join("helper.jsonl"), tmp.path()).unwrap();
        s2.append_message(Message::user("two")).unwrap();
        fs::read_to_string(s2.path())
            .unwrap()
            .lines()
            .nth(1)
            .unwrap()
            .to_string()
    };
    {
        let mut file = OpenOptions::new().append(true).open(&mid_corrupt).unwrap();
        writeln!(file, "{{not valid json").unwrap();
        writeln!(file, "{valid_line}").unwrap();
    }
    assert!(matches!(
        Session::open(&mid_corrupt),
        Err(SessionError::Json(_))
    ));
}

#[test]
fn in_place_branching_and_prefix_matching() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("branch.jsonl");
    let mut session = Session::create_at(&path, tmp.path()).unwrap();

    let e1 = session.append_message(Message::user("root question")).unwrap();
    let e2 = session
        .append_message(Message::assistant_text("answer A1"))
        .unwrap();
    let e3 = session.append_message(Message::user("follow-up A2")).unwrap();

    assert_eq!(session.active_branch().len(), 3);

    // Branch back to e1 using a unique prefix (first 6 chars, guaranteed unique here).
    let prefix = &e1[..6];
    session.branch_to(prefix).unwrap();
    assert_eq!(session.head_id(), Some(e1.as_str()));
    assert_eq!(session.active_branch().len(), 1);

    // Append new sibling branch B from e1.
    let b1 = session
        .append_message(Message::assistant_text("answer B1"))
        .unwrap();
    let b2 = session.append_message(Message::user("follow-up B2")).unwrap();

    // Total tree holds all 5 entries; active branch has root -> b1 -> b2.
    assert_eq!(session.entries().len(), 5);
    let active_ids: Vec<&str> = session
        .active_branch()
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(active_ids, vec![e1.as_str(), b1.as_str(), b2.as_str()]);

    let msgs = session.build_messages();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0].text_content(), "root question");
    assert_eq!(msgs[1].text_content(), "answer B1");
    assert_eq!(msgs[2].text_content(), "follow-up B2");

    // Reopening starts at the last written entry (b2), preserving branch B.
    let mut reopened = Session::open(&path).unwrap();
    assert_eq!(reopened.head_id(), Some(b2.as_str()));
    assert_eq!(reopened.active_branch().len(), 3);

    // Can still jump back to branch A (e3) without losing anything!
    reopened.branch_to(&e3).unwrap();
    let branch_a_ids: Vec<&str> = reopened
        .active_branch()
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(branch_a_ids, vec![e1.as_str(), e2.as_str(), e3.as_str()]);

    // Missing and empty targets fail with InvalidBranch.
    assert!(matches!(
        reopened.branch_to("zzzzzzzz"),
        Err(SessionError::InvalidBranch(_))
    ));
    assert!(matches!(
        reopened.branch_to("   "),
        Err(SessionError::InvalidBranch(_))
    ));
}

#[test]
fn build_messages_skips_system_and_respects_latest_compaction() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("compact_build.jsonl");
    let mut session = Session::create_at(&path, tmp.path()).unwrap();

    session
        .append_message(Message::system("stale system prompt"))
        .unwrap();
    let m1 = session.append_message(Message::user("turn 1")).unwrap();
    let m2 = session
        .append_message(Message::assistant_text("reply 1"))
        .unwrap();
    let m3 = session.append_message(Message::user("turn 2")).unwrap();
    let m4 = session
        .append_message(Message::assistant_text("reply 2"))
        .unwrap();

    let pre = session.build_messages();
    assert_eq!(pre.len(), 4);
    assert!(pre.iter().all(|m| m.role != Role::System));

    // Append first compaction keeping from m3 onward.
    session
        .append_compaction("Summary one".to_string(), Some(m3.clone()), Some(50))
        .unwrap();
    let m5 = session.append_message(Message::user("turn 3")).unwrap();
    let m6 = session
        .append_message(Message::assistant_text("reply 3"))
        .unwrap();

    let after_c1 = session.build_messages();
    assert_eq!(after_c1.len(), 5);
    assert_eq!(after_c1[0].role, Role::User);
    assert!(after_c1[0].text_content().contains("Summary one"));
    assert_eq!(after_c1[1].text_content(), "turn 2");
    assert_eq!(after_c1[2].text_content(), "reply 2");
    assert_eq!(after_c1[3].text_content(), "turn 3");
    assert_eq!(after_c1[4].text_content(), "reply 3");

    // Append second compaction keeping from m5 onward.
    session
        .append_compaction("Summary two".to_string(), Some(m5.clone()), Some(80))
        .unwrap();
    session.append_message(Message::user("turn 4")).unwrap();

    let after_c2 = session.build_messages();
    assert_eq!(after_c2.len(), 4);
    assert!(after_c2[0].text_content().contains("Summary two"));
    assert_eq!(after_c2[1].text_content(), "turn 3");
    assert_eq!(after_c2[2].text_content(), "reply 3");
    assert_eq!(after_c2[3].text_content(), "turn 4");

    // Branching back before compaction restores original pre-compaction turns.
    session.branch_to(&m2).unwrap();
    let restored = session.build_messages();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].text_content(), "turn 1");
    assert_eq!(restored[1].text_content(), "reply 1");
    let _ = (m1, m4, m6);
}

#[tokio::test]
async fn compact_session_with_mock_provider_preserves_tree_and_keeps_recent() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("compact_live.jsonl");
    let mut session = Session::create_at(&path, tmp.path()).unwrap();

    let long_a = "alpha ".repeat(100);
    let long_b = "beta ".repeat(100);
    session.append_message(Message::user(&long_a)).unwrap();
    session
        .append_message(Message::assistant_text(&long_b))
        .unwrap();
    session.append_message(Message::user("recent user")).unwrap();
    session
        .append_message(Message::assistant_text("recent assistant"))
        .unwrap();

    let provider = MockProvider::new(vec![
        MockTurn::thinking_and_text("condensing", "Concise summary of alpha/beta."),
        MockTurn::text("Second round summary."),
    ]);
    let model = test_model();

    let res = compact_session(&mut session, &provider, &model, 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(res.entry_id.len(), 8);
    assert_eq!(res.summary, "Concise summary of alpha/beta.");
    assert_eq!(res.kept_messages, 2);
    assert!(res.tokens_before > res.tokens_after);

    // Original 4 entries remain intact in the tree + 1 new compaction entry.
    assert_eq!(session.entries().len(), 5);
    assert!(matches!(
        session.entries()[4].payload,
        EntryPayload::Compaction { .. }
    ));

    // Reconstructed messages contain summary + 2 kept recent messages.
    let msgs = session.build_messages();
    assert_eq!(msgs.len(), 3);
    assert!(msgs[0].text_content().contains("Concise summary of alpha/beta."));
    assert_eq!(msgs[1].text_content(), "recent user");
    assert_eq!(msgs[2].text_content(), "recent assistant");

    // Verify MockProvider received only the older messages to summarize (not recent kept ones).
    let reqs = provider.recorded_requests();
    assert_eq!(reqs.len(), 1);
    let prompt_text = reqs[0].messages[1].text_content();
    assert!(prompt_text.contains("alpha"));
    assert!(prompt_text.contains("beta"));
    assert!(!prompt_text.contains("recent assistant"));

    // Subsequent re-compaction includes prior summary and keeps newer messages.
    session.append_message(Message::user("newest turn")).unwrap();
    let res2 = compact_session(&mut session, &provider, &model, 1, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(res2.summary, "Second round summary.");
    assert_eq!(res2.kept_messages, 1);
    let reqs = provider.recorded_requests();
    assert!(reqs[1].messages[1]
        .text_content()
        .contains("Concise summary of alpha/beta."));
    let msgs2 = session.build_messages();
    assert_eq!(msgs2.len(), 2);
    assert!(msgs2[0].text_content().contains("Second round summary."));
    assert_eq!(msgs2[1].text_content(), "newest turn");
}

#[tokio::test]
async fn compact_session_edge_cases_empty_short_tool_boundary_and_cancel() {
    let tmp = TempDir::new().unwrap();
    let model = test_model();

    // 1. Empty session returns EmptySession.
    let mut empty = Session::create_at(&tmp.path().join("empty.jsonl"), tmp.path()).unwrap();
    let provider = MockProvider::new(vec![]);
    assert!(matches!(
        compact_session(&mut empty, &provider, &model, 2, CancellationToken::new()).await,
        Err(SessionError::EmptySession)
    ));

    // 2. Short session where keep_recent >= message_count still summarizes cleanly.
    let mut short = Session::create_at(&tmp.path().join("short.jsonl"), tmp.path()).unwrap();
    short.append_message(Message::user("only one turn")).unwrap();
    short
        .append_message(Message::assistant_text("only one reply"))
        .unwrap();
    let provider = MockProvider::new(vec![MockTurn::text("Short session summary.")]);
    let res = compact_session(&mut short, &provider, &model, 6, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(res.kept_messages, 0);
    assert_eq!(short.build_messages().len(), 1);
    assert!(short.build_messages()[0]
        .text_content()
        .contains("Short session summary."));

    // 3. Tool-call boundary: keep_recent=2 on [User, Asst(ToolCall), Tool, Asst] shifts back to keep Asst(ToolCall).
    let mut tool_sess = Session::create_at(&tmp.path().join("tool.jsonl"), tmp.path()).unwrap();
    tool_sess.append_message(Message::user("read file")).unwrap();
    tool_sess
        .append_message(Message::assistant(vec![ContentBlock::ToolCall(ToolCall {
            id: "tc1".to_string(),
            name: "read".to_string(),
            arguments: json!({"path": "a.rs"}),
        })]))
        .unwrap();
    tool_sess
        .append_message(Message::tool_result("tc1", "read", "fn main() {}", false))
        .unwrap();
    tool_sess
        .append_message(Message::assistant_text("Done reading."))
        .unwrap();

    let provider = MockProvider::new(vec![MockTurn::text("User asked to read file.")]);
    let res = compact_session(&mut tool_sess, &provider, &model, 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(res.kept_messages, 3);
    let built = tool_sess.build_messages();
    assert_eq!(built.len(), 4);
    assert_eq!(built[1].role, Role::Assistant);
    assert_eq!(built[2].role, Role::Tool);
    assert_eq!(built[3].role, Role::Assistant);

    // 4. Cancelled token returns Provider error without modifying session.
    let cancel = CancellationToken::new();
    cancel.cancel();
    let entries_before = tool_sess.entries().len();
    let err = compact_session(&mut tool_sess, &provider, &model, 1, cancel).await;
    assert!(matches!(err, Err(SessionError::Provider(_))));
    assert_eq!(tool_sess.entries().len(), entries_before);
}

#[test]
fn estimate_tokens_covers_text_thinking_and_tool_calls() {
    assert_eq!(estimate_tokens(&[]), 0);
    assert_eq!(estimate_tokens(&[Message::user("hi")]), 1);
    assert_eq!(estimate_tokens(&[Message::user("a".repeat(400))]), 100);

    let rich = Message::assistant(vec![
        ContentBlock::Thinking {
            text: "t".repeat(40),
        },
        ContentBlock::Text {
            text: "x".repeat(40),
        },
        ContentBlock::ToolCall(ToolCall {
            id: "c1".to_string(),
            name: "edit".to_string(),
            arguments: json!({"path": "src/main.rs", "old": "foo", "new": "bar"}),
        }),
    ]);
    assert!(estimate_tokens(&[rich]) > 25);
}

#[test]
fn discovery_latest_list_and_find_for_cwd() {
    let tmp = TempDir::new().unwrap();
    let ppi_home = tmp.path().join("home");
    let cwd = tmp.path().join("my project");
    fs::create_dir_all(&cwd).unwrap();

    let dir = sessions_dir_for_cwd(&ppi_home, &cwd);
    assert!(dir.starts_with(ppi_home.join("sessions")));
    let dir_name = dir.file_name().unwrap().to_string_lossy();
    assert!(dir_name.starts_with("--") && dir_name.ends_with("--"));

    // Before any session exists.
    assert!(Session::list_for_cwd(&ppi_home, &cwd).unwrap().is_empty());
    assert!(Session::latest_for_cwd(&ppi_home, &cwd).unwrap().is_none());

    // Create two sessions with distinct timestamps.
    let mut s1 = Session::create(&ppi_home, &cwd).unwrap();
    s1.append_message(Message::user("first session prompt"))
        .unwrap();
    thread::sleep(Duration::from_millis(15));

    let mut s2 = Session::create(&ppi_home, &cwd).unwrap();
    s2.append_message(Message::user("second session prompt"))
        .unwrap();
    s2.append_message(Message::assistant_text("second reply"))
        .unwrap();

    // Put an unreadable corrupt file into the dir — listing should skip it gracefully.
    fs::write(dir.join("broken.jsonl"), "not-a-header\n").unwrap();

    let list = Session::list_for_cwd(&ppi_home, &cwd).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, s2.id());
    assert_eq!(list[0].message_count, 2);
    assert_eq!(list[0].preview, "second session prompt");
    assert_eq!(list[1].id, s1.id());
    assert_eq!(list[1].message_count, 1);

    let latest = Session::latest_for_cwd(&ppi_home, &cwd).unwrap().unwrap();
    assert_eq!(latest.id(), s2.id());

    // Updating s1 makes s1 the latest!
    thread::sleep(Duration::from_millis(15));
    s1.append_message(Message::user("revived s1")).unwrap();
    let latest_after = Session::latest_for_cwd(&ppi_home, &cwd).unwrap().unwrap();
    assert_eq!(latest_after.id(), s1.id());

    // find_for_cwd by exact file path, exact ID, and ID prefix.
    let by_path = Session::find_for_cwd(&ppi_home, &cwd, &s2.path().to_string_lossy()).unwrap();
    assert_eq!(by_path.id(), s2.id());

    let by_id = Session::find_for_cwd(&ppi_home, &cwd, s2.id()).unwrap();
    assert_eq!(by_id.id(), s2.id());

    let prefix = &s2.id()[..8];
    let by_prefix = Session::find_for_cwd(&ppi_home, &cwd, prefix).unwrap();
    assert_eq!(by_prefix.id(), s2.id());

    assert!(matches!(
        Session::find_for_cwd(&ppi_home, &cwd, "nonexistent-session"),
        Err(SessionError::NotFound(_))
    ));
}

#[test]
fn session_header_serde_contract() {
    let header = SessionHeader {
        version: SESSION_VERSION,
        id: "abc-123".to_string(),
        timestamp: chrono::Utc::now(),
        cwd: Path::new("/workspace/ppi").to_path_buf(),
        parent_session: Some(Path::new("prev.jsonl").to_path_buf()),
    };
    let json_str = serde_json::to_string(&header).unwrap();
    let val: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(val["type"], "session");
    assert_eq!(val["parent_session"], "prev.jsonl");
    let decoded: SessionHeader = serde_json::from_str(&json_str).unwrap();
    assert_eq!(decoded, header);
}
