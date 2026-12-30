use std::sync::Arc;

use anyhow::Result;
use ppi_core::{AgentEvent, AgentLoop, AgentRunResult, AllowAllPolicy, CoreError, Message};
use ppi_providers::Catalog;
use ppi_tui::{
    ModelChoice, NoticeKind, PresetTemplate, ProviderCard, TuiAction, TuiMeta, TuiStartOptions,
    TuiUpdate,
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::auth::mask_secret;
use crate::commands::ReplContext;
use crate::modes::prepare_messages;
use crate::modes::tui_actions::{
    handle_save_auth, handle_select_model, handle_slash_command, send_notice,
};
use crate::modes::tui_profiles::{
    handle_clone_profile, handle_delete_profile, handle_save_profile, handle_switch_provider,
};
use crate::prompt::build_user_prompt;

struct ActiveTuiRun {
    agent: Arc<AgentLoop>,
    cancel: CancellationToken,
    start_idx: usize,
    saw_error_event: bool,
    done_rx: oneshot::Receiver<(Vec<Message>, Result<AgentRunResult, CoreError>)>,
    event_rx: mpsc::UnboundedReceiver<AgentEvent>,
}

/// Slash command catalog displayed in the TUI completion popup.
pub fn tui_slash_commands() -> Vec<(String, String)> {
    vec![
        ("/help".into(), "Show available commands".into()),
        ("/provider".into(), "Open Provider & Model Hub".into()),
        ("/model".into(), "Open model picker or switch model".into()),
        ("/login".into(), "Configure API key & base URL".into()),
        ("/clear".into(), "Clear conversation context".into()),
        ("/new".into(), "Start a new session".into()),
        ("/resume".into(), "List or resume saved sessions".into()),
        ("/branch".into(), "List entries or branch to an entry ID".into()),
        ("/compact".into(), "Summarize older session messages".into()),
        ("/tools".into(), "List enabled tools".into()),
        ("/cost".into(), "Show cumulative token usage".into()),
        ("/skills".into(), "List discovered SKILL.md files".into()),
        ("/exit".into(), "Exit ppi".into()),
        ("/quit".into(), "Exit ppi".into()),
    ]
}

/// Snapshot current [`ReplContext`] metadata for the TUI header/footer.
pub fn build_tui_meta(ctx: &ReplContext) -> TuiMeta {
    TuiMeta {
        provider: ctx.resolved.model.provider.clone(),
        model: ctx.resolved.model.id.clone(),
        cwd: ctx.cwd.display().to_string(),
        session_id: ctx.session.as_ref().map(|s| s.id().to_string()),
        show_thinking: ctx.show_thinking,
        has_api_key: ctx.has_api_key,
        initial_usage: ctx.total_usage,
    }
}

/// Build catalog model choices with per-provider readiness and effective base URLs.
pub fn build_model_choices(ctx: &ReplContext) -> Vec<ModelChoice> {
    ctx.catalog
        .providers()
        .iter()
        .flat_map(|preset| {
            let has_key =
                ctx.effective_has_key(&preset.id, &preset.api_key_env, preset.requires_api_key);
            let base_url = ctx.effective_base_url(&preset.id, &preset.base_url);
            preset.models.iter().map(move |m| ModelChoice {
                provider: m.provider.clone(),
                model: m.id.clone(),
                name: m.name.clone(),
                context_window: m.context_window,
                supports_thinking: m.supports_thinking,
                has_key,
                base_url: base_url.clone(),
            })
        })
        .collect()
}

/// Build CC-Switch-style provider cards: saved profiles first, then unsaved built-in presets.
/// Raw API keys are NEVER placed in [`ProviderCard`]; only pre-masked strings.
pub fn build_provider_cards(ctx: &ReplContext) -> Vec<ProviderCard> {
    let active_id = ctx.resolved.model.provider.as_str();
    let mut cards = Vec::new();

    for profile in &ctx.provider_store.profiles {
        let configured_key = ctx.configured_api_key(&profile.id, &profile.api_key_env);
        let has_key = configured_key.is_some();
        let api_key_masked = configured_key.as_deref().map(mask_secret).unwrap_or_default();
        cards.push(ProviderCard {
            id: profile.id.clone(),
            name: profile.name.clone(),
            preset: profile.preset.clone(),
            base_url: ctx.effective_base_url(&profile.id, &profile.base_url),
            api_key_masked,
            has_key,
            requires_key: profile.requires_api_key,
            models: profile.models.clone(),
            default_model: profile.default_model.clone(),
            is_deepseek_compat: profile.compat_mode.is_deepseek(),
            is_custom_profile: true,
            is_active: profile.id == active_id,
        });
    }

    for preset in Catalog::builtin().providers() {
        if ctx.provider_store.get(&preset.id).is_some() {
            continue;
        }
        let configured_key = ctx.configured_api_key(&preset.id, &preset.api_key_env);
        let has_key = configured_key.is_some();
        let api_key_masked = configured_key.as_deref().map(mask_secret).unwrap_or_default();
        let models: Vec<String> = preset.models.iter().map(|m| m.id.clone()).collect();
        let default_model = models.first().cloned().unwrap_or_default();
        cards.push(ProviderCard {
            id: preset.id.clone(),
            name: preset.name.clone(),
            preset: Some(preset.id.clone()),
            base_url: ctx.effective_base_url(&preset.id, &preset.base_url),
            api_key_masked,
            has_key,
            requires_key: preset.requires_api_key,
            models,
            default_model,
            is_deepseek_compat: preset.compat.replay_reasoning_in_tool_turns,
            is_custom_profile: false,
            is_active: preset.id == active_id,
        });
    }

    cards
}

/// Build the Preset Picker templates (all built-in presets + trailing custom relay template).
pub fn build_preset_templates() -> Vec<PresetTemplate> {
    let mut templates: Vec<PresetTemplate> = Catalog::builtin()
        .providers()
        .iter()
        .map(|preset| {
            let models: Vec<String> = preset.models.iter().map(|m| m.id.clone()).collect();
            let default_model = models.first().cloned().unwrap_or_default();
            PresetTemplate {
                id: preset.id.clone(),
                name: preset.name.clone(),
                base_url: preset.base_url.clone(),
                default_model,
                models,
                is_deepseek_compat: preset.compat.replay_reasoning_in_tool_turns,
                requires_key: preset.requires_api_key,
            }
        })
        .collect();

    templates.push(PresetTemplate {
        id: "custom".to_string(),
        name: "Custom OpenAI-Compatible Relay".to_string(),
        base_url: String::new(),
        default_model: String::new(),
        models: Vec::new(),
        is_deepseek_compat: true,
        requires_key: true,
    });
    templates
}

/// Launch full-screen `ppi-tui` coupled with [`run_tui_controller`].
pub async fn run_tui_mode(ctx: &mut ReplContext) -> Result<()> {
    let options = TuiStartOptions {
        meta: build_tui_meta(ctx),
        initial_messages: ctx.current_messages(),
        slash_commands: tui_slash_commands(),
        models: build_model_choices(ctx),
        providers: build_provider_cards(ctx),
        presets: build_preset_templates(),
    };
    let (action_tx, action_rx) = mpsc::unbounded_channel();
    let (update_tx, update_rx) = mpsc::unbounded_channel();

    let ui_fut = ppi_tui::run_tui(options, action_tx, update_rx);
    let ctrl_fut = run_tui_controller(ctx, action_rx, update_tx);

    let (ui_res, ctrl_res) = tokio::join!(ui_fut, ctrl_fut);
    ui_res?;
    ctrl_res
}

/// Pure channel-driven TUI controller (terminal-free, testable offline).
pub async fn run_tui_controller(
    ctx: &mut ReplContext,
    mut action_rx: mpsc::UnboundedReceiver<TuiAction>,
    update_tx: mpsc::UnboundedSender<TuiUpdate>,
) -> Result<()> {
    let mut active: Option<ActiveTuiRun> = None;

    loop {
        tokio::select! {
            biased;

            maybe_ev = next_active_event(&mut active) => {
                match maybe_ev {
                    Some(event) => {
                        if matches!(event, AgentEvent::AgentEnd { .. }) {
                            if let Some(run) = active.take() {
                                finish_active_run(run, ctx, &update_tx, Some(event)).await;
                            }
                        } else {
                            if matches!(event, AgentEvent::Error { .. })
                                && let Some(run) = active.as_mut()
                            {
                                run.saw_error_event = true;
                            }
                            let _ = update_tx.send(TuiUpdate::Agent(event));
                        }
                    }
                    None => {
                        if let Some(run) = active.take() {
                            finish_active_run(run, ctx, &update_tx, None).await;
                        }
                    }
                }
            }

            maybe_action = action_rx.recv() => {
                let Some(action) = maybe_action else {
                    break;
                };
                if handle_action(action, ctx, &mut active, &update_tx).await {
                    break;
                }
            }
        }
    }

    if let Some(run) = active.take() {
        run.cancel.cancel();
    }
    Ok(())
}

async fn next_active_event(active: &mut Option<ActiveTuiRun>) -> Option<AgentEvent> {
    match active.as_mut() {
        Some(run) => run.event_rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn finish_active_run(
    mut run: ActiveTuiRun,
    ctx: &mut ReplContext,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
    end_event: Option<AgentEvent>,
) {
    let mut deferred_end = end_event;
    while let Ok(ev) = run.event_rx.try_recv() {
        if matches!(ev, AgentEvent::AgentEnd { .. }) {
            deferred_end = Some(ev);
        } else {
            if matches!(ev, AgentEvent::Error { .. }) {
                run.saw_error_event = true;
            }
            let _ = update_tx.send(TuiUpdate::Agent(ev));
        }
    }

    let mut run_error = None;
    if let Ok((messages, run_res)) = run.done_rx.await {
        if let Err(err) = ctx.record_turn_messages(&messages, run.start_idx, run_res.is_ok()) {
            send_notice(
                update_tx,
                NoticeKind::Error,
                format!("Failed to persist session: {err}"),
            );
        }
        match run_res {
            Ok(summary) => ctx.total_usage += summary.total_usage,
            Err(CoreError::Cancelled) => run_error = Some("Aborted".to_string()),
            Err(err) if !run.saw_error_event => run_error = Some(err.to_string()),
            Err(_) => {}
        }
    }

    if let Some(ev) = deferred_end {
        let _ = update_tx.send(TuiUpdate::Agent(ev));
    }
    let _ = update_tx.send(TuiUpdate::Meta(build_tui_meta(ctx)));
    let _ = update_tx.send(TuiUpdate::RunFinished { error: run_error });
}

async fn handle_action(
    action: TuiAction,
    ctx: &mut ReplContext,
    active: &mut Option<ActiveTuiRun>,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) -> bool {
    let running = active.is_some();
    match action {
        TuiAction::Quit => return true,
        TuiAction::Abort => {
            if let Some(run) = active.as_ref() {
                run.cancel.cancel();
            }
        }
        TuiAction::Steer(text) => {
            if let Some(run) = active.as_ref() {
                run.agent.steer(text);
                send_notice(update_tx, NoticeKind::Warning, "Queued steering message.");
            } else {
                send_notice(update_tx, NoticeKind::Warning, "No active run to steer.");
            }
        }
        TuiAction::SubmitPrompt(raw) => handle_submit_prompt(raw, ctx, active, update_tx),
        TuiAction::SwitchProvider { id } => handle_switch_provider(id, ctx, running, update_tx),
        TuiAction::SaveProfile(draft) => handle_save_profile(draft, ctx, running, update_tx),
        TuiAction::CloneProfile { id } => handle_clone_profile(id, ctx, running, update_tx),
        TuiAction::DeleteProfile { id } => handle_delete_profile(id, ctx, running, update_tx),
        TuiAction::SelectModel { provider, model } => {
            handle_select_model(provider, model, ctx, running, update_tx);
        }
        TuiAction::SaveAuth {
            provider,
            api_key,
            base_url,
            switch_model,
        } => handle_save_auth(provider, api_key, base_url, switch_model, ctx, running, update_tx),
        TuiAction::SlashCommand(line) => {
            return handle_slash_command(line, ctx, running, update_tx).await;
        }
    }
    false
}

fn handle_submit_prompt(
    raw: String,
    ctx: &ReplContext,
    active: &mut Option<ActiveTuiRun>,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) {
    if active.is_some() {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            "A turn is already running. Press Esc to abort or Enter to steer.",
        );
        return;
    }

    let user_prompt = match build_user_prompt(&[raw], None, &ctx.cwd) {
        Ok(prompt) if !prompt.is_empty() => prompt,
        Ok(_) => {
            let _ = update_tx.send(TuiUpdate::RunFinished { error: None });
            return;
        }
        Err(err) => {
            let _ = update_tx.send(TuiUpdate::RunFinished {
                error: Some(format!("Prompt error: {err}")),
            });
            return;
        }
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

    *active = Some(ActiveTuiRun {
        agent,
        cancel,
        start_idx,
        saw_error_event: false,
        done_rx,
        event_rx,
    });
}
