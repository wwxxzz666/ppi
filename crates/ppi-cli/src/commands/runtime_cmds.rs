use std::io::Write;

use anyhow::Result;
use ppi_providers::ResolvedModel;
use ppi_session::estimate_tokens;

use crate::auth::mask_secret;

use super::ReplContext;

pub fn cmd_provider(arg: Option<&str>, ctx: &mut ReplContext, out: &mut impl Write) -> Result<()> {
    let Some(target) = arg else {
        let active = &ctx.resolved.model.provider;
        writeln!(out, "Providers (active: {active}):")?;
        for preset in ctx.catalog.providers() {
            let marker = if preset.id == *active { "*" } else { " " };
            let badge = if let Some(key) = ctx.configured_api_key(&preset.id, &preset.api_key_env) {
                mask_secret(&key)
            } else if !preset.requires_api_key {
                "local".to_string()
            } else {
                "no key".to_string()
            };
            let url = ctx.effective_base_url(&preset.id, &preset.base_url);
            writeln!(
                out,
                " {marker} {:<14} {:<24} [{:<10}] {}",
                preset.id, preset.name, badge, url
            )?;
        }
        writeln!(out, "Usage: /provider <id>  (or `ppi provider --help`)")?;
        out.flush()?;
        return Ok(());
    };

    ctx.switch_provider(target, None)?;
    let provider = &ctx.resolved.model.provider;
    let model = &ctx.resolved.model.id;
    if ctx.has_api_key {
        writeln!(out, "Switched provider to {provider}/{model}")?;
    } else {
        writeln!(
            out,
            "Switched provider to {provider}/{model} (no API key configured — run /login {provider} <api_key>)"
        )?;
    }
    out.flush()?;
    Ok(())
}

pub fn cmd_model(arg: Option<&str>, ctx: &mut ReplContext, out: &mut impl Write) -> Result<()> {
    let Some(spec) = arg else {
        let model = &ctx.resolved.model;
        let auth_status = if ctx.has_api_key { "ready" } else { "no key" };
        writeln!(
            out,
            "Current model: {}/{} [{auth_status}] (context={}, max_out={}, thinking={})",
            model.provider,
            model.id,
            model.context_window,
            model.max_output_tokens,
            if model.supports_thinking { "yes" } else { "no" }
        )?;
        writeln!(out, "Available models:")?;
        for preset in ctx.catalog.providers() {
            let ready =
                ctx.effective_has_key(&preset.id, &preset.api_key_env, preset.requires_api_key);
            let badge = if ready { "ready" } else { "no key" };
            for m in &preset.models {
                let marker = if m.provider == model.provider && m.id == model.id {
                    "*"
                } else {
                    " "
                };
                writeln!(out, " {marker} {}/{} [{badge}]", m.provider, m.id)?;
            }
        }
        writeln!(out, "Usage: /model <provider/model | model>")?;
        out.flush()?;
        return Ok(());
    };

    let new_resolved = resolve_model_arg(ctx, spec)?;
    ctx.switch_model(new_resolved)?;

    let provider = &ctx.resolved.model.provider;
    let model = &ctx.resolved.model.id;
    if ctx.has_api_key {
        writeln!(out, "Switched model to {provider}/{model}")?;
    } else {
        writeln!(
            out,
            "Switched model to {provider}/{model} (no API key configured — run /login {provider} <api_key>)"
        )?;
    }
    out.flush()?;
    Ok(())
}

pub fn cmd_login(arg: Option<&str>, ctx: &mut ReplContext, out: &mut impl Write) -> Result<()> {
    let tokens: Vec<&str> = arg.unwrap_or("").split_whitespace().collect();
    if tokens.len() < 2 {
        writeln!(out, "Usage: /login <provider> <api_key> [base_url]")?;
        writeln!(out, "Providers:")?;
        for preset in ctx.catalog.providers() {
            let ready =
                ctx.effective_has_key(&preset.id, &preset.api_key_env, preset.requires_api_key);
            let badge = if ready { "ready" } else { "no key" };
            writeln!(
                out,
                "  {:<12} [{badge:<6}]  env={}  url={}",
                preset.id, preset.api_key_env, preset.base_url
            )?;
        }
        out.flush()?;
        return Ok(());
    }

    let provider = tokens[0];
    let api_key = tokens[1];
    let base_url = tokens.get(2).map(|s| (*s).to_string());
    let masked = mask_secret(api_key);

    let saved_path = ctx.save_provider_auth(provider, api_key.to_string(), base_url, None)?;
    if let Some(path) = saved_path {
        writeln!(
            out,
            "Saved API key for {provider} ({masked}) to {}",
            path.display()
        )?;
    } else {
        writeln!(out, "Saved API key for {provider} ({masked}) in memory")?;
    }
    out.flush()?;
    Ok(())
}

pub fn cmd_tools(ctx: &ReplContext, out: &mut impl Write) -> Result<()> {
    let specs = ctx.tools.specs();
    if specs.is_empty() {
        writeln!(out, "No tools enabled.")?;
    } else {
        writeln!(out, "Enabled tools ({}):", specs.len())?;
        for spec in specs {
            let desc = spec.description.lines().next().unwrap_or("").trim();
            writeln!(out, "  {:<8} {}", spec.name, desc)?;
        }
    }
    out.flush()?;
    Ok(())
}

pub fn cmd_cost(ctx: &ReplContext, out: &mut impl Write) -> Result<()> {
    let u = ctx.total_usage;
    let est_ctx = estimate_tokens(&ctx.current_messages());
    let ctx_window = ctx.resolved.model.context_window;
    writeln!(
        out,
        "Usage: input={} output={} cache_read={} cache_write={} total={}",
        u.input_tokens,
        u.output_tokens,
        u.cache_read_tokens,
        u.cache_write_tokens,
        u.total_tokens()
    )?;
    writeln!(
        out,
        "Estimated active context: ~{est_ctx} / {ctx_window} tokens"
    )?;
    out.flush()?;
    Ok(())
}

pub fn cmd_skills(ctx: &ReplContext, out: &mut impl Write) -> Result<()> {
    if ctx.skills.is_empty() {
        writeln!(out, "No skills discovered.")?;
    } else {
        writeln!(out, "Discovered skills ({}):", ctx.skills.len())?;
        for skill in &ctx.skills {
            writeln!(
                out,
                "  {:<18} {} ({})",
                skill.name,
                skill.description,
                skill.path.display()
            )?;
        }
    }
    out.flush()?;
    Ok(())
}

fn resolve_model_arg(ctx: &ReplContext, spec: &str) -> Result<ResolvedModel> {
    if let Some((provider, model)) = spec.split_once('/') {
        return Ok(ctx
            .catalog
            .resolve(Some(provider.trim()), Some(model.trim()))?);
    }

    if let Some(found) = ctx
        .catalog
        .list_models()
        .into_iter()
        .find(|m| m.id == spec)
    {
        return Ok(ctx.catalog.resolve(Some(&found.provider), Some(&found.id))?);
    }

    Ok(ctx
        .catalog
        .resolve(Some(&ctx.resolved.model.provider), Some(spec))?)
}
