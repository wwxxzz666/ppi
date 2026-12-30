use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};

use crate::modal_render::{centered_rect, truncate_chars};
use crate::profile_modal::{PresetPickerState, ProfileEditorState, ProfileField};
use crate::state::TuiState;
use crate::theme;

/// Render the Preset Picker sub-modal opened via `a` in `[Providers]`.
pub(crate) fn render_preset_picker(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &TuiState,
    picker: &PresetPickerState,
) {
    let width = area.width.saturating_sub(4).clamp(54, 86).min(area.width);
    let height = area.height.saturating_sub(4).clamp(12, 22).min(area.height);
    let modal_area = centered_rect(area, width, height);

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::modal_border())
        .style(theme::popup_item())
        .padding(Padding::horizontal(1))
        .title(" Add Provider · Choose Preset · Enter next · Esc back ");
    let inner = outer.inner(modal_area);

    frame.render_widget(Clear, modal_area);
    frame.render_widget(outer, modal_area);
    if inner.height < 5 || inner.width < 16 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(inner);

    let filter_line = if picker.query.is_empty() {
        Line::from(vec![
            Span::styled("› ", theme::modal_accent(false)),
            Span::styled("Filter presets (e.g. mimo, ollama, custom)...", theme::popup_muted()),
        ])
    } else {
        Line::from(vec![
            Span::styled("› ", theme::modal_accent(false)),
            Span::styled(picker.query.clone(), theme::popup_item()),
        ])
    };
    let filter_box = Paragraph::new(filter_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(theme::popup_border())
            .style(theme::popup_item()),
    );
    frame.render_widget(filter_box, chunks[0]);

    let filtered = picker.filtered(&state.presets);
    if filtered.is_empty() {
        let empty = Paragraph::new(Line::from(Span::styled(
            "  No matching presets.",
            theme::popup_muted(),
        )))
        .style(theme::popup_item());
        frame.render_widget(empty, chunks[1]);
        return;
    }

    let visible = chunks[1].height as usize;
    let selected = picker.selected % filtered.len();
    let start = selected.saturating_sub(visible.saturating_sub(1));

    let mut rows = Vec::with_capacity(visible);
    for (offset, preset) in filtered.iter().skip(start).take(visible).enumerate() {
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
        let pointer = if is_sel { "›" } else { " " };
        let name = truncate_chars(&preset.name, 30);
        let id = truncate_chars(&preset.id, 12);
        let model = if preset.default_model.is_empty() {
            "custom endpoint".to_string()
        } else {
            truncate_chars(&preset.default_model, 22)
        };
        let tag = if !preset.requires_key {
            ("local", theme::modal_accent(is_sel))
        } else if preset.id == "custom" {
            ("relay", theme::modal_thinking(is_sel))
        } else {
            ("preset", desc_style)
        };

        rows.push(Line::from(vec![
            Span::styled(format!(" {pointer} "), theme::modal_accent(is_sel)),
            Span::styled(format!("{name:<30} "), row_style),
            Span::styled(format!("{id:<12} "), desc_style),
            Span::styled(format!("{model:<22} "), desc_style),
            Span::styled(tag.0, tag.1),
        ]));
    }

    frame.render_widget(Paragraph::new(rows).style(theme::popup_item()), chunks[1]);
}

/// Render the 6-field Profile Editor sub-modal.
pub(crate) fn render_profile_editor(
    frame: &mut Frame<'_>,
    area: Rect,
    editor: &ProfileEditorState,
) {
    let width = area.width.saturating_sub(4).clamp(54, 82).min(area.width);
    let height = 22u16.min(area.height);
    let modal_area = centered_rect(area, width, height);

    let mode_title = if editor.original_id.is_some() {
        format!(" Edit Profile: {} ", editor.id)
    } else {
        " New Provider Profile ".to_string()
    };
    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::modal_border())
        .style(theme::popup_item())
        .padding(Padding::horizontal(1))
        .title(mode_title);
    let inner = outer.inner(modal_area);

    frame.render_widget(Clear, modal_area);
    frame.render_widget(outer, modal_area);
    if inner.height < 14 || inner.width < 20 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(inner);

    render_text_field(
        frame,
        chunks[0],
        " Name ",
        &editor.name,
        "Display name (e.g. MiMo Main)",
        editor.active_field == ProfileField::Name,
    );
    render_text_field(
        frame,
        chunks[1],
        " ID ",
        &editor.id,
        "Unique slug (e.g. mimo-main)",
        editor.active_field == ProfileField::Id,
    );
    render_text_field(
        frame,
        chunks[2],
        " Base URL ",
        &editor.base_url,
        "https://api.example.com/v1",
        editor.active_field == ProfileField::BaseUrl,
    );

    let masked_input = editor.masked_key_display();
    let key_placeholder = if editor.has_existing_key && !editor.existing_key_masked.is_empty() {
        format!("(kept existing: {}) — paste to replace", editor.existing_key_masked)
    } else if editor.has_existing_key {
        "(kept existing key) — paste to replace".to_string()
    } else if !editor.requires_key {
        "(optional — local endpoint)".to_string()
    } else {
        "Paste or type API key...".to_string()
    };
    render_text_field(
        frame,
        chunks[3],
        " API Key ",
        &masked_input,
        &key_placeholder,
        editor.active_field == ProfileField::ApiKey,
    );

    render_text_field(
        frame,
        chunks[4],
        " Models (comma-separated, first = default) ",
        &editor.models_csv,
        "e.g. deepseek-chat, deepseek-reasoner",
        editor.active_field == ProfileField::Models,
    );

    let compat_label = if editor.is_deepseek_compat {
        "[DeepSeek / Thinking]"
    } else {
        "[OpenAI Standard]"
    };
    let compat_line = Line::from(vec![
        Span::styled(compat_label, theme::modal_accent(false)),
        Span::styled("   Space or ←/→ to toggle", theme::popup_muted()),
    ]);
    let compat_box = Paragraph::new(compat_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(if editor.active_field == ProfileField::Compat {
                theme::modal_border()
            } else {
                theme::popup_border()
            })
            .style(theme::popup_item())
            .title(" Compat "),
    );
    frame.render_widget(compat_box, chunks[5]);

    if let Some(err) = &editor.error {
        let err_line = Line::from(Span::styled(format!("✕ {err}"), theme::modal_error()));
        frame.render_widget(
            Paragraph::new(err_line).style(theme::popup_item()),
            chunks[6],
        );
    }

    let hint = Line::from(Span::styled(
        "Saved to ~/.ppi/providers.json · Enter save & activate · Tab/↑↓ field · Esc back",
        theme::popup_muted(),
    ));
    frame.render_widget(Paragraph::new(hint).style(theme::popup_item()), chunks[7]);
}

fn render_text_field(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    value: &str,
    placeholder: &str,
    active: bool,
) {
    let line = if value.is_empty() {
        Line::from(Span::styled(placeholder.to_string(), theme::popup_muted()))
    } else {
        Line::from(Span::styled(value.to_string(), theme::popup_item()))
    };
    let widget = Paragraph::new(line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(if active {
                theme::modal_border()
            } else {
                theme::popup_border()
            })
            .style(theme::popup_item())
            .title(title),
    );
    frame.render_widget(widget, area);
}
