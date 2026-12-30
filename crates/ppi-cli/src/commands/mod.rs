pub mod runtime_cmds;
pub mod session_cmds;

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use ppi_core::{AgentConfig, LlmProvider, Message, Role, ToolRegistry, Usage};
use ppi_providers::{Catalog, ProviderStore, ResolvedModel};
use ppi_session::Session;
use ppi_tools::ShellKind;
use tokio_util::sync::CancellationToken;

use crate::DeferredErrorProvider;
use crate::auth::AuthStore;
use crate::config::{AppConfig, find_configured_api_key, resolve_base_url_unified};
use crate::context::ContextDoc;
use crate::prompt::build_system_prompt;
use crate::skills::SkillMeta;

/// Factory used to construct a provider when `/model`, `/login`, or Provider Hub updates state.
pub type ProviderFactory = Arc<
    dyn Fn(&ResolvedModel, &ProviderStore, &AuthStore) -> Result<Arc<dyn LlmProvider>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutcome {
    Continue,
    Exit,
}

/// Shared runtime state for interactive TUI/REPL, slash commands, and RPC sessions.
pub struct ReplContext {
    pub session: Option<Session>,
    pub ephemeral_messages: Vec<Message>,
    pub catalog: Catalog,
    pub resolved: ResolvedModel,
    pub provider: Arc<dyn LlmProvider>,
    pub provider_factory: ProviderFactory,
    pub provider_store: ProviderStore,
    pub auth_store: AuthStore,
    pub has_api_key: bool,
    pub base_url_override: Option<String>,
    pub api_key_override: Option<String>,
    pub tools: ToolRegistry,
    pub skills: Vec<SkillMeta>,
    pub context_docs: Vec<ContextDoc>,
    pub total_usage: Usage,
    pub show_thinking: bool,
    pub cwd: PathBuf,
    pub ppi_home: Option<PathBuf>,
    pub shell: ShellKind,
    pub max_turns: usize,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
}

impl ReplContext {
    pub fn system_prompt(&self) -> String {
        build_system_prompt(
            &self.cwd,
            self.shell,
            &self.tools,
            &self.context_docs,
            &self.skills,
        )
    }

    pub fn agent_config(&self) -> AgentConfig {
        AgentConfig {
            model: self.resolved.model.clone(),
            cwd: self.cwd.clone(),
            max_turns: self.max_turns,
            parallel_tools: false,
            temperature: self.temperature,
            max_tokens: self.max_tokens,
        }
    }

    /// Resolve a configured non-empty API key (CLI -> `ProviderStore` -> env -> `AuthStore`).
    pub fn configured_api_key(&self, provider: &str, api_key_env: &str) -> Option<String> {
        find_configured_api_key(
            self.api_key_override.as_deref(),
            api_key_env,
            provider,
            &self.provider_store,
            &self.auth_store,
        )
    }

    /// Check whether `provider` is ready to call (key configured OR `!requires_api_key`).
    pub fn effective_has_key(
        &self,
        provider: &str,
        api_key_env: &str,
        requires_api_key: bool,
    ) -> bool {
        !requires_api_key || self.configured_api_key(provider, api_key_env).is_some()
    }

    /// Resolve effective base URL (CLI -> `ProviderStore` -> `AuthStore` -> preset default).
    pub fn effective_base_url(&self, provider: &str, default_base_url: &str) -> String {
        resolve_base_url_unified(
            self.base_url_override.as_deref(),
            provider,
            &self.provider_store,
            &self.auth_store,
            default_base_url,
        )
    }

    /// Reload catalog from builtin + `models.json` + current `provider_store`.
    pub fn reload_catalog(&mut self) -> Result<()> {
        let mut catalog = Catalog::load(self.ppi_home.as_deref())?;
        catalog.merge_profiles(&self.provider_store);
        self.catalog = catalog;
        Ok(())
    }

    /// Rebuild `self.provider` from `self.resolved`, `provider_store`, and `auth_store`.
    pub fn rebuild_active_provider(&mut self) {
        match (self.provider_factory)(&self.resolved, &self.provider_store, &self.auth_store) {
            Ok(provider) => {
                self.provider = provider;
                self.has_api_key = true;
            }
            Err(err) => {
                self.provider = Arc::new(DeferredErrorProvider::new(
                    self.resolved.model.provider.clone(),
                    err.to_string(),
                ));
                self.has_api_key = false;
            }
        }
    }

    /// Switch active model, refresh provider, append session entry, and persist defaults.
    pub fn switch_model(&mut self, new_resolved: ResolvedModel) -> Result<()> {
        let target_provider = new_resolved.model.provider.clone();
        let target_model = new_resolved.model.id.clone();

        if self.provider_store.get(&target_provider).is_some() {
            self.provider_store.set_active(&target_provider);
            if let Some(home) = self.ppi_home.as_deref() {
                self.provider_store.save(home)?;
            }
        } else if self.provider_store.active_profile.is_some() {
            self.provider_store.active_profile = None;
            if let Some(home) = self.ppi_home.as_deref() {
                self.provider_store.save(home)?;
            }
        }

        self.resolved = new_resolved;
        self.rebuild_active_provider();

        if let Some(session) = self.session.as_mut() {
            session.append_model_change(&target_provider, &target_model)?;
        }
        if let Some(home) = self.ppi_home.as_deref() {
            AppConfig::save_default_model(home, &target_provider, &target_model)?;
        }
        Ok(())
    }

    /// Switch active provider/profile by ID (and optional model override).
    pub fn switch_provider(&mut self, id: &str, model: Option<&str>) -> Result<()> {
        let profile_default = self
            .provider_store
            .get(id)
            .map(|p| p.default_model.clone())
            .filter(|m| !m.is_empty());
        let resolved = self
            .catalog
            .resolve(Some(id), model.or(profile_default.as_deref()))?;
        self.switch_model(resolved)
    }

    /// Save credentials into `auth_store` (and matching `provider_store` profile if saved),
    /// optionally switching to `(provider, switch_model)` or refreshing the active provider.
    pub fn save_provider_auth(
        &mut self,
        provider: &str,
        api_key: String,
        base_url: Option<String>,
        switch_model: Option<&str>,
    ) -> Result<Option<PathBuf>> {
        self.auth_store
            .set(provider, api_key.clone(), base_url.clone())?;
        let saved_path = match self.ppi_home.as_deref() {
            Some(home) => Some(self.auth_store.save(home)?),
            None => None,
        };

        if let Some(mut profile) = self.provider_store.get(provider).cloned() {
            profile.api_key = api_key.trim().to_string();
            if let Some(url) = base_url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty()) {
                profile.base_url = url;
            }
            self.provider_store.upsert(profile);
            if let Some(home) = self.ppi_home.as_deref() {
                self.provider_store.save(home)?;
            }
            self.reload_catalog()?;
        }

        if let Some(model_id) = switch_model {
            let resolved = self.catalog.resolve(Some(provider), Some(model_id))?;
            self.switch_model(resolved)?;
        } else if self.resolved.model.provider == provider {
            self.rebuild_active_provider();
        }
        Ok(saved_path)
    }

    /// Reconstruct conversation history (excluding system prompt) from active session or memory.
    pub fn current_messages(&self) -> Vec<Message> {
        match &self.session {
            Some(session) => session.build_messages(),
            None => self.ephemeral_messages.clone(),
        }
    }

    /// Persist newly generated messages from a run into the active session or ephemeral buffer.
    pub fn record_turn_messages(
        &mut self,
        messages: &[Message],
        start_idx: usize,
        succeeded: bool,
    ) -> Result<()> {
        if start_idx >= messages.len() {
            return Ok(());
        }
        if !succeeded && messages.len() <= start_idx + 1 {
            return Ok(());
        }

        let new_msgs = messages[start_idx..]
            .iter()
            .filter(|m| m.role != Role::System);

        if let Some(session) = self.session.as_mut() {
            for msg in new_msgs {
                session.append_message(msg.clone())?;
            }
        } else {
            for msg in new_msgs {
                self.ephemeral_messages.push(msg.clone());
            }
        }
        Ok(())
    }

    /// Start a fresh session (if persistence is enabled) or clear ephemeral history.
    pub fn start_new_session(&mut self) -> Result<Option<(String, PathBuf)>> {
        self.ephemeral_messages.clear();
        if self.session.is_some()
            && let Some(home) = self.ppi_home.as_deref()
        {
            let new_sess = Session::create(home, &self.cwd)?;
            let info = (new_sess.id().to_string(), new_sess.path().to_path_buf());
            self.session = Some(new_sess);
            return Ok(Some(info));
        }
        Ok(None)
    }
}

/// Dispatch a slash command line (e.g. `/help`, `/provider`, `/branch abc123`, `/login mimo <key>`).
pub async fn dispatch_command(
    line: &str,
    ctx: &mut ReplContext,
    out: &mut (impl Write + Send),
    cancel: CancellationToken,
) -> Result<CommandOutcome> {
    let trimmed = line.trim();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().map(str::trim).filter(|s| !s.is_empty());

    match cmd {
        "/help" => {
            write_help(out)?;
            Ok(CommandOutcome::Continue)
        }
        "/clear" => {
            if let Some((id, _)) = ctx.start_new_session()? {
                writeln!(out, "Cleared context (started new session {id}).")?;
            } else {
                writeln!(out, "Cleared conversation context.")?;
            }
            out.flush()?;
            Ok(CommandOutcome::Continue)
        }
        "/exit" | "/quit" => Ok(CommandOutcome::Exit),
        "/new" => {
            session_cmds::cmd_new(ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        "/resume" => {
            session_cmds::cmd_resume(arg, ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        "/branch" => {
            session_cmds::cmd_branch(arg, ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        "/compact" => {
            session_cmds::cmd_compact(arg, ctx, out, cancel).await?;
            Ok(CommandOutcome::Continue)
        }
        "/provider" | "/providers" => {
            runtime_cmds::cmd_provider(arg, ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        "/model" => {
            runtime_cmds::cmd_model(arg, ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        "/login" => {
            runtime_cmds::cmd_login(arg, ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        "/tools" => {
            runtime_cmds::cmd_tools(ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        "/cost" => {
            runtime_cmds::cmd_cost(ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        "/skills" => {
            runtime_cmds::cmd_skills(ctx, out)?;
            Ok(CommandOutcome::Continue)
        }
        _ => {
            writeln!(
                out,
                "Unknown command '{cmd}'. Type /help for available commands."
            )?;
            out.flush()?;
            Ok(CommandOutcome::Continue)
        }
    }
}

fn write_help(out: &mut impl Write) -> Result<()> {
    writeln!(
        out,
        "Available commands:\n  \
         /help                           Show this command list\n  \
         /provider [id]                  List/switch provider profiles (Ctrl+M opens Hub in TUI)\n  \
         /model [provider/model]         Show or switch model (Ctrl+M opens Hub in TUI)\n  \
         /login [provider] [key] [url]   Configure API key & base URL\n  \
         /clear                          Clear conversation context\n  \
         /new                            Start a new session\n  \
         /resume [id]                    List saved sessions or resume by ID/path\n  \
         /branch [entry_id]              List active-branch entries or branch to an entry ID\n  \
         /compact [keep_recent]          Summarize older messages (default keeps 6 recent)\n  \
         /tools                          List enabled tools\n  \
         /cost                           Show cumulative token usage and context estimate\n  \
         /skills                         List discovered SKILL.md files\n  \
         /exit, /quit                    Exit ppi"
    )?;
    out.flush()?;
    Ok(())
}
