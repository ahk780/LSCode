//! Turns the model's Markdown into wrapped, styled terminal lines.
//!
//! It covers what coding answers actually use: headings, lists, tables, code blocks, inline code,
//! bold, italics and quotes. Anything else is shown as plain text rather than guessed at.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::theme;

/// Splits styled text into lines no wider than `width`, breaking at spaces where it can.
/// Slices words directly from each span and coalesces adjacent same-style runs to minimize allocations.
pub fn wrap_spans(spans: Vec<Span<'static>>, width: usize, first_indent: &str, rest_indent: &str, indent_style: Style) -> Vec<Line<'static>> {
    let width = width.max(8);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut cur: Vec<Span<'static>> = vec![Span::styled(first_indent.to_string(), indent_style)];
    let mut cur_w = first_indent.width();
    let rest_w = rest_indent.width();
    let mut line_has_text = false;

    let new_line = |cur: &mut Vec<Span<'static>>, cur_w: &mut usize, lines: &mut Vec<Line<'static>>| {
        lines.push(Line::from(std::mem::take(cur)));
        cur.push(Span::styled(rest_indent.to_string(), indent_style));
        *cur_w = rest_w;
    };

    // Append text to the last non-indent span when styles match, avoiding one Span allocation per word.
    let push_run = |cur: &mut Vec<Span<'static>>, piece: &str, style: Style| {
        if piece.is_empty() {
            return;
        }
        if cur.len() > 1 {
            if let Some(last) = cur.last_mut() {
                if last.style == style {
                    last.content.to_mut().push_str(piece);
                    return;
                }
            }
        }
        cur.push(Span::styled(piece.to_string(), style));
    };

    for span in spans {
        let style = span.style;
        let text = span.content.as_ref();
        // Words keep the spaces that follow them, so a break never starts a line with a space.
        let mut word_start = 0usize;
        let mut in_space = false;
        let mut idx = 0usize;
        let bytes = text.as_bytes();
        while idx <= bytes.len() {
            let split = if idx == bytes.len() {
                word_start < idx
            } else if bytes[idx] == b' ' {
                in_space = true;
                false
            } else if in_space {
                in_space = false;
                true
            } else {
                false
            };
            if split {
                let word = &text[word_start..idx];
                word_start = idx;
                let ww = word.trim_end_matches(' ').width();
                if cur_w + ww > width && line_has_text {
                    new_line(&mut cur, &mut cur_w, &mut lines);
                }
                if ww > width.saturating_sub(cur_w) {
                    // A single word longer than the line (a path, a URL): cut it by characters.
                    let mut piece_start = 0usize;
                    for (ci, ch) in word.char_indices() {
                        let cw = ch.width().unwrap_or(0);
                        if cur_w + cw > width {
                            push_run(&mut cur, &word[piece_start..ci], style);
                            piece_start = ci;
                            new_line(&mut cur, &mut cur_w, &mut lines);
                        }
                        cur_w += cw;
                    }
                    push_run(&mut cur, &word[piece_start..], style);
                    line_has_text = true;
                } else {
                    cur_w += word.width();
                    push_run(&mut cur, word, style);
                    line_has_text = true;
                }
                if idx == bytes.len() {
                    break;
                }
            }
            if idx == bytes.len() {
                break;
            }
            idx += 1;
        }
    }
    lines.push(Line::from(cur));
    lines
}

/// Cuts a line of code to the width without reflowing it; the rest continues on the next line.
fn hard_wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(4);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut w = 0;
    for ch in text.chars() {
        let ch = if ch == '\t' { ' ' } else { ch };
        let cw = ch.width().unwrap_or(0);
        if w + cw > width {
            out.push(std::mem::take(&mut cur));
            w = 0;
        }
        cur.push(ch);
        w += cw;
    }
    out.push(cur);
    out
}

fn decode_percent_tui(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (
            bytes[i],
            bytes
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok()),
        ) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn pretty_file_uri(target: &str) -> Option<String> {
    let t = target.trim().trim_start_matches('<').trim_end_matches('>').trim();
    if !t.to_ascii_lowercase().starts_with("file://") {
        return None;
    }
    let rest = &t[7..];
    let without_frag = rest.split_once('#').map(|(a, _)| a).unwrap_or(rest);
    let without_query = without_frag.split_once('?').map(|(a, _)| a).unwrap_or(without_frag);
    let mut decoded = decode_percent_tui(without_query);
    if let Some(after) = decoded.strip_prefix("localhost/").or_else(|| decoded.strip_prefix("LOCALHOST/")) {
        decoded = if after.as_bytes().get(1) == Some(&b':') { after.to_string() } else { format!("/{after}") };
    } else if let Some(after) = decoded.strip_prefix('/') {
        if after.as_bytes().len() >= 3 && after.as_bytes()[0].is_ascii_alphabetic() && after.as_bytes()[1] == b':' {
            decoded = after.to_string();
        }
    }
    #[cfg(windows)]
    {
        if decoded.as_bytes().len() >= 3 && decoded.as_bytes()[0].is_ascii_alphabetic() && decoded.as_bytes()[1] == b':' {
            decoded = decoded.replace('/', "\\");
        }
    }
    (!decoded.is_empty()).then_some(decoded)
}

/// Parses `[label](target)` or `![label](target)` starting at `chars[start]`, returning `(label, target, next_idx)`.
fn parse_md_link(chars: &[char], start: usize) -> Option<(String, String, usize)> {
    let bracket = if chars.get(start) == Some(&'!') && chars.get(start + 1) == Some(&'[') {
        start + 1
    } else if chars.get(start) == Some(&'[') {
        start
    } else {
        return None;
    };
    let close_bracket = (bracket + 1..chars.len()).find(|&j| chars[j] == ']')?;
    if chars.get(close_bracket + 1) != Some(&'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut close_paren = None;
    for j in (close_bracket + 2)..chars.len() {
        match chars[j] {
            '(' => depth += 1,
            ')' if depth == 0 => {
                close_paren = Some(j);
                break;
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    let close_paren = close_paren?;
    let label: String = chars[bracket + 1..close_bracket].iter().collect();
    let target: String = chars[close_bracket + 2..close_paren].iter().collect();
    if target.trim().is_empty() {
        return None;
    }
    Some((label, target.trim().to_string(), close_paren + 1))
}

/// `**bold**`, `` `code` `` (including multi-backtick spans), `*italic*`, `_italic_`, `~~strike~~`, and Markdown links inside one line of text.
fn inline(text: &str, base: Style) -> Vec<Span<'static>> {
    // Fast path for lines with no inline Markdown delimiters (~80% of lines).
    if !text.contains(['`', '*', '_', '~', '[']) {
        return if text.is_empty() { Vec::new() } else { vec![Span::styled(text.to_string(), base)] };
    }
    let mut spans = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut buf = String::new();
    let mut i = 0;
    let mut bold = false;
    let style_of = |bold: bool| if bold { base.add_modifier(Modifier::BOLD) } else { base };
    while i < chars.len() {
        if chars[i] == '[' || (chars[i] == '!' && chars.get(i + 1) == Some(&'[')) {
            if let Some((label, target, next_i)) = parse_md_link(&chars, i) {
                if let Some(local_path) = pretty_file_uri(&target) {
                    if !buf.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut buf), style_of(bold)));
                    }
                    let shown = if label.trim().is_empty() {
                        local_path.rsplit(['/', '\\']).next().unwrap_or(&local_path).to_string()
                    } else {
                        label
                    };
                    spans.push(Span::styled(shown, theme::accent().add_modifier(Modifier::BOLD)));
                    spans.push(Span::styled(" · ".to_string(), theme::dim()));
                    spans.push(Span::styled(local_path, theme::code_inline()));
                    i = next_i;
                    continue;
                } else if target.starts_with("https://") || target.starts_with("http://") {
                    if !buf.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut buf), style_of(bold)));
                    }
                    let shown = if label.trim().is_empty() { target.clone() } else { label };
                    spans.push(Span::styled(shown.clone(), style_of(bold).add_modifier(Modifier::UNDERLINED)));
                    if shown != target {
                        spans.push(Span::styled(format!(" ({target})"), theme::dim()));
                    }
                    i = next_i;
                    continue;
                }
            }
        }
        if chars[i] == '`' {
            // CommonMark §6.1: match a closing backtick run of the exact same length `run`.
            let run = chars[i..].iter().take_while(|c| **c == '`').count();
            let mut j = i + run;
            let mut found = None;
            while j < chars.len() {
                if chars[j] == '`' {
                    let close_run = chars[j..].iter().take_while(|c| **c == '`').count();
                    if close_run == run {
                        found = Some(j);
                        break;
                    }
                    j += close_run;
                } else {
                    j += 1;
                }
            }
            if let Some(end) = found {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), style_of(bold)));
                }
                let mut code: String = chars[i + run..end].iter().collect();
                // CommonMark §6.1: strip one matching leading & trailing space if content is not all spaces.
                if code.len() >= 2 && code.starts_with(' ') && code.ends_with(' ') && code.chars().any(|c| c != ' ') {
                    code = code[1..code.len() - 1].to_string();
                }
                spans.push(Span::styled(code, theme::code_inline()));
                i = end + run;
                continue;
            }
            for _ in 0..run {
                buf.push('`');
            }
            i += run;
            continue;
        }
        if chars[i] == '~' && chars.get(i + 1) == Some(&'~') {
            let close = (i + 2..chars.len().saturating_sub(1)).find(|&j| chars[j] == '~' && chars[j + 1] == '~');
            if let Some(j) = close && j > i + 2 {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), style_of(bold)));
                }
                let struck: String = chars[i + 2..j].iter().collect();
                spans.push(Span::styled(struck, style_of(bold).add_modifier(Modifier::CROSSED_OUT)));
                i = j + 2;
                continue;
            }
        }
        if chars[i] == '*' && chars.get(i + 1) == Some(&'*') {
            // Only treat ** as bold when it closes later on the same line.
            let closes = bold || chars[i + 2..].windows(2).any(|w| w == ['*', '*']);
            if closes {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), style_of(bold)));
                }
                bold = !bold;
                i += 2;
                continue;
            }
        }
        // *italic* or _italic_: the mark touches the words on the inside and not on the outside, so "2 * 3" and "foo_bar_baz" stay untouched.
        if (chars[i] == '*' || chars[i] == '_')
            && chars.get(i + 1).is_some_and(|c| !c.is_whitespace() && *c != chars[i])
            && (i == 0 || !chars[i - 1].is_alphanumeric())
        {
            let mark = chars[i];
            let close = (i + 2..chars.len()).find(|j| {
                chars[*j] == mark
                    && !chars[*j - 1].is_whitespace()
                    && chars.get(*j + 1) != Some(&mark)
                    && !chars.get(*j + 1).is_some_and(|c| c.is_alphanumeric())
            });
            if let Some(j) = close {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), style_of(bold)));
                }
                spans.push(Span::styled(chars[i + 1..j].iter().collect::<String>(), style_of(bold).add_modifier(Modifier::ITALIC)));
                i = j + 1;
                continue;
            }
        }
        buf.push(chars[i]);
        i += 1;
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, style_of(bold)));
    }
    spans
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Centre,
    Right,
}

/// The cells of one table row. A `|` inside `code` or written as `\|` does not split a cell.
fn cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let code_aware = t.matches('`').count() % 2 == 0;
    let (mut out, mut cur, mut in_code) = (Vec::new(), String::new(), false);
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cur.push('|');
                chars.next();
            }
            '`' if code_aware => {
                in_code = !in_code;
                cur.push(c);
            }
            '|' if !in_code => out.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// The line under a table's heading (`|---|:--:|--:|`), as the alignment of each column.
fn separator(line: &str) -> Option<Vec<Align>> {
    if !line.contains('-') || !line.contains('|') && !line.trim().starts_with(':') {
        return None;
    }
    let parts = cells(line);
    let ok = !parts.is_empty() && parts.iter().all(|p| !p.is_empty() && p.contains('-') && p.chars().all(|c| c == '-' || c == ':'));
    ok.then(|| parts.iter().map(|p| match (p.starts_with(':'), p.ends_with(':')) {
        (true, true) => Align::Centre,
        (false, true) => Align::Right,
        _ => Align::Left,
    }).collect())
}

fn spans_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

/// One cell wrapped to its column, each line without the spaces left at its end by wrapping.
fn wrap_cell(spans: Vec<Span<'static>>, width: usize) -> Vec<Vec<Span<'static>>> {
    wrap_spans(spans, width, "", "", Style::default())
        .into_iter()
        .map(|l| {
            let mut spans = l.spans;
            while let Some(last) = spans.last_mut() {
                let kept = last.content.trim_end_matches(' ').to_string();
                if kept.is_empty() {
                    spans.pop();
                } else {
                    last.content = kept.into();
                    break;
                }
            }
            spans
        })
        .collect()
}

/// How wide each column may be. Narrow columns keep their width; the wide ones share what is left.
/// None when a column would become too narrow to read, and the rows are better shown one under another.
fn fit(natural: &[usize], avail: usize) -> Option<Vec<usize>> {
    if natural.iter().sum::<usize>() <= avail {
        return Some(natural.to_vec());
    }
    let mut order: Vec<usize> = (0..natural.len()).collect();
    order.sort_by_key(|c| natural[*c]);
    let mut widths = vec![0; natural.len()];
    let mut left = avail;
    for (done, c) in order.iter().enumerate() {
        let share = left / (natural.len() - done);
        widths[*c] = natural[*c].min(share);
        if widths[*c] < natural[*c] && widths[*c] < 12 {
            return None;
        }
        left -= widths[*c];
    }
    Some(widths)
}

/// A table. Drawn as a grid with text wrapped inside its cells when the window is wide enough for
/// that to stay readable; otherwise each row is shown as a short block of "heading: value" lines.
fn table(header: &[String], aligns: &[Align], rows: &[Vec<String>], width: usize) -> Vec<Line<'static>> {
    let n = header.len();
    let plain = Style::default();
    let bold = plain.add_modifier(Modifier::BOLD);
    // A row with too many cells keeps the extra text in its last column; one with too few gets blanks.
    let text_of = |row: &Vec<String>, c: usize| if c + 1 == n && row.len() > n { row[c..].join(" | ") } else { row.get(c).cloned().unwrap_or_default() };
    let head: Vec<Vec<Span<'static>>> = header.iter().map(|h| inline(h, bold)).collect();
    let body: Vec<Vec<Vec<Span<'static>>>> = rows.iter().map(|r| (0..n).map(|c| inline(&text_of(r, c), plain)).collect()).collect();
    let natural: Vec<usize> = (0..n).map(|c| body.iter().map(|r| spans_width(&r[c])).chain([spans_width(&head[c])]).max().unwrap_or(1).max(1)).collect();
    let edge = theme::faint();

    let grid = fit(&natural, width.saturating_sub(3 * n + 1)).and_then(|widths| {
        let shrunk = widths != natural;
        let wrapped: Vec<Vec<Vec<Vec<Span<'static>>>>> = [&head].into_iter().chain(body.iter()).map(|r| (0..n).map(|c| wrap_cell(r[c].clone(), widths[c])).collect()).collect();
        let tallest = wrapped.iter().flat_map(|r| r.iter().map(|c| c.len())).max().unwrap_or(1);
        // Cells squeezed into tall thin strips are harder to read than a list.
        (!(shrunk && tallest > 8)).then_some((widths, wrapped, tallest))
    });

    let Some((widths, wrapped, tallest)) = grid else {
        // One block per row: the headings down the left, the values beside them.
        let label_w = head.iter().map(|h| spans_width(h)).max().unwrap_or(1).min(26).min(width * 2 / 5).max(4);
        let col_labels: Vec<String> = (0..n)
            .map(|c| {
                let raw: String = head[c].iter().map(|s| s.content.as_ref()).collect();
                let label: String = raw.chars().take(label_w).collect();
                format!("{label}{}  ", " ".repeat(label_w.saturating_sub(label.width())))
            })
            .collect();
        let rest = " ".repeat(label_w + 2);
        let rule_line = "─".repeat(width.min(40));
        let mut out = Vec::new();
        for (r, row) in body.iter().enumerate() {
            out.push(Line::from(Span::styled(rule_line.clone(), edge)));
            for c in 0..n {
                if spans_width(&row[c]) == 0 {
                    continue;
                }
                let value = if c == 0 { row[c].iter().cloned().map(|s| s.patch_style(bold)).collect() } else { row[c].clone() };
                out.extend(wrap_spans(value, width, &col_labels[c], &rest, theme::dim()));
            }
            if r + 1 == body.len() {
                out.push(Line::from(Span::styled(rule_line.clone(), edge)));
            }
        }
        return out;
    };

    let rule = |left: &str, mid: &str, right: &str| {
        let inner: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
        Line::from(Span::styled(format!("{left}{}{right}", inner.join(mid)), edge))
    };
    let mut out = vec![rule("┌", "┬", "┐")];
    for (r, row) in wrapped.iter().enumerate() {
        let height = row.iter().map(|c| c.len()).max().unwrap_or(1);
        for l in 0..height {
            let mut spans = vec![Span::styled("│ ", edge)];
            for c in 0..n {
                let content = row[c].get(l).cloned().unwrap_or_default();
                let gap = widths[c].saturating_sub(spans_width(&content));
                let before = match aligns.get(c).copied().unwrap_or(Align::Left) {
                    Align::Left => 0,
                    Align::Centre => gap / 2,
                    Align::Right => gap,
                };
                spans.push(Span::raw(" ".repeat(before)));
                spans.extend(content);
                spans.push(Span::raw(" ".repeat(gap - before)));
                spans.push(Span::styled(if c + 1 == n { " │" } else { " │ " }, edge));
            }
            out.push(Line::from(spans));
        }
        // A line under the heading always; between rows only when cells run over several lines.
        if r + 1 < wrapped.len() && (r == 0 || tallest > 1) {
            out.push(rule("├", "┼", "┤"));
        }
    }
    out.push(rule("└", "┴", "┘"));
    out
}

/// What a line of a unified diff is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiffLine {
    /// A file's "--- name" or "+++ name" heading.
    File,
    /// An "@@ -a,b +c,d @@" hunk heading.
    Hunk,
    Add,
    Del,
    /// An unchanged line, "\ No newline at end of file", or a line between files ("diff --git", "index ...").
    Other,
}

/// Reads a unified diff a line at a time. A file's "--- name" and "+++ name" headings come only before its
/// first "@@" hunk (GNU diffutils, "Detailed Description of Unified Format"); inside a hunk the first
/// character alone decides, so a removed "-- note" (written "--- note"), a removed "---" fence or an added
/// "++i;" is a change like any other. A hunk ends once the lines counted in its "@@" heading have come, or
/// at the next "@@" or "diff" line. The desktop app reads diffs the same way (`readDiff` in app.js).
#[derive(Clone, Default)]
pub(super) struct DiffReader {
    /// The old and new lines still to come in this hunk (`u64::MAX` when its heading gives no counts);
    /// `None` outside a hunk.
    left: Option<(u64, u64)>,
}

impl DiffReader {
    pub(super) fn read(&mut self, line: &str) -> DiffLine {
        let kind = if line.starts_with("@@") {
            self.left = Some(hunk_counts(line).unwrap_or((u64::MAX, u64::MAX)));
            DiffLine::Hunk
        } else if line.starts_with("diff ") {
            self.left = None;
            DiffLine::Other
        } else if let Some((old, new)) = &mut self.left {
            match line.as_bytes().first() {
                Some(b'+') => {
                    *new = new.saturating_sub(1);
                    DiffLine::Add
                }
                Some(b'-') => {
                    *old = old.saturating_sub(1);
                    DiffLine::Del
                }
                Some(b'\\') => DiffLine::Other,
                _ => {
                    *old = old.saturating_sub(1);
                    *new = new.saturating_sub(1);
                    DiffLine::Other
                }
            }
        } else if ["--- ", "+++ ", "---\t", "+++\t"].iter().any(|head| line.starts_with(head)) {
            DiffLine::File
        } else if line.starts_with('+') {
            DiffLine::Add
        } else if line.starts_with('-') {
            DiffLine::Del
        } else {
            DiffLine::Other
        };
        if self.left == Some((0, 0)) {
            self.left = None;
        }
        kind
    }
}

/// The old and new line counts of an "@@ -a,b +c,d @@" heading; a count that is left out is 1.
fn hunk_counts(line: &str) -> Option<(u64, u64)> {
    let mut parts = line.strip_prefix("@@ ")?.split(' ');
    let mut count = |sign: char| -> Option<u64> {
        let range = parts.next()?.strip_prefix(sign)?;
        let (start, n) = range.split_once(',').unwrap_or((range, "1"));
        start.parse::<u64>().ok()?;
        n.parse().ok()
    };
    let old = count('-')?;
    let new = count('+')?;
    parts.next().is_some_and(|end| end.starts_with("@@")).then_some((old, new))
}

fn diff_line_style(kind: DiffLine) -> Style {
    match kind {
        DiffLine::File | DiffLine::Hunk => theme::diff_hunk(),
        DiffLine::Add => theme::diff_add(),
        DiffLine::Del => theme::diff_del(),
        DiffLine::Other => theme::code_block(),
    }
}

/// Lightweight, zero-dependency syntax highlighting for fenced code lines in the terminal.
/// Uses the existing theme palette so TrueColor, 256-color, 16-color and plain terminals all stay readable.
/// A fenced diff is not coloured here but by `DiffReader`, which needs the lines before it.
fn highlight_code_line(line: &str, lang: &str) -> Vec<Span<'static>> {
    let l = lang.trim().to_ascii_lowercase();
    if matches!(l.as_str(), "text" | "txt" | "plain" | "plaintext" | "raw" | "csv" | "tsv" | "log" | "output" | "console") {
        return vec![Span::styled(line.to_string(), theme::code_block())];
    }
    if crate::markdown_fence::is_markdown_lang(&l) {
        let t = line.trim_start();
        let style = if t.starts_with('#') && t.trim_start_matches('#').starts_with(' ') {
            theme::heading()
        } else if t.starts_with("```") || t.starts_with("~~~") || t.starts_with('>') {
            theme::dim()
        } else {
            theme::code_block()
        };
        return vec![Span::styled(line.to_string(), style)];
    }
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut i = 0usize;
    let mut plain_start = 0usize;

    let flush = |out: &mut Vec<Span<'static>>, start: usize, end: usize| {
        if end > start {
            out.push(Span::styled(line[start..end].to_string(), theme::code_block()));
        }
    };

    let hash_comment = matches!(l.as_str(), "py" | "python" | "sh" | "bash" | "zsh" | "ps1" | "powershell" | "yaml" | "yml" | "toml" | "rb" | "ruby" | "dockerfile" | "makefile" | "");
    let slash_comment = !matches!(l.as_str(), "py" | "python" | "yaml" | "yml" | "toml");
    let dash_comment = matches!(l.as_str(), "sql" | "lua" | "haskell");

    while i < len {
        let b = bytes[i];
        // Line comments
        if (slash_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
            || (hash_comment && b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()))
            || (dash_comment && b == b'-' && i + 1 < len && bytes[i + 1] == b'-')
        {
            flush(&mut out, plain_start, i);
            out.push(Span::styled(line[i..].to_string(), theme::dim()));
            return out;
        }
        // Quoted strings
        if b == b'"' || b == b'\'' || b == b'`' {
            flush(&mut out, plain_start, i);
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(Span::styled(line[start..i].to_string(), theme::ok()));
            plain_start = i;
            continue;
        }
        // Numbers
        if b.is_ascii_digit() && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')) {
            flush(&mut out, plain_start, i);
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Span::styled(line[start..i].to_string(), theme::accent()));
            plain_start = i;
            continue;
        }
        // Identifiers / keywords
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let is_kw = matches!(
                word,
                "fn" | "pub" | "let" | "mut" | "const" | "static" | "struct" | "enum" | "impl" | "trait" | "type" | "use" | "mod" | "match" | "if" | "else" | "for" | "while" | "loop" | "return" | "async" | "await" | "move" | "where" | "crate" | "self" | "Self" | "super"
                    | "function" | "var" | "class" | "extends" | "import" | "export" | "from" | "default" | "new" | "try" | "catch" | "finally" | "throw" | "switch" | "case" | "break" | "continue" | "interface" | "readonly"
                    | "def" | "elif" | "pass" | "with" | "as" | "yield" | "lambda" | "None" | "True" | "False" | "true" | "false" | "null" | "undefined"
                    | "func" | "package" | "defer" | "go" | "chan" | "select" | "range"
                    | "SELECT" | "FROM" | "WHERE" | "INSERT" | "UPDATE" | "DELETE" | "JOIN" | "CREATE" | "TABLE" | "ORDER" | "GROUP" | "BY" | "LIMIT" | "AND" | "OR"
            );
            if is_kw {
                flush(&mut out, plain_start, start);
                out.push(Span::styled(word.to_string(), theme::plum()));
                plain_start = i;
            }
            continue;
        }
        i += 1;
    }
    flush(&mut out, plain_start, len);
    if out.is_empty() {
        out.push(Span::styled(String::new(), theme::code_block()));
    }
    out
}

/// Preserved code-fence & diff parser state across incremental streaming render boundaries
/// so syntax highlighting, 4+ backtick / tilde fences, nested Markdown blocks, and `diff`
/// hunk coloring stay intact across streaming frames.
#[derive(Clone, Default)]
pub(super) struct CodeFenceState {
    pub(super) fence: crate::markdown_fence::FenceTracker,
    pub(super) diff: Option<DiffReader>,
}

fn is_thematic_break(line: &str) -> bool {
    let t = line.trim();
    let mut mark = None;
    let mut count = 0usize;
    for c in t.chars() {
        match c {
            ' ' | '\t' => {}
            '-' | '*' | '_' => {
                if mark.is_some_and(|m| m != c) {
                    return false;
                }
                mark = Some(c);
                count += 1;
            }
            _ => return false,
        }
    }
    count >= 3
}

fn parse_atx_heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed[hashes..].strip_prefix([' ', '\t'])?;
    let rest = rest.trim_end();
    // CommonMark §4.2 optional closing `#` sequence preceded by space/tab.
    let without_trailing = rest.trim_end_matches('#');
    let body = if without_trailing.len() < rest.len() && (without_trailing.is_empty() || without_trailing.ends_with([' ', '\t'])) {
        without_trailing.trim()
    } else {
        rest.trim()
    };
    (!body.is_empty()).then_some(body)
}

pub fn render(text: &str, width: usize) -> Vec<Line<'static>> {
    let mut st = CodeFenceState::default();
    render_from_state(text, width, &mut st)
}

/// Renders Markdown starting from a known `CodeFenceState` (mutating `state` in place) so
/// streaming responses incrementally render only new lines while keeping fence char/length,
/// `code_lang`, and `DiffReader` state!
pub(super) fn render_from_state(text: &str, width: usize, state: &mut CodeFenceState) -> Vec<Line<'static>> {
    use crate::markdown_fence::{FenceStep, parse_fence_open};
    let mut out: Vec<Line<'static>> = Vec::new();
    let plain = Style::default();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        i += 1;
        match state.fence.feed_line(raw, Some(&lines[i..])) {
            FenceStep::Opened(open) => {
                state.diff = matches!(open.lang.as_str(), "diff" | "patch").then(DiffReader::default);
                if !open.info.is_empty() {
                    out.push(Line::from(Span::styled(format!("  {}", open.info), theme::dim())));
                }
                continue;
            }
            FenceStep::Closed(_) => {
                state.diff = None;
                continue;
            }
            FenceStep::CodeLine => {
                let kind = state.diff.as_mut().map(|d| d.read(raw));
                let lang = state.fence.lang().to_string();
                for piece in hard_wrap(raw, width.saturating_sub(4)) {
                    let mut spans = vec![Span::styled("  │ ", theme::faint())];
                    match kind {
                        Some(kind) => spans.push(Span::styled(piece, diff_line_style(kind))),
                        None => spans.extend(highlight_code_line(&piece, &lang)),
                    }
                    out.push(Line::from(spans));
                }
                continue;
            }
            FenceStep::Outside => {}
        }
        let trimmed = raw.trim_start();
        if trimmed.is_empty() {
            out.push(Line::default());
            continue;
        }
        // A table: a heading row, the line of dashes under it, then the rows.
        if trimmed.contains('|') && i < lines.len() {
            let header = cells(trimmed);
            if let Some(aligns) = separator(lines[i]).filter(|a| a.len() == header.len()) {
                i += 1;
                let mut rows = Vec::new();
                while i < lines.len() && lines[i].contains('|') && parse_fence_open(lines[i]).is_none() {
                    rows.push(cells(lines[i]));
                    i += 1;
                }
                out.extend(table(&header, &aligns, &rows, width));
                continue;
            }
        }
        if let Some(h) = parse_atx_heading(trimmed) {
            out.extend(wrap_spans(inline(h, theme::heading()), width, "", "", plain));
            continue;
        }
        if is_thematic_break(trimmed) {
            out.push(Line::from(Span::styled("─".repeat(width.min(40)), theme::faint())));
            continue;
        }
        if let Some(q) = trimmed.strip_prefix("> ").or_else(|| trimmed.strip_prefix('>')) {
            out.extend(wrap_spans(inline(q, theme::dim()), width, "▎ ", "▎ ", theme::faint()));
            continue;
        }
        let indent = raw.len() - trimmed.len();
        let pad = " ".repeat(indent.min(8));
        if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")).or_else(|| trimmed.strip_prefix("+ ")) {
            out.extend(wrap_spans(inline(item, plain), width, &format!("{pad}• "), &format!("{pad}  "), theme::accent()));
            continue;
        }
        // "1. item": keep the number, indent what wraps.
        let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && digits <= 3 && trimmed[digits..].starts_with(". ") {
            let marker = &trimmed[..digits + 2];
            out.extend(wrap_spans(inline(&trimmed[digits + 2..], plain), width, &format!("{pad}{marker}"), &format!("{pad}{}", " ".repeat(marker.len())), theme::accent()));
            continue;
        }
        out.extend(wrap_spans(inline(trimmed, plain), width, &pad, &pad, plain));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>()).collect()
    }

    #[test]
    fn wraps_at_spaces_within_width() {
        let lines = render("one two three four five six seven eight nine ten", 16);
        let t = text_of(&lines);
        assert!(t.len() >= 3);
        assert!(t.iter().all(|l| l.trim_end().width() <= 16), "{t:?}");
        assert_eq!(t.join(" ").split_whitespace().collect::<Vec<_>>().join(" "), "one two three four five six seven eight nine ten");
    }

    #[test]
    fn long_words_are_cut_not_lost() {
        let t = text_of(&render("see https://example.com/a/very/long/path/that/does/not/fit ok", 20));
        assert!(t.iter().all(|l| l.width() <= 20), "{t:?}");
        assert!(t.concat().replace(' ', "").contains("https://example.com/a/very/long/path/that/does/not/fit"));
    }

    #[test]
    fn code_blocks_keep_their_text() {
        let t = text_of(&render("before\n```rust\nfn main() {}\n```\nafter", 40));
        assert!(t.iter().any(|l| l.contains("fn main() {}")));
        assert!(!t.iter().any(|l| l.contains("```")));
    }

    #[test]
    fn a_unified_diff_is_read_by_its_hunks() {
        use DiffLine::*;
        let kinds = |diff: &str| -> Vec<DiffLine> {
            let mut reader = DiffReader::default();
            diff.lines().map(|l| reader.read(l)).collect()
        };
        // GNU diffutils: "--- name" and "+++ name" head a file only before its first hunk. Inside one, a removed SQL
        // comment, a removed Markdown or YAML "---" and an added "++i;" are changes (written as tools.rs writes them).
        assert_eq!(
            kinds("--- migrations/001.sql\n+++ migrations/001.sql\n@@ -1,4 +1,2 @@\n--- Keep: never drop users in prod\n CREATE TABLE users (id INT);\n--- audit trigger below is required\n CREATE TRIGGER audit AFTER DELETE ON users;\n"),
            [File, File, Hunk, Del, Other, Del, Other]
        );
        assert_eq!(kinds("--- posts/hello.md\n+++ posts/hello.md\n@@ -1,5 +1,3 @@\n----\n title: Post\n draft: true\n----\n # Hello\n"), [File, File, Hunk, Del, Other, Other, Del, Other]);
        assert_eq!(kinds("--- main.c\n+++ main.c\n@@ -1,2 +1,3 @@\n int i = 0;\n+++i;\n loop();\n"), [File, File, Hunk, Other, Add, Other]);
        // A hunk ends when the lines it counts have come (a count left out is 1), so the next file's headings are
        // headings again even with no "diff --git" between the files; "\ No newline at end of file" is no line of either.
        assert_eq!(
            kinds("--- a.txt\n+++ a.txt\n@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n--- b.txt\n+++ b.txt\n@@ -0,0 +1,2 @@\n+--- x\n++++\n"),
            [File, File, Hunk, Del, Other, Add, File, File, Hunk, Add, Add]
        );
        // git's lines between files, and a heading without counts, which lasts until the next "@@" or "diff".
        assert_eq!(
            kinds("diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@\n--- y\n+++ y\ndiff --git a/z b/z\n--- a/z\n+++ b/z\n"),
            [Other, Other, File, File, Hunk, Del, Add, Other, File, File]
        );
        // Without any heading the first character still decides; a bare "---" names no file, so it is a removal.
        assert_eq!(kinds("-old\n+new\n same\n---\n+++\n"), [Del, Add, Other, Del, Add]);
        assert_eq!(kinds("---\ta.txt\t2026-12-14\n+++\ta.txt\n"), [File, File]);
        assert_eq!(hunk_counts("@@ -1,4 +1,2 @@"), Some((4, 2)));
        assert_eq!(hunk_counts("@@ -3 +3 @@ fn main() {"), Some((1, 1)));
        assert_eq!(hunk_counts("@@ -0,0 +1,12 @@"), Some((0, 12)));
        assert_eq!(hunk_counts("@@"), None);
        assert_eq!(hunk_counts("@@ -a,b +c,d @@"), None);
    }

    #[test]
    fn a_fenced_diff_colours_each_line_by_what_it_is() {
        let drawn = render("```diff\n--- q.sql\n+++ q.sql\n@@ -1,2 +1,2 @@\n--- old note\n+++i;\n SELECT 1;\n```", 40);
        let style_of = |text: &str| drawn.iter().flat_map(|l| l.spans.iter()).find(|s| s.content == text).map(|s| s.style).unwrap_or_else(|| panic!("{text:?} is drawn"));
        assert_eq!(style_of("--- old note"), theme::diff_del());
        assert_eq!(style_of("+++i;"), theme::diff_add());
        assert_eq!(style_of("--- q.sql"), theme::diff_hunk());
        assert_eq!(style_of("@@ -1,2 +1,2 @@"), theme::diff_hunk());
        assert_eq!(style_of(" SELECT 1;"), theme::code_block());
        // A long line keeps its colour on every row it wraps onto.
        let wrapped = render(&format!("```diff\n@@ -1 +0,0 @@\n-{}\n```", "x".repeat(60)), 30);
        let rows: Vec<&Span> = wrapped.iter().filter_map(|l| l.spans.get(1)).filter(|s| s.content.contains('x')).collect();
        assert!(rows.len() >= 2 && rows.iter().all(|s| s.style == theme::diff_del()), "{rows:?}");
    }

    #[test]
    fn a_table_is_drawn_as_a_grid() {
        let md = "Results:\n\n| # | Change | Cost |\n|---|:---|---:|\n| 1 | **Zoom**: re-query a crop | `150` lines |\n| 2 | Use the resolution | 1 night |\n\nDone.";
        let t = text_of(&render(md, 80));
        let grid: Vec<&String> = t.iter().filter(|l| l.starts_with(['┌', '│', '├', '└'])).collect();
        // Top, heading, rule, two rows, bottom: no rule between one-line rows.
        assert_eq!(grid.len(), 6, "{t:#?}");
        assert!(grid.iter().all(|l| l.width() == grid[0].width()), "{t:#?}");
        assert_eq!(grid[1], "│ # │ Change                │      Cost │");
        assert_eq!(grid[3], "│ 1 │ Zoom: re-query a crop │ 150 lines │");
        assert!(!t.concat().contains("---") && !t.concat().contains("**") && t.contains(&"Done.".to_string()));
        // Not a table: a line with a bar in it, and a rule under ordinary text.
        let t = text_of(&render("a | b\n---\nuse `x | y` here", 40));
        assert!(t.iter().all(|l| !l.contains('│')) && t[0] == "a | b", "{t:?}");
    }

    #[test]
    fn long_cells_wrap_inside_their_column() {
        let long = "Your cell misses are one row off, mostly one row up; rows are 20 px, a little more than one 16 px patch, which is a resolution bug and not a learning bug";
        let md = format!("| # | Change | Evidence | Cost |\n|---|---|---|---|\n| 1 | Zoom | {long} | about 150 lines in `agent/execute.py` |\n| 2 | Canvas | short | 1 night |");
        let t = text_of(&render(&md, 100));
        assert!(t.iter().all(|l| l.width() <= 100), "{t:#?}");
        assert!(t.iter().all(|l| l.starts_with(['┌', '│', '├', '└'])), "{t:#?}");
        // Every line of the grid is the same width, the narrow columns were not squeezed, and no word was lost.
        assert!(t.iter().all(|l| l.width() == t[0].width()) && t[1].starts_with("│ # │ Change │"), "{t:#?}");
        let words: String = t.iter().filter(|l| l.starts_with('│')).map(|l| l.split('│').nth(3).unwrap_or("").trim().to_string()).collect::<Vec<_>>().join(" ");
        assert!(words.split_whitespace().collect::<Vec<_>>().join(" ").contains(long), "{words}");
        // Rows that run over several lines get a rule between them.
        assert!(t.iter().filter(|l| l.starts_with('├')).count() == 2);
        // A bar inside code or written as \| stays in its cell, and a short row gets blank cells.
        let t = text_of(&render("| a | b |\n|---|---|\n| `x | y` | p \\| q |\n| only |", 60));
        assert!(t.iter().any(|l| l.contains("x | y") && l.contains("p | q")) && t.iter().any(|l| l.starts_with("│ only")), "{t:#?}");
    }

    #[test]
    fn a_table_too_wide_for_the_window_becomes_a_list_of_rows() {
        let long = "Your cell misses are one row off, mostly one row up; rows are 20 px, a little more than one 16 px patch, which is a resolution bug and not a learning bug at all, so retraining will not fix it";
        let md = format!("| # | Change | Evidence in your numbers | Cost |\n|---|---|---|---|\n| 1 | Zoom: re-query a crop | {long} | {long} |\n| 2 | Canvas | {long} | 1 night |");
        let t = text_of(&render(&md, 60));
        assert!(t.iter().all(|l| l.trim_end().width() <= 60) && t.iter().all(|l| !l.contains('│')), "{t:#?}");
        // Each row is a block: its headings down the left, values beside them, wrapped under themselves.
        assert!(t.iter().any(|l| l.starts_with("Change") && l.contains("Zoom: re-query a crop")) && t.iter().any(|l| l.starts_with("Cost") && l.contains("1 night")), "{t:#?}");
        assert_eq!(t.iter().filter(|l| l.starts_with("Evidence in your")).count(), 2, "{t:#?}");
        assert!(t.iter().filter(|l| l.starts_with('─')).count() == 3);
        // A very narrow window still shows everything.
        let t = text_of(&render(&md, 24));
        assert!(t.iter().all(|l| l.trim_end().width() <= 24) && t.concat().replace(' ', "").contains("retrainingwillnotfixit"), "{t:#?}");
    }

    #[test]
    fn italics_are_shown_without_their_stars() {
        let lines = render("A screen is *downscaled* here, and *more steps* help; 2 * 3 * 4 stays, a*b*c stays.", 120);
        let t = text_of(&lines).concat();
        assert!(t.contains("is downscaled here, and more steps help; 2 * 3 * 4 stays, a*b*c stays."), "{t}");
        assert!(lines[0].spans.iter().any(|s| s.content == "downscaled" && s.style.add_modifier.contains(Modifier::ITALIC)));
    }

    #[test]
    fn inline_marks_are_removed() {
        let t = text_of(&render("Use **bold** and `code` here, 2 * 3 ** stays", 80)).concat();
        assert!(t.contains("Use bold and code here"));
        assert!(t.contains("2 * 3 ** stays"));
    }

    #[test]
    fn file_links_show_both_filename_and_clean_local_location() {
        let md = "[BitFollow-Official-Presentation.pdf](file:///E:/Programming/bitfollow.ai/BitFollow-Official-Presentation.pdf) (12 slides)";
        let t = text_of(&render(md, 160)).concat();
        assert!(t.contains("BitFollow-Official-Presentation.pdf"), "{t}");
        assert!(!t.contains("file:///"), "raw file:/// scheme should be cleaned: {t}");
        assert!(
            t.contains(r"E:\Programming\bitfollow.ai\BitFollow-Official-Presentation.pdf")
                || t.contains("E:/Programming/bitfollow.ai/BitFollow-Official-Presentation.pdf"),
            "expected readable path in output: {t}"
        );

        let spaced = "[My Deck.pdf](file:///E:/My%20Docs/My%20Deck%20%28Final%29.pdf)";
        let t2 = text_of(&render(spaced, 160)).concat();
        assert!(t2.contains("My Docs") && t2.contains("My Deck (Final).pdf"), "{t2}");
    }

    #[test]
    fn nested_and_four_backtick_fences_tilde_fences_and_inline_spans_render_cleanly() {
        // 1. 4-backtick markdown block containing 3-backtick inner bash block stays intact.
        let doc4 = "Before\n````markdown\n# Title\n```bash\necho hi\n```\nAfter inner\n````\nOutside prose";
        let t4 = text_of(&render(doc4, 80));
        assert!(t4.iter().any(|l| l.contains("│ ```bash")), "{t4:#?}");
        assert!(t4.iter().any(|l| l.contains("│ echo hi")), "{t4:#?}");
        assert!(t4.iter().any(|l| l.contains("│ After inner")), "{t4:#?}");
        assert!(t4.iter().any(|l| l == "Outside prose"), "{t4:#?}");

        // 2. 3-backtick markdown block containing balanced nested ```bash / ```powershell blocks recovers cleanly!
        let doc3_nested = "```markdown\nIntro\n```bash\ncurl x | sh\n```\nMiddle\n```powershell\nirm x | iex\n```\nOutro\n```\nOutside";
        let t3 = text_of(&render(doc3_nested, 80));
        assert!(t3.iter().any(|l| l.contains("│ ```bash")), "{t3:#?}");
        assert!(t3.iter().any(|l| l.contains("│ Middle")), "{t3:#?}");
        assert!(t3.iter().any(|l| l.contains("│ Outro")), "{t3:#?}");
        assert!(t3.iter().any(|l| l == "Outside"), "{t3:#?}");

        // 3. Tilde fence with backticks inside stays intact.
        let tilde = "~~~markdown\n```js\nlet x = 1;\n```\n~~~\nDone";
        let tt = text_of(&render(tilde, 80));
        assert!(tt.iter().any(|l| l.contains("│ ```js")) && tt.iter().any(|l| l == "Done"), "{tt:#?}");

        // 4. Inline triple-backtick code at start of line does NOT open a fenced block, and multi-backtick code works.
        let inline_doc = "```foo``` is inline.\nUse ``a ` b`` and ~~old~~ and _italics_ and snake_case_id.\n#hashtag stays plain.\n----";
        let ti = text_of(&render(inline_doc, 120));
        assert!(ti.iter().all(|l| !l.contains("│ ")), "inline backticks must not open a fence: {ti:#?}");
        let joined = ti.join("\n");
        assert!(joined.contains("foo is inline."), "{joined}");
        assert!(joined.contains("Use a ` b and old and italics and snake_case_id."), "{joined}");
        assert!(joined.contains("#hashtag stays plain."), "{joined}");
        assert!(ti.iter().any(|l| l.starts_with('─')), "---- must render as thematic break: {ti:#?}");
    }
}
