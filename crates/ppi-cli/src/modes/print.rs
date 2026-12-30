use std::io::Write;
use std::sync::Arc;

use anyhow::Result;
use ppi_core::{
    AgentConfig, AgentEvent, AgentLoop, AgentRunResult, AllowAllPolicy, LlmProvider, ToolRegistry,
};
use ppi_session::Session;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{persist_new_messages, prepare_messages};

const MAX_TOOL_ARG_SUMMARY_CHARS: usize = 80;
const MAX_TOOL_ERR_SUMMARY_CHARS: usize = 120;

/// Run single-shot print mode without session persistence (backwards-compatible helper).
#[allow(clippy::too_many_arguments)]
pub async fn run_print(
    provider: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
    config: AgentConfig,
    system_prompt: String,
    user_prompt: String,
    show_thinking: bool,
    out: &mut (impl Write + Send),
    err: &mut (impl Write + Send),
    cancel: CancellationToken,
) -> Result<AgentRunResult> {
    let mut no_session = None;
    run_print_with_session(
        provider,
        tools,
        config,
        system_prompt,
        user_prompt,
        show_thinking,
        &mut no_session,
        out,
        err,
        cancel,
    )
    .await
}

/// Run single-shot print mode with optional `Session` history loading and persistence.
#[allow(clippy::too_many_arguments)]
pub async fn run_print_with_session(
    provider: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
    config: AgentConfig,
    system_prompt: String,
    user_prompt: String,
    show_thinking: bool,
    session: &mut Option<Session>,
    out: &mut (impl Write + Send),
    err: &mut (impl Write + Send),
    cancel: CancellationToken,
) -> Result<AgentRunResult> {
    let history = session
        .as_ref()
        .map(Session::build_messages)
        .unwrap_or_default();
    let (mut messages, start_idx) = prepare_messages(&system_prompt, &history, user_prompt);

    let agent = AgentLoop::new(provider, tools, Arc::new(AllowAllPolicy), config);
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    let run_fut = agent.run(&mut messages, event_tx, cancel);
    let render_fut = render_events(&mut event_rx, show_thinking, out, err);

    let (run_result, ()) = tokio::join!(run_fut, render_fut);
    persist_new_messages(session, &messages, start_idx, run_result.is_ok())?;
    Ok(run_result?)
}

pub(crate) async fn render_events(
    event_rx: &mut mpsc::UnboundedReceiver<AgentEvent>,
    show_thinking: bool,
    out: &mut (impl Write + Send),
    err: &mut (impl Write + Send),
) {
    let mut in_thinking = false;
    let mut wrote_text = false;
    let mut text_ends_with_newline = true;

    while let Some(event) = event_rx.recv().await {
        match event {
            AgentEvent::ThinkingDelta { delta } => {
                if show_thinking && !delta.is_empty() {
                    if !in_thinking {
                        let _ = writeln!(err, "[thinking]");
                        in_thinking = true;
                    }
                    let _ = write!(err, "{delta}");
                    let _ = err.flush();
                }
            }
            AgentEvent::TextDelta { delta } => {
                finish_thinking_block(&mut in_thinking, err);
                if !delta.is_empty() {
                    let _ = write!(out, "{delta}");
                    let _ = out.flush();
                    wrote_text = true;
                    text_ends_with_newline = delta.ends_with('\n');
                }
            }
            AgentEvent::MessageEnd { .. } => {
                finish_thinking_block(&mut in_thinking, err);
            }
            AgentEvent::ToolExecStart {
                name, arguments, ..
            } => {
                finish_thinking_block(&mut in_thinking, err);
                ensure_text_newline(&mut text_ends_with_newline, wrote_text, out);
                let summary = summarize_tool_args(&arguments);
                if summary.is_empty() {
                    let _ = writeln!(err, "[tool] {name}");
                } else {
                    let _ = writeln!(err, "[tool] {name} {summary}");
                }
                let _ = err.flush();
            }
            AgentEvent::ToolExecEnd { name, output, .. } => {
                if output.is_error {
                    let detail = first_line_truncated(&output.content, MAX_TOOL_ERR_SUMMARY_CHARS);
                    let _ = writeln!(err, "[tool] {name} error: {detail}");
                    let _ = err.flush();
                }
            }
            AgentEvent::AgentEnd {
                total_usage,
                stop_reason,
            } => {
                finish_thinking_block(&mut in_thinking, err);
                ensure_text_newline(&mut text_ends_with_newline, wrote_text, out);
                if total_usage.cache_read_tokens > 0 || total_usage.cache_write_tokens > 0 {
                    let _ = writeln!(
                        err,
                        "[usage] in={} out={} cache_read={} cache_write={} stop={:?}",
                        total_usage.input_tokens,
                        total_usage.output_tokens,
                        total_usage.cache_read_tokens,
                        total_usage.cache_write_tokens,
                        stop_reason,
                    );
                } else {
                    let _ = writeln!(
                        err,
                        "[usage] in={} out={} stop={:?}",
                        total_usage.input_tokens, total_usage.output_tokens, stop_reason,
                    );
                }
                let _ = err.flush();
            }
            AgentEvent::Error { message } => {
                finish_thinking_block(&mut in_thinking, err);
                let _ = writeln!(err, "[error] {message}");
                let _ = err.flush();
            }
            AgentEvent::AgentStart
            | AgentEvent::TurnStart { .. }
            | AgentEvent::ToolCallReady { .. }
            | AgentEvent::TurnEnd { .. } => {}
        }
    }

    finish_thinking_block(&mut in_thinking, err);
    ensure_text_newline(&mut text_ends_with_newline, wrote_text, out);
}

fn finish_thinking_block(in_thinking: &mut bool, err: &mut impl Write) {
    if *in_thinking {
        let _ = writeln!(err);
        let _ = err.flush();
        *in_thinking = false;
    }
}

fn ensure_text_newline(text_ends_with_newline: &mut bool, wrote_text: bool, out: &mut impl Write) {
    if wrote_text && !*text_ends_with_newline {
        let _ = writeln!(out);
        let _ = out.flush();
        *text_ends_with_newline = true;
    }
}

fn summarize_tool_args(args: &serde_json::Value) -> String {
    if let Some(map) = args.as_object() {
        for key in ["path", "command", "pattern"] {
            if let Some(val) = map.get(key).and_then(|v| v.as_str()) {
                return format!("{key}={}", truncate_chars(val, MAX_TOOL_ARG_SUMMARY_CHARS));
            }
        }
        if map.is_empty() {
            return String::new();
        }
    }
    truncate_chars(&args.to_string(), MAX_TOOL_ARG_SUMMARY_CHARS)
}

fn first_line_truncated(text: &str, max_chars: usize) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    truncate_chars(first, max_chars)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}
