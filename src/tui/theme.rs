//! Colors and text styles, in one place so the whole interface stays consistent.
//!
//! The interface paints no background of its own: every letter lands on the terminal's own
//! background, dark or light. So there are two palettes, one made for dark terminals and one for
//! light ones, and each of their text colours is at least 4.5:1 against the backgrounds it is
//! meant for and against the bars it is drawn on (WCAG 2.2 SC 1.4.3; the tests below measure it).
//!
//! Which one is used, in this order: `LSCODE_THEME=dark|light` (`auto` leaves it to what follows),
//! the choice made with `/theme` or in `/settings` (saved), what the terminal says about its
//! background in `COLORFGBG`, and otherwise dark.

use ratatui::style::{Color, Modifier, Style};

/// The two kinds of terminal background the interface is made for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Dark,
    Light,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Dark => "dark",
            Mode::Light => "light",
        }
    }

    /// "dark" or "light", as typed or saved. Anything else (including "auto") is no choice.
    pub fn parse(word: &str) -> Option<Mode> {
        match word.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Mode::Dark),
            "light" => Some(Mode::Light),
            _ => None,
        }
    }
}

/// Every colour the interface uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Palette {
    pub amber: Color,
    pub plum: Color,
    pub green: Color,
    pub red: Color,
    pub blue: Color,
    pub text: Color,
    pub dim: Color,
    pub faint: Color,
    /// Code in a fenced block.
    pub code: Color,
    /// The chosen row of a list, and the y / a / n keys of a question.
    pub select: Color,
    /// Text picked with the mouse.
    pub pick: Color,
    /// The band behind what the user typed.
    pub band: Color,
    /// Subtle background tints behind diff additions and deletions on TrueColor terminals.
    pub diff_add_bg: Color,
    pub diff_del_bg: Color,
}

/// The colours for dark terminals, by name, so `colors.rs` can match on them.
pub mod dark {
    use ratatui::style::Color;
    pub const AMBER: Color = Color::Rgb(245, 178, 75);
    pub const PLUM: Color = Color::Rgb(176, 148, 255);
    pub const GREEN: Color = Color::Rgb(110, 207, 151);
    /// #f37a80: 4.65:1 on the chosen-row bar, where the "n" key of a question sits (#f07178 was 4.31).
    pub const RED: Color = Color::Rgb(243, 122, 128);
    pub const BLUE: Color = Color::Rgb(122, 176, 255);
    pub const TEXT: Color = Color::Rgb(232, 228, 240);
    pub const DIM: Color = Color::Rgb(150, 143, 168);
    /// #8a849c: 5.46:1 on #0C0C0C and 4.65:1 on #1E1E1E, and still below DIM (#5c566e was 2.81:1 and
    /// carried the key help, the status line and "/ commands").
    pub const FAINT: Color = Color::Rgb(138, 132, 156);
    pub const CODE: Color = Color::Rgb(205, 214, 244);
    pub const SELECT: Color = Color::Rgb(56, 48, 78);
    pub const PICK: Color = Color::Rgb(72, 86, 150);
    pub const BAND: Color = Color::Rgb(38, 33, 52);
    pub const DIFF_ADD_BG: Color = Color::Rgb(20, 38, 28);
    pub const DIFF_DEL_BG: Color = Color::Rgb(46, 22, 26);
}

/// The colours for light terminals: dark inks, pale bars.
pub mod light {
    use ratatui::style::Color;
    pub const AMBER: Color = Color::Rgb(122, 79, 0);
    pub const PLUM: Color = Color::Rgb(77, 41, 181);
    pub const GREEN: Color = Color::Rgb(23, 85, 51);
    pub const RED: Color = Color::Rgb(143, 21, 14);
    pub const BLUE: Color = Color::Rgb(21, 66, 135);
    pub const TEXT: Color = Color::Rgb(27, 27, 27);
    pub const DIM: Color = Color::Rgb(77, 74, 87);
    pub const FAINT: Color = Color::Rgb(85, 82, 95);
    pub const CODE: Color = Color::Rgb(63, 63, 74);
    pub const SELECT: Color = Color::Rgb(230, 226, 239);
    pub const PICK: Color = Color::Rgb(207, 215, 242);
    pub const BAND: Color = Color::Rgb(239, 234, 246);
    pub const DIFF_ADD_BG: Color = Color::Rgb(230, 244, 234);
    pub const DIFF_DEL_BG: Color = Color::Rgb(253, 236, 234);
}

pub const DARK: Palette = Palette {
    amber: dark::AMBER,
    plum: dark::PLUM,
    green: dark::GREEN,
    red: dark::RED,
    blue: dark::BLUE,
    text: dark::TEXT,
    dim: dark::DIM,
    faint: dark::FAINT,
    code: dark::CODE,
    select: dark::SELECT,
    pick: dark::PICK,
    band: dark::BAND,
    diff_add_bg: dark::DIFF_ADD_BG,
    diff_del_bg: dark::DIFF_DEL_BG,
};

pub const LIGHT: Palette = Palette {
    amber: light::AMBER,
    plum: light::PLUM,
    green: light::GREEN,
    red: light::RED,
    blue: light::BLUE,
    text: light::TEXT,
    dim: light::DIM,
    faint: light::FAINT,
    code: light::CODE,
    select: light::SELECT,
    pick: light::PICK,
    band: light::BAND,
    diff_add_bg: light::DIFF_ADD_BG,
    diff_del_bg: light::DIFF_DEL_BG,
};

/// Why a palette was chosen, to tell the user.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// `LSCODE_THEME` in this terminal.
    Env,
    /// The choice saved with /theme or in /settings.
    Saved,
    /// The terminal said so in `COLORFGBG`.
    Terminal,
    /// Nothing said otherwise.
    Usual,
}

/// The background a terminal states in `COLORFGBG` ("foreground;background", rxvt and Konsole
/// set it): 0-6 and 8 are the dark basic colours, 7 and 9-15 the light ones. Anything else says nothing.
pub fn background_of(colorfgbg: &str) -> Option<Mode> {
    match colorfgbg.rsplit(';').next()?.trim().parse::<u8>().ok()? {
        0..=6 | 8 => Some(Mode::Dark),
        7 | 9..=15 => Some(Mode::Light),
        _ => None,
    }
}

/// Which palette fits this terminal; see the top of this file for the order.
pub fn choose(get: impl Fn(&str) -> Option<String>, saved: Option<&str>) -> (Mode, Why) {
    if let Some(m) = get("LSCODE_THEME").as_deref().and_then(Mode::parse) {
        return (m, Why::Env);
    }
    if let Some(m) = saved.and_then(Mode::parse) {
        return (m, Why::Saved);
    }
    if let Some(m) = get("COLORFGBG").as_deref().and_then(background_of) {
        return (m, Why::Terminal);
    }
    (Mode::Dark, Why::Usual)
}

// The palette in use. One for the whole program; in tests one for each test's own thread, so tests
// that draw in light colours cannot change the colours another test running beside them sees.
#[cfg(not(test))]
static LIGHT_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static TEST_MODE: std::cell::Cell<Mode> = const { std::cell::Cell::new(Mode::Dark) };
}

pub fn mode() -> Mode {
    #[cfg(not(test))]
    {
        if LIGHT_NOW.load(std::sync::atomic::Ordering::Relaxed) { Mode::Light } else { Mode::Dark }
    }
    #[cfg(test)]
    {
        TEST_MODE.with(|m| m.get())
    }
}

/// Switches the palette. Lines already drawn keep their colours until they are drawn again.
pub fn set_mode(mode: Mode) {
    #[cfg(not(test))]
    LIGHT_NOW.store(mode == Mode::Light, std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    TEST_MODE.with(|m| m.set(mode));
}

/// The colours in use.
pub fn pal() -> &'static Palette {
    match mode() {
        Mode::Dark => &DARK,
        Mode::Light => &LIGHT,
    }
}

pub fn text() -> Style {
    Style::new().fg(pal().text)
}
pub fn dim() -> Style {
    Style::new().fg(pal().dim)
}
pub fn faint() -> Style {
    Style::new().fg(pal().faint)
}
pub fn accent() -> Style {
    Style::new().fg(pal().amber)
}
pub fn accent_bold() -> Style {
    Style::new().fg(pal().amber).add_modifier(Modifier::BOLD)
}
pub fn plum() -> Style {
    Style::new().fg(pal().plum)
}
pub fn ok() -> Style {
    Style::new().fg(pal().green)
}
pub fn bad() -> Style {
    Style::new().fg(pal().red)
}
pub fn info() -> Style {
    Style::new().fg(pal().blue)
}
pub fn heading() -> Style {
    Style::new().fg(pal().amber).add_modifier(Modifier::BOLD)
}
pub fn bold() -> Style {
    Style::new().fg(pal().text).add_modifier(Modifier::BOLD)
}
pub fn code_inline() -> Style {
    Style::new().fg(pal().plum)
}
pub fn code_block() -> Style {
    Style::new().fg(pal().code)
}
pub fn user() -> Style {
    Style::new().fg(pal().text).add_modifier(Modifier::BOLD)
}
pub fn selected() -> Style {
    Style::new().bg(pal().select).fg(pal().text)
}
/// The band behind what the user typed.
pub fn band() -> Color {
    pal().band
}
/// Text picked with the mouse.
pub fn picked() -> Style {
    Style::new().bg(pal().pick).fg(pal().text)
}
pub fn diff_add() -> Style {
    Style::new().fg(pal().green).bg(pal().diff_add_bg)
}
pub fn diff_del() -> Style {
    Style::new().fg(pal().red).bg(pal().diff_del_bg)
}
pub fn diff_hunk() -> Style {
    Style::new().fg(pal().blue)
}

/// Contrast measured the WCAG 2.2 way, for the tests.
#[cfg(test)]
pub mod measure {
    use ratatui::style::Color;

    /// The red, green and blue of a colour the interface writes: a 24-bit one, or one of the 256
    /// as xterm defines them. The 16 basic colours belong to the terminal's own palette: None.
    pub fn rgb(c: Color) -> Option<(u8, u8, u8)> {
        const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
        match c {
            Color::Rgb(r, g, b) => Some((r, g, b)),
            Color::Indexed(i @ 16..=231) => {
                let i = i - 16;
                Some((CUBE[(i / 36) as usize], CUBE[(i / 6 % 6) as usize], CUBE[(i % 6) as usize]))
            }
            Color::Indexed(i @ 232..=255) => {
                let g = 8 + 10 * (i - 232);
                Some((g, g, g))
            }
            _ => None,
        }
    }

    pub fn luminance((r, g, b): (u8, u8, u8)) -> f64 {
        let lin = |v: u8| {
            let c = v as f64 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    /// WCAG 2.2 contrast ratio, 1 to 21.
    pub fn ratio(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    pub fn of(fg: Color, bg: Color) -> f64 {
        ratio(rgb(fg).expect("fg is a 24-bit or 256 colour"), rgb(bg).expect("bg is a 24-bit or 256 colour"))
    }
}

#[cfg(test)]
mod tests {
    use super::measure::{luminance, of, rgb};
    use super::*;

    /// Terminal backgrounds each palette is made for: the defaults of Windows Terminal (#0C0C0C), of
    /// most dark terminals (#000000), of VS Code's dark terminal (#1E1E1E); of light terminals
    /// (#FFFFFF), Windows Terminal's One Half Light (#FAFAFA) and Solarized Light (#FDF6E3).
    const DARK_PAGES: [Color; 3] = [Color::Rgb(12, 12, 12), Color::Rgb(0, 0, 0), Color::Rgb(30, 30, 30)];
    const LIGHT_PAGES: [Color; 3] = [Color::Rgb(255, 255, 255), Color::Rgb(250, 250, 250), Color::Rgb(253, 246, 227)];

    /// Every place a palette's text colour is drawn: on the page, and on the bars that carry text.
    fn check(p: &Palette, pages: &[Color]) -> Vec<String> {
        let mut bad = Vec::new();
        let mut need = |what: &str, fg: Color, bg: Color| {
            let r = of(fg, bg);
            if r < 4.5 {
                bad.push(format!("{what}: {fg:?} on {bg:?} is {r:.2}:1"));
            }
        };
        for &page in pages {
            for (name, c) in [("text", p.text), ("dim", p.dim), ("faint", p.faint), ("amber", p.amber), ("plum", p.plum), ("green", p.green), ("red", p.red), ("blue", p.blue), ("code", p.code)] {
                need(name, c, page);
            }
        }
        // The chosen row (its label in amber), and the y / a / n keys of a question.
        for (name, c) in [("text", p.text), ("amber", p.amber), ("green", p.green), ("red", p.red)] {
            need(&format!("{name} on the chosen row"), c, p.select);
        }
        need("what the user typed", p.text, p.band);
        need("the › of what the user typed", p.amber, p.band);
        need("text picked with the mouse", p.text, p.pick);
        need("an added line", p.green, p.diff_add_bg);
        need("a removed line", p.red, p.diff_del_bg);
        bad
    }

    #[test]
    fn every_colour_is_readable_on_the_terminals_it_is_made_for() {
        let bad = check(&DARK, &DARK_PAGES);
        assert!(bad.is_empty(), "dark palette:\n{}", bad.join("\n"));
        let bad = check(&LIGHT, &LIGHT_PAGES);
        assert!(bad.is_empty(), "light palette:\n{}", bad.join("\n"));
        // The light palette alone is why this exists: the dark one's text on white is 1.25:1.
        assert!(of(DARK.text, LIGHT_PAGES[0]) < 1.3 && of(LIGHT.text, LIGHT_PAGES[0]) > 15.0);
    }

    #[test]
    fn faint_stays_fainter_than_dim_and_dim_than_text() {
        // Seen from the page: the less a colour stands out, the less it matters.
        let away = |c: Color, page: Color| of(c, page);
        for (p, page) in [(&DARK, DARK_PAGES[0]), (&LIGHT, LIGHT_PAGES[0])] {
            assert!(away(p.text, page) > away(p.dim, page) && away(p.dim, page) > away(p.faint, page), "{p:?}");
        }
        // Dark text is light, light text is dark.
        assert!(luminance(rgb(DARK.text).unwrap()) > 0.5 && luminance(rgb(LIGHT.text).unwrap()) < 0.05);
    }

    #[test]
    fn the_palette_follows_the_users_word_then_the_terminal() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        // Nothing said: dark, as it always was.
        assert_eq!(choose(env(&[]), None), (Mode::Dark, Why::Usual));
        // The terminal says what its background is (rxvt, Konsole).
        assert_eq!(choose(env(&[("COLORFGBG", "0;15")]), None), (Mode::Light, Why::Terminal));
        assert_eq!(choose(env(&[("COLORFGBG", "15;0")]), None), (Mode::Dark, Why::Terminal));
        assert_eq!(choose(env(&[("COLORFGBG", "0;default;7")]), None), (Mode::Light, Why::Terminal));
        assert_eq!(choose(env(&[("COLORFGBG", "default;default")]), None), (Mode::Dark, Why::Usual));
        // The saved choice beats the terminal's guess; LSCODE_THEME beats both.
        assert_eq!(choose(env(&[("COLORFGBG", "0;15")]), Some("dark")), (Mode::Dark, Why::Saved));
        assert_eq!(choose(env(&[("LSCODE_THEME", "light")]), Some("dark")), (Mode::Light, Why::Env));
        assert_eq!(choose(env(&[("LSCODE_THEME", " DARK ")]), Some("light")), (Mode::Dark, Why::Env));
        // "auto", empty or unknown words leave it to what follows.
        assert_eq!(choose(env(&[("LSCODE_THEME", "auto"), ("COLORFGBG", "0;15")]), Some("auto")), (Mode::Light, Why::Terminal));
        assert_eq!(choose(env(&[("LSCODE_THEME", ""), ("COLORFGBG", "x;y")]), Some("solarized")), (Mode::Dark, Why::Usual));
        assert_eq!(background_of("12;8"), Some(Mode::Dark));
        assert_eq!(background_of("0;300"), None);
    }

    #[test]
    fn styles_follow_the_palette_in_use() {
        assert_eq!(mode(), Mode::Dark, "a test starts in dark");
        assert_eq!((text().fg, selected().bg, band(), picked().bg), (Some(DARK.text), Some(DARK.select), DARK.band, Some(DARK.pick)));
        set_mode(Mode::Light);
        assert_eq!((text().fg, accent().fg, faint().fg, code_block().fg), (Some(LIGHT.text), Some(LIGHT.amber), Some(LIGHT.faint), Some(LIGHT.code)));
        assert_eq!((selected().bg, selected().fg, band(), diff_add().bg, diff_del().fg), (Some(LIGHT.select), Some(LIGHT.text), LIGHT.band, Some(LIGHT.diff_add_bg), Some(LIGHT.red)));
        // Another thread (another test) still has dark.
        assert_eq!(std::thread::spawn(|| text().fg).join().unwrap(), Some(DARK.text));
        set_mode(Mode::Dark);
        assert_eq!(text().fg, Some(DARK.text));
    }
}
