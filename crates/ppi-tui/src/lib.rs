//! Interactive `ratatui` terminal user interface for `ppi`.

pub mod auth_modal;
pub mod input;
pub mod markdown;
pub mod modal;
mod modal_render;
pub mod profile_modal;
mod profile_render;
pub mod render;
pub mod runner;
pub mod state;
pub mod theme;
mod transcript;
pub mod types;

pub use auth_modal::{AuthField, AuthModalState};
pub use input::InputBuffer;
pub use markdown::{render_diff, render_markdown};
pub use modal::{ActiveModal, HubTab, ProviderHubState};
pub use profile_modal::{PresetPickerState, ProfileEditorState, ProfileField};
pub use render::render_frame;
pub use runner::{handle_key_event, handle_paste_event, run_tui};
pub use state::{ToolStatus, TranscriptItem, TuiState};
pub use types::{
    ModelChoice, NoticeKind, PresetTemplate, ProfileDraft, ProviderCard, TuiAction, TuiMeta,
    TuiStartOptions, TuiUpdate,
};
