use std::io::Write;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use ppi_core::{AgentLoop, AllowAllPolicy, CoreError};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::commands::{CommandOutcome, ReplContext, dispatch_command};
use crate::modes::prepare_messages;
use crate::modes::print::render_events;
use crate::prompt::build_user_prompt;

/// Run the interactive no-TUI terminal REPL on process stdin/stdout/stderr.
pub async fn run_repl(ctx: &mut ReplContext) -> Result<()> {
    let reader = BufReader::new(tokio::io::stdin());
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    run_repl_io(reader, &mut stdout, &mut stderr, ctx, true).await
}

/// Run the interactive REPL against arbitrary async input and writers (testable offline).
pub async fn run_repl_io<R, W, E>(
    reader: R,
    out: &mut W,
    err: &mut E,
    ctx: &mut ReplContext,
    listen_ctrl_c: bool,
) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    W: Write + Send,
    E: Write + Send,
{
    let session_label = ctx
        .session
        .as_ref()
        .map(|s| s.id().to_string())
        .unwrap_or_else(|| "ephemeral".to_string());
    writeln!(
        err,
        "ppi interactive REPL — model: {}/{} | session: {session_label}",
        ctx.resolved.model.provider, ctx.resolved.model.id
    )?;
    writeln!(err, "Type /help for commands, /exit to quit.")?;
    err.flush()?;

    let active_cancel: Arc<Mutex<Option<CancellationToken>>> = Arc::new(Mutex::new(None));
    let ctrl_c_task = if listen_ctrl_c {
        let slot = Arc::clone(&active_cancel);
        Some(tokio::spawn(async move {
            while tokio::signal::ctrl_c().await.is_ok() {
                if let Some(token) = slot
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_ref()
                {
                    token.cancel();
                }
            }
        }))
    } else {
        None
    };

    let mut lines = reader.lines();
    loop {
        write!(err, "ppi> ")?;
        err.flush()?;

        let Some(line) = lines.next_line().await? else {
            writeln!(err)?;
            break;
        };

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if trimmed.starts_with('/') {
            let cmd_cancel = CancellationToken::new();
            set_active_cancel(&active_cancel, Some(cmd_cancel.clone()));
            let outcome = dispatch_command(trimmed, ctx, err, cmd_cancel).await;
            set_active_cancel(&active_cancel, None);

            match outcome {
                Ok(CommandOutcome::Continue) => {}
                Ok(CommandOutcome::Exit) => break,
                Err(error) => {
                    writeln!(err, "[error] {error}")?;
                    err.flush()?;
                }
            }
            continue;
        }

        let user_prompt = match build_user_prompt(&[trimmed.to_string()], None, &ctx.cwd) {
            Ok(prompt) if !prompt.is_empty() => prompt,
            Ok(_) => continue,
            Err(error) => {
                writeln!(err, "[error] {error}")?;
                err.flush()?;
                continue;
            }
        };

        let system_prompt = ctx.system_prompt();
        let history = ctx.current_messages();
        let (mut messages, start_idx) = prepare_messages(&system_prompt, &history, user_prompt);

        let agent = AgentLoop::new(
            Arc::clone(&ctx.provider),
            ctx.tools.clone(),
            Arc::new(AllowAllPolicy),
            ctx.agent_config(),
        );
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();

        let turn_cancel = CancellationToken::new();
        set_active_cancel(&active_cancel, Some(turn_cancel.clone()));

        let run_fut = agent.run(&mut messages, event_tx, turn_cancel);
        let render_fut = render_events(&mut event_rx, ctx.show_thinking, out, err);
        let (run_res, ()) = tokio::join!(run_fut, render_fut);

        set_active_cancel(&active_cancel, None);

        if let Err(persist_err) =
            ctx.record_turn_messages(&messages, start_idx, run_res.is_ok())
        {
            writeln!(err, "[error] Failed to persist session: {persist_err}")?;
            err.flush()?;
        }

        match run_res {
            Ok(summary) => {
                ctx.total_usage += summary.total_usage;
            }
            Err(CoreError::Cancelled) => {
                writeln!(err, "[aborted]")?;
                err.flush()?;
            }
            Err(error) => {
                writeln!(err, "[error] {error}")?;
                err.flush()?;
            }
        }
    }

    if let Some(task) = ctrl_c_task {
        task.abort();
    }
    Ok(())
}

fn set_active_cancel(
    slot: &Mutex<Option<CancellationToken>>,
    token: Option<CancellationToken>,
) {
    let mut guard = slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = token;
}
