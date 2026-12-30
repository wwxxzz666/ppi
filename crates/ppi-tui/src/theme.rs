use ratatui::style::{Color, Modifier, Style};

use crate::types::NoticeKind;

// Refined Tokyo Night / Editorial Terminal 24-bit RGB palette.
pub const BG_CHROME: Color = Color::Rgb(20, 23, 32);
pub const BG_SURFACE: Color = Color::Rgb(26, 30, 42);
pub const BG_CODE: Color = Color::Rgb(22, 25, 35);
pub const BG_SELECTED: Color = Color::Rgb(42, 52, 78);
pub const BG_DIFF_ADD: Color = Color::Rgb(24, 42, 34);
pub const BG_DIFF_REMOVE: Color = Color::Rgb(48, 24, 34);

pub const BORDER_CALM: Color = Color::Rgb(58, 66, 90);
pub const ACCENT_INDIGO: Color = Color::Rgb(122, 162, 247);
pub const ACCENT_LAVENDER: Color = Color::Rgb(187, 154, 247);
pub const ACCENT_SKY: Color = Color::Rgb(125, 207, 255);

pub const TEXT_PRIMARY: Color = Color::Rgb(205, 214, 244);
pub const TEXT_SECONDARY: Color = Color::Rgb(154, 165, 206);
pub const TEXT_MUTED: Color = Color::Rgb(96, 108, 138);
pub const FG_ON_ACCENT: Color = Color::Rgb(17, 20, 28);

pub const SEMANTIC_SUCCESS: Color = Color::Rgb(158, 206, 106);
pub const SEMANTIC_WARNING: Color = Color::Rgb(224, 175, 104);
pub const SEMANTIC_ERROR: Color = Color::Rgb(247, 118, 142);

pub fn header_bar() -> Style {
    Style::default().fg(TEXT_PRIMARY).bg(BG_CHROME)
}

pub fn header_brand() -> Style {
    Style::default()
        .fg(FG_ON_ACCENT)
        .bg(ACCENT_INDIGO)
        .add_modifier(Modifier::BOLD)
}

pub fn header_model() -> Style {
    Style::default()
        .fg(TEXT_PRIMARY)
        .bg(BG_CHROME)
        .add_modifier(Modifier::BOLD)
}

pub fn header_muted() -> Style {
    Style::default().fg(TEXT_MUTED).bg(BG_CHROME)
}

pub fn header_key_ready() -> Style {
    Style::default().fg(SEMANTIC_SUCCESS).bg(BG_CHROME)
}

pub fn header_key_needed() -> Style {
    Style::default()
        .fg(SEMANTIC_WARNING)
        .bg(BG_CHROME)
        .add_modifier(Modifier::BOLD)
}

pub fn status_running() -> Style {
    Style::default()
        .fg(SEMANTIC_WARNING)
        .bg(BG_CHROME)
        .add_modifier(Modifier::BOLD)
}

pub fn status_idle() -> Style {
    Style::default().fg(SEMANTIC_SUCCESS).bg(BG_CHROME)
}

pub fn footer_bar() -> Style {
    Style::default().fg(TEXT_MUTED).bg(BG_CHROME)
}

pub fn footer_usage() -> Style {
    Style::default().fg(ACCENT_INDIGO).bg(BG_CHROME)
}

pub fn welcome_title() -> Style {
    Style::default()
        .fg(ACCENT_INDIGO)
        .add_modifier(Modifier::BOLD)
}

pub fn welcome_subtitle() -> Style {
    Style::default().fg(TEXT_SECONDARY)
}

pub fn welcome_key_banner() -> Style {
    Style::default()
        .fg(SEMANTIC_WARNING)
        .add_modifier(Modifier::BOLD)
}

pub fn welcome_shortcut_key() -> Style {
    Style::default()
        .fg(ACCENT_SKY)
        .add_modifier(Modifier::BOLD)
}

pub fn welcome_shortcut_desc() -> Style {
    Style::default().fg(TEXT_SECONDARY)
}

pub fn user_rail() -> Style {
    Style::default().fg(ACCENT_INDIGO)
}

pub fn user_badge() -> Style {
    Style::default()
        .fg(ACCENT_INDIGO)
        .add_modifier(Modifier::BOLD)
}

pub fn user_text() -> Style {
    Style::default().fg(TEXT_PRIMARY)
}

pub fn assistant_badge() -> Style {
    Style::default()
        .fg(ACCENT_SKY)
        .add_modifier(Modifier::BOLD)
}

pub fn assistant_text() -> Style {
    Style::default().fg(TEXT_PRIMARY)
}

pub fn thinking_header() -> Style {
    Style::default()
        .fg(TEXT_MUTED)
        .add_modifier(Modifier::ITALIC)
}

pub fn thinking_text() -> Style {
    Style::default()
        .fg(TEXT_MUTED)
        .add_modifier(Modifier::ITALIC)
}

pub fn tool_running() -> Style {
    Style::default()
        .fg(SEMANTIC_WARNING)
        .add_modifier(Modifier::BOLD)
}

pub fn tool_ok() -> Style {
    Style::default()
        .fg(SEMANTIC_SUCCESS)
        .add_modifier(Modifier::BOLD)
}

pub fn tool_error() -> Style {
    Style::default()
        .fg(SEMANTIC_ERROR)
        .add_modifier(Modifier::BOLD)
}

pub fn tool_body() -> Style {
    Style::default().fg(TEXT_SECONDARY)
}

pub fn tool_error_body() -> Style {
    Style::default().fg(SEMANTIC_ERROR)
}

pub fn notice_style(kind: NoticeKind) -> Style {
    match kind {
        NoticeKind::Info => Style::default().fg(TEXT_SECONDARY),
        NoticeKind::Success => Style::default().fg(SEMANTIC_SUCCESS),
        NoticeKind::Warning => Style::default().fg(SEMANTIC_WARNING),
        NoticeKind::Error => Style::default().fg(SEMANTIC_ERROR),
    }
}

pub fn muted() -> Style {
    Style::default().fg(TEXT_MUTED)
}

pub fn border_calm() -> Style {
    Style::default().fg(BORDER_CALM)
}

pub fn md_heading() -> Style {
    Style::default()
        .fg(ACCENT_SKY)
        .add_modifier(Modifier::BOLD)
}

pub fn md_bold() -> Style {
    Style::default()
        .fg(TEXT_PRIMARY)
        .add_modifier(Modifier::BOLD)
}

pub fn md_inline_code() -> Style {
    Style::default().fg(ACCENT_LAVENDER).bg(BG_CODE)
}

pub fn md_code_fence() -> Style {
    Style::default().fg(TEXT_MUTED)
}

pub fn md_code_line() -> Style {
    Style::default().fg(TEXT_SECONDARY).bg(BG_CODE)
}

pub fn md_bullet() -> Style {
    Style::default()
        .fg(ACCENT_INDIGO)
        .add_modifier(Modifier::BOLD)
}

pub fn diff_add() -> Style {
    Style::default().fg(SEMANTIC_SUCCESS).bg(BG_DIFF_ADD)
}

pub fn diff_remove() -> Style {
    Style::default().fg(SEMANTIC_ERROR).bg(BG_DIFF_REMOVE)
}

pub fn diff_hunk() -> Style {
    Style::default()
        .fg(ACCENT_SKY)
        .add_modifier(Modifier::BOLD)
}

pub fn diff_header() -> Style {
    Style::default()
        .fg(TEXT_SECONDARY)
        .add_modifier(Modifier::BOLD)
}

pub fn composer_surface() -> Style {
    Style::default().fg(TEXT_PRIMARY).bg(BG_SURFACE)
}

pub fn input_border_idle() -> Style {
    Style::default().fg(ACCENT_INDIGO).bg(BG_SURFACE)
}

pub fn input_border_running() -> Style {
    Style::default().fg(SEMANTIC_WARNING).bg(BG_SURFACE)
}

pub fn popup_border() -> Style {
    Style::default().fg(BORDER_CALM).bg(BG_SURFACE)
}

pub fn modal_border() -> Style {
    Style::default().fg(ACCENT_INDIGO).bg(BG_SURFACE)
}

pub fn popup_item() -> Style {
    Style::default().fg(TEXT_PRIMARY).bg(BG_SURFACE)
}

pub fn popup_item_desc() -> Style {
    Style::default().fg(TEXT_SECONDARY).bg(BG_SURFACE)
}

pub fn popup_muted() -> Style {
    Style::default().fg(TEXT_MUTED).bg(BG_SURFACE)
}

pub fn popup_selected() -> Style {
    Style::default()
        .fg(TEXT_PRIMARY)
        .bg(BG_SELECTED)
        .add_modifier(Modifier::BOLD)
}

pub fn popup_selected_desc() -> Style {
    Style::default().fg(TEXT_SECONDARY).bg(BG_SELECTED)
}

pub fn modal_key_ready(selected: bool) -> Style {
    let bg = if selected { BG_SELECTED } else { BG_SURFACE };
    Style::default().fg(SEMANTIC_SUCCESS).bg(bg)
}

pub fn modal_key_needed(selected: bool) -> Style {
    let bg = if selected { BG_SELECTED } else { BG_SURFACE };
    Style::default().fg(SEMANTIC_WARNING).bg(bg)
}

pub fn modal_accent(selected: bool) -> Style {
    let bg = if selected { BG_SELECTED } else { BG_SURFACE };
    Style::default().fg(ACCENT_INDIGO).bg(bg)
}

pub fn modal_thinking(selected: bool) -> Style {
    let bg = if selected { BG_SELECTED } else { BG_SURFACE };
    Style::default().fg(ACCENT_LAVENDER).bg(bg)
}

pub fn modal_error() -> Style {
    Style::default().fg(SEMANTIC_ERROR).bg(BG_SURFACE)
}
