use std::sync::Arc;

use ppi_core::ToolRegistry;
use serde::{Deserialize, Serialize};

use crate::edit::EditTool;
use crate::find::FindTool;
use crate::grep::GrepTool;
use crate::ls::LsTool;
use crate::read::ReadTool;
use crate::shell::{ShellKind, ShellTool};
use crate::write::WriteTool;

const DEFAULT_SHELL_TIMEOUT_SECS: u64 = 60;

/// Configuration for the built-in tool suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsConfig {
    #[serde(default)]
    pub shell: ShellKind,
    #[serde(default = "default_shell_timeout_secs")]
    pub shell_timeout_secs: u64,
}

fn default_shell_timeout_secs() -> u64 {
    DEFAULT_SHELL_TIMEOUT_SECS
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self {
            shell: ShellKind::Auto,
            shell_timeout_secs: DEFAULT_SHELL_TIMEOUT_SECS,
        }
    }
}

/// Build the default `ToolRegistry` containing all 7 built-in tools.
pub fn default_registry(cfg: ToolsConfig) -> ToolRegistry {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(ReadTool));
    registry.register(Arc::new(WriteTool));
    registry.register(Arc::new(EditTool));
    registry.register(Arc::new(ShellTool::new(cfg.shell, cfg.shell_timeout_secs)));
    registry.register(Arc::new(GrepTool));
    registry.register(Arc::new(FindTool));
    registry.register(Arc::new(LsTool));
    registry
}
