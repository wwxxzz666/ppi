use ppi_core::{AgentEvent, ContentBlock, Message, Role, Usage};

use crate::auth_modal::AuthModalState;
use crate::modal::{ActiveModal, HubTab, ProviderHubState};
use crate::types::{
    ModelChoice, NoticeKind, PresetTemplate, ProviderCard, TuiMeta, TuiStartOptions, TuiUpdate,
};

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MAX_ARGS_SUMMARY_CHARS: usize = 80;

/// Execution status of a tool call card in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Ok,
    Error,
}

/// Individual visual entry in the scrollable conversation transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptItem {
    User(String),
    Thinking {
        text: String,
        collapsed: bool,
    },
    Assistant(String),
    ToolCall {
        id: String,
        name: String,
        args_summary: String,
        status: ToolStatus,
        output: Option<String>,
        is_diff: bool,
    },
    Notice {
        kind: NoticeKind,
        text: String,
    },
}

/// Pure, terminal-free UI state for `ppi-tui`.
#[derive(Debug, Clone)]
pub struct TuiState {
    pub meta: TuiMeta,
    pub items: Vec<TranscriptItem>,
    pub is_running: bool,
    pub spinner_idx: usize,
    pub usage: Usage,
    /// Distance in visual lines from the bottom of the transcript (`0` = auto-follow).
    pub scroll_from_bottom: usize,
    pub show_thinking: bool,
    pub slash_commands: Vec<(String, String)>,
    pub completion_idx: usize,
    pub models: Vec<ModelChoice>,
    pub providers: Vec<ProviderCard>,
    pub presets: Vec<PresetTemplate>,
    pub active_modal: Option<ActiveModal>,
}

impl TuiState {
    /// Construct initial TUI state, hydrating any resumed conversation messages.
    pub fn new(options: TuiStartOptions) -> Self {
        let show_thinking = options.meta.show_thinking;
        let usage = options.meta.initial_usage;
        let items = hydrate_messages(&options.initial_messages, show_thinking);
        Self {
            meta: options.meta,
            items,
            is_running: false,
            spinner_idx: 0,
            usage,
            scroll_from_bottom: 0,
            show_thinking,
            slash_commands: options.slash_commands,
            completion_idx: 0,
            models: options.models,
            providers: options.providers,
            presets: options.presets,
            active_modal: None,
        }
    }

    /// Record a freshly submitted user prompt in the transcript and enter running state.
    pub fn push_user_message(&mut self, text: impl Into<String>) {
        self.items.push(TranscriptItem::User(text.into()));
        self.is_running = true;
        self.scroll_to_bottom();
    }

    /// Open the Dual-Tab Hub on the `[Providers]` tab.
    pub fn open_provider_hub(&mut self) {
        let hub = ProviderHubState::new(
            HubTab::Providers,
            &self.providers,
            &self.models,
            &self.meta.provider,
            &self.meta.model,
        );
        self.active_modal = Some(ActiveModal::Hub(hub));
    }

    /// Open the Dual-Tab Hub on the `[Models]` tab.
    pub fn open_model_picker(&mut self) {
        let hub = ProviderHubState::new(
            HubTab::Models,
            &self.providers,
            &self.models,
            &self.meta.provider,
            &self.meta.model,
        );
        self.active_modal = Some(ActiveModal::Hub(hub));
    }

    /// Open the Auth & Endpoint Setup modal for a specific provider.
    pub fn open_auth_modal(
        &mut self,
        provider: String,
        base_url: String,
        pending_model: Option<String>,
    ) {
        self.active_modal = Some(ActiveModal::AuthSetup(AuthModalState::new(
            provider,
            base_url,
            pending_model,
        )));
    }

    /// Open the Auth & Endpoint Setup modal for the currently active provider.
    pub fn open_auth_for_current_provider(&mut self) {
        let provider = self.meta.provider.clone();
        let base_url = self
            .providers
            .iter()
            .find(|p| p.id == provider)
            .map(|p| p.base_url.clone())
            .or_else(|| {
                self.models
                    .iter()
                    .find(|m| m.provider == provider)
                    .map(|m| m.base_url.clone())
            })
            .unwrap_or_default();
        self.open_auth_modal(provider, base_url, None);
    }

    /// Apply a controller update. Returns `true` when [`TuiUpdate::Exit`] is received.
    pub fn apply_update(&mut self, update: TuiUpdate) -> bool {
        match update {
            TuiUpdate::Agent(event) => self.apply_agent_event(event),
            TuiUpdate::Meta(meta) => {
                if has_usage(&meta.initial_usage) {
                    self.usage = meta.initial_usage;
                }
                self.meta = meta;
                self.meta.show_thinking = self.show_thinking;
            }
            TuiUpdate::ModelsCatalog(models) => {
                self.models = models;
            }
            TuiUpdate::ProvidersList(providers) => {
                self.providers = providers;
            }
            TuiUpdate::OpenModelPicker => {
                self.open_model_picker();
            }
            TuiUpdate::OpenProviderHub => {
                self.open_provider_hub();
            }
            TuiUpdate::OpenAuthModal {
                provider,
                base_url,
                pending_model,
            } => {
                self.open_auth_modal(provider, base_url, pending_model);
            }
            TuiUpdate::Notice { kind, text } => {
                self.items.push(TranscriptItem::Notice { kind, text });
            }
            TuiUpdate::HistoryReset(messages) => {
                self.items = hydrate_messages(&messages, self.show_thinking);
                self.scroll_from_bottom = 0;
            }
            TuiUpdate::RunFinished { error } => {
                self.is_running = false;
                if let Some(err) = error {
                    self.items.push(TranscriptItem::Notice {
                        kind: NoticeKind::Error,
                        text: err,
                    });
                }
            }
            TuiUpdate::Exit => return true,
        }
        false
    }

    /// Toggle whether thinking blocks are expanded or collapsed.
    pub fn toggle_thinking(&mut self) {
        self.show_thinking = !self.show_thinking;
        self.meta.show_thinking = self.show_thinking;
        for item in &mut self.items {
            if let TranscriptItem::Thinking { collapsed, .. } = item {
                *collapsed = !self.show_thinking;
            }
        }
    }

    /// Scroll upward into earlier transcript lines.
    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(lines);
    }

    /// Scroll downward toward the latest transcript lines.
    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    /// Return to auto-follow mode at the bottom of the transcript.
    pub fn scroll_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
    }

    /// Advance the running spinner animation by one frame.
    pub fn tick_spinner(&mut self) {
        self.spinner_idx = (self.spinner_idx + 1) % SPINNER_FRAMES.len();
    }

    /// Current spinner glyph.
    pub fn spinner_frame(&self) -> &'static str {
        SPINNER_FRAMES[self.spinner_idx % SPINNER_FRAMES.len()]
    }

    fn apply_agent_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::AgentStart | AgentEvent::TurnStart { .. } => {
                self.is_running = true;
            }
            AgentEvent::ThinkingDelta { delta } => {
                if delta.is_empty() {
                    return;
                }
                if let Some(TranscriptItem::Thinking { text, .. }) = self.items.last_mut() {
                    text.push_str(&delta);
                } else {
                    self.items.push(TranscriptItem::Thinking {
                        text: delta,
                        collapsed: !self.show_thinking,
                    });
                }
            }
            AgentEvent::TextDelta { delta } => {
                if delta.is_empty() {
                    return;
                }
                if let Some(TranscriptItem::Assistant(text)) = self.items.last_mut() {
                    text.push_str(&delta);
                } else {
                    self.items.push(TranscriptItem::Assistant(delta));
                }
            }
            AgentEvent::ToolExecStart {
                id,
                name,
                arguments,
            } => {
                self.items.push(TranscriptItem::ToolCall {
                    id,
                    name,
                    args_summary: summarize_args(&arguments.to_string()),
                    status: ToolStatus::Running,
                    output: None,
                    is_diff: false,
                });
            }
            AgentEvent::ToolExecEnd { id, name, output } => {
                let status = if output.is_error {
                    ToolStatus::Error
                } else {
                    ToolStatus::Ok
                };
                let is_diff = !output.is_error && looks_like_diff(&name, &output.content);
                if let Some(existing) = find_tool_call_mut(&mut self.items, &id)
                    && let TranscriptItem::ToolCall {
                        status: st,
                        output: out,
                        is_diff: diff_flag,
                        ..
                    } = existing
                {
                    *st = status;
                    *out = Some(output.content);
                    *diff_flag = is_diff;
                    return;
                }
                self.items.push(TranscriptItem::ToolCall {
                    id,
                    name,
                    args_summary: String::new(),
                    status,
                    output: Some(output.content),
                    is_diff,
                });
            }
            AgentEvent::AgentEnd { total_usage, .. } => {
                self.usage += total_usage;
                self.is_running = false;
            }
            AgentEvent::Error { message } => {
                self.items.push(TranscriptItem::Notice {
                    kind: NoticeKind::Error,
                    text: message,
                });
            }
            AgentEvent::ToolCallReady { .. }
            | AgentEvent::MessageEnd { .. }
            | AgentEvent::TurnEnd { .. } => {}
        }
    }
}

fn hydrate_messages(messages: &[Message], show_thinking: bool) -> Vec<TranscriptItem> {
    let mut items = Vec::new();
    for msg in messages {
        match msg.role {
            Role::System => {}
            Role::User => {
                let text = msg.text_content();
                if !text.is_empty() {
                    items.push(TranscriptItem::User(text));
                }
            }
            Role::Assistant => {
                for block in &msg.content {
                    match block {
                        ContentBlock::Thinking { text } if !text.is_empty() => {
                            items.push(TranscriptItem::Thinking {
                                text: text.clone(),
                                collapsed: !show_thinking,
                            });
                        }
                        ContentBlock::Text { text } if !text.is_empty() => {
                            items.push(TranscriptItem::Assistant(text.clone()));
                        }
                        ContentBlock::ToolCall(call) => {
                            items.push(TranscriptItem::ToolCall {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                args_summary: summarize_args(&call.arguments.to_string()),
                                status: ToolStatus::Ok,
                                output: None,
                                is_diff: false,
                            });
                        }
                        _ => {}
                    }
                }
            }
            Role::Tool => {
                let content = msg.text_content();
                let status = if msg.is_error {
                    ToolStatus::Error
                } else {
                    ToolStatus::Ok
                };
                let tool_name = msg.tool_name.as_deref().unwrap_or("tool");
                let is_diff = !msg.is_error && looks_like_diff(tool_name, &content);
                if let Some(call_id) = msg.tool_call_id.as_deref()
                    && let Some(TranscriptItem::ToolCall {
                        status: st,
                        output: out,
                        is_diff: diff_flag,
                        ..
                    }) = find_tool_call_mut(&mut items, call_id)
                {
                    *st = status;
                    *out = Some(content);
                    *diff_flag = is_diff;
                    continue;
                }
                items.push(TranscriptItem::ToolCall {
                    id: msg.tool_call_id.clone().unwrap_or_default(),
                    name: tool_name.to_string(),
                    args_summary: String::new(),
                    status,
                    output: Some(content),
                    is_diff,
                });
            }
        }
    }
    items
}

fn find_tool_call_mut<'a>(
    items: &'a mut [TranscriptItem],
    target_id: &str,
) -> Option<&'a mut TranscriptItem> {
    items
        .iter_mut()
        .rev()
        .find(|item| matches!(item, TranscriptItem::ToolCall { id, .. } if id == target_id))
}

fn has_usage(u: &Usage) -> bool {
    u.input_tokens > 0
        || u.output_tokens > 0
        || u.cache_read_tokens > 0
        || u.cache_write_tokens > 0
}

fn looks_like_diff(tool_name: &str, content: &str) -> bool {
    let has_hunk = content.contains("\n@@ ") || content.starts_with("@@ ");
    let has_headers = (content.contains("\n--- ") || content.starts_with("--- "))
        && (content.contains("\n+++ ") || content.starts_with("+++ "));
    (tool_name == "edit" && (has_hunk || has_headers)) || (has_hunk && has_headers)
}

fn summarize_args(raw: &str) -> String {
    let compact: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact == "null" || compact == "{}" {
        return String::new();
    }
    let char_count = compact.chars().count();
    if char_count <= MAX_ARGS_SUMMARY_CHARS {
        compact
    } else {
        let prefix: String = compact.chars().take(MAX_ARGS_SUMMARY_CHARS - 1).collect();
        format!("{prefix}…")
    }
}
