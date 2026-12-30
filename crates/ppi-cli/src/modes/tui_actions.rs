use ppi_tui::{NoticeKind, TuiUpdate};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::auth::mask_secret;
use crate::commands::{CommandOutcome, ReplContext, dispatch_command};
use crate::modes::tui::{build_model_choices, build_provider_cards, build_tui_meta};

pub(super) fn broadcast_catalog_state(
    ctx: &ReplContext,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) {
    let _ = update_tx.send(TuiUpdate::Meta(build_tui_meta(ctx)));
    let _ = update_tx.send(TuiUpdate::ProvidersList(build_provider_cards(ctx)));
    let _ = update_tx.send(TuiUpdate::ModelsCatalog(build_model_choices(ctx)));
}

pub(super) fn handle_select_model(
    provider: String,
    model: String,
    ctx: &mut ReplContext,
    is_running: bool,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) {
    if is_running {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            "Wait for the active turn or press Esc to abort before switching models.",
        );
        return;
    }

    match ctx
        .catalog
        .resolve(Some(&provider), Some(&model))
        .map_err(anyhow::Error::from)
        .and_then(|resolved| ctx.switch_model(resolved))
    {
        Ok(()) => {
            broadcast_catalog_state(ctx, update_tx);
            if ctx.has_api_key {
                send_notice(
                    update_tx,
                    NoticeKind::Success,
                    format!("Switched model to {provider}/{model}"),
                );
            } else {
                send_notice(
                    update_tx,
                    NoticeKind::Warning,
                    format!("Switched model to {provider}/{model} — configure API key via /login"),
                );
            }
        }
        Err(err) => send_notice(update_tx, NoticeKind::Error, format!("Model error: {err}")),
    }
}

pub(super) fn handle_save_auth(
    provider: String,
    api_key: String,
    base_url: Option<String>,
    switch_model: Option<String>,
    ctx: &mut ReplContext,
    is_running: bool,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) {
    if is_running {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            "Wait for the active turn or press Esc to abort before saving credentials.",
        );
        return;
    }

    let masked = mask_secret(&api_key);
    match ctx.save_provider_auth(&provider, api_key, base_url, switch_model.as_deref()) {
        Ok(saved_path) => {
            broadcast_catalog_state(ctx, update_tx);
            let target = saved_path
                .map(|p| format!(" ({})", p.display()))
                .unwrap_or_default();
            let msg = match switch_model {
                Some(model) => format!(
                    "Saved API key for {provider} ({masked}){target} and switched to {provider}/{model}"
                ),
                None => format!("Saved API key for {provider} ({masked}){target}"),
            };
            send_notice(update_tx, NoticeKind::Success, msg);
        }
        Err(err) => send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Failed to save auth: {err}"),
        ),
    }
}

pub(super) async fn handle_slash_command(
    line: String,
    ctx: &mut ReplContext,
    is_running: bool,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) -> bool {
    if is_running {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            "A turn is running; wait for completion or press Esc to abort first.",
        );
        return false;
    }

    let mut parts = line.trim().splitn(2, char::is_whitespace);
    let verb = parts.next().unwrap_or("");
    let arg = parts.next().map(str::trim).filter(|s| !s.is_empty());

    if matches!(verb, "/provider" | "/providers") && arg.is_none() {
        let _ = update_tx.send(TuiUpdate::ProvidersList(build_provider_cards(ctx)));
        let _ = update_tx.send(TuiUpdate::ModelsCatalog(build_model_choices(ctx)));
        let _ = update_tx.send(TuiUpdate::OpenProviderHub);
        return false;
    }

    if verb == "/model" && arg.is_none() {
        let _ = update_tx.send(TuiUpdate::ProvidersList(build_provider_cards(ctx)));
        let _ = update_tx.send(TuiUpdate::ModelsCatalog(build_model_choices(ctx)));
        let _ = update_tx.send(TuiUpdate::OpenModelPicker);
        return false;
    }

    if verb == "/login" && arg.is_none_or(|rest| rest.split_whitespace().count() < 2) {
        let target_provider = arg.unwrap_or(&ctx.resolved.model.provider);
        let default_url = ctx
            .catalog
            .provider_preset(target_provider)
            .map(|p| p.base_url.as_str())
            .unwrap_or(&ctx.resolved.base_url);
        let base_url = ctx.effective_base_url(target_provider, default_url);
        let _ = update_tx.send(TuiUpdate::OpenAuthModal {
            provider: target_provider.to_string(),
            base_url,
            pending_model: None,
        });
        return false;
    }

    let has_arg = arg.is_some();
    let resets_history = matches!(verb, "/clear" | "/new" | "/compact")
        || (has_arg && matches!(verb, "/resume" | "/branch"));

    let mut out_buf = Vec::new();
    match dispatch_command(&line, ctx, &mut out_buf, CancellationToken::new()).await {
        Ok(outcome) => {
            let text = String::from_utf8_lossy(&out_buf).trim().to_string();
            let _ = update_tx.send(TuiUpdate::Meta(build_tui_meta(ctx)));
            if matches!(verb, "/model" | "/login" | "/provider" | "/providers") {
                let _ = update_tx.send(TuiUpdate::ProvidersList(build_provider_cards(ctx)));
                let _ = update_tx.send(TuiUpdate::ModelsCatalog(build_model_choices(ctx)));
            }
            if resets_history {
                let _ = update_tx.send(TuiUpdate::HistoryReset(ctx.current_messages()));
            }
            if !text.is_empty() {
                let kind = classify_command_notice(verb, has_arg, &text, ctx.has_api_key);
                send_notice(update_tx, kind, text);
            }
            if outcome == CommandOutcome::Exit {
                let _ = update_tx.send(TuiUpdate::Exit);
                return true;
            }
        }
        Err(err) => send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Command error: {err}"),
        ),
    }
    false
}

fn classify_command_notice(
    verb: &str,
    has_arg: bool,
    text: &str,
    has_api_key: bool,
) -> NoticeKind {
    if text.starts_with("Unknown command") {
        return NoticeKind::Warning;
    }
    match verb {
        "/clear" | "/new" | "/compact" | "/login" => NoticeKind::Success,
        "/resume" | "/branch" if has_arg => NoticeKind::Success,
        "/model" | "/provider" | "/providers" if has_arg => {
            if has_api_key {
                NoticeKind::Success
            } else {
                NoticeKind::Warning
            }
        }
        _ => NoticeKind::Info,
    }
}

pub(super) fn send_notice(
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
    kind: NoticeKind,
    text: impl Into<String>,
) {
    let _ = update_tx.send(TuiUpdate::Notice {
        kind,
        text: text.into(),
    });
}
