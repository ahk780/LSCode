//! Colors and text styles, in one place so the whole interface stays consistent.

use ratatui::style::{Color, Modifier, Style};

pub const AMBER: Color = Color::Rgb(245, 178, 75);
pub const PLUM: Color = Color::Rgb(176, 148, 255);
pub const GREEN: Color = Color::Rgb(110, 207, 151);
pub const RED: Color = Color::Rgb(240, 113, 120);
pub const BLUE: Color = Color::Rgb(122, 176, 255);
pub const TEXT: Color = Color::Rgb(232, 228, 240);
pub const DIM: Color = Color::Rgb(150, 143, 168);
pub const FAINT: Color = Color::Rgb(92, 86, 110);
pub const SELECT: Color = Color::Rgb(56, 48, 78);
/// Text picked with the mouse.
pub const PICK: Color = Color::Rgb(72, 86, 150);
/// The band behind what the user typed.
pub const BAND: Color = Color::Rgb(38, 33, 52);
/// Subtle background tints behind diff additions and deletions on TrueColor terminals.
pub const DIFF_ADD_BG: Color = Color::Rgb(20, 38, 28);
pub const DIFF_DEL_BG: Color = Color::Rgb(46, 22, 26);

pub fn text() -> Style {
    Style::new().fg(TEXT)
}
pub fn dim() -> Style {
    Style::new().fg(DIM)
}
pub fn faint() -> Style {
    Style::new().fg(FAINT)
}
pub fn accent() -> Style {
    Style::new().fg(AMBER)
}
pub fn accent_bold() -> Style {
    Style::new().fg(AMBER).add_modifier(Modifier::BOLD)
}
pub fn plum() -> Style {
    Style::new().fg(PLUM)
}
pub fn ok() -> Style {
    Style::new().fg(GREEN)
}
pub fn bad() -> Style {
    Style::new().fg(RED)
}
pub fn info() -> Style {
    Style::new().fg(BLUE)
}
pub fn heading() -> Style {
    Style::new().fg(AMBER).add_modifier(Modifier::BOLD)
}
pub fn bold() -> Style {
    Style::new().fg(TEXT).add_modifier(Modifier::BOLD)
}
pub fn code_inline() -> Style {
    Style::new().fg(PLUM)
}
pub fn code_block() -> Style {
    Style::new().fg(Color::Rgb(205, 214, 244))
}
pub fn user() -> Style {
    Style::new().fg(TEXT).add_modifier(Modifier::BOLD)
}
pub fn selected() -> Style {
    Style::new().bg(SELECT).fg(TEXT)
}
pub fn diff_add() -> Style {
    Style::new().fg(GREEN).bg(DIFF_ADD_BG)
}
pub fn diff_del() -> Style {
    Style::new().fg(RED).bg(DIFF_DEL_BG)
}
pub fn diff_hunk() -> Style {
    Style::new().fg(BLUE)
}
