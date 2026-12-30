use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::sync::mpsc;

use crate::auth_modal::{AuthField, AuthModalState, handle_auth_modal_key};
use crate::profile_modal::{
    PresetPickerState, ProfileEditorState, ProfileField, handle_preset_picker_key,
    handle_profile_editor_key, paste_into_profile_editor,
};
use crate::state::TuiState;
use crate::types::{ModelChoice, ProviderCard, TuiAction};

/// Active tab inside the Dual-Tab Provider & Model Hub (`Ctrl+M`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubTab {
    Providers,
    Models,
}

/// State for the Dual-Tab Provider & Model Hub (`[Providers]` and `[Models]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderHubState {
    pub tab: HubTab,
    pub provider_query: String,
    pub provider_filtering: bool,
    pub provider_selected: usize,
    pub confirm_delete: Option<String>,
    pub model_query: String,
    pub model_selected: usize,
}

impl ProviderHubState {
    pub fn new(
        tab: HubTab,
        providers: &[ProviderCard],
        models: &[ModelChoice],
        active_provider: &str,
        active_model: &str,
    ) -> Self {
        let provider_selected = providers
            .iter()
            .position(|p| p.is_active || p.id == active_provider)
            .unwrap_or(0);
        let model_selected = models
            .iter()
            .position(|m| m.provider == active_provider && m.model == active_model)
            .unwrap_or(0);
        Self {
            tab,
            provider_query: String::new(),
            provider_filtering: false,
            provider_selected,
            confirm_delete: None,
            model_query: String::new(),
            model_selected,
        }
    }

    /// Return provider cards matching the current filter query.
    pub fn filtered_providers<'a>(&self, providers: &'a [ProviderCard]) -> Vec<&'a ProviderCard> {
        let q = self.provider_query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return providers.iter().collect();
        }
        providers
            .iter()
            .filter(|p| {
                p.id.to_ascii_lowercase().contains(&q)
                    || p.name.to_ascii_lowercase().contains(&q)
                    || p.base_url.to_ascii_lowercase().contains(&q)
                    || p.default_model.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    /// Return model choices matching the current filter query.
    pub fn filtered_models<'a>(&self, models: &'a [ModelChoice]) -> Vec<&'a ModelChoice> {
        let q = self.model_query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return models.iter().collect();
        }
        models
            .iter()
            .filter(|m| {
                let full = format!("{}/{}", m.provider, m.model).to_ascii_lowercase();
                full.contains(&q) || m.name.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }
}

/// Modal currently overlaid above the main TUI viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveModal {
    Hub(ProviderHubState),
    PresetPicker(PresetPickerState),
    ProfileEditor(ProfileEditorState),
    AuthSetup(AuthModalState),
}

/// Handle a key event while a modal is open.
pub(crate) fn handle_modal_key(
    key: KeyEvent,
    state: &mut TuiState,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    match state.active_modal.take() {
        Some(ActiveModal::Hub(hub)) => handle_hub_key(key, hub, state, action_tx),
        Some(ActiveModal::PresetPicker(picker)) => handle_preset_picker_key(key, picker, state),
        Some(ActiveModal::ProfileEditor(editor)) => {
            handle_profile_editor_key(key, editor, state, action_tx);
        }
        Some(ActiveModal::AuthSetup(auth)) => handle_auth_modal_key(key, auth, state, action_tx),
        None => {}
    }
}

/// Handle clipboard paste while a modal is open.
pub(crate) fn handle_modal_paste(text: &str, state: &mut TuiState) {
    let sanitized: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
    if sanitized.is_empty() {
        return;
    }
    match state.active_modal.as_mut() {
        Some(ActiveModal::Hub(hub)) => match hub.tab {
            HubTab::Providers => {
                hub.provider_filtering = true;
                hub.provider_query.push_str(sanitized.trim());
                hub.provider_selected = 0;
                hub.confirm_delete = None;
            }
            HubTab::Models => {
                hub.model_query.push_str(sanitized.trim());
                hub.model_selected = 0;
            }
        },
        Some(ActiveModal::PresetPicker(picker)) => {
            picker.query.push_str(sanitized.trim());
            picker.selected = 0;
        }
        Some(ActiveModal::ProfileEditor(editor)) => {
            paste_into_profile_editor(&sanitized, editor);
        }
        Some(ActiveModal::AuthSetup(auth)) => {
            match auth.active_field {
                AuthField::ApiKey => auth.api_key.push_str(sanitized.trim()),
                AuthField::BaseUrl => auth.base_url.push_str(sanitized.trim()),
            }
            auth.error = None;
        }
        None => {}
    }
}

fn handle_hub_key(
    key: KeyEvent,
    mut hub: ProviderHubState,
    state: &mut TuiState,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if key.code == KeyCode::Char('c') && ctrl && !alt {
        state.active_modal = None;
        return;
    }

    match hub.tab {
        HubTab::Providers => handle_providers_tab_key(key, hub, state, action_tx),
        HubTab::Models => {
            if key.code == KeyCode::Esc {
                state.active_modal = None;
                return;
            }
            if matches!(key.code, KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right) {
                hub.tab = HubTab::Providers;
                state.active_modal = Some(ActiveModal::Hub(hub));
                return;
            }
            handle_models_tab_key(key, hub, state, action_tx);
        }
    }
}

fn handle_providers_tab_key(
    key: KeyEvent,
    mut hub: ProviderHubState,
    state: &mut TuiState,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if key.code == KeyCode::Esc {
        if hub.confirm_delete.take().is_some() {
            state.active_modal = Some(ActiveModal::Hub(hub));
            return;
        }
        if hub.provider_filtering {
            hub.provider_filtering = false;
            hub.provider_query.clear();
            hub.provider_selected = 0;
            state.active_modal = Some(ActiveModal::Hub(hub));
            return;
        }
        state.active_modal = None;
        return;
    }

    let filtered = hub.filtered_providers(&state.providers);
    let count = filtered.len();
    let selected_card = filtered
        .get(hub.provider_selected % count.max(1))
        .copied()
        .cloned();
    drop(filtered);

    if key.code == KeyCode::Tab || key.code == KeyCode::BackTab {
        hub.tab = HubTab::Models;
        hub.confirm_delete = None;
        state.active_modal = Some(ActiveModal::Hub(hub));
        return;
    }

    if hub.provider_filtering {
        match key.code {
            KeyCode::Up if count > 0 => {
                hub.provider_selected = (hub.provider_selected + count - 1) % count;
                state.active_modal = Some(ActiveModal::Hub(hub));
            }
            KeyCode::Down if count > 0 => {
                hub.provider_selected = (hub.provider_selected + 1) % count;
                state.active_modal = Some(ActiveModal::Hub(hub));
            }
            KeyCode::Enter => activate_provider_card(selected_card, hub, state, action_tx),
            KeyCode::Backspace => {
                hub.provider_query.pop();
                hub.provider_selected = 0;
                state.active_modal = Some(ActiveModal::Hub(hub));
            }
            KeyCode::Char(c) if (!ctrl && !alt) || (ctrl && alt) => {
                hub.provider_query.push(c);
                hub.provider_selected = 0;
                state.active_modal = Some(ActiveModal::Hub(hub));
            }
            _ => {
                state.active_modal = Some(ActiveModal::Hub(hub));
            }
        }
        return;
    }

    if !matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
        hub.confirm_delete = None;
    }

    match key.code {
        KeyCode::Left | KeyCode::Right => {
            hub.tab = HubTab::Models;
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        KeyCode::Up => {
            if count > 0 {
                hub.provider_selected = (hub.provider_selected + count - 1) % count;
            }
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        KeyCode::Down => {
            if count > 0 {
                hub.provider_selected = (hub.provider_selected + 1) % count;
            }
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        KeyCode::Enter => activate_provider_card(selected_card, hub, state, action_tx),
        KeyCode::Char('/') if !ctrl && !alt => {
            hub.provider_filtering = true;
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        KeyCode::Char('a') | KeyCode::Char('A') if !ctrl && !alt => {
            state.active_modal = Some(ActiveModal::PresetPicker(PresetPickerState::new()));
        }
        KeyCode::Char('e') | KeyCode::Char('E') if !ctrl && !alt => {
            if let Some(card) = selected_card {
                let editor = ProfileEditorState::from_card(&card, ProfileField::Name);
                state.active_modal = Some(ActiveModal::ProfileEditor(editor));
            } else {
                state.active_modal = Some(ActiveModal::Hub(hub));
            }
        }
        KeyCode::Char('c') | KeyCode::Char('C') if !ctrl && !alt => {
            if let Some(card) = selected_card {
                let _ = action_tx.send(TuiAction::CloneProfile { id: card.id });
            }
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        KeyCode::Char('d') | KeyCode::Char('D') if !ctrl && !alt => {
            if let Some(card) = selected_card.filter(|c| c.is_custom_profile) {
                if hub.confirm_delete.as_deref() == Some(card.id.as_str()) {
                    hub.confirm_delete = None;
                    let _ = action_tx.send(TuiAction::DeleteProfile { id: card.id });
                } else {
                    hub.confirm_delete = Some(card.id);
                }
            }
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        _ => {
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
    }
}

fn activate_provider_card(
    selected_card: Option<ProviderCard>,
    hub: ProviderHubState,
    state: &mut TuiState,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    let Some(card) = selected_card else {
        state.active_modal = Some(ActiveModal::Hub(hub));
        return;
    };
    if card.has_key || !card.requires_key {
        let _ = action_tx.send(TuiAction::SwitchProvider { id: card.id });
    } else {
        let editor = ProfileEditorState::from_card(&card, ProfileField::ApiKey);
        state.active_modal = Some(ActiveModal::ProfileEditor(editor));
    }
}

fn handle_models_tab_key(
    key: KeyEvent,
    mut hub: ProviderHubState,
    state: &mut TuiState,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let filtered = hub.filtered_models(&state.models);
    let count = filtered.len();
    let selected_choice = filtered
        .get(hub.model_selected % count.max(1))
        .copied()
        .cloned();
    drop(filtered);

    match key.code {
        KeyCode::Up => {
            if count > 0 {
                hub.model_selected = (hub.model_selected + count - 1) % count;
            }
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        KeyCode::Down => {
            if count > 0 {
                hub.model_selected = (hub.model_selected + 1) % count;
            }
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        KeyCode::Enter => {
            if let Some(choice) = selected_choice {
                if choice.has_key {
                    let _ = action_tx.send(TuiAction::SelectModel {
                        provider: choice.provider,
                        model: choice.model,
                    });
                } else {
                    state.active_modal = Some(ActiveModal::AuthSetup(AuthModalState::new(
                        choice.provider,
                        choice.base_url,
                        Some(choice.model),
                    )));
                }
            } else {
                state.active_modal = Some(ActiveModal::Hub(hub));
            }
        }
        KeyCode::F(2) => open_auth_for_model(selected_choice, hub, state),
        KeyCode::Char('k') | KeyCode::Char('K') if ctrl && !alt => {
            open_auth_for_model(selected_choice, hub, state);
        }
        KeyCode::Backspace => {
            hub.model_query.pop();
            hub.model_selected = 0;
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        KeyCode::Char(c) if (!ctrl && !alt) || (ctrl && alt) => {
            hub.model_query.push(c);
            hub.model_selected = 0;
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
        _ => {
            state.active_modal = Some(ActiveModal::Hub(hub));
        }
    }
}

fn open_auth_for_model(
    selected_choice: Option<ModelChoice>,
    hub: ProviderHubState,
    state: &mut TuiState,
) {
    if let Some(choice) = selected_choice {
        state.active_modal = Some(ActiveModal::AuthSetup(AuthModalState::new(
            choice.provider,
            choice.base_url,
            Some(choice.model),
        )));
    } else {
        state.active_modal = Some(ActiveModal::Hub(hub));
    }
}
