use std::sync::Arc;

use anyhow::Result;
use ppi_core::{AgentEvent, AgentLoop, AgentRunResult, AllowAllPolicy, CoreError, Message};
use ppi_session::compact_session;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::commands::ReplContext;
use crate::modes::prepare_messages;
use crate::modes::rpc_wire::{RpcCommand, RpcEnvelope, write_err, write_event, write_ok};
use crate::prompt::build_user_prompt;

const DEFAULT_KEEP_RECENT: usize = 6;

struct ActiveRun {
    agent: Arc<AgentLoop>,
    cancel: CancellationToken,
    start_idx: usize,
    done_rx: oneshot::Receiver<(Vec<Message>, Result<AgentRunResult, CoreError>)>,
    event_rx: mpsc::UnboundedReceiver<AgentEvent>,
}

/// Run JSONL RPC mode over process stdin/stdout.
pub async fn run_rpc(ctx: &mut ReplContext) -> Result<()> {
    let reader = BufReader::new(tokio::io::stdin());
    let writer = tokio::io::stdout();
    run_rpc_io(reader, writer, ctx).await
}

/// Run JSONL RPC mode over arbitrary async streams (for in-memory E2E testing).
pub async fn run_rpc_io<R, W>(reader: R, mut writer: W, ctx: &mut ReplContext) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = reader.lines();
    let mut active: Option<ActiveRun> = None;
    let mut stdin_eof = false;

    loop {
        if stdin_eof && active.is_none() {
            break;
        }

        tokio::select! {
            biased;

            maybe_ev = next_active_event(&mut active) => {
                match maybe_ev {
                    Some(event) => {
                        if matches!(event, AgentEvent::AgentEnd { .. }) {
                            if let Some(run) = active.take() {
                                finish_active_run(run, ctx, &mut writer, Some(event)).await?;
                            }
                        } else {
                            write_event(&mut writer, event).await?;
                        }
                    }
                    None => {
                        if let Some(run) = active.take() {
                            finish_active_run(run, ctx, &mut writer, None).await?;
                        }
                    }
                }
            }

            line_res = next_stdin_line(&mut lines, stdin_eof) => {
                match line_res? {
                    None => stdin_eof = true,
                    Some(raw_line) => {
                        let trimmed = raw_line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if handle_rpc_line(trimmed, ctx, &mut active, &mut writer).await? {
                            break;
                        }
                    }
                }
            }
        }
    }

    if let Some(run) = active.take() {
        run.cancel.cancel();
    }
    Ok(())
}

async fn next_active_event(active: &mut Option<ActiveRun>) -> Option<AgentEvent> {
    match active.as_mut() {
        Some(run) => run.event_rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn next_stdin_line<R: AsyncBufRead + Unpin>(
    lines: &mut tokio::io::Lines<R>,
    eof: bool,
) -> std::io::Result<Option<String>> {
    if eof {
        std::future::pending().await
    } else {
        lines.next_line().await
    }
}

async fn finish_active_run<W: AsyncWrite + Unpin>(
    mut run: ActiveRun,
    ctx: &mut ReplContext,
    writer: &mut W,
    end_event: Option<AgentEvent>,
) -> Result<()> {
    let mut deferred_end = end_event;
    while let Ok(ev) = run.event_rx.try_recv() {
        if matches!(ev, AgentEvent::AgentEnd { .. }) {
            deferred_end = Some(ev);
        } else {
            write_event(writer, ev).await?;
        }
    }

    if let Ok((messages, run_res)) = run.done_rx.await {
        ctx.record_turn_messages(&messages, run.start_idx, run_res.is_ok())?;
        if let Ok(summary) = run_res {
            ctx.total_usage += summary.total_usage;
        }
    }

    if let Some(ev) = deferred_end {
        write_event(writer, ev).await?;
    }
    Ok(())
}

async fn handle_rpc_line<W: AsyncWrite + Unpin>(
    line: &str,
    ctx: &mut ReplContext,
    active: &mut Option<ActiveRun>,
    writer: &mut W,
) -> Result<bool> {
    let envelope: RpcEnvelope = match serde_json::from_str(line) {
        Ok(env) => env,
        Err(err) => {
            write_err(writer, None, "parse", format!("Invalid JSON command: {err}")).await?;
            return Ok(false);
        }
    };

    let id = envelope.id;
    match envelope.cmd {
        RpcCommand::Prompt { message, streaming } => {
            handle_prompt(id, message, streaming, ctx, active, writer).await?;
        }
        RpcCommand::Steer { message } => match active.as_ref() {
            Some(run) => {
                run.agent.steer(message);
                write_ok(writer, id, "steer", json!({ "queued": true })).await?;
            }
            None => write_err(writer, id, "steer", "No active prompt run to steer".into()).await?,
        },
        RpcCommand::FollowUp { message } => match active.as_ref() {
            Some(run) => {
                run.agent.follow_up(message);
                write_ok(writer, id, "follow_up", json!({ "queued": true })).await?;
            }
            None => {
                write_err(
                    writer,
                    id,
                    "follow_up",
                    "No active prompt run for follow_up".into(),
                )
                .await?;
            }
        },
        RpcCommand::Abort => {
            let aborted = active
                .as_ref()
                .map(|run| {
                    run.cancel.cancel();
                    true
                })
                .unwrap_or(false);
            write_ok(writer, id, "abort", json!({ "aborted": aborted })).await?;
        }
        RpcCommand::GetState => {
            let data = json!({
                "is_running": active.is_some(),
                "provider": ctx.resolved.model.provider,
                "model": ctx.resolved.model.id,
                "session_id": ctx.session.as_ref().map(|s| s.id()),
                "session_path": ctx.session.as_ref().map(|s| s.path().display().to_string()),
                "message_count": ctx.current_messages().len(),
                "total_usage": ctx.total_usage,
            });
            write_ok(writer, id, "get_state", data).await?;
        }
        RpcCommand::Compact { keep_recent } => {
            handle_compact(id, keep_recent, ctx, active.is_some(), writer).await?;
        }
        RpcCommand::NewSession => {
            handle_new_session(id, ctx, active.is_some(), writer).await?;
        }
        RpcCommand::Shutdown => {
            if let Some(run) = active.take() {
                run.cancel.cancel();
            }
            write_ok(writer, id, "shutdown", json!({ "shutdown": true })).await?;
            return Ok(true);
        }
    }

    Ok(false)
}

async fn handle_prompt<W: AsyncWrite + Unpin>(
    id: Option<Value>,
    message: String,
    streaming: Option<Value>,
    ctx: &mut ReplContext,
    active: &mut Option<ActiveRun>,
    writer: &mut W,
) -> Result<()> {
    if let Some(run) = active.as_ref() {
        return match streaming.as_ref().and_then(Value::as_str) {
            Some("steer") => {
                run.agent.steer(message);
                write_ok(writer, id, "prompt", json!({ "queued": "steer" })).await
            }
            Some("follow_up") => {
                run.agent.follow_up(message);
                write_ok(writer, id, "prompt", json!({ "queued": "follow_up" })).await
            }
            _ => {
                write_err(
                    writer,
                    id,
                    "prompt",
                    "A prompt is already running; pass streaming=\"steer\"|\"follow_up\" or send abort"
                        .into(),
                )
                .await
            }
        };
    }

    let user_prompt = match build_user_prompt(&[message], None, &ctx.cwd) {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => {
            return write_err(writer, id, "prompt", "Prompt message cannot be empty".into()).await;
        }
        Err(err) => return write_err(writer, id, "prompt", err.to_string()).await,
    };

    let (mut messages, start_idx) =
        prepare_messages(&ctx.system_prompt(), &ctx.current_messages(), user_prompt);
    let agent = Arc::new(AgentLoop::new(
        Arc::clone(&ctx.provider),
        ctx.tools.clone(),
        Arc::new(AllowAllPolicy),
        ctx.agent_config(),
    ));
    let cancel = CancellationToken::new();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (done_tx, done_rx) = oneshot::channel();

    let run_agent = Arc::clone(&agent);
    let run_cancel = cancel.clone();
    tokio::spawn(async move {
        let res = run_agent.run(&mut messages, event_tx, run_cancel).await;
        let _ = done_tx.send((messages, res));
    });

    *active = Some(ActiveRun {
        agent,
        cancel,
        start_idx,
        done_rx,
        event_rx,
    });
    write_ok(writer, id, "prompt", json!({ "started": true })).await
}

async fn handle_compact<W: AsyncWrite + Unpin>(
    id: Option<Value>,
    keep_recent: Option<usize>,
    ctx: &mut ReplContext,
    is_running: bool,
    writer: &mut W,
) -> Result<()> {
    if is_running {
        return write_err(
            writer,
            id,
            "compact",
            "Cannot compact while a prompt is running".into(),
        )
        .await;
    }

    let Some(session) = ctx.session.as_mut() else {
        return write_err(writer, id, "compact", "No active session to compact".into()).await;
    };

    let keep = keep_recent.unwrap_or(DEFAULT_KEEP_RECENT);
    match compact_session(
        session,
        ctx.provider.as_ref(),
        &ctx.resolved.model,
        keep,
        CancellationToken::new(),
    )
    .await
    {
        Ok(res) => {
            write_ok(
                writer,
                id,
                "compact",
                json!({
                    "entry_id": res.entry_id,
                    "summary": res.summary,
                    "tokens_before": res.tokens_before,
                    "tokens_after": res.tokens_after,
                    "kept_messages": res.kept_messages,
                }),
            )
            .await
        }
        Err(err) => write_err(writer, id, "compact", err.to_string()).await,
    }
}

async fn handle_new_session<W: AsyncWrite + Unpin>(
    id: Option<Value>,
    ctx: &mut ReplContext,
    is_running: bool,
    writer: &mut W,
) -> Result<()> {
    if is_running {
        return write_err(
            writer,
            id,
            "new_session",
            "Cannot start a new session while a prompt is running".into(),
        )
        .await;
    }

    match ctx.start_new_session() {
        Ok(info) => {
            let data = json!({
                "session_id": info.as_ref().map(|(sid, _)| sid.as_str()),
                "session_path": info.as_ref().map(|(_, p)| p.display().to_string()),
            });
            write_ok(writer, id, "new_session", data).await
        }
        Err(err) => write_err(writer, id, "new_session", err.to_string()).await,
    }
}
