//! CommonMark §4.5 fenced code block tracking shared across the TUI renderer,
//! HTML export, messaging channel formatters/splitters, TTS cleaner, `@mention`
//! extractor, and patch/board fence unwrappers.
//!
//! Supports 3+ backtick (`` ``` ``, ```` ```` ````, ...) and 3+ tilde (`~~~`, `~~~~`, ...)
//! fences, enforces 0–3 leading spaces and no backticks in backtick info strings, and
//! recovers balanced nested `` ```lang ... ``` `` blocks inside `markdown`/`md`/`mdx`
//! fences when models forget to use a longer outer fence.

/// Parsed opening line of a CommonMark fenced code block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FenceOpen {
    /// Fence character: `` '`' `` or `'~'`.
    pub ch: char,
    /// Number of fence characters (`>= 3`).
    pub len: usize,
    /// First whitespace-delimited token of the info string, lowercased (e.g. `"rust"`, `"markdown"`).
    pub lang: String,
    /// Full trimmed info string (e.g. `"markdown"`, `"ts title=demo"`).
    pub info: String,
}

impl FenceOpen {
    /// Reconstructs the exact opening fence line (without trailing newline) for re-opening
    /// split chunks in messaging channels.
    pub fn header_line(&self) -> String {
        let mut s = String::with_capacity(self.len + self.info.len());
        for _ in 0..self.len {
            s.push(self.ch);
        }
        s.push_str(&self.info);
        s
    }

    /// Reconstructs a matching closing fence line (without trailing newline).
    pub fn closing_line(&self) -> String {
        std::iter::repeat_n(self.ch, self.len).collect()
    }
}

/// Result of feeding one line into [`FenceTracker`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FenceStep {
    /// This line opened a new outer fenced code block.
    Opened(FenceOpen),
    /// This line closed the currently open outer fenced code block.
    Closed(FenceOpen),
    /// This line belongs to the body of the currently open fenced code block.
    CodeLine,
    /// This line is outside any fenced code block.
    Outside,
}

/// True for Markdown-source code blocks that legitimately contain nested fenced code blocks.
pub(crate) fn is_markdown_lang(lang: &str) -> bool {
    matches!(
        lang.trim().to_ascii_lowercase().as_str(),
        "markdown" | "md" | "mdx" | "rmd" | "mkd"
    )
}

/// Strips 0..=3 leading ASCII spaces per CommonMark §4.5. Returns `None` when indented by 4+ spaces
/// or leading tab (which is indented code, not a fence).
fn strip_up_to_3_spaces(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
        if i > 3 {
            return None;
        }
    }
    if bytes.get(i) == Some(&b'\t') {
        return None;
    }
    Some(&line[i..])
}

/// Parses a CommonMark §4.5 opening code fence line.
///
/// Rules enforced:
/// - 0..=3 leading spaces (never 4+ spaces or tabs).
/// - 3 or more `` ` `` or 3 or more `~`.
/// - For backtick fences, the info string must NOT contain any `` ` `` (so inline code like
///   ```` ```foo``` ```` at the start of a paragraph never opens a fenced block).
pub(crate) fn parse_fence_open(line: &str) -> Option<FenceOpen> {
    let rest = strip_up_to_3_spaces(line.trim_end_matches(['\r', '\n']))?;
    let first = rest.as_bytes().first().copied()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let ch = first as char;
    let len = rest.bytes().take_while(|&b| b == first).count();
    if len < 3 {
        return None;
    }
    let info = rest[len..].trim_matches([' ', '\t']);
    if ch == '`' && info.contains('`') {
        return None;
    }
    let lang = info
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    Some(FenceOpen {
        ch,
        len,
        lang,
        info: info.to_string(),
    })
}

/// Returns `true` if `line` is a valid CommonMark §4.5 closing code fence for `(ch, min_len)`.
///
/// Rules enforced:
/// - 0..=3 leading spaces (4+ space indented fences never close an outer block).
/// - At least `min_len` repetitions of `ch`, followed only by optional spaces/tabs.
pub(crate) fn is_fence_close(line: &str, ch: char, min_len: usize) -> bool {
    let Some(rest) = strip_up_to_3_spaces(line.trim_end_matches(['\r', '\n'])) else {
        return false;
    };
    let target = ch as u8;
    let len = rest.bytes().take_while(|&b| b == target).count();
    if len < min_len {
        return false;
    }
    rest[len..].bytes().all(|b| b == b' ' || b == b'\t')
}

/// Returns `true` if `line` looks like a nested fenced code block opening (with a non-empty
/// language tag, e.g. `` ```bash ``) using the same fence character and length as an enclosing
/// `markdown` fence.
pub(crate) fn is_nested_md_code_open(line: &str, outer_ch: char, outer_len: usize) -> bool {
    parse_fence_open(line)
        .is_some_and(|f| f.ch == outer_ch && f.len == outer_len && !f.lang.is_empty())
}

/// Counts bare closing fence lines matching `(ch, min_len)` in `lines`.
pub(crate) fn count_closers(lines: &[&str], ch: char, min_len: usize) -> usize {
    lines.iter().filter(|l| is_fence_close(l, ch, min_len)).count()
}

/// Stateful CommonMark fenced code block tracker.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct FenceTracker {
    open: Option<FenceOpen>,
    inner_depth: usize,
}

impl FenceTracker {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn open_fence(&self) -> Option<&FenceOpen> {
        self.open.as_ref()
    }

    pub fn lang(&self) -> &str {
        self.open.as_ref().map(|f| f.lang.as_str()).unwrap_or("")
    }

    pub fn is_markdown_open(&self) -> bool {
        self.open.as_ref().is_some_and(|f| is_markdown_lang(&f.lang))
    }

    /// Feeds one line and advances tracker state.
    ///
    /// Pass `remaining = Some(&lines[next_idx..])` when the rest of the document is available so
    /// nested `` ```lang ... ``` `` blocks inside a `` ```markdown `` fence only pair when enough
    /// closing fences remain to close both the inner block(s) and the outer markdown block.
    pub fn feed_line(&mut self, line: &str, remaining: Option<&[&str]>) -> FenceStep {
        let Some(outer) = self.open.clone() else {
            if let Some(f) = parse_fence_open(line) {
                self.open = Some(f.clone());
                self.inner_depth = 0;
                return FenceStep::Opened(f);
            }
            return FenceStep::Outside;
        };

        if is_markdown_lang(&outer.lang) && is_nested_md_code_open(line, outer.ch, outer.len) {
            let can_nest = match remaining {
                Some(rest) => count_closers(rest, outer.ch, outer.len) >= self.inner_depth + 2,
                None => true,
            };
            if can_nest {
                self.inner_depth += 1;
            }
            return FenceStep::CodeLine;
        }

        if is_fence_close(line, outer.ch, outer.len) {
            if self.inner_depth > 0 {
                self.inner_depth -= 1;
                return FenceStep::CodeLine;
            }
            self.open = None;
            return FenceStep::Closed(outer);
        }

        FenceStep::CodeLine
    }
}

/// Returns a backtick fence strictly longer than any backtick run in `content` (at least `"```"`),
/// so wrapping arbitrary Markdown or source files never collides with inner code fences.
pub(crate) fn fence_for(content: &str) -> String {
    let mut max_run = 0usize;
    let mut cur = 0usize;
    for b in content.bytes() {
        if b == b'`' {
            cur += 1;
            if cur > max_run {
                max_run = cur;
            }
        } else {
            cur = 0;
        }
    }
    "`".repeat((max_run + 1).max(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commonmark_fences_and_rejects_invalid_ones() {
        // Valid 3+ backticks and tildes, 0..=3 leading spaces.
        assert_eq!(
            parse_fence_open("```rust"),
            Some(FenceOpen { ch: '`', len: 3, lang: "rust".into(), info: "rust".into() })
        );
        assert_eq!(
            parse_fence_open("   ````markdown  "),
            Some(FenceOpen { ch: '`', len: 4, lang: "markdown".into(), info: "markdown".into() })
        );
        assert_eq!(
            parse_fence_open("~~~yaml title=cfg"),
            Some(FenceOpen { ch: '~', len: 3, lang: "yaml".into(), info: "yaml title=cfg".into() })
        );

        // Invalid: 4+ leading spaces, tabs, <3 chars, backtick inside backtick info string.
        assert!(parse_fence_open("    ```rust").is_none());
        assert!(parse_fence_open("\t```rust").is_none());
        assert!(parse_fence_open("``rust").is_none());
        assert!(parse_fence_open("```foo```").is_none());
        assert!(parse_fence_open("```bash``` inline code").is_none());

        // Tilde info string CAN contain backticks per CommonMark §4.5.
        assert!(parse_fence_open("~~~`foo`").is_some());

        // Closing fence checks.
        assert!(is_fence_close("```", '`', 3));
        assert!(is_fence_close("````   ", '`', 4));
        assert!(is_fence_close("   `````", '`', 4));
        assert!(!is_fence_close("```", '`', 4));
        assert!(!is_fence_close("```bash", '`', 3));
        assert!(!is_fence_close("    ```", '`', 3));
        assert!(!is_fence_close("~~~", '`', 3));
        assert!(is_fence_close("~~~~", '~', 3));
    }

    #[test]
    fn tracker_handles_four_backticks_tildes_and_nested_markdown_recovery() {
        // 1. Standard CommonMark 4-backtick outer fence containing 3-backtick inner fences.
        let doc4 = [
            "````markdown",
            "Intro",
            "```bash",
            "echo hi",
            "```",
            "Outro",
            "````",
            "After",
        ];
        let mut tr = FenceTracker::default();
        let steps: Vec<FenceStep> = (0..doc4.len())
            .map(|i| tr.feed_line(doc4[i], Some(&doc4[i + 1..])))
            .collect();
        assert!(matches!(steps[0], FenceStep::Opened(ref f) if f.len == 4 && f.lang == "markdown"));
        assert!(steps[1..6].iter().all(|s| *s == FenceStep::CodeLine));
        assert!(matches!(steps[6], FenceStep::Closed(ref f) if f.len == 4));
        assert_eq!(steps[7], FenceStep::Outside);

        // 2. Broken 3-backtick markdown fence containing balanced ```bash and ```powershell blocks.
        let doc3_nested = [
            "```markdown",
            "Intro",
            "```bash",
            "curl x | sh",
            "```",
            "Middle",
            "```powershell",
            "irm x | iex",
            "```",
            "Outro",
            "```",
            "After",
        ];
        let mut tr = FenceTracker::default();
        let steps: Vec<FenceStep> = (0..doc3_nested.len())
            .map(|i| tr.feed_line(doc3_nested[i], Some(&doc3_nested[i + 1..])))
            .collect();
        assert!(matches!(steps[0], FenceStep::Opened(_)));
        assert!(steps[1..10].iter().all(|s| *s == FenceStep::CodeLine), "{steps:?}");
        assert!(matches!(steps[10], FenceStep::Closed(_)));
        assert_eq!(steps[11], FenceStep::Outside);

        // 3. Intentionally unclosed inner ```bash example with ONLY ONE closing ``` still closes cleanly!
        let doc3_single_close = [
            "```markdown",
            "Start with:",
            "```bash",
            "```",
            "Normal prose after.",
        ];
        let mut tr = FenceTracker::default();
        let steps: Vec<FenceStep> = (0..doc3_single_close.len())
            .map(|i| tr.feed_line(doc3_single_close[i], Some(&doc3_single_close[i + 1..])))
            .collect();
        assert!(matches!(steps[0], FenceStep::Opened(_)));
        assert_eq!(steps[1], FenceStep::CodeLine);
        assert_eq!(steps[2], FenceStep::CodeLine);
        assert!(matches!(steps[3], FenceStep::Closed(_)), "{steps:?}");
        assert_eq!(steps[4], FenceStep::Outside);
    }

    #[test]
    fn fence_for_picks_safe_outer_fence_length() {
        assert_eq!(fence_for("plain text"), "```");
        assert_eq!(fence_for("has `inline` and ``double``"), "```");
        assert_eq!(fence_for("```bash\necho 1\n```"), "````");
        assert_eq!(fence_for("````markdown\n```bash\n```\n````"), "`````");
    }
}
