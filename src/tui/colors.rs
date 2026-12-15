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

/// Whether a background is one of the theme's highlights (the chosen row, text picked with the mouse),
/// in either palette.
fn is_highlight(c: Color) -> bool {
    [theme::DARK.select, theme::DARK.pick, theme::LIGHT.select, theme::LIGHT.pick].contains(&c)
}

/// Fast-path lookup for the fixed RGB theme constants so `adapt` never runs Euclidean
/// nearest-colour searches across thousands of terminal cells every frame. Both palettes are here,
/// each with the nearest of the 256 that keeps its text readable where it is drawn.
#[inline]
fn fast_256(c: Color) -> Color {
    use theme::{dark, light};
    match c {
        dark::AMBER => Color::Indexed(215),
        dark::PLUM => Color::Indexed(141),
        dark::GREEN => Color::Indexed(114),
        dark::RED => Color::Indexed(210),
        dark::BLUE => Color::Indexed(111),
        dark::TEXT => Color::Indexed(254),
        dark::DIM => Color::Indexed(103),
        // #878787: 5.45:1 on #0C0C0C (the 60 it had was 3.24:1).
        dark::FAINT => Color::Indexed(102),
        dark::CODE => Color::Indexed(189),
        // #00005f (deep indigo) and #0000af (cobalt) stay distinct from #0C0C0C/#262626 while
        // keeping >= 4.5:1 WCAG AA contrast for every accent ink (amber, green, red, text) in 256-colour terminals.
        dark::SELECT => Color::Indexed(17),
        dark::PICK => Color::Indexed(19),
        dark::BAND => Color::Indexed(235),
        dark::DIFF_ADD_BG => Color::Indexed(22),
        dark::DIFF_DEL_BG => Color::Indexed(52),
        // Light: dark inks that keep their hue (the nearest by distance would turn the green grey).
        light::AMBER => Color::Indexed(94),
        light::PLUM => Color::Indexed(55),
        light::GREEN => Color::Indexed(22),
        light::RED => Color::Indexed(88),
        light::BLUE => Color::Indexed(24),
        light::TEXT => Color::Indexed(234),
        light::DIM => Color::Indexed(239),
        light::FAINT => Color::Indexed(240),
        light::CODE => Color::Indexed(238),
        light::SELECT => Color::Indexed(254),
        light::PICK => Color::Indexed(189),
        light::BAND => Color::Indexed(255),
        light::DIFF_ADD_BG => Color::Indexed(194),
        light::DIFF_DEL_BG => Color::Indexed(224),
        Color::Rgb(r, g, b) => Color::Indexed(to_256(r, g, b)),
        other => other,
    }
}

#[inline]
fn fast_16(c: Color) -> Color {
    use theme::{dark, light};
    match c {
        dark::AMBER => Color::LightYellow,
        dark::PLUM => Color::LightMagenta,
        dark::GREEN => Color::LightGreen,
        dark::RED => Color::LightRed,
        dark::BLUE => Color::LightBlue,
        dark::TEXT | dark::CODE => Color::White,
        dark::DIM => Color::Gray,
        dark::FAINT => Color::DarkGray,
        // On a light terminal the bright basic colours are washed out and yellow cannot be read, so
        // text takes the terminal's own colour and the rest the dark basic colours.
        light::TEXT | light::CODE => Color::Reset,
        light::DIM | light::FAINT => Color::Black,
        light::AMBER => Color::Magenta,
        light::PLUM | light::BLUE => Color::Blue,
        light::GREEN => Color::Green,
        light::RED => Color::Red,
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
                    // text on it (white unless it is one of the bright colours, whichever palette
                    // it came from); any other tint is left out.
                    cell.bg = if highlight { Color::Blue } else { Color::Reset };
                    if highlight && !matches!(cell.fg, Color::White | Color::LightYellow | Color::LightGreen | Color::LightRed | Color::LightMagenta | Color::LightCyan) {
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
            buf.set_string(0, 0, "ab", Style::new().fg(theme::dark::AMBER).bg(theme::dark::SELECT));
            buf.set_string(2, 0, "cd", Style::new().fg(theme::dark::DIM));
            adapt(&mut buf, depth);
            (buf[(0, 0)].clone(), buf[(2, 0)].clone())
        };
        // Full colour: untouched.
        let (sel, plain) = draw(Depth::True);
        assert!(sel.bg == theme::dark::SELECT && plain.fg == theme::dark::DIM);
        // 256 colours: a background that is one of the 256 and is not near-black.
        let (sel, plain) = draw(Depth::C256);
        assert!(sel.bg == Color::Indexed(17) && matches!(sel.fg, Color::Indexed(_)) && matches!(plain.fg, Color::Indexed(_)) && plain.bg == Color::Reset);
        // 16 colours: a blue bar with readable text; no 24-bit colour is left anywhere.
        let (sel, plain) = draw(Depth::C16);
        assert!(sel.bg == Color::Blue && !matches!(sel.fg, Color::Rgb(..) | Color::Black | Color::Blue) && !matches!(plain.fg, Color::Rgb(..)) && plain.bg == Color::Reset);
        // No colour: the highlight is reversed text.
        let (sel, plain) = draw(Depth::None);
        assert!(sel.modifier.contains(Modifier::REVERSED) && sel.fg == Color::Reset && !plain.modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn both_palettes_stay_readable_in_256_colours() {
        use theme::measure::of;
        let to = fast_256;
        let inks = |p: &theme::Palette| [p.text, p.dim, p.faint, p.amber, p.plum, p.green, p.red, p.blue, p.code];
        let mut bad = Vec::new();
        let mut need = |what: String, fg: Color, bg: Color| {
            assert!(matches!(fg, Color::Indexed(_)), "{what}: every theme colour has its own index");
            let r = of(fg, bg);
            if r < 4.5 {
                bad.push(format!("{what}: {fg:?} on {bg:?} is {r:.2}:1"));
            }
        };
        // The page is the terminal's own background, whatever the depth.
        for page in [Color::Rgb(12, 12, 12), Color::Rgb(0, 0, 0), Color::Rgb(30, 30, 30)] {
            for ink in inks(&theme::DARK) {
                need(format!("dark {ink:?}"), to(ink), page);
            }
        }
        let l = theme::LIGHT;
        for page in [Color::Rgb(255, 255, 255), Color::Rgb(250, 250, 250), Color::Rgb(253, 246, 227)] {
            for ink in inks(&l) {
                need(format!("light {ink:?}"), to(ink), page);
            }
        }
        // The dark bars, as the 256-colour terminal shows them.
        let d = theme::DARK;
        for ink in [d.text, d.amber, d.green, d.red] {
            need(format!("dark {ink:?} on the chosen row"), to(ink), to(d.select));
        }
        need("dark typed text".into(), to(d.text), to(d.band));
        need("dark › of typed text".into(), to(d.amber), to(d.band));
        need("dark picked text".into(), to(d.text), to(d.pick));
        need("dark added line".into(), to(d.green), to(d.diff_add_bg));
        need("dark removed line".into(), to(d.red), to(d.diff_del_bg));
        // The light bars, as the 256-colour terminal shows them.
        for ink in [l.text, l.amber, l.green, l.red] {
            need(format!("light {ink:?} on the chosen row"), to(ink), to(l.select));
        }
        need("light typed text".into(), to(l.text), to(l.band));
        need("light › of typed text".into(), to(l.amber), to(l.band));
        need("light picked text".into(), to(l.text), to(l.pick));
        need("light added line".into(), to(l.green), to(l.diff_add_bg));
        need("light removed line".into(), to(l.red), to(l.diff_del_bg));
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn the_light_palette_on_a_16_colour_terminal() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 8, 1));
        buf.set_string(0, 0, "ab", Style::new().fg(theme::light::TEXT));
        buf.set_string(2, 0, "cd", Style::new().fg(theme::light::AMBER).bg(theme::light::SELECT));
        buf.set_string(4, 0, "ef", Style::new().fg(theme::light::TEXT).bg(theme::light::BAND));
        buf.set_string(6, 0, "gh", Style::new().fg(theme::light::FAINT));
        adapt(&mut buf, Depth::C16);
        // Text takes the terminal's own colour: it is made to be read on that terminal's background.
        assert_eq!(buf[(0, 0)].fg, Color::Reset);
        // The chosen row is the blue bar with white text, as on a dark terminal.
        assert_eq!((buf[(2, 0)].bg, buf[(2, 0)].fg), (Color::Blue, Color::White));
        // Any other tint is left out, and no 24-bit colour, no washed-out bright colour, is left.
        assert_eq!((buf[(4, 0)].bg, buf[(4, 0)].fg), (Color::Reset, Color::Reset));
        assert_eq!(buf[(6, 0)].fg, Color::Black);
        for cell in buf.content.iter() {
            assert!(!matches!(cell.fg, Color::Rgb(..) | Color::Yellow | Color::LightYellow | Color::White) || cell.bg == Color::Blue, "{cell:?}");
            assert!(!matches!(cell.bg, Color::Rgb(..)));
        }
    }
}
