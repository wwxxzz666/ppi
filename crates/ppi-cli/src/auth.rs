use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

const AUTH_FILE_NAME: &str = "auth.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAuth {
    pub api_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthStore {
    #[serde(default)]
    pub providers: BTreeMap<String, StoredAuth>,
}

impl AuthStore {
    pub fn file_path(ppi_home: &Path) -> PathBuf {
        ppi_home.join(AUTH_FILE_NAME)
    }

    /// Load `<ppi_home>/auth.json`, returning an empty store when the file does not exist.
    pub fn load(ppi_home: Option<&Path>) -> Result<Self> {
        let Some(home) = ppi_home else {
            return Ok(Self::default());
        };
        let path = Self::file_path(home);
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("Failed to read auth store '{}'", path.display()))?;
        serde_json::from_str(&raw)
            .with_context(|| format!("Failed to parse auth store '{}'", path.display()))
    }

    /// Persist credentials to `<ppi_home>/auth.json` (with `0600` permissions on Unix).
    pub fn save(&self, ppi_home: &Path) -> Result<PathBuf> {
        fs::create_dir_all(ppi_home).with_context(|| {
            format!(
                "Failed to create ppi home directory '{}'",
                ppi_home.display()
            )
        })?;
        let path = Self::file_path(ppi_home);
        let mut json = serde_json::to_string_pretty(self)
            .context("Failed to serialize auth store")?;
        json.push('\n');
        fs::write(&path, json)
            .with_context(|| format!("Failed to write auth store '{}'", path.display()))?;
        restrict_permissions(&path)?;
        Ok(path)
    }

    pub fn get(&self, provider: &str) -> Option<&StoredAuth> {
        self.providers.get(provider)
    }

    pub fn set(
        &mut self,
        provider: impl Into<String>,
        api_key: String,
        base_url: Option<String>,
    ) -> Result<()> {
        let provider = provider.into().trim().to_string();
        if provider.is_empty() {
            bail!("Provider ID cannot be empty");
        }
        let api_key = api_key.trim().to_string();
        if api_key.is_empty() {
            bail!("API key cannot be empty");
        }
        let base_url = base_url
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty());

        self.providers
            .insert(provider, StoredAuth { api_key, base_url });
        Ok(())
    }
}

/// Mask a secret API key for safe display in notices/logs. Never exposes full keys.
pub fn mask_secret(key: &str) -> String {
    let chars: Vec<char> = key.trim().chars().collect();
    if chars.len() <= 8 {
        return "••••".to_string();
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 3..].iter().collect();
    format!("{prefix}••••{suffix}")
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = fs::Permissions::from_mode(0o600);
    fs::set_permissions(path, perms)
        .with_context(|| format!("Failed to set 0600 permissions on '{}'", path.display()))
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<()> {
    Ok(())
}
