use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ppi_providers::ProviderStore;
use ppi_tools::ShellKind;
use serde::Deserialize;

use crate::auth::AuthStore;

pub const DEFAULT_SHELL_TIMEOUT_SECS: u64 = 60;
pub const DEFAULT_MAX_TURNS: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub struct AppConfig {
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    pub shell: ShellKind,
    pub shell_timeout_secs: u64,
    pub max_turns: usize,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            default_provider: None,
            default_model: None,
            shell: ShellKind::Auto,
            shell_timeout_secs: DEFAULT_SHELL_TIMEOUT_SECS,
            max_turns: DEFAULT_MAX_TURNS,
            temperature: None,
            max_tokens: None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawConfig {
    default_provider: Option<String>,
    default_model: Option<String>,
    shell: Option<ShellKind>,
    shell_timeout_secs: Option<u64>,
    max_turns: Option<usize>,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
}

impl AppConfig {
    /// Load configuration by merging `<ppi_home>/config.toml` and `<cwd>/.ppi/config.toml`.
    /// Missing files are ignored; project settings override global settings.
    pub fn load(ppi_home: Option<&Path>, cwd: &Path) -> Result<Self> {
        let mut config = Self::default();
        let mut loaded_global: Option<PathBuf> = None;

        if let Some(home) = ppi_home {
            let global_path = home.join("config.toml");
            if global_path.is_file() {
                let raw = read_raw_config(&global_path)?;
                config.apply(raw);
                loaded_global = Some(global_path);
            }
        }

        let project_path = cwd.join(".ppi").join("config.toml");
        let same_as_global = loaded_global
            .as_deref()
            .is_some_and(|global| paths_match(global, &project_path));

        if !same_as_global && project_path.is_file() {
            let raw = read_raw_config(&project_path)?;
            config.apply(raw);
        }

        Ok(config)
    }

    /// Update `default_provider` and `default_model` in `<ppi_home>/config.toml`,
    /// preserving all other existing fields.
    pub fn save_default_model(ppi_home: &Path, provider: &str, model: &str) -> Result<()> {
        fs::create_dir_all(ppi_home).with_context(|| {
            format!(
                "Failed to create ppi home directory '{}'",
                ppi_home.display()
            )
        })?;
        let path = ppi_home.join("config.toml");
        let mut table = if path.is_file() {
            let content = fs::read_to_string(&path)
                .with_context(|| format!("Failed to read config file '{}'", path.display()))?;
            toml::from_str::<toml::Table>(&content)
                .with_context(|| format!("Failed to parse TOML config '{}'", path.display()))?
        } else {
            toml::Table::new()
        };

        table.insert(
            "default_provider".to_string(),
            toml::Value::String(provider.to_string()),
        );
        table.insert(
            "default_model".to_string(),
            toml::Value::String(model.to_string()),
        );

        let serialized = toml::to_string_pretty(&table)
            .context("Failed to serialize updated config.toml")?;
        fs::write(&path, serialized)
            .with_context(|| format!("Failed to write config file '{}'", path.display()))
    }

    fn apply(&mut self, raw: RawConfig) {
        if raw.default_provider.is_some() {
            self.default_provider = raw.default_provider;
        }
        if raw.default_model.is_some() {
            self.default_model = raw.default_model;
        }
        if let Some(shell) = raw.shell {
            self.shell = shell;
        }
        if let Some(timeout) = raw.shell_timeout_secs {
            self.shell_timeout_secs = timeout;
        }
        if let Some(max_turns) = raw.max_turns {
            self.max_turns = max_turns;
        }
        if raw.temperature.is_some() {
            self.temperature = raw.temperature;
        }
        if raw.max_tokens.is_some() {
            self.max_tokens = raw.max_tokens;
        }
    }
}

/// Resolve the `ppi` home directory: `PPI_HOME` env var if set and non-empty,
/// otherwise `<home_dir>/.ppi`.
pub fn ppi_home() -> Option<PathBuf> {
    let env_val = std::env::var_os("PPI_HOME");
    ppi_home_from(env_val.as_deref(), dirs::home_dir().as_deref())
}

pub fn ppi_home_from(ppi_home_env: Option<&OsStr>, home_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(val) = ppi_home_env
        && !val.is_empty()
    {
        return Some(PathBuf::from(val));
    }
    home_dir.map(|dir| dir.join(".ppi"))
}

/// Resolve API key in order: `--api-key` (including `PPI_API_KEY`) -> provider's `api_key_env`.
pub fn resolve_api_key(
    cli_api_key: Option<&str>,
    api_key_env: &str,
    provider_id: &str,
) -> Result<String> {
    resolve_api_key_with(cli_api_key, api_key_env, provider_id, |name| {
        std::env::var(name).ok()
    })
}

pub fn resolve_api_key_with(
    cli_api_key: Option<&str>,
    api_key_env: &str,
    provider_id: &str,
    lookup_env: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    let empty_store = AuthStore::default();
    resolve_api_key_from_store_with(cli_api_key, api_key_env, provider_id, &empty_store, lookup_env)
}

/// Resolve API key in order: `--api-key` -> env var -> `AuthStore`.
pub fn resolve_api_key_from_store(
    cli_api_key: Option<&str>,
    api_key_env: &str,
    provider_id: &str,
    auth_store: &AuthStore,
) -> Result<String> {
    resolve_api_key_from_store_with(cli_api_key, api_key_env, provider_id, auth_store, |name| {
        std::env::var(name).ok()
    })
}

pub fn resolve_api_key_from_store_with(
    cli_api_key: Option<&str>,
    api_key_env: &str,
    provider_id: &str,
    auth_store: &AuthStore,
    lookup_env: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    let empty_profiles = ProviderStore::default();
    resolve_api_key_unified_with(
        cli_api_key,
        api_key_env,
        provider_id,
        true,
        &empty_profiles,
        auth_store,
        lookup_env,
    )
}

/// Unified API key resolution order:
/// 1. `--api-key` / `PPI_API_KEY`
/// 2. `provider_store.get(provider_id).api_key` (if non-empty)
/// 3. provider env var (`MIMO_API_KEY`, `DEEPSEEK_API_KEY`, ...)
/// 4. `auth_store.get(provider_id).api_key`
/// 5. If `!requires_api_key` (e.g. local Ollama), returns `Ok(String::new())`.
pub fn resolve_api_key_unified(
    cli_api_key: Option<&str>,
    api_key_env: &str,
    provider_id: &str,
    requires_api_key: bool,
    provider_store: &ProviderStore,
    auth_store: &AuthStore,
) -> Result<String> {
    resolve_api_key_unified_with(
        cli_api_key,
        api_key_env,
        provider_id,
        requires_api_key,
        provider_store,
        auth_store,
        |name| std::env::var(name).ok(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_api_key_unified_with(
    cli_api_key: Option<&str>,
    api_key_env: &str,
    provider_id: &str,
    requires_api_key: bool,
    provider_store: &ProviderStore,
    auth_store: &AuthStore,
    lookup_env: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    if let Some(key) = cli_api_key.map(str::trim).filter(|k| !k.is_empty()) {
        return Ok(key.to_string());
    }

    if let Some(key) = provider_store
        .get(provider_id)
        .map(|p| p.api_key.trim())
        .filter(|k| !k.is_empty())
    {
        return Ok(key.to_string());
    }

    if !api_key_env.is_empty()
        && let Some(key) = lookup_env(api_key_env)
        && !key.trim().is_empty()
    {
        return Ok(key.trim().to_string());
    }

    if let Some(stored) = auth_store
        .get(provider_id)
        .map(|entry| entry.api_key.trim())
        .filter(|key| !key.is_empty())
    {
        return Ok(stored.to_string());
    }

    if !requires_api_key {
        return Ok(String::new());
    }

    if api_key_env.is_empty() {
        bail!(
            "Missing API key for provider '{provider_id}'. Set `PPI_API_KEY`, pass `--api-key <KEY>`, or run `ppi provider edit {provider_id} --api-key <KEY>` / `/login {provider_id}`."
        );
    }

    bail!(
        "Missing API key for provider '{provider_id}'. Set `{api_key_env}` (or `PPI_API_KEY`), pass `--api-key <KEY>`, or run `/login {provider_id}`."
    );
}

/// Check whether an API key is configured for `provider_id` via CLI, env, or `AuthStore`.
pub fn has_api_key(
    cli_api_key: Option<&str>,
    api_key_env: &str,
    provider_id: &str,
    auth_store: &AuthStore,
) -> bool {
    resolve_api_key_from_store(cli_api_key, api_key_env, provider_id, auth_store).is_ok()
}

/// Resolve an explicit non-empty API key across CLI -> `ProviderStore` -> env -> `AuthStore`,
/// returning `None` when no key is configured (even if `!requires_api_key`).
pub fn find_configured_api_key(
    cli_api_key: Option<&str>,
    api_key_env: &str,
    provider_id: &str,
    provider_store: &ProviderStore,
    auth_store: &AuthStore,
) -> Option<String> {
    resolve_api_key_unified(
        cli_api_key,
        api_key_env,
        provider_id,
        true,
        provider_store,
        auth_store,
    )
    .ok()
    .filter(|k| !k.is_empty())
}

/// Resolve base URL in order: `--base-url`/`PPI_BASE_URL` -> `AuthStore` -> preset default.
pub fn resolve_base_url(
    cli_base_url: Option<&str>,
    provider_id: &str,
    auth_store: &AuthStore,
    default_base_url: &str,
) -> String {
    let empty_profiles = ProviderStore::default();
    resolve_base_url_unified(
        cli_base_url,
        provider_id,
        &empty_profiles,
        auth_store,
        default_base_url,
    )
}

/// Resolve base URL in order:
/// `--base-url`/`PPI_BASE_URL` -> `ProviderStore` -> `AuthStore` -> preset default.
pub fn resolve_base_url_unified(
    cli_base_url: Option<&str>,
    provider_id: &str,
    provider_store: &ProviderStore,
    auth_store: &AuthStore,
    default_base_url: &str,
) -> String {
    if let Some(url) = cli_base_url.map(str::trim).filter(|u| !u.is_empty()) {
        return url.to_string();
    }
    if let Some(url) = provider_store
        .get(provider_id)
        .map(|p| p.base_url.trim())
        .filter(|u| !u.is_empty())
    {
        return url.to_string();
    }
    if let Some(url) = auth_store
        .get(provider_id)
        .and_then(|entry| entry.base_url.as_deref())
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return url.to_string();
    }
    default_base_url.to_string()
}

fn read_raw_config(path: &Path) -> Result<RawConfig> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read config file '{}'", path.display()))?;
    toml::from_str(&content)
        .with_context(|| format!("Failed to parse TOML config '{}'", path.display()))
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}
