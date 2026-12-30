use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use ppi_providers::CompatMode;
use ppi_tools::ShellKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum OutputMode {
    #[default]
    #[value(name = "text")]
    Text,
    #[value(name = "repl")]
    Repl,
    #[value(name = "json")]
    Json,
    #[value(name = "rpc")]
    Rpc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellArg {
    #[value(name = "auto")]
    Auto,
    #[value(name = "powershell")]
    PowerShell,
    #[value(name = "bash")]
    Bash,
}

impl From<ShellArg> for ShellKind {
    fn from(value: ShellArg) -> Self {
        match value {
            ShellArg::Auto => ShellKind::Auto,
            ShellArg::PowerShell => ShellKind::PowerShell,
            ShellArg::Bash => ShellKind::Bash,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CompatArg {
    #[value(name = "deepseek")]
    DeepSeek,
    #[value(name = "openai")]
    OpenAi,
}

impl From<CompatArg> for CompatMode {
    fn from(value: CompatArg) -> Self {
        match value {
            CompatArg::DeepSeek => CompatMode::DeepSeek,
            CompatArg::OpenAi => CompatMode::OpenAi,
        }
    }
}

#[derive(Debug, Clone, Subcommand)]
pub enum CliCommand {
    /// Manage saved provider profiles and built-in presets
    Provider {
        #[command(subcommand)]
        action: ProviderSubcommand,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum ProviderSubcommand {
    /// List saved provider profiles and built-in presets
    List,
    /// List all built-in provider presets
    Presets,
    /// Add a new provider profile to ~/.ppi/providers.json
    Add(ProviderAddArgs),
    /// Switch active provider profile (and optional default model)
    Use {
        /// Provider or profile ID
        id: String,
        /// Optional model ID to set as default
        model: Option<String>,
    },
    /// Edit an existing saved profile (or promote a built-in preset into a saved profile)
    Edit(ProviderEditArgs),
    /// Clone an existing profile or preset into a new unique ID
    Clone {
        /// Source profile or preset ID
        id: String,
        /// Optional custom ID for the cloned profile
        #[arg(long)]
        new_id: Option<String>,
        /// Optional display name for the cloned profile
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove a saved profile from ~/.ppi/providers.json
    Rm {
        /// Saved profile ID to remove
        id: String,
    },
}

#[derive(Debug, Clone, Args)]
pub struct ProviderAddArgs {
    /// Built-in preset ID to initialize from (e.g. mimo, deepseek, openrouter, ollama)
    #[arg(long)]
    pub preset: Option<String>,

    /// Unique profile ID (auto-generated if omitted)
    #[arg(long)]
    pub id: Option<String>,

    /// Human-readable display name
    #[arg(long)]
    pub name: Option<String>,

    /// OpenAI-compatible API base URL
    #[arg(long)]
    pub base_url: Option<String>,

    /// API key to store in ~/.ppi/providers.json
    #[arg(long)]
    pub api_key: Option<String>,

    /// Comma-separated list of models (first becomes default)
    #[arg(long, value_name = "CSV")]
    pub models: Option<String>,

    /// Wire compatibility mode (deepseek or openai)
    #[arg(long, value_enum)]
    pub compat: Option<CompatArg>,

    /// Mark endpoint as not requiring an API key (e.g. local Ollama/vLLM)
    #[arg(long)]
    pub no_key_required: bool,

    /// Immediately activate this profile and save as default
    #[arg(long = "use")]
    pub activate: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ProviderEditArgs {
    /// Profile or preset ID to edit
    pub id: String,

    /// Updated display name
    #[arg(long)]
    pub name: Option<String>,

    /// Updated API base URL
    #[arg(long)]
    pub base_url: Option<String>,

    /// Updated API key
    #[arg(long)]
    pub api_key: Option<String>,

    /// Updated comma-separated model list
    #[arg(long, value_name = "CSV")]
    pub models: Option<String>,

    /// Updated default model ID
    #[arg(long)]
    pub default_model: Option<String>,

    /// Updated wire compatibility mode (deepseek or openai)
    #[arg(long, value_enum)]
    pub compat: Option<CompatArg>,
}

#[derive(Debug, Clone, Parser)]
#[command(
    name = "ppi",
    version,
    about = "ppi — minimal, AI-editable Rust coding agent",
    args_conflicts_with_subcommands = false
)]
pub struct CliArgs {
    /// Optional management subcommand (e.g. `ppi provider list`)
    #[command(subcommand)]
    pub command: Option<CliCommand>,

    /// Output and interaction mode: text (TUI/print), repl (plain REPL), json (JSONL), or rpc
    #[arg(long, value_enum, default_value_t = OutputMode::Text)]
    pub mode: OutputMode,

    /// Use plain line-based REPL instead of full-screen TUI when interactive
    #[arg(long)]
    pub no_tui: bool,

    /// Run in non-interactive single-shot print mode
    #[arg(short = 'p', long = "print")]
    pub print: bool,

    /// Read additional input from stdin even when a positional prompt is provided
    #[arg(long)]
    pub stdin: bool,

    /// Continue the most recent session for the working directory
    #[arg(short = 'c', long = "continue")]
    pub continue_session: bool,

    /// Resume a saved session by ID prefix or file path
    #[arg(short = 'r', long = "resume", value_name = "ID_OR_PATH")]
    pub resume: Option<String>,

    /// Use an explicit session JSONL file path
    #[arg(long, value_name = "PATH")]
    pub session: Option<PathBuf>,

    /// Run ephemerally without reading or writing a session JSONL file
    #[arg(long)]
    pub no_session: bool,

    /// Provider or profile ID (e.g. deepseek, openai, mimo, my-relay)
    #[arg(long, env = "PPI_PROVIDER")]
    pub provider: Option<String>,

    /// Model ID (e.g. deepseek-chat, deepseek-reasoner, gpt-4o, mimo-v2.6-pro)
    #[arg(long, env = "PPI_MODEL")]
    pub model: Option<String>,

    /// Override provider base URL
    #[arg(long, env = "PPI_BASE_URL")]
    pub base_url: Option<String>,

    /// Override API key (otherwise read from profile, env var, or auth.json)
    #[arg(long, env = "PPI_API_KEY")]
    pub api_key: Option<String>,

    /// Comma-separated list of enabled tools (e.g. read,grep,ls)
    #[arg(long, value_name = "LIST")]
    pub tools: Option<String>,

    /// Disable all built-in tools
    #[arg(long)]
    pub no_tools: bool,

    /// Shell backend for the shell tool
    #[arg(long, value_enum)]
    pub shell: Option<ShellArg>,

    /// Maximum agent turns before stopping
    #[arg(long)]
    pub max_turns: Option<usize>,

    /// Stream thinking/reasoning tokens to stderr
    #[arg(long)]
    pub show_thinking: bool,

    /// List available models (builtin + ~/.ppi/models.json + ~/.ppi/providers.json) and exit
    #[arg(long)]
    pub list_models: bool,

    /// Override working directory
    #[arg(long)]
    pub cwd: Option<PathBuf>,

    /// Prompt text and optional @path file references
    #[arg(value_name = "PROMPT")]
    pub prompt: Vec<String>,
}

impl CliArgs {
    pub fn parsed_tools(&self) -> Option<Vec<String>> {
        self.tools.as_ref().map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
    }
}
