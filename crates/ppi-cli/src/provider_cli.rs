use std::io::Write;
use std::path::Path;

use anyhow::{Result, bail};
use ppi_providers::{Catalog, CompatMode, ProviderProfile, ProviderStore, profile_from_preset};

use crate::args::{ProviderAddArgs, ProviderEditArgs, ProviderSubcommand};
use crate::auth::{AuthStore, mask_secret};
use crate::config::{AppConfig, find_configured_api_key, resolve_base_url_unified};

/// Execute `ppi provider <subcommand>` writing output to stdout.
pub fn run_provider_command(
    action: ProviderSubcommand,
    home: Option<&Path>,
    cwd: &Path,
) -> Result<()> {
    let mut stdout = std::io::stdout();
    run_provider_command_to(action, home, cwd, &mut stdout)
}

/// Testable variant of [`run_provider_command`] writing to an arbitrary writer.
pub fn run_provider_command_to(
    action: ProviderSubcommand,
    home: Option<&Path>,
    cwd: &Path,
    out: &mut impl Write,
) -> Result<()> {
    match action {
        ProviderSubcommand::Presets => cmd_presets(home, out),
        ProviderSubcommand::List => cmd_list(home, cwd, out),
        ProviderSubcommand::Add(add) => cmd_add(add, require_home(home)?, out),
        ProviderSubcommand::Use { id, model } => cmd_use(&id, model.as_deref(), require_home(home)?, out),
        ProviderSubcommand::Edit(edit) => cmd_edit(edit, require_home(home)?, out),
        ProviderSubcommand::Clone { id, new_id, name } => {
            cmd_clone(&id, new_id.as_deref(), name.as_deref(), require_home(home)?, out)
        }
        ProviderSubcommand::Rm { id } => cmd_rm(&id, require_home(home)?, out),
    }
}

fn require_home(home: Option<&Path>) -> Result<&Path> {
    home.ok_or_else(|| anyhow::anyhow!("Cannot resolve ppi home directory (set PPI_HOME or HOME)"))
}

fn cmd_presets(home: Option<&Path>, out: &mut impl Write) -> Result<()> {
    let catalog = Catalog::load(home)?;
    writeln!(
        out,
        "{:<13} {:<28} {:<28} {:<9} {:<6} BASE URL",
        "ID", "NAME", "DEFAULT MODEL", "COMPAT", "KEY"
    )?;
    for preset in catalog.providers() {
        let default_model = preset
            .models
            .first()
            .map(|m| m.id.as_str())
            .unwrap_or("-");
        let compat = if preset.compat.replay_reasoning_in_tool_turns {
            "deepseek"
        } else {
            "openai"
        };
        let key_req = if preset.requires_api_key { "req" } else { "local" };
        writeln!(
            out,
            "{:<13} {:<28} {:<28} {:<9} {:<6} {}",
            preset.id, preset.name, default_model, compat, key_req, preset.base_url
        )?;
    }
    Ok(())
}

fn cmd_list(home: Option<&Path>, cwd: &Path, out: &mut impl Write) -> Result<()> {
    let store = ProviderStore::load(home)?;
    let auth_store = AuthStore::load(home)?;
    let app_cfg = AppConfig::load(home, cwd)?;
    let builtins = Catalog::load(home)?;

    let active_id = store
        .active_profile
        .as_deref()
        .filter(|id| store.get(id).is_some())
        .or(app_cfg.default_provider.as_deref())
        .unwrap_or("deepseek");

    writeln!(
        out,
        "  {:<15} {:<26} {:<13} {:<26} BASE URL",
        "ID", "NAME", "KEY", "DEFAULT MODEL"
    )?;

    for profile in &store.profiles {
        let marker = if active_id == profile.id { "*" } else { " " };
        let key_col = format_key_column(
            &profile.id,
            &profile.api_key_env,
            profile.requires_api_key,
            &store,
            &auth_store,
        );
        let url = resolve_base_url_unified(None, &profile.id, &store, &auth_store, &profile.base_url);
        writeln!(
            out,
            "{marker} {:<15} {:<26} {:<13} {:<26} {}",
            profile.id, profile.name, key_col, profile.default_model, url
        )?;
    }

    for preset in builtins.providers() {
        if store.get(&preset.id).is_some() {
            continue;
        }
        let marker = if active_id == preset.id { "*" } else { " " };
        let key_col = format_key_column(
            &preset.id,
            &preset.api_key_env,
            preset.requires_api_key,
            &store,
            &auth_store,
        );
        let default_model = preset
            .models
            .first()
            .map(|m| m.id.as_str())
            .unwrap_or("-");
        let url = resolve_base_url_unified(None, &preset.id, &store, &auth_store, &preset.base_url);
        writeln!(
            out,
            "{marker} {:<15} {:<26} {:<13} {:<26} {}",
            preset.id, preset.name, key_col, default_model, url
        )?;
    }
    Ok(())
}

fn cmd_add(add: ProviderAddArgs, home: &Path, out: &mut impl Write) -> Result<()> {
    let catalog = Catalog::load(Some(home))?;
    let mut store = ProviderStore::load(Some(home))?;

    let mut profile = if let Some(preset_id) = &add.preset {
        let preset = catalog.provider_preset(preset_id).ok_or_else(|| {
            anyhow::anyhow!(
                "Unknown preset '{preset_id}'. Run `ppi provider presets` to list available presets."
            )
        })?;
        let mut p = profile_from_preset(preset, add.id.as_deref(), add.name.as_deref());
        if add.id.is_none() && store.get(&p.id).is_some() {
            p.id = store.make_unique_id(&p.id);
        }
        p
    } else {
        let base_url = add
            .base_url
            .clone()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("Custom profile requires `--base-url <URL>` (or pass `--preset <ID>`)")
            })?;
        let models = parse_models_csv(add.models.as_deref()).ok_or_else(|| {
            anyhow::anyhow!("Custom profile requires `--models <CSV>` (or pass `--preset <ID>`)")
        })?;
        let name = add
            .name
            .clone()
            .or_else(|| add.id.clone())
            .unwrap_or_else(|| "Custom Relay".to_string());
        let id = match &add.id {
            Some(explicit) => explicit.trim().to_string(),
            None => store.make_unique_id(&name),
        };
        if id.is_empty() {
            bail!("Profile `--id` cannot be empty");
        }
        ProviderProfile {
            id,
            name,
            preset: None,
            base_url,
            api_key: String::new(),
            api_key_env: String::new(),
            default_model: models[0].clone(),
            models,
            compat_mode: add.compat.map(Into::into).unwrap_or(CompatMode::DeepSeek),
            requires_api_key: !add.no_key_required,
        }
    };

    if let Some(name) = add.name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        profile.name = name;
    }
    if let Some(url) = add.base_url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        profile.base_url = url;
    }
    if let Some(key) = add.api_key {
        profile.api_key = key.trim().to_string();
    }
    if let Some(models) = parse_models_csv(add.models.as_deref()) {
        profile.default_model = models[0].clone();
        profile.models = models;
    }
    if let Some(compat) = add.compat {
        profile.compat_mode = compat.into();
    }
    if add.no_key_required {
        profile.requires_api_key = false;
    }

    let key_note = if !profile.api_key.is_empty() {
        format!(" key={}", mask_secret(&profile.api_key))
    } else if !profile.requires_api_key {
        " key=local".to_string()
    } else {
        String::new()
    };

    store.upsert(profile.clone());
    if add.activate {
        store.set_active(&profile.id);
        AppConfig::save_default_model(home, &profile.id, &profile.default_model)?;
    }
    let path = store.save(home)?;

    writeln!(
        out,
        "Saved profile '{}' ({}) model={}{} -> {}",
        profile.id,
        profile.name,
        profile.default_model,
        key_note,
        path.display()
    )?;
    Ok(())
}

fn cmd_use(id: &str, model: Option<&str>, home: &Path, out: &mut impl Write) -> Result<()> {
    let mut store = ProviderStore::load(Some(home))?;
    let mut catalog = Catalog::load(Some(home))?;
    catalog.merge_profiles(&store);

    let default_profile_model = store
        .get(id)
        .map(|p| p.default_model.clone())
        .filter(|m| !m.is_empty());
    let model_arg = model.or(default_profile_model.as_deref());
    let resolved = catalog.resolve(Some(id), model_arg)?;

    if let Some(existing) = store.get(id).cloned() {
        let mut updated = existing;
        if let Some(explicit_model) = model {
            updated.default_model = explicit_model.to_string();
            if !updated.models.iter().any(|m| m == explicit_model) {
                updated.models.push(explicit_model.to_string());
            }
            store.upsert(updated);
        }
        store.set_active(id);
        store.save(home)?;
    } else if store.active_profile.is_some() {
        store.active_profile = None;
        store.save(home)?;
    }

    AppConfig::save_default_model(home, &resolved.model.provider, &resolved.model.id)?;
    writeln!(
        out,
        "Active provider switched to {}/{}",
        resolved.model.provider, resolved.model.id
    )?;
    Ok(())
}

fn cmd_edit(edit: ProviderEditArgs, home: &Path, out: &mut impl Write) -> Result<()> {
    let catalog = Catalog::load(Some(home))?;
    let mut store = ProviderStore::load(Some(home))?;

    let mut profile = if let Some(existing) = store.get(&edit.id).cloned() {
        existing
    } else if let Some(preset) = catalog.provider_preset(&edit.id) {
        profile_from_preset(preset, Some(&edit.id), None)
    } else {
        bail!("Profile or preset '{}' not found", edit.id);
    };

    if let Some(name) = edit.name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        profile.name = name;
    }
    if let Some(url) = edit.base_url.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        profile.base_url = url;
    }
    if let Some(key) = edit.api_key {
        profile.api_key = key.trim().to_string();
    }
    if let Some(models) = parse_models_csv(edit.models.as_deref()) {
        if edit.default_model.is_none() && !models.iter().any(|m| m == &profile.default_model) {
            profile.default_model = models[0].clone();
        }
        profile.models = models;
    }
    if let Some(default_model) = edit
        .default_model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        if !profile.models.iter().any(|m| m == &default_model) {
            profile.models.push(default_model.clone());
        }
        profile.default_model = default_model;
    }
    if let Some(compat) = edit.compat {
        profile.compat_mode = compat.into();
    }

    store.upsert(profile.clone());
    let path = store.save(home)?;
    writeln!(
        out,
        "Updated profile '{}' ({}) model={} -> {}",
        profile.id,
        profile.name,
        profile.default_model,
        path.display()
    )?;
    Ok(())
}

fn cmd_clone(
    id: &str,
    new_id: Option<&str>,
    name: Option<&str>,
    home: &Path,
    out: &mut impl Write,
) -> Result<()> {
    let catalog = Catalog::load(Some(home))?;
    let mut store = ProviderStore::load(Some(home))?;

    let cloned = if let Some(src) = store.get(id).cloned() {
        if new_id.is_none() && name.is_none() {
            store.clone_profile(id).expect("source profile exists")
        } else {
            let mut copy = src;
            copy.id = match new_id {
                Some(explicit) => store.make_unique_id(explicit),
                None => store.make_unique_id(&format!("{id}-copy")),
            };
            copy.name = name
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("{} (Copy)", copy.name));
            store.upsert(copy.clone());
            copy
        }
    } else if let Some(preset) = catalog.provider_preset(id) {
        let target_id = match new_id {
            Some(explicit) => store.make_unique_id(explicit),
            None => store.make_unique_id(&format!("{id}-copy")),
        };
        let target_name = name
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("{} (Copy)", preset.name));
        let copy = profile_from_preset(preset, Some(&target_id), Some(&target_name));
        store.upsert(copy.clone());
        copy
    } else {
        bail!("Profile or preset '{}' not found", id);
    };

    let path = store.save(home)?;
    writeln!(
        out,
        "Cloned '{}' -> '{}' ({}) in {}",
        id,
        cloned.id,
        cloned.name,
        path.display()
    )?;
    Ok(())
}

fn cmd_rm(id: &str, home: &Path, out: &mut impl Write) -> Result<()> {
    let mut store = ProviderStore::load(Some(home))?;
    if !store.delete(id) {
        bail!("Saved profile '{id}' not found in providers.json");
    }
    let path = store.save(home)?;
    writeln!(out, "Removed profile '{id}' from {}", path.display())?;
    Ok(())
}

fn parse_models_csv(raw: Option<&str>) -> Option<Vec<String>> {
    let list: Vec<String> = raw?
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if list.is_empty() { None } else { Some(list) }
}

fn format_key_column(
    provider_id: &str,
    api_key_env: &str,
    requires_api_key: bool,
    provider_store: &ProviderStore,
    auth_store: &AuthStore,
) -> String {
    if let Some(key) =
        find_configured_api_key(None, api_key_env, provider_id, provider_store, auth_store)
    {
        return mask_secret(&key);
    }
    if !requires_api_key {
        "local".to_string()
    } else {
        "(not set)".to_string()
    }
}
