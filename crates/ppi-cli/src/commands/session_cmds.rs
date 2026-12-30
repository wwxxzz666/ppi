use std::io::Write;

use anyhow::{Context, Result, bail};
use ppi_session::{EntryPayload, Session, SessionEntry, compact_session};
use tokio_util::sync::CancellationToken;

use super::ReplContext;

const DEFAULT_KEEP_RECENT: usize = 6;
const MAX_BRANCH_LIST: usize = 20;
const PREVIEW_CHARS: usize = 64;

pub fn cmd_new(ctx: &mut ReplContext, out: &mut impl Write) -> Result<()> {
    if let Some((id, path)) = ctx.start_new_session()? {
        writeln!(out, "Started new session {id} ({})", path.display())?;
    } else {
        writeln!(out, "Cleared ephemeral session history.")?;
    }
    out.flush()?;
    Ok(())
}

pub fn cmd_resume(arg: Option<&str>, ctx: &mut ReplContext, out: &mut impl Write) -> Result<()> {
    let Some(home) = ctx.ppi_home.as_deref() else {
        writeln!(
            out,
            "Session directory unavailable (set PPI_HOME or HOME)."
        )?;
        out.flush()?;
        return Ok(());
    };

    match arg {
        None => {
            let sessions = Session::list_for_cwd(home, &ctx.cwd)?;
            if sessions.is_empty() {
                writeln!(out, "No saved sessions for {}.", ctx.cwd.display())?;
            } else {
                writeln!(out, "Saved sessions for {}:", ctx.cwd.display())?;
                for summary in sessions.iter().take(15) {
                    let preview = truncate_single_line(&summary.preview, PREVIEW_CHARS);
                    writeln!(
                        out,
                        "  {}  ({} msgs, {})  {}",
                        summary.id,
                        summary.message_count,
                        summary.updated_at.format("%Y-%m-%d %H:%M"),
                        preview
                    )?;
                }
            }
        }
        Some(id_or_path) => {
            let resumed = Session::find_for_cwd(home, &ctx.cwd, id_or_path)?;
            let id = resumed.id().to_string();
            let msg_count = resumed.build_messages().len();
            let path_display = resumed.path().display().to_string();
            ctx.session = Some(resumed);
            ctx.ephemeral_messages.clear();
            writeln!(
                out,
                "Resumed session {id} ({msg_count} messages, {path_display})"
            )?;
        }
    }

    out.flush()?;
    Ok(())
}

pub fn cmd_branch(arg: Option<&str>, ctx: &mut ReplContext, out: &mut impl Write) -> Result<()> {
    let Some(session) = ctx.session.as_mut() else {
        writeln!(
            out,
            "Branching requires an active session (disabled with --no-session)."
        )?;
        out.flush()?;
        return Ok(());
    };

    match arg {
        None => {
            let branch = session.active_branch();
            if branch.is_empty() {
                writeln!(out, "Session has no entries yet.")?;
            } else {
                let head_id = session.head_id();
                let start = branch.len().saturating_sub(MAX_BRANCH_LIST);
                writeln!(out, "Active branch entries (showing {} of {}):", branch.len() - start, branch.len())?;
                for entry in &branch[start..] {
                    let marker = if head_id == Some(entry.id.as_str()) {
                        "*"
                    } else {
                        " "
                    };
                    let (kind, preview) = describe_entry(entry);
                    writeln!(out, "{marker} {}  {:<10}  {preview}", entry.id, kind)?;
                }
            }
        }
        Some(entry_id) => {
            session.branch_to(entry_id)?;
            let new_head = session.head_id().unwrap_or(entry_id);
            writeln!(out, "Branched session head to entry {new_head}.")?;
        }
    }

    out.flush()?;
    Ok(())
}

pub async fn cmd_compact(
    arg: Option<&str>,
    ctx: &mut ReplContext,
    out: &mut impl Write,
    cancel: CancellationToken,
) -> Result<()> {
    let Some(session) = ctx.session.as_mut() else {
        writeln!(
            out,
            "Compaction requires an active session (disabled with --no-session)."
        )?;
        out.flush()?;
        return Ok(());
    };

    let keep_recent = match arg {
        None => DEFAULT_KEEP_RECENT,
        Some(raw) => raw
            .parse::<usize>()
            .with_context(|| format!("Invalid keep_recent count '{raw}'; expected an integer"))?,
    };

    let result = compact_session(
        session,
        ctx.provider.as_ref(),
        &ctx.resolved.model,
        keep_recent,
        cancel,
    )
    .await
    .map_err(|err| anyhow::anyhow!("Compaction failed: {err}"))?;

    if result.summary.is_empty() {
        bail!("Compaction produced an empty summary");
    }

    writeln!(
        out,
        "Compacted session: entry={} tokens {} -> {} (kept {} recent messages)",
        result.entry_id, result.tokens_before, result.tokens_after, result.kept_messages
    )?;
    out.flush()?;
    Ok(())
}

fn describe_entry(entry: &SessionEntry) -> (&'static str, String) {
    match &entry.payload {
        EntryPayload::Message { message } => {
            let role = match message.role {
                ppi_core::Role::System => "system",
                ppi_core::Role::User => "user",
                ppi_core::Role::Assistant => "assistant",
                ppi_core::Role::Tool => "tool",
            };
            let text = message.text_content();
            let preview = if !text.trim().is_empty() {
                truncate_single_line(&text, PREVIEW_CHARS)
            } else {
                let calls = message.tool_calls();
                if !calls.is_empty() {
                    let names: Vec<&str> = calls.iter().map(|c| c.name.as_str()).collect();
                    format!("[tool_calls: {}]", names.join(", "))
                } else {
                    "(empty)".to_string()
                }
            };
            (role, preview)
        }
        EntryPayload::Compaction { summary, .. } => {
            ("compact", truncate_single_line(summary, PREVIEW_CHARS))
        }
        EntryPayload::ModelChange { provider, model } => ("model", format!("{provider}/{model}")),
        EntryPayload::Metadata { key, .. } => ("meta", key.clone()),
    }
}

fn truncate_single_line(text: &str, max_chars: usize) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let mut chars = first.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}
