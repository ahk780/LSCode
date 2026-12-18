//! Text files as they are on disk. A file is read into ordinary text for the model and written back
//! in the encoding it came in, so a change to one line never rewrites the bytes of the others.
//!
//! Before this, every file was read as UTF-8 "with losses": a file in another encoding had each byte
//! it could not understand turned into the replacement character, and an edit then wrote that damage
//! back to disk, for the whole file. Files that are not UTF-8 are common on Windows: PowerShell's own
//! output files and many `.rc`, `.reg`, `.sln` and `.csv` files are UTF-16, and older sources are
//! Windows-1252.

/// How a file's text is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    /// UTF-8 with the three-byte mark at the start. The mark is not part of the text.
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// One byte per character (Western European Windows). Chosen when the bytes are not UTF-8 at all.
    Windows1252,
    /// UTF-8 with a few bytes that are not: each stray byte is carried as one private character
    /// (U+F780 + byte) and written back as that byte.
    Utf8Mixed,
}

impl Encoding {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 with BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
            Encoding::Windows1252 => "Windows-1252",
            Encoding::Utf8Mixed => "UTF-8 with stray bytes",
        }
    }
}

/// The characters Windows-1252 has at 0x80..0x9F. The five it leaves empty stand as the control
/// characters of the same number, so every byte comes back as itself.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// Where a stray byte is carried in a `Utf8Mixed` text.
const STRAY_BASE: u32 = 0xF780;

fn stray_char(byte: u8) -> char {
    char::from_u32(STRAY_BASE + byte as u32).unwrap_or('\u{FFFD}')
}

fn stray_byte(c: char) -> Option<u8> {
    let n = c as u32;
    (STRAY_BASE + 0x80..=STRAY_BASE + 0xFF).contains(&n).then(|| (n - STRAY_BASE) as u8)
}

/// Whether these first bytes of a file say it is not text. A UTF-16 file is full of zero bytes and is
/// text all the same, so its mark is looked for first.
pub(crate) fn is_binary(head: &[u8]) -> bool {
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    head.iter().take(8000).any(|b| *b == 0)
}

/// The text of a file and how it is stored. None for a file that is not text.
pub(crate) fn decode(bytes: &[u8]) -> Option<(String, Encoding)> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        if let Ok(text) = std::str::from_utf8(rest) {
            return Some((text.to_string(), Encoding::Utf8Bom));
        }
    }
    for (mark, enc) in [([0xFF, 0xFE], Encoding::Utf16Le), ([0xFE, 0xFF], Encoding::Utf16Be)] {
        if let Some(rest) = bytes.strip_prefix(&mark) {
            // An odd byte at the end cannot be put back: such a file is left alone as binary.
            if rest.len() % 2 != 0 {
                return None;
            }
            let units = rest.chunks_exact(2).map(|p| if enc == Encoding::Utf16Le { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) });
            // A lone surrogate cannot be put back either.
            let text: String = char::decode_utf16(units).collect::<Result<_, _>>().ok()?;
            return Some((text, enc));
        }
    }
    if is_binary(bytes) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some((text.to_string(), Encoding::Utf8)),
        Err(_) => Some(decode_not_utf8(bytes)),
    }
}

/// Bytes that are not valid UTF-8 as a whole. With real UTF-8 characters among them the file is
/// UTF-8 with a few stray bytes; with none it is a one-byte-per-character file.
fn decode_not_utf8(bytes: &[u8]) -> (String, Encoding) {
    let mut text = String::with_capacity(bytes.len() + 16);
    let mut strays: Vec<(usize, u8)> = Vec::new();
    let mut multibyte = false;
    let mut private = false;
    let mut rest = bytes;
    loop {
        match std::str::from_utf8(rest) {
            Ok(good) => {
                multibyte |= good.bytes().any(|b| b >= 0x80);
                private |= good.chars().any(|c| stray_byte(c).is_some());
                text.push_str(good);
                break;
            }
            Err(e) => {
                let (good, bad) = rest.split_at(e.valid_up_to());
                // Checked a moment ago by from_utf8 itself.
                let good = std::str::from_utf8(good).unwrap_or_default();
                multibyte |= good.bytes().any(|b| b >= 0x80);
                private |= good.chars().any(|c| stray_byte(c).is_some());
                text.push_str(good);
                let n = e.error_len().unwrap_or(bad.len()).max(1);
                for b in &bad[..n] {
                    strays.push((text.len(), *b));
                    text.push(stray_char(*b));
                }
                rest = &bad[n..];
            }
        }
    }
    // Real private characters of the same range would be written back as single bytes: read such a
    // file byte for byte instead.
    if multibyte && !private {
        return (text, Encoding::Utf8Mixed);
    }
    let text = bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9F => CP1252_HIGH[(b - 0x80) as usize],
            _ => b as char,
        })
        .collect();
    (text, Encoding::Windows1252)
}

/// The bytes to write for this text. Fails when the text has a character the encoding cannot hold.
pub(crate) fn encode(text: &str, enc: Encoding) -> Result<Vec<u8>, String> {
    match enc {
        Encoding::Utf8 => Ok(text.as_bytes().to_vec()),
        Encoding::Utf8Bom => {
            let mut out = Vec::with_capacity(text.len() + 3);
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(text.strip_prefix('\u{FEFF}').unwrap_or(text).as_bytes());
            Ok(out)
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let mut out = Vec::with_capacity(text.len() * 2 + 2);
            out.extend_from_slice(if enc == Encoding::Utf16Le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
            for unit in text.strip_prefix('\u{FEFF}').unwrap_or(text).encode_utf16() {
                out.extend_from_slice(&if enc == Encoding::Utf16Le { unit.to_le_bytes() } else { unit.to_be_bytes() });
            }
            Ok(out)
        }
        Encoding::Utf8Mixed => {
            let mut out = Vec::with_capacity(text.len());
            let mut buf = [0u8; 4];
            for c in text.chars() {
                match stray_byte(c) {
                    Some(b) => out.push(b),
                    None => out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes()),
                }
            }
            Ok(out)
        }
        Encoding::Windows1252 => {
            let mut out = Vec::with_capacity(text.len());
            for c in text.chars() {
                let n = c as u32;
                let byte = if n < 0x80 || (0xA0..=0xFF).contains(&n) {
                    n as u8
                } else if let Some(i) = CP1252_HIGH.iter().position(|h| *h == c) {
                    0x80 + i as u8
                } else {
                    return Err(format!(
                        "This file is stored as Windows-1252, which cannot hold the character {c:?} of the new text. Use characters the file's encoding has, or convert the file to UTF-8 first."
                    ));
                };
                out.push(byte);
            }
            Ok(out)
        }
    }
}

/// `new` with the line endings `old` uses. Only a text that has no Windows line endings of its own is
/// touched: the model writes `\n`, and a file that is all `\r\n` stays that way when it is rewritten.
pub(crate) fn keep_line_endings<'a>(old: &str, new: &'a str) -> std::borrow::Cow<'a, str> {
    if new.contains('\r') || !new.contains('\n') {
        return std::borrow::Cow::Borrowed(new);
    }
    let crlf = old.matches("\r\n").count();
    let all = old.bytes().filter(|b| *b == b'\n').count();
    // Every line break of the old file is \r\n (one stray \n in a large file does not change what it is).
    if crlf > 0 && crlf * 10 >= all * 9 {
        std::borrow::Cow::Owned(new.replace('\n', "\r\n"))
    } else {
        std::borrow::Cow::Borrowed(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(bytes: &[u8]) -> (String, Encoding) {
        let (text, enc) = decode(bytes).expect("text");
        assert_eq!(encode(&text, enc).unwrap(), bytes, "{} must come back byte for byte", enc.name());
        (text, enc)
    }

    #[test]
    fn every_kind_of_text_file_comes_back_byte_for_byte() {
        assert_eq!(round(b"plain\nascii\n"), ("plain\nascii\n".to_string(), Encoding::Utf8));
        assert_eq!(round("h\u{e9}llo \u{2713}\r\n".as_bytes()).1, Encoding::Utf8);
        // The mark is not part of the text the model sees, and is put back.
        let (text, enc) = round(b"\xEF\xBB\xBFfirst\r\nsecond\r\n");
        assert_eq!((text.as_str(), enc), ("first\r\nsecond\r\n", Encoding::Utf8Bom));
        // UTF-16, both byte orders, with a character outside the basic plane.
        let mut le = vec![0xFF, 0xFE];
        let mut be = vec![0xFE, 0xFF];
        for unit in "key = \"caf\u{e9}\" \u{1F600}\r\n".encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
            be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(round(&le), ("key = \"caf\u{e9}\" \u{1F600}\r\n".to_string(), Encoding::Utf16Le));
        assert_eq!(round(&be).1, Encoding::Utf16Be);
        // One byte per character: every one of the 256 bytes, except zero, which says "binary".
        let all: Vec<u8> = (1..=255u8).collect();
        let (text, enc) = round(&all);
        assert_eq!(enc, Encoding::Windows1252);
        assert_eq!(text.chars().count(), 255);
        assert_eq!(round(b"caf\xE9\nna\xEFve \x93quoted\x94\n").0, "caf\u{e9}\nna\u{ef}ve \u{201C}quoted\u{201D}\n");
    }

    #[test]
    fn stray_bytes_in_a_utf8_file_survive_and_the_rest_reads_as_written() {
        // A UTF-8 file with one byte from an older encoding in it: the good characters read as
        // themselves and the stray byte is written back unchanged.
        let bytes = b"ok \xE2\x9C\x93 fine\nbad \xE9 here\nend \xC3\xA9\n";
        let (text, enc) = round(bytes);
        assert_eq!(enc, Encoding::Utf8Mixed);
        assert!(text.starts_with("ok \u{2713} fine\nbad ") && text.ends_with(" here\nend \u{e9}\n"), "{text:?}");
        // A change elsewhere in the text leaves the stray byte alone, and new text goes in as UTF-8.
        let changed = text.replace("ok", "\u{e9}tat");
        assert_eq!(encode(&changed, enc).unwrap(), b"\xC3\xA9tat \xE2\x9C\x93 fine\nbad \xE9 here\nend \xC3\xA9\n");
        // A cut-off character at the very end is a stray byte too.
        assert_eq!(round(b"caf\xC3\xA9 and \xE2\x9C").1, Encoding::Utf8Mixed);
    }

    #[test]
    fn binary_files_and_broken_utf16_are_not_text() {
        assert!(decode(b"PK\x03\x04\x00\x00data").is_none());
        assert!(decode(&[0xFF, 0xFE, 0x41]).is_none(), "an odd number of bytes");
        assert!(decode(&[0xFF, 0xFE, 0x00, 0xD8]).is_none(), "half a character");
        assert!(is_binary(&[0, 1, 2]) && !is_binary(&[0xFF, 0xFE, 0x41, 0x00]) && !is_binary(b"text"));
        assert_eq!(decode(b"").unwrap(), (String::new(), Encoding::Utf8));
    }

    #[test]
    fn text_the_old_encoding_cannot_hold_is_refused() {
        let err = encode("caf\u{e9} \u{2713}\n", Encoding::Windows1252).unwrap_err();
        assert!(err.contains("Windows-1252") && err.contains('\u{2713}'), "{err}");
        assert_eq!(encode("na\u{ef}ve \u{20AC}\n", Encoding::Windows1252).unwrap(), b"na\xEFve \x80\n");
    }

    #[test]
    fn a_rewritten_file_keeps_its_line_endings() {
        assert_eq!(keep_line_endings("a\r\nb\r\n", "a\nb\nc\n"), "a\r\nb\r\nc\r\n");
        assert_eq!(keep_line_endings("a\nb\n", "a\nb\nc\n"), "a\nb\nc\n");
        // The new text decided for itself.
        assert_eq!(keep_line_endings("a\r\nb\r\n", "a\r\nb\n"), "a\r\nb\n");
        // Mostly \n with one \r\n is a \n file.
        assert_eq!(keep_line_endings("a\nb\nc\r\nd\n", "x\ny\n"), "x\ny\n");
        assert_eq!(keep_line_endings("", "x\ny\n"), "x\ny\n");
        assert_eq!(keep_line_endings("a\r\n", "one line"), "one line");
    }
}
