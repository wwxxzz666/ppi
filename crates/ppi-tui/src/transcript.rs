use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Padding, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::markdown::{render_diff, render_markdown};
use crate::state::{ToolStatus, TranscriptItem, TuiState};
use crate::theme;
use crate::types::NoticeKind;

const MAX_TOOL_PREVIEW_LINES: usize = 12;

/// Render the scrollable center transcript viewport (or welcome card when empty).
pub(crate) fn render_transcript(frame: &mut Frame<'_>, area: Rect, state: &TuiState) {
    let lines = if state.items.is_empty() {
        build_welcome_lines(state)
    } else {
        build_transcript_lines(state)
    };

    let inner_width = area.width.saturating_sub(4).max(1);
    let inner_height = area.height.saturating_sub(1).max(1) as usize;
    let total_visual = estimate_wrapped_lines(&lines, inner_width);
    let max_scroll = total_visual.saturating_sub(inner_height);
    let clamped_from_bottom = state.scroll_from_bottom.min(max_scroll);
    let scroll_y = max_scroll.saturating_sub(clamped_from_bottom);
    let scroll_u16 = u16::try_from(scroll_y).unwrap_or(u16::MAX);

    let mut block = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(theme::border_calm())
        .padding(Padding::horizontal(2));
    if clamped_from_bottom > 0 {
        let indicator = format!(" ↑ scrolled (+{clamped_from_bottom} lines · End to follow) ");
        block = block.title_bottom(Line::from(Span::styled(indicator, theme::tool_running())));
    }

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((scroll_u16, 0));
    frame.render_widget(paragraph, area);
}

fn build_welcome_lines(state: &TuiState) -> Vec<Line<'static>> {
    let (auth_text, auth_style) = if state.meta.has_api_key {
        ("● ready", theme::notice_style(NoticeKind::Success))
    } else {
        ("○ key needed", theme::welcome_key_banner())
    };

    let mut lines = vec![
        Line::default(),
        Line::from(vec![
            Span::styled("◆ ppi", theme::welcome_title()),
            Span::styled("  Personal Pi Agent", theme::welcome_subtitle()),
        ]),
        Line::from(vec![
            Span::styled("Model   ", theme::muted()),
            Span::styled(
                format!("{}/{}   ", state.meta.provider, state.meta.model),
                theme::assistant_text(),
            ),
            Span::styled(auth_text, auth_style),
        ]),
        Line::default(),
    ];

    if !state.meta.has_api_key {
        lines.push(Line::from(Span::styled(
            format!(
                "! API key not configured for {} — press Ctrl+M to manage providers/models or /login to configure",
                state.meta.provider
            ),
            theme::welcome_key_banner(),
        )));
        lines.push(Line::default());
    }

    let shortcuts = [
        ("Ctrl+M", "Manage providers & models"),
        ("/login", "Save API key"),
        ("@file ", "Attach file"),
        ("/help ", "All commands"),
    ];
    for (key, desc) in shortcuts {
        lines.push(Line::from(vec![
            Span::styled(format!("  {key}   "), theme::welcome_shortcut_key()),
            Span::styled(desc, theme::welcome_shortcut_desc()),
        ]));
    }

    lines
}

fn build_transcript_lines(state: &TuiState) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (idx, item) in state.items.iter().enumerate() {
        if idx > 0 {
            lines.push(Line::default());
        }
        match item {
            TranscriptItem::User(text) => {
                lines.push(Line::from(vec![
                    Span::styled("┃ ", theme::user_rail()),
                    Span::styled("You", theme::user_badge()),
                ]));
                for raw in text.lines() {
                    lines.push(Line::from(vec![
                        Span::styled("┃ ", theme::user_rail()),
                        Span::styled(raw.to_string(), theme::user_text()),
                    ]));
                }
            }
            TranscriptItem::Thinking { text, collapsed } => {
                let line_count = text.lines().count().max(1);
                if *collapsed {
                    lines.push(Line::from(Span::styled(
                        format!("▸ Thinking · {line_count} lines · Ctrl+T"),
                        theme::thinking_header(),
                    )));
                } else {
                    lines.push(Line::from(Span::styled(
                        "▾ Thinking · Ctrl+T",
                        theme::thinking_header(),
                    )));
                    for raw in text.lines() {
                        lines.push(Line::from(vec![
                            Span::styled("│ ", theme::border_calm()),
                            Span::styled(raw.to_string(), theme::thinking_text()),
                        ]));
                    }
                }
            }
            TranscriptItem::Assistant(text) => {
                lines.push(Line::from(Span::styled("◆ ppi", theme::assistant_badge())));
                lines.extend(render_markdown(text));
            }
            TranscriptItem::ToolCall {
                name,
                args_summary,
                status,
                output,
                is_diff,
                ..
            } => {
                let (icon, style) = match status {
                    ToolStatus::Running => (state.spinner_frame(), theme::tool_running()),
                    ToolStatus::Ok => ("✓", theme::tool_ok()),
                    ToolStatus::Error => ("✕", theme::tool_error()),
                };
                let mut header = vec![Span::styled(format!("╭ {icon} {name}"), style)];
                if !args_summary.is_empty() {
                    header.push(Span::styled(format!("  {args_summary}"), theme::muted()));
                }
                lines.push(Line::from(header));

                if let Some(body) = output {
                    if *is_diff {
                        for diff_line in render_diff(body) {
                            let mut spans = vec![Span::styled("│ ", theme::border_calm())];
                            spans.extend(diff_line.spans);
                            lines.push(Line::from(spans));
                        }
                    } else {
                        let body_style = if *status == ToolStatus::Error {
                            theme::tool_error_body()
                        } else {
                            theme::tool_body()
                        };
                        let all_lines: Vec<&str> = body.lines().collect();
                        for raw in all_lines.iter().take(MAX_TOOL_PREVIEW_LINES) {
                            lines.push(Line::from(vec![
                                Span::styled("│ ", theme::border_calm()),
                                Span::styled((*raw).to_string(), body_style),
                            ]));
                        }
                        if all_lines.len() > MAX_TOOL_PREVIEW_LINES {
                            let omitted = all_lines.len() - MAX_TOOL_PREVIEW_LINES;
                            lines.push(Line::from(Span::styled(
                                format!("╰ … ({omitted} more lines)"),
                                theme::muted(),
                            )));
                        }
                    }
                }
            }
            TranscriptItem::Notice { kind, text } => {
                let glyph = match kind {
                    NoticeKind::Info => "· ",
                    NoticeKind::Success => "✓ ",
                    NoticeKind::Warning => "! ",
                    NoticeKind::Error => "✕ ",
                };
                let style = theme::notice_style(*kind);
                for (i, raw) in text.lines().enumerate() {
                    let prefix = if i == 0 { glyph } else { "  " };
                    lines.push(Line::from(Span::styled(format!("{prefix}{raw}"), style)));
                }
            }
        }
    }
    lines
}

fn estimate_wrapped_lines(lines: &[Line<'_>], width: u16) -> usize {
    let max_w = (width as usize).max(1);
    lines
        .iter()
        .map(|line| {
            let w: usize = line
                .spans
                .iter()
                .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                .sum();
            if w == 0 { 1 } else { w.div_ceil(max_w) }
        })
        .sum()
}
