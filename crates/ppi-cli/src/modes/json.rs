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

/// Run a single prompt and emit one JSONL `AgentEvent` per line to `out`.
#[allow(clippy::too_many_arguments)]
pub async fn run_json(
    provider: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
    config: AgentConfig,
    system_prompt: String,
    user_prompt: String,
    session: &mut Option<Session>,
    out: &mut (impl Write + Send),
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
    let write_fut = write_jsonl_events(&mut event_rx, out);

    let (run_result, write_result) = tokio::join!(run_fut, write_fut);
    persist_new_messages(session, &messages, start_idx, run_result.is_ok())?;
    write_result?;
    Ok(run_result?)
}

async fn write_jsonl_events(
    event_rx: &mut mpsc::UnboundedReceiver<AgentEvent>,
    out: &mut (impl Write + Send),
) -> Result<()> {
    while let Some(event) = event_rx.recv().await {
        let line = serde_json::to_string(&event)?;
        writeln!(out, "{line}")?;
        out.flush()?;
    }
    Ok(())
}
