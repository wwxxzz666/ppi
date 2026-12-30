use std::path::Path;

use ppi_core::{ModelSpec, ProviderCompat, ProviderError};
use serde::{Deserialize, Serialize};

use crate::profiles::ProviderStore;

const DEFAULT_PROVIDER_ID: &str = "deepseek";
const DEFAULT_MODEL_ID: &str = "deepseek-chat";
const DEFAULT_CONTEXT_WINDOW: u32 = 128_000;
const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8_192;

/// Configuration preset for an OpenAI-compatible provider and its known models.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderPreset {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key_env: String,
    #[serde(default = "default_true")]
    pub requires_api_key: bool,
    pub compat: ProviderCompat,
    pub models: Vec<ModelSpec>,
}

/// Resolved model specification alongside endpoint and credential metadata.
#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub model: ModelSpec,
    pub base_url: String,
    pub api_key_env: String,
    pub requires_api_key: bool,
}

/// Dynamic catalog of providers and models, combining builtins with `~/.ppi/models.json`.
#[derive(Debug, Clone)]
pub struct Catalog {
    providers: Vec<ProviderPreset>,
}

impl Catalog {
    /// Returns the built-in provider presets (DeepSeek, OpenAI, and Xiaomi MiMo).
    pub fn builtin() -> Self {
        Self {
            providers: crate::presets::builtin_presets(),
        }
    }

    /// Loads built-in presets and merges `<ppi_home>/models.json` when present.
    pub fn load(ppi_home: Option<&Path>) -> Result<Catalog, ProviderError> {
        let mut catalog = Self::builtin();
        let Some(home) = ppi_home else {
            return Ok(catalog);
        };

        let path = home.join("models.json");
        if !path.exists() {
            return Ok(catalog);
        }

        let raw = std::fs::read_to_string(&path).map_err(|e| {
            ProviderError::InvalidConfig(format!("Failed to read {}: {e}", path.display()))
        })?;
        let file: ModelsFile = serde_json::from_str(&raw).map_err(|e| {
            ProviderError::Serialization(format!("Failed to parse {}: {e}", path.display()))
        })?;

        for prov_override in file.providers {
            catalog.merge_provider(prov_override)?;
        }
        for model_override in file.models {
            catalog.merge_standalone_model(model_override)?;
        }

        Ok(catalog)
    }

    /// Resolves a provider and/or model slug.
    ///
    /// Defaults to `deepseek` / `deepseek-chat`. Unknown model IDs under a known provider
    /// synthesize a dynamic `ModelSpec` inheriting that provider's `compat`.
    pub fn resolve(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<ResolvedModel, ProviderError> {
        match (provider, model) {
            (None, None) => self.resolve_in_provider(DEFAULT_PROVIDER_ID, Some(DEFAULT_MODEL_ID)),
            (Some(prov_id), model_id) => self.resolve_in_provider(prov_id, model_id),
            (None, Some(model_id)) => {
                for preset in &self.providers {
                    if let Some(found) = preset.models.iter().find(|m| m.id == model_id) {
                        return Ok(resolved(preset, found.clone()));
                    }
                }
                self.resolve_in_provider(DEFAULT_PROVIDER_ID, Some(model_id))
            }
        }
    }

    /// Returns all known model specs across all providers.
    pub fn list_models(&self) -> Vec<ModelSpec> {
        self.providers
            .iter()
            .flat_map(|p| p.models.iter().cloned())
            .collect()
    }

    /// Looks up a provider preset by id.
    pub fn provider_preset(&self, id: &str) -> Option<&ProviderPreset> {
        self.providers.iter().find(|p| p.id == id)
    }

    /// Returns all configured provider presets.
    pub fn providers(&self) -> &[ProviderPreset] {
        &self.providers
    }

    /// Registers or updates every saved [`ProviderProfile`] as a first-class catalog provider.
    pub fn merge_profiles(&mut self, store: &ProviderStore) {
        for profile in &store.profiles {
            let compat = profile.compat_mode.to_compat();
            let ordered_ids = ordered_profile_model_ids(&profile.default_model, &profile.models);
            let template_models: Vec<ModelSpec> = profile
                .preset
                .as_deref()
                .and_then(|pid| self.provider_preset(pid))
                .or_else(|| self.provider_preset(&profile.id))
                .map(|p| p.models.clone())
                .unwrap_or_default();

            let models: Vec<ModelSpec> = ordered_ids
                .into_iter()
                .map(|model_id| {
                    if let Some(base) = template_models.iter().find(|m| m.id == model_id) {
                        let mut cloned = base.clone();
                        cloned.provider = profile.id.clone();
                        cloned.compat = compat.clone();
                        cloned
                    } else {
                        ModelSpec {
                            id: model_id.clone(),
                            provider: profile.id.clone(),
                            name: model_id,
                            context_window: DEFAULT_CONTEXT_WINDOW,
                            max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
                            supports_thinking: compat.reasoning_field.is_some(),
                            compat: compat.clone(),
                        }
                    }
                })
                .collect();

            let merged = ProviderPreset {
                id: profile.id.clone(),
                name: profile.name.clone(),
                base_url: profile.base_url.clone(),
                api_key_env: profile.api_key_env.clone(),
                requires_api_key: profile.requires_api_key,
                compat,
                models,
            };

            if let Some(existing) = self.providers.iter_mut().find(|p| p.id == merged.id) {
                *existing = merged;
            } else {
                self.providers.push(merged);
            }
        }
    }

    fn resolve_in_provider(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> Result<ResolvedModel, ProviderError> {
        let Some(preset) = self.provider_preset(provider_id) else {
            let known: Vec<&str> = self.providers.iter().map(|p| p.id.as_str()).collect();
            return Err(ProviderError::InvalidConfig(format!(
                "Unknown provider '{provider_id}'. Available providers: {}",
                known.join(", ")
            )));
        };

        let model = match model_id {
            Some(id) => preset
                .models
                .iter()
                .find(|m| m.id == id)
                .cloned()
                .unwrap_or_else(|| synthesize_model(preset, id)),
            None => preset.models.first().cloned().ok_or_else(|| {
                ProviderError::InvalidConfig(format!(
                    "Provider '{provider_id}' has no default models configured; pass --model"
                ))
            })?,
        };

        Ok(resolved(preset, model))
    }

    fn merge_provider(&mut self, incoming: ProviderOverride) -> Result<(), ProviderError> {
        if let Some(existing) = self.providers.iter_mut().find(|p| p.id == incoming.id) {
            if let Some(name) = incoming.name {
                existing.name = name;
            }
            if let Some(base_url) = incoming.base_url {
                existing.base_url = base_url;
            }
            if let Some(api_key_env) = incoming.api_key_env {
                existing.api_key_env = api_key_env;
            }
            if let Some(requires_api_key) = incoming.requires_api_key {
                existing.requires_api_key = requires_api_key;
            }
            if let Some(patch) = incoming.compat {
                apply_compat_override(&mut existing.compat, patch);
            }
            for model in incoming.models {
                upsert_model(existing, model);
            }
            return Ok(());
        }

        let base_url = incoming.base_url.ok_or_else(|| {
            ProviderError::InvalidConfig(format!(
                "Custom provider '{}' in models.json must specify 'base_url'",
                incoming.id
            ))
        })?;
        let mut compat = ProviderCompat::openai_default();
        if let Some(patch) = incoming.compat {
            apply_compat_override(&mut compat, patch);
        }
        let api_key_env = incoming
            .api_key_env
            .unwrap_or_else(|| format!("{}_API_KEY", incoming.id.to_uppercase().replace('-', "_")));
        let mut preset = ProviderPreset {
            id: incoming.id.clone(),
            name: incoming.name.unwrap_or(incoming.id),
            base_url,
            api_key_env,
            requires_api_key: incoming.requires_api_key.unwrap_or(true),
            compat,
            models: Vec::new(),
        };
        for model in incoming.models {
            upsert_model(&mut preset, model);
        }
        self.providers.push(preset);
        Ok(())
    }

    fn merge_standalone_model(&mut self, incoming: TopLevelModelOverride) -> Result<(), ProviderError> {
        let Some(preset) = self.providers.iter_mut().find(|p| p.id == incoming.provider) else {
            return Err(ProviderError::InvalidConfig(format!(
                "Model '{}' in models.json references unknown provider '{}'",
                incoming.model.id, incoming.provider
            )));
        };
        upsert_model(preset, incoming.model);
        Ok(())
    }
}

fn resolved(preset: &ProviderPreset, model: ModelSpec) -> ResolvedModel {
    ResolvedModel {
        model,
        base_url: preset.base_url.clone(),
        api_key_env: preset.api_key_env.clone(),
        requires_api_key: preset.requires_api_key,
    }
}

fn ordered_profile_model_ids(default_model: &str, models: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let default_trimmed = default_model.trim();
    if !default_trimmed.is_empty() {
        out.push(default_trimmed.to_string());
    }
    for m in models {
        let trimmed = m.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn default_true() -> bool {
    true
}

fn synthesize_model(preset: &ProviderPreset, model_id: &str) -> ModelSpec {
    ModelSpec {
        id: model_id.to_string(),
        provider: preset.id.clone(),
        name: model_id.to_string(),
        context_window: DEFAULT_CONTEXT_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
        supports_thinking: preset.compat.reasoning_field.is_some(),
        compat: preset.compat.clone(),
    }
}

fn upsert_model(preset: &mut ProviderPreset, incoming: ModelOverride) {
    if let Some(existing) = preset.models.iter_mut().find(|m| m.id == incoming.id) {
        if let Some(name) = incoming.name {
            existing.name = name;
        }
        if let Some(cw) = incoming.context_window {
            existing.context_window = cw;
        }
        if let Some(max_out) = incoming.max_output_tokens {
            existing.max_output_tokens = max_out;
        }
        if let Some(thinking) = incoming.supports_thinking {
            existing.supports_thinking = thinking;
        }
        if let Some(patch) = incoming.compat {
            apply_compat_override(&mut existing.compat, patch);
        }
        return;
    }

    let mut compat = preset.compat.clone();
    if let Some(patch) = incoming.compat {
        apply_compat_override(&mut compat, patch);
    }

    preset.models.push(ModelSpec {
        id: incoming.id.clone(),
        provider: preset.id.clone(),
        name: incoming.name.unwrap_or(incoming.id),
        context_window: incoming.context_window.unwrap_or(DEFAULT_CONTEXT_WINDOW),
        max_output_tokens: incoming.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
        supports_thinking: incoming
            .supports_thinking
            .unwrap_or(compat.reasoning_field.is_some()),
        compat,
    });
}

fn apply_compat_override(target: &mut ProviderCompat, patch: CompatOverride) {
    if let Some(field) = patch.reasoning_field {
        target.reasoning_field = field;
    }
    if let Some(replay) = patch.replay_reasoning_in_tool_turns {
        target.replay_reasoning_in_tool_turns = replay;
    }
    if let Some(send_usage) = patch.send_stream_options_usage {
        target.send_stream_options_usage = send_usage;
    }
    if let Some(use_max) = patch.use_max_completion_tokens {
        target.use_max_completion_tokens = use_max;
    }
}

#[derive(Debug, Deserialize)]
struct ModelsFile {
    #[serde(default)]
    providers: Vec<ProviderOverride>,
    #[serde(default)]
    models: Vec<TopLevelModelOverride>,
}

#[derive(Debug, Deserialize)]
struct ProviderOverride {
    id: String,
    name: Option<String>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    requires_api_key: Option<bool>,
    compat: Option<CompatOverride>,
    #[serde(default)]
    models: Vec<ModelOverride>,
}

#[derive(Debug, Deserialize)]
struct TopLevelModelOverride {
    provider: String,
    #[serde(flatten)]
    model: ModelOverride,
}

#[derive(Debug, Deserialize)]
struct ModelOverride {
    id: String,
    name: Option<String>,
    context_window: Option<u32>,
    max_output_tokens: Option<u32>,
    supports_thinking: Option<bool>,
    compat: Option<CompatOverride>,
}

#[derive(Debug, Deserialize)]
struct CompatOverride {
    #[serde(default, deserialize_with = "deserialize_double_option")]
    reasoning_field: Option<Option<String>>,
    replay_reasoning_in_tool_turns: Option<bool>,
    send_stream_options_usage: Option<bool>,
    use_max_completion_tokens: Option<bool>,
}

fn deserialize_double_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}
