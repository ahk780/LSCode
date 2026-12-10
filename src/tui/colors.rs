//! Making the interface's colours fit the terminal it is drawn in.
//!
//! The theme is written in full 24-bit colours. Many terminals cannot show those: the Linux console,
//! older terminal programs, and sessions through ssh, tmux or screen that do not pass them on. There
//! a 24-bit background is dropped or turns into something unreadable, and the highlighted row of a
//! menu could not be told from the others. So, once a screen has been drawn, its colours are
//! translated to what the terminal can show: the 256-colour set, the 16 basic colours, or none at
//! all (`NO_COLOR`), in which case the highlight becomes reversed text.
//!
//! `LSCODE_COLORS` overrides the guess: `true`, `256`, `16` or `none`.

use std::sync::OnceLock;

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use super::theme;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Depth {
    True,
    C256,
    C16,
    None,
}

/// What the terminal can show, from what it says about itself.
pub fn detect(get: impl Fn(&str) -> Option<String>, windows: bool) -> Depth {
    let has = |k: &str| get(k).map(|v| v.to_ascii_lowercase()).filter(|v| !v.trim().is_empty());
    match has("LSCODE_COLORS").as_deref() {
        Some("true" | "truecolor" | "24bit" | "full") => return Depth::True,
        Some("256") => return Depth::C256,
        Some("16" | "basic") => return Depth::C16,
        Some("none" | "off" | "0") => return Depth::None,
        _ => {}
    }
    if has("NO_COLOR").is_some() {
        return Depth::None;
    }
    if has("COLORTERM").is_some_and(|v| v.contains("truecolor") || v.contains("24bit")) {
        return Depth::True;
    }
    let term = has("TERM").unwrap_or_default();
    // The terminals that come with Windows show full colour and set none of the usual variables.
    if windows && term.is_empty() {
        return Depth::True;
    }
    if has("TERM_PROGRAM").is_some_and(|p| ["iterm", "wezterm", "ghostty", "vscode", "warp", "hyper"].iter().any(|n| p.contains(n))) {
        return Depth::True;
    }
    if ["direct", "truecolor", "kitty", "alacritty", "ghostty", "wezterm", "foot"].iter().any(|n| term.contains(n)) {
        return Depth::True;
    }
    if term.contains("256") {
        return Depth::C256;
    }
    if term == "dumb" {
        return Depth::None;
    }
    // The Linux console, plain xterm, vt100 and anything unknown: the 16 colours every terminal has.
    if term == "linux" || term.starts_with("vt") || term == "ansi" || term == "xterm" || term == "screen" || term == "tmux" || term == "rxvt" {
        return Depth::C16;
    }
    Depth::C256
}

pub fn depth() -> Depth {
    static DEPTH: OnceLock<Depth> = OnceLock::new();
    *DEPTH.get_or_init(|| detect(|k| std::env::var(k).ok(), cfg!(windows)))
}

const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];

fn distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let d = |x: u8, y: u8| (x as i32 - y as i32).pow(2) as u32;
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

/// The closest of the 256 colours: from the 6x6x6 cube or the grey ramp, whichever is nearer.
pub fn to_256(r: u8, g: u8, b: u8) -> u8 {
    let level = |v: u8| CUBE.iter().enumerate().min_by_key(|(_, c)| (**c as i32 - v as i32).abs()).map(|(i, _)| i).unwrap_or(0);
    let (ri, gi, bi) = (level(r), level(g), level(b));
    let cube = (CUBE[ri], CUBE[gi], CUBE[bi]);
    let grey_step = (((r as u32 + g as u32 + b as u32) / 3).saturating_sub(8) + 5) / 10;
    let grey_step = grey_step.min(23) as u8;
    let grey = 8 + 10 * grey_step;
    if distance((r, g, b), (grey, grey, grey)) < distance((r, g, b), cube) { 232 + grey_step } else { (16 + 36 * ri + 6 * gi + bi) as u8 }
}

/// The closest of the 16 basic colours, for text.
pub fn to_16(r: u8, g: u8, b: u8) -> Color {
    const BASIC: [(Color, (u8, u8, u8)); 16] = [
        (Color::Black, (0, 0, 0)),
        (Color::Red, (170, 0, 0)),
        (Color::Green, (0, 170, 0)),
        (Color::Yellow, (170, 110, 0)),
        (Color::Blue, (0, 0, 170)),
        (Color::Magenta, (170, 0, 170)),
        (Color::Cyan, (0, 170, 170)),
        (Color::Gray, (170, 170, 170)),
        (Color::DarkGray, (85, 85, 85)),
        (Color::LightRed, (255, 85, 85)),
        (Color::LightGreen, (85, 255, 85)),
        (Color::LightYellow, (255, 255, 85)),
        (Color::LightBlue, (85, 85, 255)),
        (Color::LightMagenta, (255, 85, 255)),
        (Color::LightCyan, (85, 255, 255)),
        (Color::White, (255, 255, 255)),
    ];
    BASIC.iter().min_by_key(|(_, c)| distance((r, g, b), *c)).map(|(c, _)| *c).unwrap_or(Color::Gray)
}

/// Whether a background is one of the theme's highlights (the chosen row, text picked with the mouse).
fn is_highlight(c: Color) -> bool {
    c == theme::SELECT || c == theme::PICK
}

/// Fast-path lookup for the fixed RGB theme constants so `adapt` never runs Euclidean
/// nearest-colour searches across thousands of terminal cells every frame.
#[inline]
fn fast_256(c: Color) -> Color {
    match c {
        theme::AMBER => Color::Indexed(215),
        theme::PLUM => Color::Indexed(141),
        theme::GREEN => Color::Indexed(114),
        theme::RED => Color::Indexed(203),
        theme::BLUE => Color::Indexed(111),
        theme::TEXT => Color::Indexed(254),
        theme::DIM => Color::Indexed(103),
        theme::FAINT => Color::Indexed(60),
        theme::SELECT => Color::Indexed(60),
        theme::PICK => Color::Indexed(61),
        theme::BAND => Color::Indexed(235),
        theme::DIFF_ADD_BG => Color::Indexed(22),
        theme::DIFF_DEL_BG => Color::Indexed(52),
        Color::Rgb(205, 214, 244) => Color::Indexed(189),
        Color::Rgb(r, g, b) => Color::Indexed(to_256(r, g, b)),
        other => other,
    }
}

#[inline]
fn fast_16(c: Color) -> Color {
    match c {
        theme::AMBER => Color::LightYellow,
        theme::PLUM => Color::LightMagenta,
        theme::GREEN => Color::LightGreen,
        theme::RED => Color::LightRed,
        theme::BLUE => Color::LightBlue,
        theme::TEXT | Color::Rgb(205, 214, 244) => Color::White,
        theme::DIM => Color::Gray,
        theme::FAINT => Color::DarkGray,
        Color::Rgb(r, g, b) => to_16(r, g, b),
        other => other,
    }
}

/// Translates a drawn screen to what the terminal can show. Does nothing for a full-colour terminal.
pub fn adapt(buf: &mut Buffer, depth: Depth) {
    if depth == Depth::True {
        return;
    }
    match depth {
        Depth::True => {}
        Depth::C256 => {
            for cell in buf.content.iter_mut() {
                if matches!(cell.bg, Color::Rgb(..)) {
                    cell.bg = fast_256(cell.bg);
                }
                if matches!(cell.fg, Color::Rgb(..)) {
                    cell.fg = fast_256(cell.fg);
                }
            }
        }
        Depth::C16 => {
            for cell in buf.content.iter_mut() {
                let highlight = is_highlight(cell.bg);
                if matches!(cell.fg, Color::Rgb(..)) {
                    cell.fg = fast_16(cell.fg);
                }
                if let Color::Rgb(..) = cell.bg {
                    // Only eight backgrounds are safe everywhere. A highlight becomes blue with bright
                    // text on it; any other tint is left out.
                    cell.bg = if highlight { Color::Blue } else { Color::Reset };
                    if highlight && matches!(cell.fg, Color::Black | Color::DarkGray | Color::Blue | Color::Gray) {
                        cell.fg = Color::White;
                    }
                }
            }
        }
        Depth::None => {
            for cell in buf.content.iter_mut() {
                let highlight = is_highlight(cell.bg);
                cell.fg = Color::Reset;
                cell.bg = Color::Reset;
                if highlight {
                    cell.modifier.insert(Modifier::REVERSED);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn the_terminal_is_read_from_what_it_says_about_itself() {
        assert_eq!(detect(env(&[("COLORTERM", "truecolor"), ("TERM", "xterm-256color")]), false), Depth::True);
        // Over ssh the full-colour flag is not passed on, so the safe 256 colours are used.
        assert_eq!(detect(env(&[("TERM", "xterm-256color")]), false), Depth::C256);
        assert_eq!(detect(env(&[("TERM", "screen-256color")]), false), Depth::C256);
        assert_eq!(detect(env(&[("TERM", "linux")]), false), Depth::C16);
        assert_eq!(detect(env(&[("TERM", "xterm")]), false), Depth::C16);
        assert_eq!(detect(env(&[("TERM", "xterm-kitty")]), false), Depth::True);
        assert_eq!(detect(env(&[("TERM", "xterm-256color"), ("NO_COLOR", "1")]), false), Depth::None);
        assert_eq!(detect(env(&[]), true), Depth::True);
        assert_eq!(detect(env(&[]), false), Depth::C256);
        // The user's own word comes first.
        assert_eq!(detect(env(&[("COLORTERM", "truecolor"), ("LSCODE_COLORS", "16")]), false), Depth::C16);
        assert_eq!(detect(env(&[("NO_COLOR", "1"), ("LSCODE_COLORS", "256")]), false), Depth::C256);
    }

    #[test]
    fn colours_are_matched_to_the_nearest_the_terminal_has() {
        assert_eq!(to_256(0, 0, 0), 16);
        assert_eq!(to_256(255, 255, 255), 231);
        assert_eq!(to_256(255, 0, 0), 196);
        assert_eq!(to_256(128, 128, 128), 244);
        assert_eq!(to_16(245, 178, 75), Color::LightYellow);
        assert_eq!(to_16(240, 113, 120), Color::LightRed);
        assert_eq!(to_16(232, 228, 240), Color::White);
    }

    #[test]
    fn the_highlighted_row_can_be_seen_at_every_depth() {
        let draw = |depth| {
            let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
            buf.set_string(0, 0, "ab", Style::new().fg(theme::AMBER).bg(theme::SELECT));
            buf.set_string(2, 0, "cd", Style::new().fg(theme::DIM));
            adapt(&mut buf, depth);
            (buf[(0, 0)].clone(), buf[(2, 0)].clone())
        };
        // Full colour: untouched.
        let (sel, plain) = draw(Depth::True);
        assert!(sel.bg == theme::SELECT && plain.fg == theme::DIM);
        // 256 colours: a background that is one of the 256 and is not near-black.
        let (sel, plain) = draw(Depth::C256);
        assert!(sel.bg == Color::Indexed(60) && matches!(sel.fg, Color::Indexed(_)) && matches!(plain.fg, Color::Indexed(_)) && plain.bg == Color::Reset);
        // 16 colours: a blue bar with readable text; no 24-bit colour is left anywhere.
        let (sel, plain) = draw(Depth::C16);
        assert!(sel.bg == Color::Blue && !matches!(sel.fg, Color::Rgb(..) | Color::Black | Color::Blue) && !matches!(plain.fg, Color::Rgb(..)) && plain.bg == Color::Reset);
        // No colour: the highlight is reversed text.
        let (sel, plain) = draw(Depth::None);
        assert!(sel.modifier.contains(Modifier::REVERSED) && sel.fg == Color::Reset && !plain.modifier.contains(Modifier::REVERSED));
    }
}
