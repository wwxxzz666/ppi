pub mod args;
pub mod auth;
pub mod commands;
pub mod config;
pub mod context;
pub mod modes;
pub mod prompt;
pub mod provider_cli;
pub mod skills;

pub use modes::print;

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, bail};
use async_trait::async_trait;
use ppi_core::{ChatRequest, EventStream, LlmProvider, ProviderError, ToolRegistry, Usage};
use ppi_providers::{Catalog, OpenAiCompatProvider, ProviderStore, ResolvedModel};
use ppi_session::Session;
use ppi_tools::{ToolsConfig, default_registry};
use tokio_util::sync::CancellationToken;

use crate::args::CliArgs;
use crate::auth::AuthStore;
use crate::commands::{ProviderFactory, ReplContext};
use crate::config::{AppConfig, resolve_api_key_unified, resolve_base_url_unified};
use crate::context::discover_context;
use crate::skills::discover_skills;

/// Build a tool registry applying `--no-tools` and optional `--tools` name filter.
pub fn build_tool_registry(
    tools_cfg: ToolsConfig,
    no_tools: bool,
    tool_filter: Option<&[String]>,
) -> Result<ToolRegistry> {
    if no_tools {
        return Ok(ToolRegistry::new());
    }

    let registry = default_registry(tools_cfg);
    let Some(allowed) = tool_filter else {
        return Ok(registry);
    };

    let available = registry.names();
    let unknown: Vec<&str> = allowed
        .iter()
        .map(String::as_str)
        .filter(|name| !available.iter().any(|known| known == name))
        .collect();

    if !unknown.is_empty() {
        bail!(
            "Unknown tool(s): {}. Available tools: {}",
            unknown.join(", "),
            available.join(", ")
        );
    }

    Ok(registry.filter_by_names(allowed))
}

/// Format available catalog models for `--list-models`.
pub fn format_model_list(catalog: &Catalog) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<14} {:<28} {:>8} {:>8} {:<8} NAME",
        "PROVIDER", "MODEL", "CONTEXT", "MAX_OUT", "THINKING"
    );
    for model in catalog.list_models() {
        let thinking = if model.supports_thinking { "yes" } else { "no" };
        let _ = writeln!(
            out,
            "{:<14} {:<28} {:>8} {:>8} {:<8} {}",
            model.provider,
            model.id,
            model.context_window,
            model.max_output_tokens,
            thinking,
            model.name,
        );
    }
    out
}

/// Open or create a persistent `Session` according to `--no-session`, `--session`, `-r`, `-c`.
pub fn open_or_create_session(
    args: &CliArgs,
    ppi_home: Option<&Path>,
    cwd: &Path,
) -> Result<Option<Session>> {
    if args.no_session {
        return Ok(None);
    }

    if let Some(path) = &args.session {
        let sess = if path.exists() {
            Session::open(path)?
        } else {
            Session::create_at(path, cwd)?
        };
        return Ok(Some(sess));
    }

    let Some(home) = ppi_home else {
        if args.resume.is_some() || args.continue_session {
            bail!("Cannot resolve ppi home directory for session lookup (set PPI_HOME or HOME)");
        }
        return Ok(None);
    };

    if let Some(id_or_path) = &args.resume {
        return Ok(Some(Session::find_for_cwd(home, cwd, id_or_path)?));
    }

    if args.continue_session {
        return match Session::latest_for_cwd(home, cwd)? {
            Some(sess) => Ok(Some(sess)),
            None => Ok(Some(Session::create(home, cwd)?)),
        };
    }

    Ok(Some(Session::create(home, cwd)?))
}

/// Load catalog merged with `~/.ppi/providers.json`.
pub fn load_merged_catalog(home: Option<&Path>) -> Result<(Catalog, ProviderStore)> {
    let provider_store = ProviderStore::load(home)?;
    let mut catalog = Catalog::load(home)?;
    catalog.merge_profiles(&provider_store);
    Ok((catalog, provider_store))
}

/// Build runtime [`ReplContext`] shared across print, json, rpc, repl, and tui modes.
pub fn build_runtime_context(
    args: &CliArgs,
    home: Option<&Path>,
    cwd: &Path,
    mut catalog: Catalog,
    defer_missing_key: bool,
) -> Result<ReplContext> {
    let app_cfg = AppConfig::load(home, cwd)?;
    let auth_store = AuthStore::load(home)?;
    let provider_store = ProviderStore::load(home)?;
    catalog.merge_profiles(&provider_store);

    let active_profile = provider_store
        .active_profile
        .as_deref()
        .and_then(|id| provider_store.get(id));

    let provider_arg = args
        .provider
        .as_deref()
        .or_else(|| active_profile.map(|p| p.id.as_str()))
        .or(app_cfg.default_provider.as_deref());

    let profile_default_model = provider_arg
        .and_then(|id| provider_store.get(id))
        .map(|p| p.default_model.as_str())
        .filter(|m| !m.is_empty());

    let model_arg = args.model.as_deref().or(profile_default_model).or_else(|| {
        if args.provider.is_some()
            && args.provider.as_deref() != app_cfg.default_provider.as_deref()
        {
            None
        } else {
            app_cfg.default_model.as_deref()
        }
    });

    let resolved = catalog.resolve(provider_arg, model_arg)?;

    let (provider, has_api_key): (Arc<dyn LlmProvider>, bool) = match build_openai_provider(
        &resolved,
        args.base_url.as_deref(),
        args.api_key.as_deref(),
        &provider_store,
        &auth_store,
    ) {
        Ok(p) => (p, true),
        Err(err) if defer_missing_key => (
            Arc::new(DeferredErrorProvider::new(
                resolved.model.provider.clone(),
                err.to_string(),
            )),
            false,
        ),
        Err(err) => return Err(err),
    };

    let shell = args.shell.map(Into::into).unwrap_or(app_cfg.shell);
    let tools_cfg = ToolsConfig {
        shell,
        shell_timeout_secs: app_cfg.shell_timeout_secs,
    };
    let tool_filter = args.parsed_tools();
    let tools = build_tool_registry(tools_cfg, args.no_tools, tool_filter.as_deref())?;
    let context_docs = discover_context(cwd)?;
    let skills = discover_skills(cwd, home);
    let session = open_or_create_session(args, home, cwd)?;

    Ok(ReplContext {
        session,
        ephemeral_messages: Vec::new(),
        catalog,
        resolved,
        provider,
        provider_factory: default_provider_factory(args.base_url.clone(), args.api_key.clone()),
        provider_store,
        auth_store,
        has_api_key,
        base_url_override: args.base_url.clone(),
        api_key_override: args.api_key.clone(),
        tools,
        skills,
        context_docs,
        total_usage: Usage::default(),
        show_thinking: args.show_thinking,
        cwd: cwd.to_path_buf(),
        ppi_home: home.map(Path::to_path_buf),
        shell,
        max_turns: args.max_turns.unwrap_or(app_cfg.max_turns),
        temperature: app_cfg.temperature,
        max_tokens: app_cfg.max_tokens,
    })
}

/// Build an OpenAI-compatible provider checking CLI -> `ProviderStore` -> env -> `AuthStore`.
pub fn build_openai_provider(
    resolved: &ResolvedModel,
    base_url_override: Option<&str>,
    api_key_override: Option<&str>,
    provider_store: &ProviderStore,
    auth_store: &AuthStore,
) -> Result<Arc<dyn LlmProvider>> {
    let base_url = resolve_base_url_unified(
        base_url_override,
        &resolved.model.provider,
        provider_store,
        auth_store,
        &resolved.base_url,
    );
    let api_key = resolve_api_key_unified(
        api_key_override,
        &resolved.api_key_env,
        &resolved.model.provider,
        resolved.requires_api_key,
        provider_store,
        auth_store,
    )?;
    Ok(Arc::new(OpenAiCompatProvider::new(
        resolved.model.provider.clone(),
        base_url,
        api_key,
    )?))
}

/// Default provider factory used by runtime `/model`, `/login`, and Provider Hub updates.
pub fn default_provider_factory(
    base_url_override: Option<String>,
    api_key_override: Option<String>,
) -> ProviderFactory {
    Arc::new(
        move |resolved: &ResolvedModel, provider_store: &ProviderStore, auth_store: &AuthStore| {
            build_openai_provider(
                resolved,
                base_url_override.as_deref(),
                api_key_override.as_deref(),
                provider_store,
                auth_store,
            )
        },
    )
}

/// Lazy placeholder provider used when launching interactive/RPC modes without a configured key.
pub struct DeferredErrorProvider {
    id: String,
    message: String,
}

impl DeferredErrorProvider {
    pub fn new(id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            message: message.into(),
        }
    }
}

#[async_trait]
impl LlmProvider for DeferredErrorProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn stream(
        &self,
        _req: ChatRequest,
        _cancel: CancellationToken,
    ) -> Result<EventStream, ProviderError> {
        Err(ProviderError::InvalidConfig(self.message.clone()))
    }
}
