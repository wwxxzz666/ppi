use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use unicode_width::UnicodeWidthStr;

use crate::input::InputBuffer;
use crate::modal_render::render_modal;
use crate::state::TuiState;
use crate::theme;
use crate::transcript::render_transcript;

const MAX_POPUP_ROWS: usize = 8;

/// Render the full `ppi` terminal UI frame from pure state and input buffer.
pub fn render_frame(frame: &mut Frame<'_>, state: &TuiState, input: &InputBuffer) {
    let area = frame.area();
    if area.height < 5 || area.width < 10 {
        return;
    }

    let input_height = (input.lines().len() as u16 + 2).clamp(3, 7);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(input_height),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, chunks[0], state);
    render_transcript(frame, chunks[1], state);
    render_input(frame, chunks[2], state, input);
    render_footer(frame, chunks[3], state);

    if state.active_modal.is_none() {
        render_completion_popup(frame, chunks[2], state, input);
    } else {
        render_modal(frame, area, state);
    }
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let session = state
        .meta
        .session_id
        .as_deref()
        .map(short_id)
        .unwrap_or_else(|| "ephemeral".to_string());
    let cwd = short_cwd(&state.meta.cwd, 26);
    let model_label = format!(" {}/{} ", state.meta.provider, state.meta.model);

    let (auth_label, auth_style) = if state.meta.has_api_key {
        ("● ready", theme::header_key_ready())
    } else {
        ("○ key needed", theme::header_key_needed())
    };

    let (status_text, status_style) = if state.is_running {
        (
            format!(" {} running ", state.spinner_frame()),
            theme::status_running(),
        )
    } else {
        (" ● idle ".to_string(), theme::status_idle())
    };

    let left_spans = vec![
        Span::styled(" ◆ ppi ", theme::header_brand()),
        Span::styled(model_label, theme::header_model()),
        Span::styled(auth_label, auth_style),
        Span::styled("  ·  ", theme::header_muted()),
        Span::styled(cwd, theme::header_muted()),
        Span::styled("  ·  ", theme::header_muted()),
        Span::styled(session, theme::header_muted()),
    ];

    let left_width: usize = left_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let right_width = UnicodeWidthStr::width(status_text.as_str());
    let total = area.width as usize;
    let pad = total.saturating_sub(left_width + right_width);

    let mut spans = left_spans;
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), theme::header_bar()));
    }
    spans.push(Span::styled(status_text, status_style));

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(theme::header_bar()),
        area,
    );
}

fn render_input(frame: &mut Frame<'_>, area: Rect, state: &TuiState, input: &InputBuffer) {
    let (title, border_style) = if state.is_running {
        (
            " Streaming · Esc abort · Enter steer ",
            theme::input_border_running(),
        )
    } else {
        (
            " Message or /command · Ctrl+M providers/models ",
            theme::input_border_idle(),
        )
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .style(theme::composer_surface())
        .padding(Padding::horizontal(1))
        .title(title);
    let inner = block.inner(area);

    let inner_height = inner.height.max(1) as usize;
    let inner_width = inner.width.max(1) as usize;
    let (cursor_row, _) = input.cursor();
    let v_scroll = cursor_row.saturating_sub(inner_height.saturating_sub(1));
    let cursor_col_px = input.cursor_display_col();
    let h_scroll = cursor_col_px.saturating_sub(inner_width.saturating_sub(1));

    let text_lines: Vec<Line<'_>> = input
        .lines()
        .iter()
        .map(|l| Line::from(l.as_str()))
        .collect();
    let widget = Paragraph::new(text_lines)
        .block(block)
        .style(theme::composer_surface())
        .scroll((v_scroll as u16, h_scroll as u16));
    frame.render_widget(widget, area);

    if state.active_modal.is_none() && inner.width > 0 && inner.height > 0 {
        let rel_row = cursor_row.saturating_sub(v_scroll) as u16;
        let rel_col = cursor_col_px.saturating_sub(h_scroll) as u16;
        let cx = inner.x + rel_col.min(inner.width.saturating_sub(1));
        let cy = inner.y + rel_row.min(inner.height.saturating_sub(1));
        frame.set_cursor_position(Position::new(cx, cy));
    }
}

fn render_completion_popup(
    frame: &mut Frame<'_>,
    input_area: Rect,
    state: &TuiState,
    input: &InputBuffer,
) {
    let matches = input.matching_commands(&state.slash_commands);
    if matches.is_empty() || input_area.y < 3 {
        return;
    }

    let visible = matches.len().min(MAX_POPUP_ROWS);
    let popup_height = (visible as u16 + 2).min(input_area.y);
    let popup_width = input_area.width.min(68);
    let popup_area = Rect {
        x: input_area.x,
        y: input_area.y.saturating_sub(popup_height),
        width: popup_width,
        height: popup_height,
    };

    let selected = state.completion_idx % matches.len();
    let start = selected.saturating_sub(visible.saturating_sub(1));

    let mut lines = Vec::with_capacity(visible);
    for (offset, (cmd, desc)) in matches.iter().skip(start).take(visible).enumerate() {
        let is_selected = start + offset == selected;
        if is_selected {
            lines.push(Line::from(vec![
                Span::styled(format!(" › {cmd:<12} "), theme::popup_selected()),
                Span::styled(desc.clone(), theme::popup_selected_desc()),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::styled(format!("   {cmd:<12} "), theme::popup_item()),
                Span::styled(desc.clone(), theme::popup_item_desc()),
            ]));
        }
    }

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::popup_border())
        .style(theme::popup_item())
        .title(" Commands · ↑↓ select · Enter run · Tab fill ");

    frame.render_widget(Clear, popup_area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .style(theme::popup_item()),
        popup_area,
    );
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let hints = " Enter send · Alt+Enter newline · Ctrl+M providers/models · Ctrl+T thinking · Esc abort · Ctrl+D exit ";
    let cache = state.usage.cache_read_tokens + state.usage.cache_write_tokens;
    let usage = format!(
        " in={} out={} cache={} ",
        state.usage.input_tokens, state.usage.output_tokens, cache
    );

    let total = area.width as usize;
    let usage_w = UnicodeWidthStr::width(usage.as_str());
    let hints_budget = total.saturating_sub(usage_w);
    let trimmed_hints = truncate_display(hints, hints_budget);
    let hints_w = UnicodeWidthStr::width(trimmed_hints.as_str());
    let pad = total.saturating_sub(hints_w + usage_w);

    let spans = vec![
        Span::styled(trimmed_hints, theme::footer_bar()),
        Span::styled(" ".repeat(pad), theme::footer_bar()),
        Span::styled(usage, theme::footer_usage()),
    ];
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(theme::footer_bar()),
        area,
    );
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

fn short_cwd(cwd: &str, max_chars: usize) -> String {
    let count = cwd.chars().count();
    if count <= max_chars {
        return cwd.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let tail: String = cwd.chars().skip(count - keep).collect();
    format!("…{tail}")
}

fn truncate_display(s: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > max_width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}
