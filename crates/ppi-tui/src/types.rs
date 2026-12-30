use ppi_core::{AgentEvent, Message, Usage};

/// Semantic severity for system notices displayed in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoticeKind {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

/// Catalog entry rendered in the `[Models]` tab of the Provider & Model Hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub provider: String,
    pub model: String,
    pub name: String,
    pub context_window: u32,
    pub supports_thinking: bool,
    pub has_key: bool,
    pub base_url: String,
}

/// Provider profile or built-in preset card rendered in the `[Providers]` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCard {
    pub id: String,
    pub name: String,
    pub preset: Option<String>,
    pub base_url: String,
    /// Pre-masked key preview supplied by the CLI (raw key is never stored here).
    pub api_key_masked: String,
    pub has_key: bool,
    pub requires_key: bool,
    pub models: Vec<String>,
    pub default_model: String,
    pub is_deepseek_compat: bool,
    /// `true` when persisted in `providers.json`; `false` for unconfigured built-in presets.
    pub is_custom_profile: bool,
    pub is_active: bool,
}

/// Built-in preset (or custom relay) template shown in the Preset Picker sub-modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetTemplate {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub default_model: String,
    pub models: Vec<String>,
    pub is_deepseek_compat: bool,
    pub requires_key: bool,
}

/// Payload emitted when creating or editing a provider profile in the TUI editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileDraft {
    /// `None` when creating a new profile; `Some(old_id)` when editing an existing one.
    pub original_id: Option<String>,
    pub id: String,
    pub name: String,
    pub preset: Option<String>,
    pub base_url: String,
    /// `None` while editing keeps the previously saved API key unchanged.
    pub api_key: Option<String>,
    pub models: Vec<String>,
    pub default_model: String,
    pub is_deepseek_compat: bool,
    pub requires_key: bool,
    pub activate: bool,
}

/// Metadata displayed in the TUI chrome (header, footer, and display toggles).
#[derive(Debug, Clone)]
pub struct TuiMeta {
    pub provider: String,
    pub model: String,
    pub cwd: String,
    pub session_id: Option<String>,
    pub show_thinking: bool,
    pub has_api_key: bool,
    pub initial_usage: Usage,
}

/// User-initiated actions emitted by the TUI toward the CLI controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiAction {
    SubmitPrompt(String),
    Steer(String),
    SlashCommand(String),
    SelectModel {
        provider: String,
        model: String,
    },
    SaveAuth {
        provider: String,
        api_key: String,
        base_url: Option<String>,
        switch_model: Option<String>,
    },
    SwitchProvider {
        id: String,
    },
    SaveProfile(ProfileDraft),
    CloneProfile {
        id: String,
    },
    DeleteProfile {
        id: String,
    },
    Abort,
    Quit,
}

/// State updates pushed from the CLI controller into the TUI event loop.
#[derive(Debug, Clone)]
pub enum TuiUpdate {
    Agent(AgentEvent),
    Meta(TuiMeta),
    ModelsCatalog(Vec<ModelChoice>),
    ProvidersList(Vec<ProviderCard>),
    OpenModelPicker,
    OpenProviderHub,
    OpenAuthModal {
        provider: String,
        base_url: String,
        pending_model: Option<String>,
    },
    Notice {
        kind: NoticeKind,
        text: String,
    },
    HistoryReset(Vec<Message>),
    RunFinished {
        error: Option<String>,
    },
    Exit,
}

/// Startup configuration passed to [`crate::run_tui`] and [`crate::TuiState::new`].
#[derive(Debug, Clone)]
pub struct TuiStartOptions {
    pub meta: TuiMeta,
    pub initial_messages: Vec<Message>,
    pub slash_commands: Vec<(String, String)>,
    pub models: Vec<ModelChoice>,
    pub providers: Vec<ProviderCard>,
    pub presets: Vec<PresetTemplate>,
}
