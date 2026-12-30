use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::error::ToolError;
use crate::types::{ToolOutput, ToolSpec};

/// Execution context passed to every [`Tool::execute`] invocation.
#[derive(Debug, Clone)]
pub struct ToolContext {
    pub cwd: PathBuf,
    pub cancel: CancellationToken,
}

/// Abstraction over an executable agent tool.
#[async_trait]
pub trait Tool: Send + Sync {
    /// JSON Schema specification exposed to the model.
    fn spec(&self) -> ToolSpec;

    /// Execute the tool with parsed JSON arguments.
    async fn execute(
        &self,
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError>;
}

/// Decision returned by [`ToolPolicy::before_call`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Deny { reason: String },
}

/// Single choke point governing tool invocation approval and output post-processing.
#[async_trait]
pub trait ToolPolicy: Send + Sync {
    async fn before_call(&self, name: &str, args: &serde_json::Value) -> PolicyDecision {
        let _ = (name, args);
        PolicyDecision::Allow
    }

    async fn after_call(&self, name: &str, output: ToolOutput) -> ToolOutput {
        let _ = name;
        output
    }
}

/// Default permissive policy that allows all tool calls unmodified.
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowAllPolicy;

#[async_trait]
impl ToolPolicy for AllowAllPolicy {}

/// Deterministic, order-preserving registry of available tools.
#[derive(Clone, Default)]
pub struct ToolRegistry {
    order: Vec<String>,
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolRegistry")
            .field("names", &self.order)
            .finish()
    }
}

impl ToolRegistry {
    /// Create an empty tool registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool by its [`ToolSpec::name`], replacing any prior tool with the same name.
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        let name = tool.spec().name;
        if !self.tools.contains_key(&name) {
            self.order.push(name.clone());
        }
        self.tools.insert(name, tool);
    }

    /// Look up a registered tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Return all registered tool specs in deterministic registration order.
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.order
            .iter()
            .filter_map(|name| self.tools.get(name).map(|t| t.spec()))
            .collect()
    }

    /// Return all registered tool names in deterministic registration order.
    pub fn names(&self) -> Vec<String> {
        self.order.clone()
    }

    /// Return a new registry containing only tools whose names appear in `allowed`.
    pub fn filter_by_names(&self, allowed: &[String]) -> ToolRegistry {
        let mut filtered = ToolRegistry::new();
        for name in &self.order {
            if allowed.iter().any(|candidate| candidate == name)
                && let Some(tool) = self.tools.get(name)
            {
                filtered.register(Arc::clone(tool));
            }
        }
        filtered
    }

    /// Number of registered tools.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Returns `true` if no tools are registered.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}
