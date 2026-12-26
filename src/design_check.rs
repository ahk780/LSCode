//! A design checker with fixed rules.
//!
//! It reads the styles and markup of a project and reports faults that can be found without looking
//! at the page and without asking a model: text that is too faint to read, focus outlines removed,
//! images with no description, fixed widths that overflow a phone, the worn-out looks that mark an
//! interface as machine-made, and a design that has drifted into too many sizes and colours.
//!
//! It only reports what it can show a line for. It cannot see the page, so a clean result means
//! "no rule broken", not "looks good".

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
    Must,
    Should,
    Consider,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub rule: &'static str,
    /// Empty for a finding about the project as a whole.
    pub path: String,
    pub line: usize,
    pub what: String,
}

pub struct Report {
    pub files: usize,
    pub findings: Vec<Finding>,
    /// Native app code was found (Flutter, SwiftUI, Compose, XAML), which these rules do not read.
    pub native: bool,
}

/// Every rule: its name, how serious it is, and what to do about it.
const RULES: &[(&str, Level, &str)] = &[
    ("no-alt", Level::Must, "Add alt text that says what the image shows, or alt=\"\" if it is only decoration."),
    ("click-on-div", Level::Must, "Use a <button> (or a link if it goes somewhere) so it works with the keyboard and screen readers."),
    ("icon-button-no-name", Level::Must, "Add aria-label saying what the button does."),
    ("focus-removed", Level::Must, "Keep a visible focus style, for example :focus-visible { outline: 2px solid <accent>; outline-offset: 2px }."),
    ("zoom-blocked", Level::Must, "Remove user-scalable=no and maximum-scale so people can zoom in."),
    ("no-viewport", Level::Must, "Add <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"> to the head."),
    ("no-lang", Level::Must, "Say the language, for example <html lang=\"en\">."),
    ("filler-text", Level::Must, "Replace the filler with real, specific words for this product."),
    ("contrast-fail", Level::Must, "Darken or lighten one of the two until the ratio is at least 4.5 to 1 (3 to 1 for large text)."),
    ("contrast-low", Level::Should, "Raise it to at least 4.5 to 1, unless this is large text (24px and up, or 19px bold and up)."),
    ("label-missing", Level::Should, "Give the field a visible <label> tied to it. A placeholder disappears as soon as typing starts."),
    ("dead-link", Level::Should, "Point the link at a real address, or use a <button> if it does something on the page."),
    ("tab-order", Level::Should, "Remove the positive tabindex and put the elements in the right order in the markup."),
    ("many-h1", Level::Should, "Keep one <h1> per page and make the others <h2> and below."),
    ("tiny-text", Level::Should, "Use at least 12px, and 16px for body text and for inputs on phones."),
    ("fixed-width", Level::Should, "Use max-width, or width: min(100%, ...), so it cannot overflow a phone screen."),
    ("layout-animation", Level::Should, "Animate transform and opacity instead. They do not make the page lay itself out again on every frame."),
    ("no-reduced-motion", Level::Should, "Add @media (prefers-reduced-motion: reduce) that turns the movement off or down."),
    ("stock-gradient", Level::Should, "Replace the purple gradient with the project's own colours, or with one flat colour."),
    ("many-fonts", Level::Should, "Keep to two families: one for text, and at most one more for headings or code."),
    ("no-focus-style", Level::Should, "Add a :focus-visible style to everything that has a :hover style."),
    ("small-text", Level::Consider, "11px is at the edge of what can be read. Use 12 or more, except for a very short label."),
    ("transition-all", Level::Consider, "Name the properties, for example transition: background-color 150ms, transform 150ms."),
    ("gradient-text", Level::Consider, "Gradient-filled text is a worn-out effect. A solid colour with more weight or size usually reads better."),
    ("side-stripe", Level::Consider, "A thick coloured stripe down one side of a rounded card is a worn-out look. Use a full border, a tinted background or an icon."),
    ("viewport-height", Level::Consider, "Use 100dvh (min-h-dvh in Tailwind) so the bars of a phone browser do not cut the layout."),
    ("emoji-icon", Level::Consider, "Use icons from one real icon set (SVG) instead of emoji, which look different on every device."),
    ("empty-phrase", Level::Consider, "Say what the product actually does, in the user's words, with one concrete detail."),
    ("justified-text", Level::Consider, "Left-align body text. Justified text leaves uneven gaps on screens."),
    ("z-index", Level::Consider, "Use a small scale instead (for example 10 dropdown, 20 sticky, 30 overlay, 40 dialog, 50 toast)."),
    ("pure-black", Level::Consider, "Use a very dark neutral with a hint of the brand colour instead of pure #000; it looks less harsh."),
    ("many-sizes", Level::Consider, "Cut down to one type scale of about six sizes and use only those."),
    ("many-colours", Level::Consider, "Move colours into named tokens (CSS variables or the theme) and use only the tokens."),
    ("off-scale-spacing", Level::Consider, "Use one spacing scale everywhere (4, 8, 12, 16, 24, 32, 48, 64)."),
    ("many-radii", Level::Consider, "Keep to two or three corner sizes (for example 6, 10 and fully round)."),
    ("many-arbitrary", Level::Consider, "Use the theme's own steps instead of one-off values in square brackets."),
    ("bounce", Level::Consider, "Bouncing draws the eye for no reason. Use a short ease-out move, or nothing."),
    ("important", Level::Consider, "Many !important rules mean the styles are fighting each other. Fix the order or the selectors instead."),
    ("blur-overuse", Level::Consider, "Blurred glass on many surfaces is heavy to draw and hard to read. Keep it to one layer, such as a sticky header."),
];

impl Report {
    pub(crate) fn has_errors(&self) -> bool {
        self.findings.iter().any(|f| rule(f.rule).0 == Level::Must)
    }
}

fn rule(name: &str) -> (Level, &'static str) {
    RULES.iter().find(|r| r.0 == name).map(|r| (r.1, r.2)).unwrap_or((Level::Consider, ""))
}

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(VAR_DEF, r"(--[A-Za-z0-9_-]+)\s*:\s*([^;{}]+)");
re!(VAR_USE, r"var\(\s*(--[A-Za-z0-9_-]+)\s*(?:,\s*([^()]*))?\)");
re!(COLOR_TOKEN, r"(?i)#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|oklch)\([^()]*\)");
re!(FONT_SIZE, r"(?i)\bfont-size\s*:\s*([0-9.]+)(px|rem|pt)\b");
re!(TRANSITION, r"(?i)\btransition(?:-property)?\s*:\s*([^;{}\n]+)");
re!(JUSTIFY, r"(?i)\btext-align\s*:\s*justify\b");
re!(ZINDEX, r"(?i)\bz-index\s*:\s*(\d{4,})");
re!(VH, r"(?i)\b(?:min-)?height\s*:\s*100vh\b");
re!(ZOOM, r"(?i)user-scalable\s*=\s*(?:no|0)|maximum-scale\s*=\s*1(?:\.0+)?\b");
re!(GRADIENT, r"(?i)\b(?:linear|radial|conic)-gradient\(([^;{}\n]*)");
re!(BG_CLIP, r"(?i)\bbackground-clip\s*:\s*text\b");
re!(FAMILY, r"(?i)\bfont-family\s*:\s*([^;{}\n]+)");
re!(SPACING, r"(?i)\b(?:padding|margin|gap|row-gap|column-gap)(?:-[a-z]+)*\s*:\s*([^;{}\n]+)");
re!(RADIUS, r"(?i)\bborder-radius\s*:\s*([^;{}\n]+)");
re!(PX, r"(\d+(?:\.\d+)?)px\b");
re!(PURE_BLACK, r"(?i)\b(?:color|background(?:-color)?)\s*:\s*(?:#000(?:000)?|black)\s*[;}!]");
re!(MOTION, r"@keyframes\b|framer-motion|motion/react|\bgsap\b");
re!(REDUCED, r"prefers-reduced-motion|motion-reduce:|motion-safe:|useReducedMotion|reducedMotion");
re!(HOVER, r":hover\b");
re!(FOCUS, r":focus\b|:focus-visible|:focus-within|focus:|focus-visible:");
re!(STRING, r#""([^"\n]{2,800})"|'([^'\n]{2,800})'|`([^`]{2,800})`"#);
re!(STYLE_BLOCK, r"(?is)<style\b[^>]*>(.*?)</style>");
re!(LOREM, r"(?i)lorem ipsum");
re!(EMPTY_PHRASE, r"(?i)welcome to our|unlock the (?:full )?(?:power|potential)|elevate your|supercharge your|revolutioni[sz]e|cutting[- ]edge|game[- ]chang|next[- ]level|unleash|empower(?:ing)? your|in today's fast-paced|seamless(?:ly)? integrat");
re!(TW_FROM, r"^from-(purple|violet|indigo|fuchsia)-\d+$");
re!(TW_TO, r"^(?:to|via)-(pink|purple|blue|indigo|fuchsia|violet|cyan|sky)-\d+$");
re!(TW_ARBITRARY, r"\[[0-9.]+(?:px|rem|em)\]");
re!(TW_PX, r"^(text|w|z)-\[(\d+)(px)?\]$");
re!(TW_STRIPE, r"^border-[lr]-(?:[4-8]|\[\d+px\])$");
re!(TABINDEX, r#"(?i)\btabindex\s*=\s*[{"']?\s*[1-9]"#);
re!(HREF_DEAD, r##"(?i)\bhref\s*=\s*(?:"#"|'#'|""|''|"javascript:|'javascript:)"##);
re!(LABEL_NEAR, r"(?i)<label\b|[\s{]label\s*=|<\w*field\b|<\w*label\b|htmlfor");
re!(ATTR_NAME, r"([A-Za-z][A-Za-z0-9:-]*)\s*=");
re!(ATTR_TYPE, r#"(?i)\btype\s*=\s*["']?([a-z]+)"#);

/// Tailwind's own colours, so that classes can be checked for contrast.
const PALETTE: &[(&str, &[(u32, u32)])] = &[
    ("red", &[(50, 0xfef2f2), (100, 0xffe2e2), (200, 0xffc9c9), (300, 0xffa2a2), (400, 0xff6467), (500, 0xfb2c36), (600, 0xe7000b), (700, 0xc10007), (800, 0x9f0712), (900, 0x82181a), (950, 0x460809)]),
    ("orange", &[(50, 0xfff7ed), (100, 0xffedd4), (200, 0xffd6a7), (300, 0xffb86a), (400, 0xff8904), (500, 0xff6900), (600, 0xf54900), (700, 0xca3500), (800, 0x9f2d00), (900, 0x7e2a0c), (950, 0x441306)]),
    ("amber", &[(50, 0xfffbeb), (100, 0xfef3c6), (200, 0xfee685), (300, 0xffd230), (400, 0xffb900), (500, 0xfe9a00), (600, 0xe17100), (700, 0xbb4d00), (800, 0x973c00), (900, 0x7b3306), (950, 0x461901)]),
    ("yellow", &[(50, 0xfefce8), (100, 0xfef9c2), (200, 0xfff085), (300, 0xffdf20), (400, 0xfdc700), (500, 0xf0b100), (600, 0xd08700), (700, 0xa65f00), (800, 0x894b00), (900, 0x733e0a), (950, 0x432004)]),
    ("lime", &[(50, 0xf7fee7), (100, 0xecfcca), (200, 0xd8f999), (300, 0xbbf451), (400, 0x9ae600), (500, 0x7ccf00), (600, 0x5ea500), (700, 0x497d00), (800, 0x3c6300), (900, 0x35530e), (950, 0x192e03)]),
    ("green", &[(50, 0xf0fdf4), (100, 0xdcfce7), (200, 0xb9f8cf), (300, 0x7bf1a8), (400, 0x05df72), (500, 0x00c950), (600, 0x00a63e), (700, 0x008236), (800, 0x016630), (900, 0x0d542b), (950, 0x032e15)]),
    ("emerald", &[(50, 0xecfdf5), (100, 0xd0fae5), (200, 0xa4f4cf), (300, 0x5ee9b5), (400, 0x00d492), (500, 0x00bc7d), (600, 0x009966), (700, 0x007a55), (800, 0x006045), (900, 0x004f3b), (950, 0x002c22)]),
    ("teal", &[(50, 0xf0fdfa), (100, 0xcbfbf1), (200, 0x96f7e4), (300, 0x46ecd5), (400, 0x00d5be), (500, 0x00bba7), (600, 0x009689), (700, 0x00786f), (800, 0x005f5a), (900, 0x0b4f4a), (950, 0x022f2e)]),
    ("cyan", &[(50, 0xecfeff), (100, 0xcefafe), (200, 0xa2f4fd), (300, 0x53eafd), (400, 0x00d3f2), (500, 0x00b8db), (600, 0x0092b8), (700, 0x007595), (800, 0x005f78), (900, 0x104e64), (950, 0x053345)]),
    ("sky", &[(50, 0xf0f9ff), (100, 0xdff2fe), (200, 0xb8e6fe), (300, 0x74d4ff), (400, 0x00bcff), (500, 0x00a6f4), (600, 0x0084d1), (700, 0x0069a8), (800, 0x00598a), (900, 0x024a70), (950, 0x052f4a)]),
    ("blue", &[(50, 0xeff6ff), (100, 0xdbeafe), (200, 0xbedbff), (300, 0x8ec5ff), (400, 0x51a2ff), (500, 0x2b7fff), (600, 0x155dfc), (700, 0x1447e6), (800, 0x193cb8), (900, 0x1c398e), (950, 0x162456)]),
    ("indigo", &[(50, 0xeef2ff), (100, 0xe0e7ff), (200, 0xc6d2ff), (300, 0xa3b3ff), (400, 0x7c86ff), (500, 0x615fff), (600, 0x4f39f6), (700, 0x432dd7), (800, 0x372aac), (900, 0x312c85), (950, 0x1e1a4d)]),
    ("violet", &[(50, 0xf5f3ff), (100, 0xede9fe), (200, 0xddd6ff), (300, 0xc4b4ff), (400, 0xa684ff), (500, 0x8e51ff), (600, 0x7f22fe), (700, 0x7008e7), (800, 0x5d0ec0), (900, 0x4d179a), (950, 0x2f0d68)]),
    ("purple", &[(50, 0xfaf5ff), (100, 0xf3e8ff), (200, 0xe9d4ff), (300, 0xdab2ff), (400, 0xc27aff), (500, 0xad46ff), (600, 0x9810fa), (700, 0x8200db), (800, 0x6e11b0), (900, 0x59168b), (950, 0x3c0366)]),
    ("fuchsia", &[(50, 0xfdf4ff), (100, 0xfae8ff), (200, 0xf6cfff), (300, 0xf4a8ff), (400, 0xed6aff), (500, 0xe12afb), (600, 0xc800de), (700, 0xa800b7), (800, 0x8a0194), (900, 0x721378), (950, 0x4b004f)]),
    ("pink", &[(50, 0xfdf2f8), (100, 0xfce7f3), (200, 0xfccee8), (300, 0xfda5d5), (400, 0xfb64b6), (500, 0xf6339a), (600, 0xe60076), (700, 0xc6005c), (800, 0xa3004c), (900, 0x861043), (950, 0x510424)]),
    ("rose", &[(50, 0xfff1f2), (100, 0xffe4e6), (200, 0xffccd3), (300, 0xffa1ad), (400, 0xff637e), (500, 0xff2056), (600, 0xec003f), (700, 0xc70036), (800, 0xa50036), (900, 0x8b0836), (950, 0x4d0218)]),
    ("slate", &[(50, 0xf8fafc), (100, 0xf1f5f9), (200, 0xe2e8f0), (300, 0xcad5e2), (400, 0x90a1b9), (500, 0x62748e), (600, 0x45556c), (700, 0x314158), (800, 0x1d293d), (900, 0x0f172b), (950, 0x020618)]),
    ("gray", &[(50, 0xf9fafb), (100, 0xf3f4f6), (200, 0xe5e7eb), (300, 0xd1d5dc), (400, 0x99a1af), (500, 0x6a7282), (600, 0x4a5565), (700, 0x364153), (800, 0x1e2939), (900, 0x101828), (950, 0x030712)]),
    ("zinc", &[(100, 0xf4f4f5), (200, 0xe4e4e7), (300, 0xd4d4d8), (400, 0x9f9fa9), (500, 0x71717b), (600, 0x52525c), (700, 0x3f3f46), (800, 0x27272a), (900, 0x18181b), (950, 0x09090b)]),
    ("stone", &[(50, 0xfafaf9), (100, 0xf5f5f4), (200, 0xe7e5e4), (300, 0xd6d3d1), (400, 0xa6a09b), (500, 0x79716b), (600, 0x57534d), (700, 0x44403b), (800, 0x292524), (900, 0x1c1917), (950, 0x0c0a09)]),
    ("mauve", &[(100, 0xf3f1f3), (200, 0xe7e4e7), (300, 0xd7d0d7), (400, 0xa89ea9), (500, 0x79697b), (600, 0x594c5b), (700, 0x463947), (800, 0x2a212c), (900, 0x1d161e), (950, 0x0c090c)]),
    ("olive", &[(50, 0xfbfbf9), (100, 0xf4f4f0), (200, 0xe8e8e3), (300, 0xd8d8d0), (400, 0xabab9c), (500, 0x7c7c67), (600, 0x5b5b4b), (700, 0x474739), (800, 0x2b2b22), (900, 0x1d1d16), (950, 0x0c0c09)]),
    ("mist", &[(50, 0xf9fbfb), (100, 0xf1f3f3), (200, 0xe3e7e8), (300, 0xd0d6d8), (400, 0x9ca8ab), (500, 0x67787c), (600, 0x4b585b), (700, 0x394447), (800, 0x22292b), (900, 0x161b1d), (950, 0x090b0c)]),
    ("taupe", &[(50, 0xfbfaf9), (100, 0xf3f1f1), (200, 0xe8e4e3), (300, 0xd8d2d0), (400, 0xaba09c), (500, 0x7c6d67), (600, 0x5b4f4b), (700, 0x473c39), (800, 0x2b2422), (900, 0x1d1816), (950, 0x0c0a09)]),
];

fn tw(name: &str, shade: u32) -> Option<u32> {
    PALETTE.iter().find(|p| p.0 == name)?.1.iter().find(|s| s.0 == shade).map(|s| s.1)
}

fn luminance(c: u32) -> f64 {
    let f = |v: u32| {
        let x = v as f64 / 255.0;
        if x <= 0.03928 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * f((c >> 16) & 255) + 0.7152 * f((c >> 8) & 255) + 0.0722 * f(c & 255)
}

/// The contrast ratio between two colours, from 1 (the same) to 21 (black on white).
pub fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

fn pack(r: f64, g: f64, b: f64) -> u32 {
    let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (c(r) << 16) | (c(g) << 8) | c(b)
}

/// Hue (0 to 360) and saturation (0 to 1) of a colour.
fn hue_sat(c: u32) -> (f64, f64) {
    let (r, g, b) = (((c >> 16) & 255) as f64 / 255.0, ((c >> 8) & 255) as f64 / 255.0, (c & 255) as f64 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0);
    }
    let l = (max + min) / 2.0;
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let h = if max == r { ((g - b) / d).rem_euclid(6.0) } else if max == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    (h * 60.0, s.min(1.0))
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    pack(r + m, g + m, b + m)
}

fn oklch_to_rgb(l: f64, c: f64, h: f64) -> u32 {
    let hr = h.to_radians();
    let (a, b) = (c * hr.cos(), c * hr.sin());
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.291485548 * b).powi(3);
    let gamma = |v: f64| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
    };
    pack(
        gamma(4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_),
        gamma(-1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_),
        gamma(-0.0041960863 * l_ - 0.7034186147 * m_ + 1.707614701 * s_),
    )
}

/// A solid colour written in CSS, as 0xRRGGBB. None for anything see-through or not understood.
pub fn parse_color(raw: &str) -> Option<u32> {
    let s = raw.trim().trim_end_matches("!important").trim().to_ascii_lowercase();
    if s.contains("gradient(") || s.contains("color-mix(") {
        return None;
    }
    let token = match COLOR_TOKEN.find(&s) {
        Some(m) => m.as_str().to_string(),
        None => {
            return s.split(|c: char| c.is_whitespace() || c == ',').find_map(|w| match w {
                "white" => Some(0xffffff),
                "black" => Some(0x000000),
                _ => None,
            });
        }
    };
    if let Some(hex) = token.strip_prefix('#') {
        let full: String = match hex.len() {
            3 => hex.chars().flat_map(|c| [c, c]).collect(),
            4 if hex.ends_with('f') => hex[..3].chars().flat_map(|c| [c, c]).collect(),
            6 => hex.to_string(),
            8 if hex.ends_with("ff") => hex[..6].to_string(),
            _ => return None,
        };
        return u32::from_str_radix(&full, 16).ok();
    }
    let open = token.find('(')?;
    let name = &token[..open];
    let parts: Vec<(f64, bool)> = token[open + 1..token.len() - 1]
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map(|p| {
            let pct = p.ends_with('%');
            let n = p.trim_end_matches('%').trim_end_matches("deg").parse::<f64>().unwrap_or(f64::NAN);
            (n, pct)
        })
        .collect();
    if parts.len() < 3 || parts.iter().any(|p| p.0.is_nan()) {
        return None;
    }
    if let Some(&(a, pct)) = parts.get(3) {
        if (if pct { a / 100.0 } else { a }) < 0.999 {
            return None;
        }
    }
    let unit = |p: (f64, bool)| if p.1 { p.0 / 100.0 } else { p.0 };
    Some(match name {
        "rgb" | "rgba" => {
            let ch = |p: (f64, bool)| if p.1 { p.0 / 100.0 } else { p.0 / 255.0 };
            pack(ch(parts[0]), ch(parts[1]), ch(parts[2]))
        }
        "hsl" | "hsla" => hsl_to_rgb(parts[0].0, parts[1].0 / 100.0, parts[2].0 / 100.0),
        _ => oklch_to_rgb(unit(parts[0]), parts[1].0, parts[2].0),
    })
}

/// Replaces var(--name) with what the project defines it as.
fn resolve(value: &str, vars: &HashMap<String, String>) -> String {
    let mut s = value.to_string();
    for _ in 0..6 {
        let Some(c) = VAR_USE.captures(&s) else { break };
        let whole = c.get(0).unwrap();
        let with = vars.get(&c[1]).cloned().or_else(|| c.get(2).map(|m| m.as_str().trim().to_string())).unwrap_or_default();
        s = format!("{}{}{}", &s[..whole.start()], with, &s[whole.end()..]);
    }
    s
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Style,
    Markup,
}

struct File {
    path: String,
    text: String,
    kind: Kind,
    html: bool,
    starts: Vec<usize>,
}

impl File {
    fn new(path: String, raw: &str, kind: Kind, html: bool) -> Self {
        let text = blank_comments(raw);
        let mut starts = vec![0];
        starts.extend(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1));
        File { path, text, kind, html, starts }
    }

    fn line(&self, offset: usize) -> usize {
        self.starts.partition_point(|s| *s <= offset)
    }

    fn line_text(&self, offset: usize) -> &str {
        let n = self.line(offset);
        let (from, to) = (self.starts[n - 1], self.starts.get(n).copied().unwrap_or(self.text.len()));
        &self.text[from..to]
    }
}

/// Comments are blanked out, keeping every line where it was, so that rules do not fire on them.
fn blank_comments(raw: &str) -> String {
    let mut out = raw.as_bytes().to_vec();
    for (open, close) in [("/*", "*/"), ("<!--", "-->")] {
        let mut from = 0;
        while let Some(i) = raw[from..].find(open) {
            let start = from + i;
            let end = raw[start + open.len()..].find(close).map(|j| start + open.len() + j + close.len()).unwrap_or(raw.len());
            for b in &mut out[start..end] {
                if *b != b'\n' && *b != b'\r' {
                    *b = b' ';
                }
            }
            from = end;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

/// What the whole project adds up to.
#[derive(Default)]
struct Stats {
    sizes: BTreeSet<String>,
    colours: BTreeSet<u32>,
    families: BTreeSet<String>,
    off_scale: BTreeSet<String>,
    radii: BTreeSet<String>,
    arbitrary: BTreeSet<String>,
    important: usize,
    blur: usize,
    black: Vec<(String, usize)>,
    motion: Option<(String, usize)>,
    reduced: bool,
    hover: Option<(String, usize)>,
    focus: bool,
}

struct Out {
    findings: Vec<Finding>,
}

impl Out {
    fn add(&mut self, rule: &'static str, file: &File, offset: usize, what: impl Into<String>) {
        self.findings.push(Finding { rule, path: file.path.clone(), line: file.line(offset), what: what.into() });
    }

    fn project(&mut self, rule: &'static str, what: impl Into<String>) {
        self.findings.push(Finding { rule, path: String::new(), line: 0, what: what.into() });
    }
}

fn short(s: &str, max: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max { format!("{}...", one.chars().take(max).collect::<String>()) } else { one }
}

fn hex(c: u32) -> String {
    format!("#{c:06x}")
}

struct Block<'a> {
    selector: &'a str,
    body: &'a str,
    start: usize,
    /// The selectors and at-rules this block sits inside.
    context: Vec<&'a str>,
}

/// The innermost rule blocks of a piece of CSS, each with what it is nested in.
fn blocks(text: &str, from: usize, to: usize) -> Vec<Block<'_>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut stack: Vec<(usize, usize, usize, bool)> = Vec::new();
    let mut seg = from;
    for i in from..to {
        match bytes[i] {
            b'{' => {
                if let Some(top) = stack.last_mut() {
                    top.3 = true;
                }
                stack.push((seg, i, i + 1, false));
                seg = i + 1;
            }
            b'}' => {
                if let Some((sel_from, sel_to, body_from, had_child)) = stack.pop() {
                    if !had_child {
                        out.push(Block {
                            selector: text[sel_from..sel_to].trim(),
                            body: &text[body_from..i],
                            start: sel_from + (text[sel_from..sel_to].len() - text[sel_from..sel_to].trim_start().len()),
                            context: stack.iter().map(|s| text[s.0..s.1].trim()).collect(),
                        });
                    }
                }
                seg = i + 1;
            }
            b';' => seg = i + 1,
            _ => {}
        }
    }
    out
}

/// The value of a property in a rule block; the last one wins, as in CSS.
fn decl<'a>(body: &'a str, prop: &str) -> Option<&'a str> {
    body.split(';').filter_map(|d| d.split_once(':')).filter(|(p, _)| p.trim().eq_ignore_ascii_case(prop)).map(|(_, v)| v.trim()).next_back()
}

fn has_delegated_focus_ring(css: &str, selector: &str) -> bool {
    let low = css.to_ascii_lowercase();
    for part in selector.split(',') {
        let trimmed = part.trim();
        let Some(tail) = trimmed.rsplit(|c: char| c.is_whitespace() || c == '>').find(|s| !s.is_empty()) else {
            continue;
        };
        if !tail.contains(":focus") {
            continue;
        }
        // e.g. `.robot > .name:focus-visible` paired with `.robot:has(> .name:focus-visible) { outline: 2px solid ... }`
        let needle = format!(":has(> {tail})");
        let needle_space = format!(":has({tail})");
        for b in blocks(&low, 0, low.len()) {
            let bs = b.selector.trim();
            if bs.contains(&needle) || bs.contains(&needle_space) {
                let has_visible_outline = decl(b.body, "outline").is_some_and(|v| {
                    let v = v.trim_end_matches("!important").trim();
                    !v.is_empty() && v != "none" && v != "0" && v != "0px"
                });
                let has_ring = ["box-shadow", "border"].iter().any(|p| decl(b.body, p).is_some());
                if has_visible_outline || has_ring {
                    return true;
                }
            }
        }
    }
    false
}

fn block_rules(file: &File, from: usize, to: usize, vars: &HashMap<String, String>, light_vars: &HashMap<String, String>, out: &mut Out) {
    let has_focus_visible = file.text.contains(":focus-visible");
    for b in blocks(&file.text, from, to) {
        let sel = b.selector.to_ascii_lowercase();
        // A focus outline taken away with nothing in its place.
        let outline_off = ["outline", "outline-style", "outline-width"].iter().filter_map(|p| decl(b.body, p)).any(|v| {
            let v = v.trim_end_matches("!important").trim();
            v == "none" || v == "0" || v == "0px"
        });
        if outline_off && !sel.contains(":not(:focus-visible)") {
            let replaced = ["box-shadow", "border", "background", "text-decoration"].iter().any(|p| b.body.to_ascii_lowercase().contains(p))
                || has_delegated_focus_ring(&file.text[from..to], &sel);
            if !replaced && (sel.contains(":focus") || !has_focus_visible) {
                out.add("focus-removed", file, b.start, format!("{} removes the focus outline and puts nothing in its place", short(b.selector, 60)));
            }
        }
        // Text against its own background. Use light-theme variables for explicit light-theme selectors.
        let exempt = sel.contains("disabled") || sel.contains("placeholder");
        let active_vars = if sel.contains("data-theme=\"light\"") || sel.contains("data-theme='light'") { light_vars } else { vars };
        let text_colour = decl(b.body, "color").and_then(|v| parse_color(&resolve(v, active_vars)));
        let background = decl(b.body, "background-color").or_else(|| decl(b.body, "background")).and_then(|v| parse_color(&resolve(v, active_vars)));
        if let (false, Some(fg), Some(bg)) = (exempt, text_colour, background) {
            let ratio = contrast(fg, bg);
            if ratio < 4.5 {
                let name = if ratio < 3.0 { "contrast-fail" } else { "contrast-low" };
                out.add(name, file, b.start, format!("{}: text {} on {} is only {:.1} to 1", short(b.selector, 50), hex(fg), hex(bg), ratio));
            }
        }
        // A width that cannot fit a phone.
        if let Some(px) = decl(b.body, "width").and_then(|v| v.strip_suffix("px")).and_then(|n| n.trim().parse::<f64>().ok()) {
            let wide_only = b.context.iter().any(|c| c.contains("min-width"));
            let placed = decl(b.body, "position").is_some_and(|p| p.starts_with("absolute") || p.starts_with("fixed"));
            if px >= 480.0 && decl(b.body, "max-width").is_none() && !wide_only && !placed {
                out.add("fixed-width", file, b.start, format!("{} is fixed at {}px wide", short(b.selector, 50), px));
            }
        }
    }
}

const LAYOUT_PROPS: &[&str] = &["width", "height", "min-width", "max-width", "min-height", "max-height", "top", "left", "right", "bottom", "inset"];

/// Rules that look at one declaration at a time, wherever it is written.
fn line_rules(file: &File, from: usize, to: usize, out: &mut Out, stats: &mut Stats) {
    let text = &file.text[from..to];
    for c in FONT_SIZE.captures_iter(text) {
        let (n, unit) = (c[1].parse::<f64>().unwrap_or(99.0), c[2].to_ascii_lowercase());
        let px = match unit.as_str() {
            "rem" => n * 16.0,
            "pt" => n * 4.0 / 3.0,
            _ => n,
        };
        if px > 0.0 && px < 11.95 {
            out.add(if px < 10.95 { "tiny-text" } else { "small-text" }, file, from + c.get(0).unwrap().start(), format!("text set at {}{}", &c[1], unit));
        }
    }
    for c in TRANSITION.captures_iter(text) {
        let at = from + c.get(0).unwrap().start();
        let props: Vec<String> = c[1].split(',').filter_map(|p| p.split_whitespace().next()).map(|p| p.trim_matches(|ch: char| !ch.is_ascii_alphabetic() && ch != '-').to_ascii_lowercase()).collect();
        if props.iter().any(|p| p == "all") {
            out.add("transition-all", file, at, "transition: all animates every property that changes");
        } else if let Some(p) = props.iter().find(|p| LAYOUT_PROPS.contains(&p.as_str()) || p.starts_with("margin") || p.starts_with("padding")) {
            out.add("layout-animation", file, at, format!("a transition animates {p}"));
        }
    }
    for m in JUSTIFY.find_iter(text) {
        out.add("justified-text", file, from + m.start(), "text is justified");
    }
    for c in ZINDEX.captures_iter(text) {
        out.add("z-index", file, from + c.get(0).unwrap().start(), format!("z-index: {}", &c[1]));
    }
    if let Some(m) = VH.find(text) {
        out.add("viewport-height", file, from + m.start(), "a height of 100vh");
    }
    for m in ZOOM.find_iter(text) {
        out.add("zoom-blocked", file, from + m.start(), "the viewport setting stops people zooming in");
    }
    for c in GRADIENT.captures_iter(text) {
        let colours: Vec<(f64, f64)> = COLOR_TOKEN.find_iter(&c[1]).filter_map(|m| parse_color(m.as_str())).map(hue_sat).collect();
        let purple = colours.iter().any(|(h, s)| (255.0..=300.0).contains(h) && *s > 0.4);
        let partner = colours.iter().any(|(h, s)| *s > 0.4 && ((300.0..=345.0).contains(h) || (195.0..255.0).contains(h)));
        if purple && partner {
            out.add("stock-gradient", file, from + c.get(0).unwrap().start(), "a purple gradient running to pink or blue, the most common machine-made look");
        }
    }
    for m in BG_CLIP.find_iter(text) {
        out.add("gradient-text", file, from + m.start(), "text filled with a gradient");
    }
    for m in PURE_BLACK.find_iter(text) {
        stats.black.push((file.path.clone(), file.line(from + m.start())));
    }
}

/// What the styles add up to: how many sizes, colours, families and so on.
fn collect(file: &File, from: usize, to: usize, stats: &mut Stats) {
    let text = &file.text[from..to];
    for c in FONT_SIZE.captures_iter(text) {
        stats.sizes.insert(format!("{}{}", &c[1], c[2].to_ascii_lowercase()));
    }
    for m in COLOR_TOKEN.find_iter(text) {
        // A colour given a name is a token, which is what we want; only loose ones are counted.
        if !file.line_text(from + m.start()).trim_start().starts_with("--") {
            if let Some(c) = parse_color(m.as_str()) {
                stats.colours.insert(c);
            }
        }
    }
    for c in FAMILY.captures_iter(text) {
        let first = c[1].split(',').next().unwrap_or("").trim().trim_matches(|ch| ch == '"' || ch == '\'').to_ascii_lowercase();
        let generic = ["inherit", "initial", "unset", "sans-serif", "serif", "monospace", "system-ui", "ui-sans-serif", "ui-monospace", "ui-serif"];
        if !first.is_empty() && !first.contains("var(") && !first.contains('$') && !first.contains('{') && !generic.contains(&first.as_str()) && !first.starts_with('-') {
            stats.families.insert(first);
        }
    }
    for c in SPACING.captures_iter(text) {
        for px in PX.captures_iter(&c[1]) {
            let n = px[1].parse::<f64>().unwrap_or(0.0);
            if n > 2.0 && n <= 64.0 && (n % 4.0).abs() > 0.01 && n != 6.0 && n != 10.0 {
                stats.off_scale.insert(format!("{}px", &px[1]));
            }
        }
    }
    for c in RADIUS.captures_iter(text) {
        for px in PX.captures_iter(&c[1]) {
            if px[1].parse::<f64>().unwrap_or(0.0) < 100.0 {
                stats.radii.insert(format!("{}px", &px[1]));
            }
        }
    }
    stats.important += text.matches("!important").count();
    stats.blur += text.matches("backdrop-filter").count();
}

fn tw_colour(rest: &str) -> Option<u32> {
    if rest.contains('/') {
        return None;
    }
    match rest {
        "white" => return Some(0xffffff),
        "black" => return Some(0x000000),
        _ => {}
    }
    if let Some(inner) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        return if inner.starts_with('#') { parse_color(inner) } else { None };
    }
    let (name, shade) = rest.rsplit_once('-')?;
    tw(name, shade.parse().ok()?)
}

/// Rules for a string of utility classes (Tailwind and the like).
fn class_rules(file: &File, s: &str, offset: usize, seen_vh: &mut bool, out: &mut Out, stats: &mut Stats) {
    let (mut text, mut bg, mut dark_text, mut dark_bg) = (None, None, None, None);
    let (mut dark_used, mut outline_off, mut focus_style) = (false, false, false);
    let (mut from, mut to): (Option<String>, Option<String>) = (None, None);
    let (mut clip, mut transparent, mut stripe, mut rounded, mut max_w) = (false, false, false, false, false);
    let mut placed = false;
    let mut wide: Option<u32> = None;
    for raw in s.split_whitespace() {
        let token = raw.trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == '`');
        let (variant, base) = match token.rfind(':') {
            Some(i) if !token[..i].contains('[') => (&token[..i], &token[i + 1..]),
            _ => ("", token),
        };
        let base = base.trim_start_matches('!');
        if base == "outline-none" || base == "outline-hidden" || base == "outline-0" {
            outline_off |= variant.is_empty() || variant.contains("focus");
        } else if variant.contains("focus") {
            focus_style = true;
        }
        if variant.is_empty() || variant == "dark" {
            let dark = variant == "dark";
            dark_used |= dark;
            if let Some(c) = base.strip_prefix("text-").and_then(tw_colour) {
                *(if dark { &mut dark_text } else { &mut text }) = Some(c);
            }
            if let Some(c) = base.strip_prefix("bg-").and_then(tw_colour) {
                *(if dark { &mut dark_bg } else { &mut bg }) = Some(c);
            }
        }
        if let Some(c) = TW_FROM.captures(base) {
            from = Some(c[1].to_string());
        }
        if let Some(c) = TW_TO.captures(base) {
            to = Some(c[1].to_string());
        }
        clip |= base == "bg-clip-text";
        transparent |= base == "text-transparent";
        stripe |= TW_STRIPE.is_match(base);
        rounded |= base.starts_with("rounded") && base != "rounded-none";
        max_w |= base.starts_with("max-w-");
        placed |= matches!(base, "absolute" | "fixed" | "pointer-events-none");
        if let Some(m) = TW_ARBITRARY.find(base) {
            stats.arbitrary.insert(m.as_str().to_string());
        }
        if let Some(c) = TW_PX.captures(base) {
            let n: u32 = c[2].parse().unwrap_or(0);
            match (&c[1], c.get(3).is_some()) {
                ("text", true) if n < 12 => out.add(if n < 11 { "tiny-text" } else { "small-text" }, file, offset, format!("text set at {n}px ({base})")),
                ("w", true) if n >= 480 && variant.is_empty() => wide = Some(n),
                ("z", false) if n >= 1000 => out.add("z-index", file, offset, base.to_string()),
                _ => {}
            }
        }
        match base {
            "transition-all" => out.add("transition-all", file, offset, "transition-all animates every property that changes"),
            "animate-bounce" => out.add("bounce", file, offset, "animate-bounce"),
            "text-justify" => out.add("justified-text", file, offset, "text is justified"),
            "h-screen" | "min-h-screen" if !*seen_vh => {
                *seen_vh = true;
                out.add("viewport-height", file, offset, format!("{base} is 100vh"));
            }
            _ => {}
        }
        if base.starts_with("backdrop-blur") {
            stats.blur += 1;
        }
    }
    // The focus style may be on the wrapper just before, or in the next string of the same class list.
    let (before, after) = {
        let (mut a, mut b) = (offset.saturating_sub(300), (offset + s.len() + 300).min(file.text.len()));
        while !file.text.is_char_boundary(a) {
            a += 1;
        }
        while !file.text.is_char_boundary(b) {
            b -= 1;
        }
        let rest = &file.text[(offset + s.len()).min(b)..b];
        let same_tag = rest.char_indices().find(|(i, c)| *c == '>' && !rest[..*i].ends_with('=')).map(|(i, _)| i).unwrap_or(rest.len());
        (&file.text[a..offset], &rest[..same_tag])
    };
    if outline_off && !focus_style && !before.contains("focus-within") && !after.contains("focus-visible:") && !after.contains("focus:") {
        out.add("focus-removed", file, offset, "the focus outline is removed (outline-none) with no focus style in its place");
    }
    let mut pair = |fg: Option<u32>, back: Option<u32>, mode: &str| {
        if let (Some(fg), Some(back)) = (fg, back) {
            let ratio = contrast(fg, back);
            if ratio < 4.5 {
                let name = if ratio < 3.0 { "contrast-fail" } else { "contrast-low" };
                out.add(name, file, offset, format!("text {} on {} is only {:.1} to 1{}", hex(fg), hex(back), ratio, mode));
            }
        }
    };
    pair(text, bg, "");
    if dark_used {
        pair(dark_text.or(text), dark_bg.or(bg), " in dark mode");
    }
    if let (Some(a), Some(b)) = (&from, &to) {
        if a != b {
            out.add("stock-gradient", file, offset, format!("a {a} to {b} gradient, the most common machine-made look"));
        }
    }
    if clip && transparent {
        out.add("gradient-text", file, offset, "text filled with a gradient");
    }
    if stripe && rounded {
        out.add("side-stripe", file, offset, "a rounded box with a thick stripe down one side");
    }
    if let (Some(n), false, false) = (wide, max_w, placed) {
        out.add("fixed-width", file, offset, format!("fixed at {n}px wide (w-[{n}px])"));
    }
}

struct Tag<'a> {
    name: &'a str,
    attrs: &'a str,
    start: usize,
    end: usize,
    closed: bool,
}

/// The opening tags in HTML or JSX. Braces and quotes are followed, so `onClick={() => x}` does not end a tag early.
fn tags(text: &str) -> Vec<Tag<'_>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        let opens = b[i] == b'<' && b[i + 1].is_ascii_alphabetic() && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'_' | b')' | b']')));
        if !opens {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'.' | b'-' | b'_' | b':')) {
            j += 1;
        }
        let (mut k, mut depth, mut quote, mut end) = (j, 0usize, 0u8, None);
        while k < b.len() && k - j < 4000 {
            let c = b[k];
            if quote != 0 {
                if c == quote {
                    quote = 0;
                }
            } else {
                match c {
                    b'"' | b'\'' | b'`' => quote = c,
                    b'{' => depth += 1,
                    b'}' => depth = depth.saturating_sub(1),
                    b'>' if depth == 0 => {
                        end = Some(k);
                        break;
                    }
                    b'<' if depth == 0 => break,
                    _ => {}
                }
            }
            k += 1;
        }
        match end {
            Some(e) => {
                out.push(Tag { name: &text[i + 1..j], attrs: &text[j..e], start: i, end: e + 1, closed: b[e - 1] == b'/' });
                i = e + 1;
            }
            None => i = j,
        }
    }
    out
}

fn has_attr(attrs: &str, name: &str) -> bool {
    let lower = attrs.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    lower.match_indices(&name).any(|(i, _)| {
        let before = lower[..i].chars().next_back();
        let after = lower[i + name.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') && !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

const ICON_ATTRS: &[&str] = &["classname", "class", "size", "strokewidth", "aria-hidden", "width", "height", "color", "stroke", "fill"];

fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F300..=0x1FAFF | 0x2600..=0x26FF | 0x2705 | 0x2728 | 0x274C | 0x2B50)
}

fn markup_rules(file: &File, out: &mut Out) {
    let text = &file.text;
    let all = tags(text);
    let mut h1 = Vec::new();
    for t in &all {
        let spread = t.attrs.contains("{...") || t.attrs.contains("v-bind=") || t.attrs.contains("<?");
        match t.name {
            "img" | "Image" => {
                if !has_attr(t.attrs, "alt") && !has_attr(t.attrs, "aria-hidden") && !t.attrs.contains("presentation") && !spread {
                    out.add("no-alt", file, t.start, format!("<{}> has no alt text", t.name));
                }
            }
            "div" | "span" | "li" | "td" | "tr" | "p" | "section" => {
                let clicks = has_attr(t.attrs, "onClick") || has_attr(t.attrs, "@click") || has_attr(t.attrs, "on:click");
                let backdrop = t.attrs.contains("inset-0") || has_attr(t.attrs, "aria-hidden");
                if clicks && !backdrop && !has_attr(t.attrs, "role") && !has_attr(t.attrs, "tabIndex") && !spread {
                    out.add("click-on-div", file, t.start, format!("a <{}> is used as a button", t.name));
                }
            }
            "input" | "textarea" | "select" => {
                let kind = ATTR_TYPE.captures(t.attrs).map(|c| c[1].to_ascii_lowercase()).unwrap_or_default();
                let needs = !matches!(kind.as_str(), "hidden" | "submit" | "button" | "checkbox" | "radio" | "file" | "range" | "image" | "reset");
                let named = ["aria-label", "aria-labelledby", "id", "title"].iter().any(|a| has_attr(t.attrs, a));
                let mut back = t.start.saturating_sub(500);
                while !text.is_char_boundary(back) {
                    back += 1;
                }
                let label_near = LABEL_NEAR.is_match(&text[back..t.start]);
                if needs && has_attr(t.attrs, "placeholder") && !named && !label_near && !spread {
                    out.add("label-missing", file, t.start, format!("<{}> has a placeholder but no label", t.name));
                }
            }
            "a" => {
                if HREF_DEAD.is_match(t.attrs) {
                    out.add("dead-link", file, t.start, "a link that goes nowhere");
                }
            }
            "button" if !t.closed => {
                // A button holding only an icon needs a name for people who cannot see the icon.
                if let Some(close) = text[t.end..].find("</button>").filter(|i| *i < 1200).map(|i| t.end + i) {
                    let inner = &text[t.end..close];
                    let inner_tags = tags(inner);
                    let mut words = String::new();
                    let mut at = 0;
                    for it in &inner_tags {
                        words.push_str(&inner[at.min(it.start)..it.start]);
                        at = it.end;
                    }
                    words.push_str(&inner[at.min(inner.len())..]);
                    let words: String = words.replace("</", "<").split('<').map(|p| p.split_once('>').map(|x| x.1).unwrap_or(p)).collect();
                    let icon = inner_tags.iter().any(|it| {
                        it.name == "svg" || it.name == "i" || it.name.ends_with("Icon") || (it.name.starts_with(|c: char| c.is_ascii_uppercase()) && it.closed && ATTR_NAME.captures_iter(it.attrs).all(|c| ICON_ATTRS.contains(&c[1].to_ascii_lowercase().as_str())))
                    });
                    let named = ["aria-label", "aria-labelledby", "title"].iter().any(|a| has_attr(t.attrs, a)) || inner.contains("sr-only") || inner.contains("isually");
                    if icon && words.trim().is_empty() && !named && !spread {
                        out.add("icon-button-no-name", file, t.start, "a button that holds only an icon has no name");
                    }
                }
            }
            "h1" => h1.push(t.start),
            "html" if file.html => {
                if !has_attr(t.attrs, "lang") {
                    out.add("no-lang", file, t.start, "<html> does not say what language the page is in");
                }
            }
            _ => {}
        }
        if TABINDEX.is_match(t.attrs) {
            out.add("tab-order", file, t.start, "a positive tabindex overrides the natural order");
        }
    }
    if h1.len() > 1 && file.html {
        out.add("many-h1", file, h1[1], format!("{} <h1> headings in one file", h1.len()));
    }
    if file.html && text.to_ascii_lowercase().contains("<head") && !text.contains("name=\"viewport\"") && !text.contains("name='viewport'") && !text.contains("name=viewport") {
        out.add("no-viewport", file, 0, "the page has no viewport setting, so phones show it shrunk");
    }
    for m in LOREM.find_iter(text) {
        out.add("filler-text", file, m.start(), "lorem ipsum filler text");
    }
    for m in EMPTY_PHRASE.find_iter(text) {
        out.add("empty-phrase", file, m.start(), format!("\"{}\" says nothing about this product", m.as_str()));
    }
    let mut last_line = 0;
    for (i, c) in text.char_indices() {
        if is_emoji(c) {
            let line = file.line(i);
            if line != last_line {
                out.add("emoji-icon", file, i, format!("an emoji ({c}) used in the interface"));
                last_line = line;
            }
        }
    }
}

const STYLE_EXT: &[&str] = &["css", "scss", "sass", "less", "styl", "pcss"];
const MARKUP_EXT: &[&str] = &["html", "htm", "jsx", "tsx", "vue", "svelte", "astro", "erb", "php", "hbs", "njk", "liquid", "twig", "mdx"];
const SCRIPT_EXT: &[&str] = &["js", "ts", "mjs", "cjs"];
const NATIVE_EXT: &[&str] = &["dart", "swift", "kt", "xaml"];
const SKIP_DIRS: &[&str] = &["node_modules", "dist", "build", "out", ".next", ".nuxt", ".svelte-kit", "vendor", "target", "coverage", ".git", "storybook-static"];
const MAX_FILES: usize = 600;
const MAX_BYTES: u64 = 300_000;

/// Checks a file or everything under a folder.
pub fn check(root: &Path, cwd: &Path) -> Report {
    let mut files = Vec::new();
    let mut native = false;
    let walk = ignore::WalkBuilder::new(root)
        .filter_entry(|e| !e.file_name().to_str().is_some_and(|n| SKIP_DIRS.contains(&n)))
        .build();
    for entry in walk.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        native |= NATIVE_EXT.contains(&ext.as_str());
        let (style, markup, script) = (STYLE_EXT.contains(&ext.as_str()), MARKUP_EXT.contains(&ext.as_str()), SCRIPT_EXT.contains(&ext.as_str()));
        if !(style || markup || script) || name.contains(".min.") || entry.metadata().map(|m| m.len() > MAX_BYTES).unwrap_or(true) {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(path) else { continue };
        if raw.trim().is_empty() || raw.lines().any(|l| l.len() > 5000) || (script && !raw.contains("className=") && !raw.contains("class=\"")) {
            continue;
        }
        let shown = crate::tools::display_path(cwd, path);
        files.push(File::new(shown, &raw, if style { Kind::Style } else { Kind::Markup }, ext == "html" || ext == "htm"));
        if files.len() >= MAX_FILES {
            break;
        }
    }
    let mut report = check_files(&files);
    report.native = native;
    report
}

/// Checks text given directly (used by tests): pairs of file name and contents.
#[cfg(test)]
pub fn check_text(given: &[(&str, &str)]) -> Report {
    let files: Vec<File> = given
        .iter()
        .map(|(name, raw)| {
            let ext = name.rsplit('.').next().unwrap_or("");
            File::new(name.to_string(), raw, if STYLE_EXT.contains(&ext) { Kind::Style } else { Kind::Markup }, ext == "html")
        })
        .collect();
    check_files(&files)
}

fn check_files(files: &[File]) -> Report {
    let mut vars: HashMap<String, String> = HashMap::new();
    let mut light_overrides: HashMap<String, String> = HashMap::new();
    for f in files {
        for c in VAR_DEF.captures_iter(&f.text) {
            vars.entry(c[1].to_string()).or_insert_with(|| c[2].trim().to_string());
        }
        if f.kind == Kind::Style {
            for b in blocks(&f.text, 0, f.text.len()) {
                let s = b.selector.to_ascii_lowercase();
                if s.contains("data-theme=\"light\"") || s.contains("data-theme='light'") {
                    for c in VAR_DEF.captures_iter(b.body) {
                        light_overrides.insert(c[1].to_string(), c[2].trim().to_string());
                    }
                }
            }
        }
    }
    let mut light_vars = vars.clone();
    light_vars.extend(light_overrides);
    let mut out = Out { findings: Vec::new() };
    let mut stats = Stats::default();
    for f in files {
        let len = f.text.len();
        line_rules(f, 0, len, &mut out, &mut stats);
        if f.kind == Kind::Style {
            block_rules(f, 0, len, &vars, &light_vars, &mut out);
            collect(f, 0, len, &mut stats);
        } else {
            for c in STYLE_BLOCK.captures_iter(&f.text) {
                let m = c.get(1).unwrap();
                block_rules(f, m.start(), m.end(), &vars, &light_vars, &mut out);
                collect(f, m.start(), m.end(), &mut stats);
            }
            markup_rules(f, &mut out);
            let mut seen_vh = false;
            for c in STRING.captures_iter(&f.text) {
                let m = c.get(1).or(c.get(2)).or(c.get(3)).unwrap();
                if m.as_str().contains('-') {
                    class_rules(f, m.as_str(), m.start(), &mut seen_vh, &mut out, &mut stats);
                }
            }
        }
        if stats.motion.is_none() {
            if let Some(m) = MOTION.find(&f.text) {
                stats.motion = Some((f.path.clone(), f.line(m.start())));
            }
        }
        if stats.hover.is_none() && f.kind == Kind::Style {
            if let Some(m) = HOVER.find(&f.text) {
                stats.hover = Some((f.path.clone(), f.line(m.start())));
            }
        }
        stats.reduced |= REDUCED.is_match(&f.text);
        stats.focus |= FOCUS.is_match(&f.text);
    }
    let list = |set: &BTreeSet<String>| set.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
    if let (Some((path, line)), false) = (&stats.motion, stats.reduced) {
        out.findings.push(Finding { rule: "no-reduced-motion", path: path.clone(), line: *line, what: "the project animates things but never checks whether the user asked for less motion".into() });
    }
    if let (Some((path, line)), false) = (&stats.hover, stats.focus) {
        out.findings.push(Finding { rule: "no-focus-style", path: path.clone(), line: *line, what: "there are hover styles but no focus style anywhere, so keyboard users cannot see where they are".into() });
    }
    if stats.families.len() > 3 {
        out.project("many-fonts", format!("{} font families are in use ({})", stats.families.len(), list(&stats.families)));
    }
    if stats.sizes.len() > 9 {
        out.project("many-sizes", format!("{} different font sizes are in use ({}...)", stats.sizes.len(), list(&stats.sizes)));
    }
    if stats.colours.len() > 12 {
        out.project("many-colours", format!("{} different colours are written straight into the styles instead of coming from tokens", stats.colours.len()));
    }
    if stats.off_scale.len() >= 6 {
        out.project("off-scale-spacing", format!("{} spacing values fit no scale ({})", stats.off_scale.len(), list(&stats.off_scale)));
    }
    if stats.radii.len() > 5 {
        out.project("many-radii", format!("{} different corner sizes are in use ({})", stats.radii.len(), list(&stats.radii)));
    }
    if stats.arbitrary.len() > 12 {
        out.project("many-arbitrary", format!("{} one-off sizes in square brackets ({}...)", stats.arbitrary.len(), list(&stats.arbitrary)));
    }
    if stats.important > 15 {
        out.project("important", format!("!important is used {} times", stats.important));
    }
    if stats.blur > 5 {
        out.project("blur-overuse", format!("a background blur is used {} times", stats.blur));
    }
    if stats.black.len() >= 3 {
        let (path, line) = &stats.black[0];
        out.findings.push(Finding { rule: "pure-black", path: path.clone(), line: *line, what: format!("pure black is used {} times", stats.black.len()) });
    }
    let mut findings = out.findings;
    findings.sort_by(|a, b| (rule(a.rule).0, a.rule, &a.path, a.line).cmp(&(rule(b.rule).0, b.rule, &b.path, b.line)));
    findings.dedup_by(|a, b| a.rule == b.rule && a.path == b.path && a.line == b.line);
    Report { files: files.len(), findings, native: false }
}

const PER_RULE: usize = 5;

/// The report as the model (or a person at the command line) reads it.
pub fn render(r: &Report) -> String {
    render_with_limit(r, false)
}

/// Same as [`render`], optionally listing every finding per rule without truncating to `PER_RULE`.
pub fn render_with_limit(r: &Report, all: bool) -> String {
    let native = if r.native { "\nNative app code was found (Flutter, SwiftUI, Compose or XAML). These rules read web markup and styles only, so check native screens by hand against the native-mobile or desktop part of the frontend-design skill." } else { "" };
    if r.files == 0 {
        return format!("Design check: no web styles or markup found here (looked for HTML, CSS, JSX, TSX, Vue, Svelte, Astro and templates).{native}");
    }
    let tail = "These rules cannot see the page. Still open it at phone width (390) and desktop width (1280) and look.";
    if r.findings.is_empty() {
        return format!("Design check: {} files, no rule broken.\n{tail}{native}", r.files);
    }
    let mut s = format!("Design check: {} files, {} findings.\n", r.files, r.findings.len());
    for (level, title) in [(Level::Must, "MUST FIX"), (Level::Should, "SHOULD FIX"), (Level::Consider, "CONSIDER")] {
        let of_level: Vec<&Finding> = r.findings.iter().filter(|f| rule(f.rule).0 == level).collect();
        if of_level.is_empty() {
            continue;
        }
        s.push_str(&format!("\n{title} ({})\n", of_level.len()));
        let mut i = 0;
        while i < of_level.len() {
            let name = of_level[i].rule;
            let same: Vec<&&Finding> = of_level[i..].iter().take_while(|f| f.rule == name).collect();
            s.push_str(&format!("[{name}] {}\n", rule(name).1));
            let limit = if all { same.len() } else { PER_RULE };
            for f in same.iter().take(limit) {
                if f.path.is_empty() {
                    s.push_str(&format!("  whole project: {}\n", f.what));
                } else {
                    s.push_str(&format!("  {}:{}  {}\n", f.path, f.line, f.what));
                }
            }
            if same.len() > limit {
                s.push_str(&format!("  ... and {} more like this\n", same.len() - limit));
            }
            i += same.len();
        }
    }
    s.push_str(&format!("\nFix every MUST FIX and SHOULD FIX, then run the check again. CONSIDER items are judgement calls: fix them unless the design needs them.\n{tail}{native}"));
    s
}

/// Machine-readable JSON summary of a design-check report.
pub fn render_json(r: &Report) -> serde_json::Value {
    let mut must = 0usize;
    let mut should = 0usize;
    let mut consider = 0usize;
    let items: Vec<serde_json::Value> = r
        .findings
        .iter()
        .map(|f| {
            let (lvl, advice) = rule(f.rule);
            let label = match lvl {
                Level::Must => { must += 1; "must" }
                Level::Should => { should += 1; "should" }
                Level::Consider => { consider += 1; "consider" }
            };
            serde_json::json!({
                "level": label,
                "rule": f.rule,
                "path": f.path,
                "line": f.line,
                "what": f.what,
                "advice": advice,
            })
        })
        .collect();
    serde_json::json!({
        "files": r.files,
        "native": r.native,
        "counts": { "must": must, "should": should, "consider": consider, "total": r.findings.len() },
        "ok": must == 0,
        "findings": items,
    })
}

/// Whether anything was found that must be fixed (the command line exits with an error then).
pub fn has_must(r: &Report) -> bool {
    r.findings.iter().any(|f| rule(f.rule).0 == Level::Must)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules_in(r: &Report) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = r.findings.iter().map(|f| f.rule).collect();
        v.dedup();
        v
    }

    #[test]
    fn colours_are_read_and_compared() {
        assert_eq!(parse_color("#fff"), Some(0xffffff));
        assert_eq!(parse_color("#1a2b3cff"), Some(0x1a2b3c));
        assert_eq!(parse_color("rgb(255, 0, 0)"), Some(0xff0000));
        assert_eq!(parse_color("rgb(255 0 0 / 50%)"), None);
        assert_eq!(parse_color("hsl(0 0% 100%)"), Some(0xffffff));
        assert_eq!(parse_color("hsl(120, 100%, 25%)"), Some(0x008000));
        assert_eq!(parse_color("oklch(100% 0 0)"), Some(0xffffff));
        assert_eq!(parse_color("white url(x.png)"), Some(0xffffff));
        assert_eq!(parse_color("linear-gradient(#fff, #000)"), None);
        assert!((contrast(0xffffff, 0x000000) - 21.0).abs() < 0.01);
        assert!((contrast(0x777777, 0xffffff) - 4.48).abs() < 0.02);
        // Variables are followed, including the "bare numbers" style that shadcn uses.
        let vars: HashMap<String, String> = [("--bg".to_string(), "0 0% 100%".to_string()), ("--ink".to_string(), "var(--deep)".to_string()), ("--deep".to_string(), "#111".to_string())].into();
        assert_eq!(parse_color(&resolve("hsl(var(--bg))", &vars)), Some(0xffffff));
        assert_eq!(parse_color(&resolve("var(--ink)", &vars)), Some(0x111111));
        assert_eq!(parse_color(&resolve("var(--missing, #222)", &vars)), Some(0x222222));
    }

    #[test]
    fn finds_what_is_wrong_in_styles() {
        let css = r#"
:root { --muted: #b0b0b0; --paper: #ffffff; }
/* .ghost { color: #fff; background: #fff } is only a comment */
.note { color: var(--muted); background: var(--paper); }
.hint { color: #767676; background-color: #fff; }
.soft { color: #8a8a8a; background: #fff; }
button:focus { outline: none; }
.card { width: 640px; transition: all .3s; }
@media (min-width: 900px) { .wide { width: 800px; } }
.panel { transition: height 200ms ease, opacity 200ms; font-size: 10px; }
.ok { transition: border-top-color 150ms, transform 150ms; }
.hero { background: linear-gradient(135deg, #7c3aed, #ec4899); height: 100vh; }
.title { background-clip: text; text-align: justify; z-index: 99999; }
@keyframes spin { to { transform: rotate(360deg) } }
"#;
        let r = check_text(&[("app.css", css)]);
        let found = rules_in(&r);
        for want in ["contrast-fail", "contrast-low", "focus-removed", "fixed-width", "transition-all", "layout-animation", "tiny-text", "stock-gradient", "viewport-height", "gradient-text", "justified-text", "z-index", "no-reduced-motion"] {
            assert!(found.contains(&want), "missing {want} in {found:?}");
        }
        // #767676 on white passes (4.54), the comment is ignored, the wide-screen width is allowed,
        // and border-top-color is not a layout property.
        let at = |name: &str| r.findings.iter().filter(|f| f.rule == name).map(|f| f.line).collect::<Vec<_>>();
        assert_eq!(at("contrast-fail"), vec![4]);
        assert_eq!(at("contrast-low"), vec![6]);
        assert_eq!(at("fixed-width"), vec![8]);
        assert_eq!(at("layout-animation"), vec![10]);
        assert_eq!(at("transition-all"), vec![8]);
    }

    #[test]
    fn finds_what_is_wrong_in_markup() {
        let tsx = r##"
export function Card({ onOpen }: { onOpen: () => void }) {
  const big = items.filter((a) => a.size < limit && a.count > 2);
  return (
    <div className="rounded-lg border-l-4 border-blue-500 bg-white p-4">
      <h1>Welcome to our platform</h1>
      <div className="fixed inset-0" onClick={onOpen} />
      <RingArt className="absolute w-[900px]" />
      <button onClick={onOpen}><RowName dim={dim} row={r} /></button>
      <button className={cn("rounded px-2 outline-none", danger ? "focus-visible:bg-red-50" : "focus-visible:bg-slate-100")} onClick={() => go(1)}>Go</button>
      <div className="focus-within:ring-2"><textarea className="focus:outline-none" aria-label="Message" /></div>

      <img src="/a.png" />
      <img src="/b.png" alt="" />
      <div onClick={() => onOpen()} className="text-gray-300 bg-white">Open</div>
      <button onClick={onOpen}><XIcon className="h-4 w-4" /></button>
      <button onClick={onOpen} aria-label="Close"><XIcon /></button>
      <button onClick={onOpen}><XIcon /> Close</button>
      <input type="email" placeholder="Email" className="outline-none text-[10px] text-[11px]" />
      <Field label="Author"><input className="input" placeholder="LessStrict Team" /></Field>
      <label>Name <input type="text" placeholder="Ada" className="focus:outline-none focus:ring-2" /></label>
      <a href="#">More</a>
      <p className="bg-gradient-to-r from-purple-500 to-pink-500 bg-clip-text text-transparent">🚀 Lorem ipsum</p>
      <p className="bg-slate-900 text-white dark:bg-white dark:text-slate-200 min-h-screen w-[600px] transition-all">x</p>
    </div>
  );
}
"##;
        let r = check_text(&[("Card.tsx", tsx)]);
        let found = rules_in(&r);
        for want in ["no-alt", "click-on-div", "icon-button-no-name", "focus-removed", "filler-text", "contrast-fail", "label-missing", "dead-link", "tiny-text", "small-text", "fixed-width", "stock-gradient", "transition-all", "gradient-text", "side-stripe", "viewport-height", "emoji-icon", "empty-phrase"] {
            assert!(found.contains(&want), "missing {want} in {found:?}");
        }
        let count = |name: &str| r.findings.iter().filter(|f| f.rule == name).count();
        // Only the image without alt, only the unnamed icon button, only the unlabelled field, only the real
        // stand-in button; a backdrop, hand-placed decoration and a field in a focus-showing wrapper are left alone.
        assert_eq!((count("no-alt"), count("icon-button-no-name"), count("label-missing"), count("focus-removed")), (1, 1, 1, 1));
        assert_eq!((count("click-on-div"), count("fixed-width"), count("many-h1")), (1, 1, 0));
        // gray-300 on white, and white-on-white... the dark pair: slate-200 on white.
        assert_eq!(count("contrast-fail"), 2);
        assert!(r.findings.iter().any(|f| f.rule == "contrast-fail" && f.what.contains("dark mode")));
    }

    #[test]
    fn a_page_without_the_basics_is_caught_and_a_sound_one_passes() {
        let bad = "<html><head><title>x</title><meta name=\"viewport\" content=\"width=device-width, user-scalable=no\"></head><body><p tabindex=\"3\">x</p></body></html>";
        let r = check_text(&[("index.html", bad)]);
        let found = rules_in(&r);
        assert!(found.contains(&"no-lang") && found.contains(&"zoom-blocked") && found.contains(&"tab-order"), "{found:?}");
        assert!(rules_in(&check_text(&[("bare.html", "<html lang=\"en\"><head><title>x</title></head><body></body></html>")])).contains(&"no-viewport"));
        assert!(has_must(&r));

        let good_html = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Ledger</title>
<style>
:root { --ink: #16181d; --paper: #fbfaf8; --accent: #1f5fd1; }
body { color: var(--ink); background: var(--paper); font-family: "Source Sans 3", system-ui, sans-serif; }
.button { color: #fff; background: var(--accent); padding: 12px 16px; border-radius: 8px; transition: background-color 150ms; }
.button:hover { background: #184ca8; }
.button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.sheet { width: 100%; max-width: 720px; }
</style></head>
<body>
<h1>Invoices due this week</h1>
<img src="chart.png" alt="Bar chart of invoices by day">
<label for="q">Search invoices</label> <input id="q" type="search" placeholder="Number or client">
<button class="button" type="button">Send reminders</button>
<button type="button" aria-label="Close"><svg viewBox="0 0 10 10"><path d="M0 0L10 10"/></svg></button>
<a href="/invoices">All invoices</a>
</body></html>"#;
        let r = check_text(&[("good.html", good_html)]);
        assert!(r.findings.is_empty(), "{:?}", r.findings);
        assert!(render(&r).contains("no rule broken"));
    }

    #[test]
    fn a_design_that_has_drifted_is_reported_once_for_the_project() {
        let mut css = String::new();
        for (i, size) in [11.5, 13.0, 14.0, 15.0, 17.0, 19.0, 21.0, 23.0, 27.0, 31.0, 37.0].iter().enumerate() {
            css.push_str(&format!(".t{i} {{ font-size: {size}px; padding: {}px; color: #{:02x}3344; border-radius: {}px; font-family: \"Face {}\", sans-serif; }}\n", 5 + i * 2, 16 + i * 20, 3 + i, i % 5));
        }
        let r = check_text(&[("drift.css", &css)]);
        let found = rules_in(&r);
        for want in ["many-sizes", "many-fonts", "off-scale-spacing", "many-radii"] {
            assert!(found.contains(&want), "missing {want} in {found:?}");
        }
        let text = render(&r);
        assert!(text.contains("whole project:") && text.contains("SHOULD FIX") && text.contains("CONSIDER"));
        // Many findings of one kind are cut short, with a count of the rest.
        let many: String = (0..9).map(|i| format!("<img src=\"{i}.png\">\n")).collect();
        let text = render(&check_text(&[("many.html", &many)]));
        assert!(text.contains("... and 4 more like this"), "{text}");
    }

    #[test]
    fn color_mix_and_delegated_focus_ring_are_not_false_positives() {
        assert_eq!(parse_color("color-mix(in srgb, #62d49e 12%, transparent)"), None);
        let css = r#"
            :root { --ok: #62d49e; --accent: #f09632; }
            .diff-add { color: var(--ok); background: color-mix(in srgb, var(--ok) 12%, transparent); }
            .card > .name:focus-visible { outline: none; }
            .card:has(> .name:focus-visible) { outline: 2px solid var(--accent); outline-offset: -2px; }
            .bad-focus:focus { outline: none; }
        "#;
        let r = check_text(&[("mix.css", css)]);
        assert!(!r.findings.iter().any(|f| f.rule == "contrast-fail"), "{:?}", r.findings);
        assert_eq!(r.findings.iter().filter(|f| f.rule == "focus-removed").count(), 1, "{:?}", r.findings);
        assert!(r.findings.iter().any(|f| f.rule == "focus-removed" && f.what.contains(".bad-focus")));
        let j = render_json(&r);
        assert_eq!(j["counts"]["must"].as_u64(), Some(1));
    }

    #[test]
    fn every_rule_has_advice() {
        for (name, _, fix) in RULES {
            assert!(fix.len() > 20, "{name}");
        }
        assert!(PALETTE.len() >= 22 && tw("gray", 400).is_some() && tw("slate", 950).is_some());
    }
}
