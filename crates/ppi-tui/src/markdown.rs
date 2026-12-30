use ratatui::text::{Line, Span};

use crate::theme;

/// Render Markdown text into styled terminal lines.
///
/// Supports headings (`#`), bold (`**...**`), inline code (`` `...` ``),
/// fenced code blocks (`` ``` ``), bullet lists, and blockquotes.
pub fn render_markdown(input: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut in_code_block = false;

    for raw_line in input.lines() {
        let trimmed = raw_line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if in_code_block {
                in_code_block = false;
                lines.push(Line::from(Span::styled(
                    "  ```".to_string(),
                    theme::md_code_fence(),
                )));
            } else {
                in_code_block = true;
                let lang = rest.trim();
                let label = if lang.is_empty() {
                    "  ```".to_string()
                } else {
                    format!("  ```{lang}")
                };
                lines.push(Line::from(Span::styled(label, theme::md_code_fence())));
            }
            continue;
        }

        if in_code_block {
            lines.push(Line::from(Span::styled(
                format!("  {raw_line}"),
                theme::md_code_line(),
            )));
            continue;
        }

        if let Some(heading) = parse_heading(trimmed) {
            lines.push(Line::from(Span::styled(
                heading.to_string(),
                theme::md_heading(),
            )));
            continue;
        }

        if let Some(quote) = trimmed.strip_prefix("> ") {
            let mut spans = vec![Span::styled("│ ".to_string(), theme::muted())];
            spans.push(Span::styled(quote.to_string(), theme::thinking_text()));
            lines.push(Line::from(spans));
            continue;
        }

        if let Some((indent, rest)) = parse_bullet(raw_line) {
            let mut spans = vec![
                Span::raw(indent.to_string()),
                Span::styled("• ".to_string(), theme::md_bullet()),
            ];
            spans.extend(parse_inline(rest));
            lines.push(Line::from(spans));
            continue;
        }

        lines.push(Line::from(parse_inline(raw_line)));
    }

    if lines.is_empty() {
        lines.push(Line::default());
    }
    lines
}

/// Render unified diff text with colored additions (`+`), deletions (`-`), and hunks (`@@`).
pub fn render_diff(input: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for raw in input.lines() {
        let style = if raw.starts_with("+++ ") || raw.starts_with("--- ") {
            theme::diff_header()
        } else if raw.starts_with("@@") {
            theme::diff_hunk()
        } else if raw.starts_with('+') {
            theme::diff_add()
        } else if raw.starts_with('-') {
            theme::diff_remove()
        } else {
            theme::tool_body()
        };
        lines.push(Line::from(Span::styled(raw.to_string(), style)));
    }
    if lines.is_empty() {
        lines.push(Line::default());
    }
    lines
}

fn parse_heading(trimmed: &str) -> Option<&str> {
    let hash_count = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hash_count == 0 || hash_count > 6 {
        return None;
    }
    let after = &trimmed[hash_count..];
    after.strip_prefix(' ').map(str::trim_start)
}

fn parse_bullet(line: &str) -> Option<(&str, &str)> {
    let indent_len = line.len() - line.trim_start_matches([' ', '\t']).len();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];
    for marker in ["- ", "* ", "+ "] {
        if let Some(body) = rest.strip_prefix(marker) {
            return Some((indent, body));
        }
    }
    None
}

fn parse_inline(text: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = text;

    while !rest.is_empty() {
        if let Some(after_tick) = rest.strip_prefix('`')
            && let Some(end) = after_tick.find('`')
            && end > 0
        {
            flush_plain(&mut spans, &mut plain);
            spans.push(Span::styled(
                after_tick[..end].to_string(),
                theme::md_inline_code(),
            ));
            rest = &after_tick[end + 1..];
            continue;
        }

        if let Some(after_bold) = rest.strip_prefix("**")
            && let Some(end) = after_bold.find("**")
            && end > 0
        {
            flush_plain(&mut spans, &mut plain);
            spans.push(Span::styled(
                after_bold[..end].to_string(),
                theme::md_bold(),
            ));
            rest = &after_bold[end + 2..];
            continue;
        }

        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            plain.push(ch);
            rest = chars.as_str();
        }
    }

    flush_plain(&mut spans, &mut plain);
    if spans.is_empty() {
        spans.push(Span::raw(String::new()));
    }
    spans
}

fn flush_plain(spans: &mut Vec<Span<'static>>, plain: &mut String) {
    if !plain.is_empty() {
        spans.push(Span::styled(
            std::mem::take(plain),
            theme::assistant_text(),
        ));
    }
}
