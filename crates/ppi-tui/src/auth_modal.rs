use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use tokio::sync::mpsc;

use crate::modal::ActiveModal;
use crate::modal_render::centered_rect;
use crate::state::TuiState;
use crate::theme;
use crate::types::TuiAction;

/// Active input field inside the Auth & Endpoint Setup modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthField {
    ApiKey,
    BaseUrl,
}

/// State for the interactive Auth & Endpoint Setup modal (`/login` or unconfigured model).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthModalState {
    pub provider: String,
    pub api_key: String,
    pub base_url: String,
    pub pending_model: Option<String>,
    pub active_field: AuthField,
    pub error: Option<String>,
}

impl AuthModalState {
    pub fn new(provider: String, base_url: String, pending_model: Option<String>) -> Self {
        Self {
            provider,
            api_key: String::new(),
            base_url,
            pending_model,
            active_field: AuthField::ApiKey,
            error: None,
        }
    }

    /// Masked representation of `api_key` — never renders raw secret characters.
    pub fn masked_key_display(&self) -> String {
        let count = self.api_key.chars().count();
        if count == 0 {
            String::new()
        } else {
            format!("{} ({count} chars)", "•".repeat(count.min(28)))
        }
    }
}

pub(crate) fn handle_auth_modal_key(
    key: KeyEvent,
    mut auth: AuthModalState,
    state: &mut TuiState,
    action_tx: &mpsc::UnboundedSender<TuiAction>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && ctrl && !alt) {
        state.active_modal = None;
        return;
    }

    match key.code {
        KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
            auth.active_field = match auth.active_field {
                AuthField::ApiKey => AuthField::BaseUrl,
                AuthField::BaseUrl => AuthField::ApiKey,
            };
            state.active_modal = Some(ActiveModal::AuthSetup(auth));
        }
        KeyCode::Enter => {
            let trimmed_key = auth.api_key.trim().to_string();
            if trimmed_key.is_empty() {
                auth.error = Some("API key cannot be empty".to_string());
                auth.active_field = AuthField::ApiKey;
                state.active_modal = Some(ActiveModal::AuthSetup(auth));
                return;
            }
            let base_url = {
                let b = auth.base_url.trim();
                if b.is_empty() {
                    None
                } else {
                    Some(b.to_string())
                }
            };
            let _ = action_tx.send(TuiAction::SaveAuth {
                provider: auth.provider,
                api_key: trimmed_key,
                base_url,
                switch_model: auth.pending_model,
            });
        }
        KeyCode::Backspace => {
            match auth.active_field {
                AuthField::ApiKey => {
                    auth.api_key.pop();
                }
                AuthField::BaseUrl => {
                    auth.base_url.pop();
                }
            }
            auth.error = None;
            state.active_modal = Some(ActiveModal::AuthSetup(auth));
        }
        KeyCode::Char(c) if (!ctrl && !alt) || (ctrl && alt) => {
            match auth.active_field {
                AuthField::ApiKey => auth.api_key.push(c),
                AuthField::BaseUrl => auth.base_url.push(c),
            }
            auth.error = None;
            state.active_modal = Some(ActiveModal::AuthSetup(auth));
        }
        _ => {
            state.active_modal = Some(ActiveModal::AuthSetup(auth));
        }
    }
}

pub(crate) fn render_auth_modal(frame: &mut Frame<'_>, area: Rect, auth: &AuthModalState) {
    let width = area.width.saturating_sub(6).clamp(48, 72).min(area.width);
    let height = 13u16.min(area.height);
    let modal_area = centered_rect(area, width, height);

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::modal_border())
        .style(theme::popup_item())
        .padding(Padding::horizontal(1))
        .title(format!(" Configure {} ", auth.provider));
    let inner = outer.inner(modal_area);

    frame.render_widget(Clear, modal_area);
    frame.render_widget(outer, modal_area);
    if inner.height < 8 || inner.width < 16 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(inner);

    let key_display = auth.masked_key_display();
    let key_line = if key_display.is_empty() {
        Line::from(Span::styled(
            "Paste or type API key...",
            theme::popup_muted(),
        ))
    } else {
        Line::from(Span::styled(key_display, theme::popup_item()))
    };
    let key_box = Paragraph::new(key_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(if auth.active_field == AuthField::ApiKey {
                theme::modal_border()
            } else {
                theme::popup_border()
            })
            .style(theme::popup_item())
            .title(" API Key "),
    );
    frame.render_widget(key_box, chunks[0]);

    let url_line = if auth.base_url.is_empty() {
        Line::from(Span::styled(
            "Default provider endpoint",
            theme::popup_muted(),
        ))
    } else {
        Line::from(Span::styled(auth.base_url.clone(), theme::popup_item()))
    };
    let url_box = Paragraph::new(url_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(if auth.active_field == AuthField::BaseUrl {
                theme::modal_border()
            } else {
                theme::popup_border()
            })
            .style(theme::popup_item())
            .title(" Base URL (optional) "),
    );
    frame.render_widget(url_box, chunks[1]);

    if let Some(err) = &auth.error {
        let err_line = Line::from(Span::styled(format!("✕ {err}"), theme::modal_error()));
        frame.render_widget(
            Paragraph::new(err_line).style(theme::popup_item()),
            chunks[2],
        );
    } else if let Some(model) = &auth.pending_model {
        let note = Line::from(Span::styled(
            format!("· Will switch to {}/{model} after saving", auth.provider),
            theme::popup_muted(),
        ));
        frame.render_widget(Paragraph::new(note).style(theme::popup_item()), chunks[2]);
    }

    let hint = Line::from(Span::styled(
        "Saved locally to ~/.ppi/auth.json · Enter save · Tab switch field · Esc cancel",
        theme::popup_muted(),
    ));
    frame.render_widget(Paragraph::new(hint).style(theme::popup_item()), chunks[3]);
}
