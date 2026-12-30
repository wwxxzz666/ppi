use ppi_providers::{Catalog, CompatMode, ProviderProfile, profile_from_preset};
use ppi_tui::{NoticeKind, ProfileDraft, TuiUpdate};
use tokio::sync::mpsc;

use crate::auth::mask_secret;
use crate::commands::ReplContext;
use crate::modes::tui_actions::{broadcast_catalog_state, send_notice};

pub(super) fn handle_switch_provider(
    id: String,
    ctx: &mut ReplContext,
    is_running: bool,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) {
    if is_running {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            "Wait for the active turn or press Esc to abort before switching providers.",
        );
        return;
    }

    match ctx.switch_provider(&id, None) {
        Ok(()) => {
            broadcast_catalog_state(ctx, update_tx);
            let prov = &ctx.resolved.model.provider;
            let model = &ctx.resolved.model.id;
            if ctx.has_api_key {
                send_notice(
                    update_tx,
                    NoticeKind::Success,
                    format!("Switched provider to {prov}/{model}"),
                );
            } else {
                send_notice(
                    update_tx,
                    NoticeKind::Warning,
                    format!("Switched to {prov}/{model} — configure API key via /login"),
                );
            }
        }
        Err(err) => send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Provider switch failed: {err}"),
        ),
    }
}

pub(super) fn handle_save_profile(
    draft: ProfileDraft,
    ctx: &mut ReplContext,
    is_running: bool,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) {
    if is_running {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            "Wait for the active turn or press Esc to abort before saving profiles.",
        );
        return;
    }

    let id = draft.id.trim().to_string();
    let name = draft.name.trim().to_string();
    let base_url = draft.base_url.trim().to_string();
    if id.is_empty() || name.is_empty() || base_url.is_empty() {
        send_notice(
            update_tx,
            NoticeKind::Error,
            "Profile ID, Name, and Base URL are required.",
        );
        return;
    }

    let mut models: Vec<String> = draft
        .models
        .into_iter()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .collect();
    let default_model = if !draft.default_model.trim().is_empty() {
        let dm = draft.default_model.trim().to_string();
        if !models.iter().any(|m| m == &dm) {
            models.insert(0, dm.clone());
        }
        dm
    } else if let Some(first) = models.first() {
        first.clone()
    } else {
        send_notice(
            update_tx,
            NoticeKind::Error,
            "At least one model ID is required.",
        );
        return;
    };

    let existing = draft
        .original_id
        .as_deref()
        .and_then(|old| ctx.provider_store.get(old))
        .or_else(|| ctx.provider_store.get(&id));

    let api_key = match draft.api_key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()) {
        Some(new_key) => new_key,
        None => existing
            .map(|p| p.api_key.clone())
            .filter(|k| !k.is_empty())
            .or_else(|| ctx.auth_store.get(&id).map(|a| a.api_key.clone()))
            .unwrap_or_default(),
    };

    let api_key_env = existing
        .map(|p| p.api_key_env.clone())
        .filter(|e| !e.is_empty())
        .or_else(|| {
            draft.preset.as_deref().and_then(|p| {
                Catalog::builtin()
                    .provider_preset(p)
                    .map(|pr| pr.api_key_env.clone())
            })
        })
        .unwrap_or_default();

    let key_note = if !api_key.is_empty() {
        format!(" ({})", mask_secret(&api_key))
    } else if !draft.requires_key {
        " (local)".to_string()
    } else {
        String::new()
    };

    let profile = ProviderProfile {
        id: id.clone(),
        name: name.clone(),
        preset: draft.preset.clone(),
        base_url,
        api_key,
        api_key_env,
        models,
        default_model: default_model.clone(),
        compat_mode: if draft.is_deepseek_compat {
            CompatMode::DeepSeek
        } else {
            CompatMode::OpenAi
        },
        requires_api_key: draft.requires_key,
    };

    let was_active = draft
        .original_id
        .as_deref()
        .is_some_and(|old| ctx.resolved.model.provider == old)
        || ctx.resolved.model.provider == id;

    ctx.provider_store
        .rename_or_upsert(draft.original_id.as_deref(), profile);
    if let Some(home) = ctx.ppi_home.as_deref()
        && let Err(err) = ctx.provider_store.save(home)
    {
        send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Failed to save providers.json: {err}"),
        );
        return;
    }
    if let Err(err) = ctx.reload_catalog() {
        send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Failed to reload catalog: {err}"),
        );
        return;
    }

    if (draft.activate || was_active)
        && let Err(err) = ctx.switch_provider(&id, Some(&default_model))
    {
        send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Saved profile '{id}' but failed to activate: {err}"),
        );
        broadcast_catalog_state(ctx, update_tx);
        return;
    }

    broadcast_catalog_state(ctx, update_tx);
    send_notice(
        update_tx,
        NoticeKind::Success,
        format!("Saved profile '{name}' [{id}]{key_note} · {default_model}"),
    );
}

pub(super) fn handle_clone_profile(
    id: String,
    ctx: &mut ReplContext,
    is_running: bool,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) {
    if is_running {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            "Wait for the active turn or press Esc to abort before cloning profiles.",
        );
        return;
    }

    let cloned = if let Some(copy) = ctx.provider_store.clone_profile(&id) {
        copy
    } else if let Some(preset) = Catalog::builtin().provider_preset(&id) {
        let new_id = ctx.provider_store.make_unique_id(&format!("{id}-copy"));
        let new_name = format!("{} (Copy)", preset.name);
        let copy = profile_from_preset(preset, Some(&new_id), Some(&new_name));
        ctx.provider_store.upsert(copy.clone());
        copy
    } else {
        send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Profile or preset '{id}' not found."),
        );
        return;
    };

    if let Some(home) = ctx.ppi_home.as_deref()
        && let Err(err) = ctx.provider_store.save(home)
    {
        send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Failed to save providers.json: {err}"),
        );
        return;
    }
    let _ = ctx.reload_catalog();
    broadcast_catalog_state(ctx, update_tx);
    send_notice(
        update_tx,
        NoticeKind::Success,
        format!("Cloned '{id}' -> '{}' ({})", cloned.id, cloned.name),
    );
}

pub(super) fn handle_delete_profile(
    id: String,
    ctx: &mut ReplContext,
    is_running: bool,
    update_tx: &mpsc::UnboundedSender<TuiUpdate>,
) {
    if is_running {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            "Wait for the active turn or press Esc to abort before deleting profiles.",
        );
        return;
    }

    if !ctx.provider_store.delete(&id) {
        send_notice(
            update_tx,
            NoticeKind::Warning,
            format!("Saved profile '{id}' not found."),
        );
        return;
    }

    if let Some(home) = ctx.ppi_home.as_deref()
        && let Err(err) = ctx.provider_store.save(home)
    {
        send_notice(
            update_tx,
            NoticeKind::Error,
            format!("Failed to update providers.json: {err}"),
        );
        return;
    }
    let _ = ctx.reload_catalog();

    if ctx.resolved.model.provider == id {
        let fallback_id = ctx.provider_store.active_profile.clone();
        if let Some(next_id) = fallback_id {
            let _ = ctx.switch_provider(&next_id, None);
        } else if let Ok(default_resolved) = ctx.catalog.resolve(None, None) {
            let _ = ctx.switch_model(default_resolved);
        }
    }

    broadcast_catalog_state(ctx, update_tx);
    send_notice(
        update_tx,
        NoticeKind::Success,
        format!("Deleted profile '{id}'."),
    );
}
