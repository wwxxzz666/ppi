use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};

use crate::auth_modal::render_auth_modal;
use crate::modal::{ActiveModal, HubTab, ProviderHubState};
use crate::profile_render::{render_preset_picker, render_profile_editor};
use crate::state::TuiState;
use crate::theme;

/// Render whichever modal is currently active on top of the viewport.
pub fn render_modal(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    match &state.active_modal {
        Some(ActiveModal::Hub(hub)) => render_provider_hub(frame, area, state, hub),
        Some(ActiveModal::PresetPicker(picker)) => render_preset_picker(frame, area, state, picker),
        Some(ActiveModal::ProfileEditor(editor)) => render_profile_editor(frame, area, editor),
        Some(ActiveModal::AuthSetup(auth)) => render_auth_modal(frame, area, auth),
        None => {}
    }
}

fn render_provider_hub(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    hub: &ProviderHubState,
) {
    let width = area.width.saturating_sub(4).clamp(56, 92).min(area.width);
    let height = area.height.saturating_sub(4).clamp(13, 24).min(area.height);
    let modal_area = centered_rect(area, width, height);

    let title = match hub.tab {
        HubTab::Providers => " Provider Hub · Tab switch tab · Esc close ",
        HubTab::Models => " Model Switcher · Tab switch tab · Ctrl+K key · Esc close ",
    };
    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::modal_border())
        .style(theme::popup_item())
        .padding(Padding::horizontal(1))
        .title(title);
    let inner = outer.inner(modal_area);

    frame.render_widget(Clear, modal_area);
    frame.render_widget(outer, modal_area);

    if inner.height < 6 || inner.width < 16 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);

    render_hub_tabs(frame, chunks[0], hub.tab, state.providers.len(), state.models.len());

    match hub.tab {
        HubTab::Providers => render_providers_tab(frame, chunks[2], chunks[3], state, hub),
        HubTab::Models => render_models_tab(frame, chunks[2], chunks[3], state, hub),
    }
}

fn render_hub_tabs(
    frame: &mut Frame<'_>,
    area: Rect,
    active: HubTab,
    provider_count: usize,
    model_count: usize,
) {
    let (prov_style, model_style) = match active {
        HubTab::Providers => (theme::popup_selected(), theme::popup_muted()),
        HubTab::Models => (theme::popup_muted(), theme::popup_selected()),
    };
    let line = Line::from(vec![
        Span::styled(format!(" Providers ({provider_count}) "), prov_style),
        Span::styled("  ", theme::popup_item()),
        Span::styled(format!(" Models ({model_count}) "), model_style),
        Span::styled("   ←/→ or Tab", theme::popup_muted()),
    ]);
    frame.render_widget(Paragraph::new(line).style(theme::popup_item()), area);
}

fn render_providers_tab(
    frame: &mut Frame<'_>,
    body_area: Rect,
    footer_area: Rect,
    state: &TuiState,
    hub: &ProviderHubState,
) {
    let list_area = if hub.provider_filtering || !hub.provider_query.is_empty() {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(3), Constraint::Min(1)])
            .split(body_area);
        let filter_line = if hub.provider_query.is_empty() {
            Line::from(vec![
                Span::styled("/ ", theme::modal_accent(false)),
                Span::styled("Filter providers...", theme::popup_muted()),
            ])
        } else {
            Line::from(vec![
                Span::styled("/ ", theme::modal_accent(false)),
                Span::styled(hub.provider_query.clone(), theme::popup_item()),
            ])
        };
        let box_widget = Paragraph::new(filter_line).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(if hub.provider_filtering {
                    theme::modal_border()
                } else {
                    theme::popup_border()
                })
                .style(theme::popup_item()),
        );
        frame.render_widget(box_widget, split[0]);
        split[1]
    } else {
        body_area
    };

    let filtered = hub.filtered_providers(&state.providers);
    if filtered.is_empty() {
        let empty = Paragraph::new(Line::from(Span::styled(
            "  No matching providers. Press a to add one.",
            theme::popup_muted(),
        )))
        .style(theme::popup_item());
        frame.render_widget(empty, list_area);
    } else {
        let visible = list_area.height as usize;
        let selected = hub.provider_selected % filtered.len();
        let start = selected.saturating_sub(visible.saturating_sub(1));
        let mut rows = Vec::with_capacity(visible);

        for (offset, card) in filtered.iter().skip(start).take(visible).enumerate() {
            let is_sel = start + offset == selected;
            let row_style = if is_sel {
                theme::popup_selected()
            } else {
                theme::popup_item()
            };
            let desc_style = if is_sel {
                theme::popup_selected_desc()
            } else {
                theme::popup_item_desc()
            };

            let active_dot = if card.is_active { "●" } else { " " };
            let (status_text, status_style) = if !card.requires_key {
                ("● local  ", theme::modal_accent(is_sel))
            } else if card.has_key {
                ("✓ ready  ", theme::modal_key_ready(is_sel))
            } else {
                ("○ set key", theme::modal_key_needed(is_sel))
            };
            let name_id = truncate_chars(&format!("{} ({})", card.name, card.id), 28);
            let model_info = if card.models.len() > 1 {
                format!("{} (+{})", card.default_model, card.models.len() - 1)
            } else {
                card.default_model.clone()
            };
            let model_col = truncate_chars(&model_info, 22);
            let extra = if !card.api_key_masked.is_empty() {
                card.api_key_masked.clone()
            } else {
                truncate_chars(&card.base_url, 22)
            };

            rows.push(Line::from(vec![
                Span::styled(format!(" {active_dot} "), theme::modal_key_ready(is_sel)),
                Span::styled(format!("{name_id:<28} "), row_style),
                Span::styled(format!("{status_text} "), status_style),
                Span::styled(format!("{model_col:<22} "), desc_style),
                Span::styled(extra, desc_style),
            ]));
        }
        frame.render_widget(Paragraph::new(rows).style(theme::popup_item()), list_area);
    }

    let footer_line = if let Some(confirm_id) = &hub.confirm_delete {
        let name = state
            .providers
            .iter()
            .find(|p| &p.id == confirm_id)
            .map(|p| p.name.as_str())
            .unwrap_or(confirm_id.as_str());
        Line::from(Span::styled(
            format!("! Press d again to delete '{name}' (any other key cancels)"),
            theme::modal_key_needed(false),
        ))
    } else if hub.provider_filtering {
        Line::from(Span::styled(
            "Type to filter · ↑↓ select · Enter activate · Esc exit filter",
            theme::popup_muted(),
        ))
    } else {
        Line::from(Span::styled(
            "Enter switch · a add · e edit · c clone · d delete · / filter · Tab models",
            theme::popup_muted(),
        ))
    };
    frame.render_widget(
        Paragraph::new(footer_line).style(theme::popup_item()),
        footer_area,
    );
}

fn render_models_tab(
    frame: &mut Frame<'_>,
    body_area: Rect,
    footer_area: Rect,
    state: &TuiState,
    hub: &ProviderHubState,
) {
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(body_area);

    let filter_line = if hub.model_query.is_empty() {
        Line::from(vec![
            Span::styled("› ", theme::modal_accent(false)),
            Span::styled("Type to filter...", theme::popup_muted()),
        ])
    } else {
        Line::from(vec![
            Span::styled("› ", theme::modal_accent(false)),
            Span::styled(hub.model_query.clone(), theme::popup_item()),
        ])
    };
    let filter_box = Paragraph::new(filter_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(theme::popup_border())
            .style(theme::popup_item()),
    );
    frame.render_widget(filter_box, split[0]);

    let filtered = hub.filtered_models(&state.models);
    if filtered.is_empty() {
        let empty = Paragraph::new(Line::from(Span::styled(
            "  No matching models.",
            theme::popup_muted(),
        )))
        .style(theme::popup_item());
        frame.render_widget(empty, split[1]);
    } else {
        let visible = split[1].height as usize;
        let selected = hub.model_selected % filtered.len();
        let start = selected.saturating_sub(visible.saturating_sub(1));
        let mut rows = Vec::with_capacity(visible);

        for (offset, choice) in filtered.iter().skip(start).take(visible).enumerate() {
            let is_sel = start + offset == selected;
            let is_active =
                choice.provider == state.meta.provider && choice.model == state.meta.model;
            let row_style = if is_sel {
                theme::popup_selected()
            } else {
                theme::popup_item()
            };
            let desc_style = if is_sel {
                theme::popup_selected_desc()
            } else {
                theme::popup_item_desc()
            };
            let active_dot = if is_active { "●" } else { " " };
            let label = truncate_chars(&format!("{}/{}", choice.provider, choice.model), 34);
            let ctx_label = format_context_window(choice.context_window);
            let think = if choice.supports_thinking {
                "✦"
            } else {
                " "
            };
            let (key_text, key_style) = if choice.has_key {
                ("✓ ready  ", theme::modal_key_ready(is_sel))
            } else {
                ("○ set key", theme::modal_key_needed(is_sel))
            };
            rows.push(Line::from(vec![
                Span::styled(format!(" {active_dot} "), theme::modal_accent(is_sel)),
                Span::styled(format!("{label:<34} "), row_style),
                Span::styled(format!("{ctx_label:>5} "), desc_style),
                Span::styled(format!("{think}  "), theme::modal_thinking(is_sel)),
                Span::styled(key_text, key_style),
            ]));
        }
        frame.render_widget(Paragraph::new(rows).style(theme::popup_item()), split[1]);
    }

    let hint = Line::from(Span::styled(
        "Type to filter · ↑↓ select · Enter use · Ctrl+K key · Tab providers · Esc close",
        theme::popup_muted(),
    ));
    frame.render_widget(Paragraph::new(hint).style(theme::popup_item()), footer_area);
}

pub(crate) fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect {
        x,
        y,
        width,
        height,
    }
}

pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    let prefix: String = s.chars().take(keep).collect();
    format!("{prefix}…")
}

fn format_context_window(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 {
        format!("{}k", tokens / 1_000)
    } else {
        format!("{tokens}")
    }
}
