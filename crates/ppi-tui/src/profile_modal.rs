use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

use crate::modal::{ActiveModal, HubTab, ProviderHubState};
use crate::state::TuiState;
use crate::types::{PresetTemplate, ProfileDraft, ProviderCard, TuiAction};

/// State for the Preset Picker sub-modal opened with `a` from `[Providers]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PresetPickerState {
    pub query: String,
    pub selected: usize,
}

impl PresetPickerState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return presets matching the case-insensitive filter query.
    pub fn filtered<'a>(&self, presets: &'a [PresetTemplate]) -> Vec<&'a PresetTemplate> {
        let q = self.query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return presets.iter().collect();
        }
        presets
            .iter()
            .filter(|p| {
                p.id.to_ascii_lowercase().contains(&q)
                    || p.name.to_ascii_lowercase().contains(&q)
                    || p.base_url.to_ascii_lowercase().contains(&q)
                    || p.default_model.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }
}

/// Active field in the 6-field Profile Editor modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileField {
    Name,
    Id,
    BaseUrl,
    ApiKey,
    Models,
    Compat,
}

impl ProfileField {
    pub fn next(self) -> Self {
        match self {
            Self::Name => Self::Id,
            Self::Id => Self::BaseUrl,
            Self::BaseUrl => Self::ApiKey,
            Self::ApiKey => Self::Models,
            Self::Models => Self::Compat,
            Self::Compat => Self::Name,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Name => Self::Compat,
            Self::Id => Self::Name,
            Self::BaseUrl => Self::Id,
            Self::ApiKey => Self::BaseUrl,
            Self::Models => Self::ApiKey,
            Self::Compat => Self::Models,
        }
    }
}

/// State for the 6-field Profile Editor sub-modal (create or edit a provider profile).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileEditorState {
    pub original_id: Option<String>,
    pub preset: Option<String>,
    pub name: String,
    pub id: String,
    pub base_url: String,
    pub api_key: String,
    pub existing_key_masked: String,
    pub has_existing_key: bool,
    pub models_csv: String,
    pub is_deepseek_compat: bool,
    pub requires_key: bool,
    pub active_field: ProfileField,
    pub error: Option<String>,
}

impl ProfileEditorState {
    /// Create a new editor pre-populated from a built-in preset or custom relay template.
    pub fn from_preset(preset: &PresetTemplate, existing: &[ProviderCard]) -> Self {
        let is_custom = preset.id == "custom";
        let suggested_id = if is_custom {
            make_unique_slug("custom-relay", existing)
        } else {
            make_unique_slug(&preset.id, existing)
        };
        Self {
            original_id: None,
            preset: if is_custom {
                None
            } else {
                Some(preset.id.clone())
            },
            name: if is_custom {
                String::new()
            } else {
                preset.name.clone()
            },
            id: suggested_id,
            base_url: preset.base_url.clone(),
            api_key: String::new(),
            existing_key_masked: String::new(),
            has_existing_key: false,
            models_csv: preset.models.join(", "),
            is_deepseek_compat: preset.is_deepseek_compat,
            requires_key: preset.requires_key,
            active_field: ProfileField::Name,
            error: None,
        }
    }

    /// Open an editor pre-populated from an existing provider card.
    pub fn from_card(card: &ProviderCard, focus_field: ProfileField) -> Self {
        let models_csv = if card.models.is_empty() {
            card.default_model.clone()
        } else {
            card.models.join(", ")
        };
        Self {
            original_id: if card.is_custom_profile {
                Some(card.id.clone())
            } else {
                None
            },
            preset: card.preset.clone().or_else(|| {
                if card.is_custom_profile {
                    None
                } else {
                    Some(card.id.clone())
                }
            }),
            name: card.name.clone(),
            id: card.id.clone(),
            base_url: card.base_url.clone(),
            api_key: String::new(),
            existing_key_masked: card.api_key_masked.clone(),
            has_existing_key: card.has_key,
            models_csv,
            is_deepseek_compat: card.is_deepseek_compat,
            requires_key: card.requires_key,
            active_field: focus_field,
            error: None,
        }
    }

    /// Masked representation of a newly entered `api_key` — never renders raw characters.
    pub fn masked_key_display(&self) -> String {
        let count = self.api_key.chars().count();
        if count == 0 {
            String::new()
        } else {
            format!("{} ({count} chars)", "•".repeat(count.min(28)))
        }
    }
}

pub(crate) fn handle_preset_picker_key(
    key: KeyEvent,
    mut picker: PresetPickerState,
    state: &mut TuiState,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && ctrl && !alt) {
        return_to_providers_hub(state);
        return;
    }

    let filtered = picker.filtered(&state.presets);
    let count = filtered.len();
    let selected_preset = filtered
        .get(picker.selected % count.max(1))
        .copied()
        .cloned();
    drop(filtered);

    match key.code {
        KeyCode::Up => {
            if count > 0 {
                picker.selected = (picker.selected + count - 1) % count;
            }
            state.active_modal = Some(ActiveModal::PresetPicker(picker));
        }
        KeyCode::Down => {
            if count > 0 {
                picker.selected = (picker.selected + 1) % count;
            }
            state.active_modal = Some(ActiveModal::PresetPicker(picker));
        }
        KeyCode::Enter => {
            if let Some(preset) = selected_preset {
                let editor = ProfileEditorState::from_preset(&preset, &state.providers);
                state.active_modal = Some(ActiveModal::ProfileEditor(editor));
            } else {
                state.active_modal = Some(ActiveModal::PresetPicker(picker));
            }
        }
        KeyCode::Backspace => {
            picker.query.pop();
            picker.selected = 0;
            state.active_modal = Some(ActiveModal::PresetPicker(picker));
        }
        KeyCode::Char(c) if (!ctrl && !alt) || (ctrl && alt) => {
            picker.query.push(c);
            picker.selected = 0;
            state.active_modal = Some(ActiveModal::PresetPicker(picker));
        }
        _ => {
            state.active_modal = Some(ActiveModal::PresetPicker(picker));
        }
    }
}

pub(crate) fn handle_profile_editor_key(
    key: KeyEvent,
    mut editor: ProfileEditorState,
    state: &mut TuiState,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && ctrl && !alt) {
        return_to_providers_hub(state);
        return;
    }

    match key.code {
        KeyCode::Tab | KeyCode::Down => {
            editor.active_field = editor.active_field.next();
            state.active_modal = Some(ActiveModal::ProfileEditor(editor));
        }
        KeyCode::BackTab | KeyCode::Up => {
            editor.active_field = editor.active_field.prev();
            state.active_modal = Some(ActiveModal::ProfileEditor(editor));
        }
        KeyCode::Left | KeyCode::Right if editor.active_field == ProfileField::Compat => {
            editor.is_deepseek_compat = !editor.is_deepseek_compat;
            editor.error = None;
            state.active_modal = Some(ActiveModal::ProfileEditor(editor));
        }
        KeyCode::Char(' ') if editor.active_field == ProfileField::Compat && !ctrl && !alt => {
            editor.is_deepseek_compat = !editor.is_deepseek_compat;
            editor.error = None;
            state.active_modal = Some(ActiveModal::ProfileEditor(editor));
        }
        KeyCode::Enter => match build_draft(&editor) {
            Ok(draft) => {
                let _ = action_tx.send(TuiAction::SaveProfile(draft));
            }
            Err((field, msg)) => {
                editor.active_field = field;
                editor.error = Some(msg);
                state.active_modal = Some(ActiveModal::ProfileEditor(editor));
            }
        },
        KeyCode::Backspace => {
            if let Some(buf) = active_text_field_mut(&mut editor) {
                buf.pop();
            }
            editor.error = None;
            state.active_modal = Some(ActiveModal::ProfileEditor(editor));
        }
        KeyCode::Char(c) if (!ctrl && !alt) || (ctrl && alt) => {
            if let Some(buf) = active_text_field_mut(&mut editor) {
                buf.push(c);
            }
            editor.error = None;
            state.active_modal = Some(ActiveModal::ProfileEditor(editor));
        }
        _ => {
            state.active_modal = Some(ActiveModal::ProfileEditor(editor));
        }
    }
}

pub(crate) fn paste_into_profile_editor(sanitized: &str, editor: &mut ProfileEditorState) {
    let trimmed = sanitized.trim();
    if let Some(buf) = active_text_field_mut(editor) {
        buf.push_str(trimmed);
        editor.error = None;
    }
}

fn active_text_field_mut(editor: &mut ProfileEditorState) -> Option<&mut String> {
    match editor.active_field {
        ProfileField::Name => Some(&mut editor.name),
        ProfileField::Id => Some(&mut editor.id),
        ProfileField::BaseUrl => Some(&mut editor.base_url),
        ProfileField::ApiKey => Some(&mut editor.api_key),
        ProfileField::Models => Some(&mut editor.models_csv),
        ProfileField::Compat => None,
    }
}

fn build_draft(editor: &ProfileEditorState) -> Result<ProfileDraft, (ProfileField, String)> {
    let name = editor.name.trim().to_string();
    if name.is_empty() {
        return Err((ProfileField::Name, "Name cannot be empty".to_string()));
    }
    let id = sanitize_slug(editor.id.trim());
    if id.is_empty() {
        return Err((
            ProfileField::Id,
            "ID must contain letters or digits".to_string(),
        ));
    }
    let base_url = editor.base_url.trim().to_string();
    if base_url.is_empty() {
        return Err((
            ProfileField::BaseUrl,
            "Base URL cannot be empty".to_string(),
        ));
    }
    let models: Vec<String> = editor
        .models_csv
        .split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(String::from)
        .collect();
    if models.is_empty() {
        return Err((
            ProfileField::Models,
            "Provide at least one model ID".to_string(),
        ));
    }
    let default_model = models[0].clone();

    let key_trimmed = editor.api_key.trim();
    let api_key = if key_trimmed.is_empty() {
        if editor.has_existing_key || !editor.requires_key {
            None
        } else {
            return Err((
                ProfileField::ApiKey,
                "API key is required for this provider".to_string(),
            ));
        }
    } else {
        Some(key_trimmed.to_string())
    };

    Ok(ProfileDraft {
        original_id: editor.original_id.clone(),
        id,
        name,
        preset: editor.preset.clone(),
        base_url,
        api_key,
        models,
        default_model,
        is_deepseek_compat: editor.is_deepseek_compat,
        requires_key: editor.requires_key,
        activate: true,
    })
}

fn return_to_providers_hub(state: &mut TuiState) {
    let hub = ProviderHubState::new(
        HubTab::Providers,
        &state.providers,
        &state.models,
        &state.meta.provider,
        &state.meta.model,
    );
    state.active_modal = Some(ActiveModal::Hub(hub));
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

fn make_unique_slug(base: &str, existing: &[ProviderCard]) -> String {
    let slug = sanitize_slug(base);
    let seed = if slug.is_empty() {
        "custom".to_string()
    } else {
        slug
    };
    if !existing
        .iter()
        .any(|p| p.is_custom_profile && p.id == seed)
    {
        return seed;
    }
    for n in 2..=999 {
        let candidate = format!("{seed}-{n}");
        if !existing.iter().any(|p| p.id == candidate) {
            return candidate;
        }
    }
    format!("{seed}-new")
}
