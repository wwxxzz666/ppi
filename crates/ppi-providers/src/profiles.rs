use std::path::{Path, PathBuf};

use ppi_core::{ProviderCompat, ProviderError};
use serde::{Deserialize, Serialize};

use crate::catalog::ProviderPreset;

const PROVIDERS_FILENAME: &str = "providers.json";

/// Wire-compatibility mode for a saved provider profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompatMode {
    #[default]
    DeepSeek,
    OpenAi,
}

impl CompatMode {
    pub fn to_compat(self) -> ProviderCompat {
        match self {
            Self::DeepSeek => ProviderCompat::deepseek_default(),
            Self::OpenAi => ProviderCompat::openai_default(),
        }
    }

    pub fn is_deepseek(self) -> bool {
        matches!(self, Self::DeepSeek)
    }
}

/// User-managed provider profile persisted in `~/.ppi/providers.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfile {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub api_key_env: String,
    #[serde(default)]
    pub models: Vec<String>,
    pub default_model: String,
    #[serde(default)]
    pub compat_mode: CompatMode,
    #[serde(default = "default_true")]
    pub requires_api_key: bool,
}

/// Multi-profile provider store persisted in `<ppi_home>/providers.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderStore {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profile: Option<String>,
    #[serde(default)]
    pub profiles: Vec<ProviderProfile>,
}

impl ProviderStore {
    /// Loads `<ppi_home>/providers.json`, returning an empty store if missing.
    pub fn load(ppi_home: Option<&Path>) -> Result<Self, ProviderError> {
        let Some(home) = ppi_home else {
            return Ok(Self::default());
        };
        let path = home.join(PROVIDERS_FILENAME);
        if !path.exists() {
            return Ok(Self::default());
        }

        let raw = std::fs::read_to_string(&path).map_err(|e| {
            ProviderError::InvalidConfig(format!("Failed to read {}: {e}", path.display()))
        })?;
        serde_json::from_str(&raw).map_err(|e| {
            ProviderError::Serialization(format!("Failed to parse {}: {e}", path.display()))
        })
    }

    /// Saves pretty JSON to `<ppi_home>/providers.json`, restricting Unix file mode to `0600`.
    pub fn save(&self, ppi_home: &Path) -> Result<PathBuf, ProviderError> {
        std::fs::create_dir_all(ppi_home).map_err(|e| {
            ProviderError::InvalidConfig(format!(
                "Failed to create directory {}: {e}",
                ppi_home.display()
            ))
        })?;

        let path = ppi_home.join(PROVIDERS_FILENAME);
        let json = serde_json::to_string_pretty(self).map_err(|e| {
            ProviderError::Serialization(format!("Failed to serialize providers store: {e}"))
        })?;
        std::fs::write(&path, format!("{json}\n")).map_err(|e| {
            ProviderError::InvalidConfig(format!("Failed to write {}: {e}", path.display()))
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&path, perms).map_err(|e| {
                ProviderError::InvalidConfig(format!(
                    "Failed to set permissions on {}: {e}",
                    path.display()
                ))
            })?;
        }

        Ok(path)
    }

    pub fn get(&self, id: &str) -> Option<&ProviderProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Replaces an existing profile with matching `id` in place, or appends a new one.
    pub fn upsert(&mut self, profile: ProviderProfile) {
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
    }

    /// Updates or renames an existing profile cleanly, keeping `active_profile` synchronized.
    pub fn rename_or_upsert(&mut self, original_id: Option<&str>, profile: ProviderProfile) {
        let Some(orig) = original_id else {
            self.upsert(profile);
            return;
        };

        if orig == profile.id {
            self.upsert(profile);
            return;
        }

        let new_id = profile.id.clone();
        // Remove any separate profile already using the target id to prevent duplicates.
        self.profiles.retain(|p| p.id != new_id || p.id == orig);

        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == orig) {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }

        if self.active_profile.as_deref() == Some(orig) {
            self.active_profile = Some(new_id);
        }
    }

    /// Deletes a profile by `id`. Falls back `active_profile` to the first remaining profile.
    pub fn delete(&mut self, id: &str) -> bool {
        let Some(idx) = self.profiles.iter().position(|p| p.id == id) else {
            return false;
        };
        self.profiles.remove(idx);

        if self.active_profile.as_deref() == Some(id) {
            self.active_profile = self.profiles.first().map(|p| p.id.clone());
        }
        true
    }

    /// Duplicates an existing profile as `<id>-copy` (or `<id>-copy-N`) and inserts it.
    pub fn clone_profile(&mut self, id: &str) -> Option<ProviderProfile> {
        let source = self.get(id)?.clone();
        let new_id = self.make_unique_id(&format!("{id}-copy"));
        let cloned = ProviderProfile {
            id: new_id,
            name: format!("{} (Copy)", source.name),
            ..source
        };
        self.profiles.push(cloned.clone());
        Some(cloned)
    }

    /// Sets `active_profile` if `id` exists in this store.
    pub fn set_active(&mut self, id: &str) -> bool {
        if self.get(id).is_some() {
            self.active_profile = Some(id.to_string());
            true
        } else {
            false
        }
    }

    /// Sanitizes `base` into a lowercase ASCII `[a-z0-9-_]` slug and ensures uniqueness.
    pub fn make_unique_id(&self, base: &str) -> String {
        let slug = sanitize_slug(base);
        if self.get(&slug).is_none() {
            return slug;
        }
        let mut n = 2usize;
        loop {
            let candidate = format!("{slug}-{n}");
            if self.get(&candidate).is_none() {
                return candidate;
            }
            n += 1;
        }
    }
}

/// Builds a [`ProviderProfile`] pre-populated from a built-in [`ProviderPreset`].
pub fn profile_from_preset(
    preset: &ProviderPreset,
    custom_id: Option<&str>,
    name: Option<&str>,
) -> ProviderProfile {
    let models: Vec<String> = preset.models.iter().map(|m| m.id.clone()).collect();
    let default_model = models.first().cloned().unwrap_or_default();
    let compat_mode = if preset.compat.replay_reasoning_in_tool_turns
        || preset.compat.reasoning_field.is_some()
    {
        CompatMode::DeepSeek
    } else {
        CompatMode::OpenAi
    };

    ProviderProfile {
        id: custom_id.unwrap_or(&preset.id).to_string(),
        name: name.unwrap_or(&preset.name).to_string(),
        preset: Some(preset.id.clone()),
        base_url: preset.base_url.clone(),
        api_key: String::new(),
        api_key_env: preset.api_key_env.clone(),
        models,
        default_model,
        compat_mode,
        requires_api_key: preset.requires_api_key,
    }
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;

    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '_' {
            out.push(lower);
            prev_dash = false;
        } else if lower == '-' || ch.is_whitespace() || !ch.is_ascii() {
            if !out.is_empty() && !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }

    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "profile".to_string()
    } else {
        trimmed
    }
}

fn default_true() -> bool {
    true
}
