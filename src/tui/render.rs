//! Drawing. Everything here reads the app state and paints it; nothing changes what the app does.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::markdown::{self, DiffLine, DiffReader, wrap_spans};
use super::{App, Item, Kind, Overlay, ToolItem, ToolStatus, theme};
use crate::agent::GoalPhase;
use crate::api::VERSION;
use crate::settings::PermissionMode;
use crate::tools::Access;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// The LS Code mark, breathing: shown beside what the AI is doing right now.
const PULSE: [&str; 8] = ["◇", "◈", "◆", "◆", "◆", "◆", "◈", "◇"];
const MAX_INPUT_ROWS: usize = 8;

fn pulse(frame: usize) -> Span<'static> {
    let i = (frame / 2) % PULSE.len();
    let style = if PULSE[i] == "◆" { theme::accent_bold() } else { theme::accent() };
    Span::styled(PULSE[i], style)
}

/// One word for what is happening right now, from the step that is running.
/// Whether a step is a skill being loaded (the engine names those "Skill <name>").
fn is_skill(t: &ToolItem) -> bool {
    matches!(t.access, Access::Read) && t.summary.starts_with("Skill ")
}

/// Whether a step is a picture or a clip being made (the engine names those "Create image ..." and "Create video ...").
fn is_media(t: &ToolItem) -> bool {
    matches!(t.access, Access::Write { .. }) && (t.summary.starts_with("Create image ") || t.summary.starts_with("Create video "))
}

/// "context7" from "MCP context7: resolve-library-id".
fn mcp_server(summary: &str) -> Option<&str> {
    summary.strip_prefix("MCP ").and_then(|r| r.split(':').next()).map(str::trim).filter(|s| !s.is_empty())
}

/// "4s", "1m 05s": how long a step has been running or took.
fn elapsed_label(d: std::time::Duration) -> String {
    let s = d.as_secs();
    if s < 60 { format!("{s}s") } else { format!("{}m {:02}s", s / 60, s % 60) }
}

fn activity(app: &App) -> String {
    let running = app.items.iter().rev().find_map(|i| match &i.kind {
        Kind::Tool(t) if t.status == ToolStatus::Running => Some(t),
        _ => None,
    });
    // An MCP tool names its server, so the user sees which one is being waited on.
    if let Some(t) = running {
        if matches!(t.access, Access::Mcp) && !matches!(app.overlay, Some(Overlay::Permission { .. })) && app.question.is_none() {
            if let Some(server) = mcp_server(&t.summary) {
                return format!("Using {server}");
            }
        }
    }
    activity_word(app).to_string()
}

fn activity_word(app: &App) -> &'static str {
    if matches!(app.overlay, Some(Overlay::Permission { .. })) || app.question.is_some() {
        return "Waiting for your answer";
    }
    if app.thinking {
        return "Thinking";
    }
    let running = app.items.iter().rev().find_map(|i| match &i.kind {
        Kind::Tool(t) if t.status == ToolStatus::Running => Some(t),
        _ => None,
    });
    match running {
        Some(t) if t.progress.is_some() => "Researching",
        Some(t) => match &t.access {
            Access::Write { .. } if t.summary.starts_with("Create image ") => "Creating an image",
            Access::Write { .. } if t.summary.starts_with("Create video ") => "Creating a video, this takes a few minutes",
            Access::Write { .. } => "Coding",
            Access::Shell => "Running a command",
            Access::Server => "Working on your server",
            Access::Web => "Searching the web",
            Access::Mcp => "Using a tool",
            Access::Publish => "Publishing",
            Access::Database => "Querying the database",
            Access::Schedule => "Scheduling",
            Access::Browser => "Working in the browser",
            Access::Channel => "Messaging",
            Access::Read if t.summary.starts_with("Search") || t.summary.starts_with("Find") => "Searching the project",
            Access::Read => "Reading",
        },
        None if app.streaming() => "Writing",
        None => "Working",
    }
}

/// A rounded box drawn by hand, so it can sit inside the scrolling conversation.
fn boxed(title: Vec<Span<'static>>, rows: Vec<Vec<Span<'static>>>, width: usize) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(2);
    let title_w: usize = title.iter().map(|s| s.content.width()).sum();
    let mut top = vec![Span::styled("╭─ ", theme::faint())];
    top.extend(title);
    top.push(Span::styled(format!(" {}╮", "─".repeat(inner.saturating_sub(title_w + 3))), theme::faint()));
    let mut out = vec![Line::from(top)];
    for row in rows {
        let w: usize = row.iter().map(|s| s.content.width()).sum();
        let mut line = vec![Span::styled("│ ", theme::faint())];
        line.extend(row);
        line.push(Span::raw(" ".repeat(inner.saturating_sub(w + 1))));
        line.push(Span::styled("│", theme::faint()));
        out.push(Line::from(line));
    }
    out.push(plain(format!("╰{}╯", "─".repeat(inner)), theme::faint()));
    out
}

fn plain(text: impl Into<String>, style: Style) -> Line<'static> {
    Line::from(Span::styled(text.into(), style))
}

fn cut(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn diff_style(kind: DiffLine) -> Style {
    match kind {
        DiffLine::File => theme::faint(),
        DiffLine::Hunk => theme::diff_hunk(),
        DiffLine::Add => theme::diff_add(),
        DiffLine::Del => theme::diff_del(),
        DiffLine::Other => theme::dim(),
    }
}

/// A change as it is shown, each line with its colour. Only the file's own "--- name" and "+++ name"
/// headings are left out: read with its hunks, a removed "-- note" or an added "++i;" stays in.
fn diff_rows(detail: &str) -> Vec<(&str, Style)> {
    let mut reader = DiffReader::default();
    detail.lines().map(|l| (l, reader.read(l))).filter(|(_, kind)| *kind != DiffLine::File).map(|(l, kind)| (l, diff_style(kind))).collect()
}

/// A diff or command as indented lines, at most `max` of them.
fn detail_lines(detail: &str, is_diff: bool, width: usize, max: usize) -> Vec<Line<'static>> {
    let body: Vec<(&str, Style)> = if is_diff { diff_rows(detail) } else { detail.lines().map(|l| (l, theme::dim())).collect() };
    let mut out = Vec::new();
    for (l, style) in body.iter().take(max) {
        out.push(Line::from(vec![Span::styled("  │ ", theme::faint()), Span::styled(cut(&l.replace('\t', "    "), width.saturating_sub(5)), *style)]));
    }
    if body.len() > max {
        out.push(plain(format!("  │ … {} more lines", body.len() - max), theme::faint()));
    }
    out
}

fn tool_head_line(t: &ToolItem, width: usize, frame: usize) -> Line<'static> {
    let (mark, mark_style) = match t.status {
        ToolStatus::Running => (SPINNER[frame % SPINNER.len()], theme::accent()),
        ToolStatus::Ok => ("●", theme::ok()),
        ToolStatus::Failed => ("●", theme::bad()),
    };
    let special = is_skill(t) || matches!(t.access, Access::Mcp) || is_media(t) || t.summary.starts_with("Design check ");
    let timer = match (t.status, t.took) {
        (ToolStatus::Running, _) if t.started.elapsed().as_secs() >= 2 => Some(elapsed_label(t.started.elapsed())),
        (_, Some(took)) if took.as_secs() >= 2 => Some(elapsed_label(took)),
        _ => None,
    };
    let timer_width = timer.as_ref().map(|x| x.chars().count() + 3).unwrap_or(0);
    let summary = cut(&t.summary, width.saturating_sub(3 + timer_width));
    let (verb, rest) = summary.split_once(' ').map(|(v, r)| (v.to_string(), format!(" {r}"))).unwrap_or((summary.clone(), String::new()));
    let mut first = vec![Span::styled(format!("{mark} "), mark_style), Span::styled(verb, if special { theme::accent_bold() } else { theme::bold() }), Span::styled(rest, theme::text())];
    if let Some(timer) = timer {
        first.push(Span::styled(format!(" · {timer}"), theme::faint()));
    }
    Line::from(first)
}

fn tool_lines(t: &ToolItem, width: usize, frame: usize, expanded: bool) -> Vec<Line<'static>> {
    // Skills and MCP tools stand out from ordinary steps, and anything slow shows how long it has taken.
    // Making a picture or a clip also says what came of it: the file it saved and what it cost.
    let special = is_skill(t) || matches!(t.access, Access::Mcp) || is_media(t) || t.summary.starts_with("Design check ");
    let mut out = vec![tool_head_line(t, width, frame)];
    if let Some((doing, steps)) = &t.progress {
        // A subagent: its latest step while it runs, then how much work it did.
        let line = match t.status {
            ToolStatus::Running => format!("{} · step {steps}", cut(doing, width.saturating_sub(18))),
            _ => format!("{steps} step{} · {}", if *steps == 1 { "" } else { "s" }, t.output),
        };
        out.push(Line::from(vec![Span::styled("  ⎿ ", theme::faint()), Span::styled(line, theme::dim())]));
        return out;
    }
    let diff_cap = if expanded { 120 } else { 14 };
    let cmd_cap = if expanded { 40 } else { 6 };
    match (&t.access, &t.detail) {
        (Access::Write { .. }, Some(d)) => out.extend(detail_lines(d, true, width, diff_cap)),
        (Access::Shell | Access::Server, Some(d)) if d.lines().count() > 1 => out.extend(detail_lines(d, false, width, cmd_cap)),
        (Access::Database, Some(d)) => out.extend(detail_lines(d, false, width, if expanded { 40 } else { 8 })),
        // An MCP tool: what it was asked. A skill: what the skill is for.
        (Access::Mcp, Some(d)) => out.push(Line::from(vec![Span::styled("  ⎿ ", theme::faint()), Span::styled(cut(d, width.saturating_sub(5)), theme::dim())])),
        (Access::Read, Some(d)) if is_skill(t) => out.push(Line::from(vec![Span::styled("  ⎿ ", theme::faint()), Span::styled(cut(d, width.saturating_sub(5)), theme::dim())])),
        // The task list: one line per step, the finished ones dimmed and the current one standing out.
        (Access::Read, Some(d)) if t.summary.starts_with("Tasks ") => {
            for l in d.lines().take(30) {
                let (mark, text, style) = match l.split_at(l.len().min(3)) {
                    ("[x]", rest) => ("✔", rest, theme::faint()),
                    ("[>]", rest) => ("▸", rest, theme::accent_bold()),
                    (_, rest) => ("☐", rest, theme::dim()),
                };
                out.push(Line::from(vec![Span::styled(format!("  {mark}"), style), Span::styled(cut(text, width.saturating_sub(4)), style)]));
            }
        }
        _ => {}
    }
    // Output is shown for commands and browser work (the user wants to see what was done) and for anything that failed.
    let show_output = t.status == ToolStatus::Failed || (t.status == ToolStatus::Ok && (special || matches!(t.access, Access::Shell | Access::Server | Access::Database | Access::Browser)));
    if show_output && !t.output.trim().is_empty() {
        let lines: Vec<&str> = t.output.trim_end().lines().collect();
        let max = if expanded {
            40
        } else if t.status == ToolStatus::Failed {
            8
        } else if special {
            3
        } else if matches!(t.access, Access::Browser) {
            7
        } else {
            5
        };
        let style = if t.status == ToolStatus::Failed { theme::bad() } else { theme::dim() };
        for l in lines.iter().take(max) {
            out.push(Line::from(vec![Span::styled("  ⎿ ", theme::faint()), Span::styled(cut(&l.replace('\t', "    "), width.saturating_sub(5)), style)]));
        }
        if lines.len() > max {
            let hint = if expanded { "" } else { " · ctrl+t to expand" };
            out.push(plain(format!("    … {} more lines{hint}", lines.len() - max), theme::faint()));
        }
    }
    out
}

fn welcome_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let account = if app.plan.is_empty() { app.email.clone() } else { format!("{} · {} plan", app.email, app.plan) };
    // The card runs the full width, like the input box below it.
    let w = width;
    let room = w.saturating_sub(4);
    let key = |k: &'static str| Span::styled(k, theme::accent());
    let word = |t: &'static str| Span::styled(t, theme::dim());
    let tips: Vec<Span<'static>> = if room >= 66 {
        vec![key("/"), word(" commands   "), key("shift+tab"), word(" mode   "), key("ctrl+o"), word(" thinking   "), key("alt+v"), word(" paste image   "), key("/help")]
    } else {
        vec![key("/"), word(" commands   "), key("/help"), word(" keys")]
    };
    boxed(
        vec![Span::styled("◆ ", theme::accent()), Span::styled("LS Code", theme::accent_bold()), Span::styled(format!(" {VERSION}"), theme::dim())],
        vec![
            vec![Span::styled(cut(&account, room), theme::text())],
            vec![Span::styled(cut(&app.cwd.display().to_string(), room), theme::dim())],
            vec![],
            vec![Span::styled(cut("Describe a task and press enter.", room), theme::text())],
            tips,
        ],
        w,
    )
}

/// The model's thinking: one line normally, the whole text when the user asked to see it.
fn thinking_lines(text: &str, secs: Option<u64>, show: bool, width: usize) -> Vec<Line<'static>> {
    // While it is still thinking, the status line above the input says so; a second line here would repeat it.
    if secs.is_none() && !show {
        return Vec::new();
    }
    let italic = theme::plum().add_modifier(Modifier::ITALIC);
    let head = match secs {
        None => "Thinking…".to_string(),
        Some(0) => "Thought for a moment".to_string(),
        Some(n) => format!("Thought for {n}s"),
    };
    let has_text = !text.trim().is_empty();
    let hint = match (has_text, show) {
        (true, false) => "  ctrl+o to read it",
        (true, true) => "  ctrl+o to fold",
        (false, _) => "",
    };
    let mut out = vec![Line::from(vec![Span::styled("✻ ", theme::plum()), Span::styled(head, italic), Span::styled(hint, theme::faint())])];
    if show && has_text {
        let body = theme::dim().add_modifier(Modifier::ITALIC);
        for l in text.trim().lines() {
            if l.trim().is_empty() {
                out.push(plain("  │", theme::faint()));
            } else {
                out.extend(wrap_spans(vec![Span::styled(l.trim_end().to_string(), body)], width, "  │ ", "  │ ", theme::faint()));
            }
        }
    }
    out
}

fn item_lines(app: &App, kind: &Kind, width: usize) -> Vec<Line<'static>> {
    match kind {
        Kind::Welcome => welcome_lines(app, width),
        Kind::User(text) => {
            // What the user said sits on a soft band, so the turns of a long conversation are easy to find.
            let mut out = Vec::new();
            for (i, l) in text.lines().enumerate() {
                let (first, rest) = if i == 0 { ("› ", "  ") } else { ("  ", "  ") };
                out.extend(wrap_spans(vec![Span::styled(l.to_string(), theme::user())], width.saturating_sub(1), first, rest, theme::accent_bold()));
            }
            let band = theme::band();
            for line in out.iter_mut() {
                let w: usize = line.spans.iter().map(|s| s.content.width()).sum();
                for span in line.spans.iter_mut() {
                    span.style = span.style.bg(band);
                }
                line.spans.push(Span::styled(" ".repeat(width.saturating_sub(w)), Style::new().bg(band)));
            }
            out
        }
        Kind::Assistant(text) => {
            // The LS Code mark opens each answer; the rest lines up under it.
            let mut out = markdown::render(text.trim_end(), width.saturating_sub(2));
            for (i, line) in out.iter_mut().enumerate() {
                line.spans.insert(0, if i == 0 { Span::styled("◆ ", theme::accent()) } else { Span::raw("  ") });
            }
            out
        }
        Kind::Thinking { text, secs, .. } => thinking_lines(text, *secs, app.show_thinking, width),
        Kind::Tool(t) => tool_lines(t, width, app.frame, app.expand_tools),
        Kind::Notice(text) => {
            let is_diff = text.starts_with("Diff (") && (text.contains("\n@@ ") || text.contains("\ndiff --git "));
            let mut out = Vec::new();
            if is_diff {
                let mut reader = markdown::DiffReader::default();
                for l in text.lines() {
                    let kind = reader.read(l);
                    let style = match kind {
                        markdown::DiffLine::Add => theme::ok(),
                        markdown::DiffLine::Del => theme::bad(),
                        markdown::DiffLine::Hunk => theme::info(),
                        markdown::DiffLine::File => theme::accent(),
                        markdown::DiffLine::Other => theme::dim(),
                    };
                    out.push(plain(cut(l, width), style));
                }
            } else {
                for l in text.lines() {
                    // Lines that start with spaces are laid out by hand (the help table); keep them as they are.
                    if l.starts_with("  ") {
                        out.push(plain(cut(l, width), theme::dim()));
                    } else {
                        out.extend(wrap_spans(vec![Span::styled(l.to_string(), theme::dim())], width, "", "", theme::dim()));
                    }
                }
            }
            out
        }
        Kind::Error(text) => wrap_spans(vec![Span::styled(text.clone(), theme::bad())], width, "✗ ", "  ", theme::bad()),
        Kind::Judge { approved, round, text, from_report } => {
            // A report sent back before any check is not a round's verdict, and is not titled like one.
            let (mark, title, style) = if *approved {
                ("✓ ", format!("Judge approved (round {round})"), theme::ok())
            } else if *from_report {
                ("✗ ", format!("Judge read the report: not finished yet (before the check of round {round})"), theme::accent())
            } else {
                ("✗ ", format!("Judge: not finished yet (round {round})"), theme::accent())
            };
            let mut out = vec![Line::from(vec![Span::styled(mark, style), Span::styled(title, style.add_modifier(Modifier::BOLD))])];
            for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                // Each point is marked met or not; its proof sits under it. The headings stand out.
                if let Some(rest) = l.strip_prefix("✓ ") {
                    out.extend(wrap_spans(vec![Span::styled("✓ ", theme::ok()), Span::raw(rest.to_string())], width, "  ", "    ", Style::default()));
                } else if let Some(rest) = l.strip_prefix("✗ ") {
                    out.extend(wrap_spans(vec![Span::styled("✗ ", theme::bad()), Span::raw(rest.to_string())], width, "  ", "    ", Style::default()));
                } else if l.starts_with("Proof: ") || l.starts_with("Found: ") {
                    out.extend(wrap_spans(vec![Span::styled(l.to_string(), theme::dim())], width, "    ", "    ", theme::dim()));
                } else if let Some((label, rest)) = l.split_once(": ").filter(|(label, _)| JUDGE_LABELS.contains(label)) {
                    out.extend(wrap_spans(vec![Span::styled(format!("{label}: "), Style::default().add_modifier(Modifier::BOLD)), Span::raw(rest.to_string())], width, "  ", "  ", Style::default()));
                } else {
                    out.extend(wrap_spans(vec![Span::styled(l.to_string(), theme::dim())], width, "  ", "  ", theme::dim()));
                }
            }
            out
        }
    }
}

/// The headings of a judge's ruling.
const JUDGE_LABELS: &[&str] = &["Goal", "Achieved", "Checked", "Missing", "Why it is finished", "Needs you", "Next"];

/// Prefix lines of an Assistant answer with the margin and opening mark (" ◆ " on line 0, "   " after).
fn prefix_assistant(lines: &mut [Line<'static>], is_first: bool) {
    for (i, line) in lines.iter_mut().enumerate() {
        line.spans.insert(0, if is_first && i == 0 { Span::styled("◆ ", theme::accent()) } else { Span::raw("  ") });
        line.spans.insert(0, Span::raw(" "));
    }
}

/// Incrementally renders a streaming Assistant message: finalized blocks before the latest safe
/// boundary (blank line outside code fences, or completed line inside/closing a code fence) are
/// rendered once and held in `stable_lines` without cloning on subsequent frames (`O(1)` per token).
fn update_assistant_incremental(text: &str, width: u16, stream: &mut Option<super::StreamCache>) {
    let trimmed = text.trim_end();
    let md_w = (width as usize).saturating_sub(2);
    let reset = match stream.as_ref() {
        Some(c) if c.width == width && c.stable_bytes <= trimmed.len() && trimmed.is_char_boundary(c.stable_bytes) => {
            if c.rendered_len == trimmed.len() {
                return;
            }
            false
        }
        _ => true,
    };
    if reset {
        *stream = Some(super::StreamCache {
            width,
            stable_bytes: 0,
            stable_fence: markdown::CodeFenceState::default(),
            stable_lines: Vec::new(),
            tail_lines: Vec::new(),
            rendered_len: 0,
        });
    }
    let c = stream.as_mut().unwrap();
    let tail = &trimmed[c.stable_bytes..];
    let mut tracker = c.stable_fence.fence.clone();
    let mut commit_off = 0usize;
    let mut pos = 0usize;
    let mut saw_nested_md = false;
    while pos < tail.len() {
        let Some(rel_nl) = tail[pos..].find('\n') else { break };
        let line_end = pos + rel_nl;
        let next_pos = line_end + 1;
        let line = tail[pos..line_end].trim_end_matches('\r');
        // Never prematurely commit across an open markdown-source fence that may still receive
        // balanced nested ```lang ... ``` pairs in upcoming streaming chunks.
        let was_md = tracker.is_markdown_open();
        let step = tracker.feed_line(line, None);
        if was_md && matches!(step, crate::markdown_fence::FenceStep::CodeLine) && tracker.is_markdown_open() {
            if let Some(open) = tracker.open_fence() && crate::markdown_fence::is_nested_md_code_open(line, open.ch, open.len) {
                saw_nested_md = true;
            }
        }
        if !saw_nested_md {
            match step {
                crate::markdown_fence::FenceStep::Opened(_) => {
                    if !tracker.is_markdown_open() && next_pos < tail.len() {
                        commit_off = next_pos;
                    }
                }
                crate::markdown_fence::FenceStep::Closed(_) => {
                    if next_pos < tail.len() {
                        commit_off = next_pos;
                    }
                }
                crate::markdown_fence::FenceStep::CodeLine => {
                    if !tracker.is_markdown_open() && next_pos < tail.len() {
                        commit_off = next_pos;
                    }
                }
                crate::markdown_fence::FenceStep::Outside => {
                    if line.trim_start().is_empty() && next_pos < tail.len() {
                        commit_off = next_pos;
                    }
                }
            }
        }
        pos = next_pos;
    }
    if commit_off > 0 {
        let mut newly = markdown::render_from_state(&tail[..commit_off], md_w, &mut c.stable_fence);
        prefix_assistant(&mut newly, c.stable_lines.is_empty());
        c.stable_lines.extend(newly);
        c.stable_bytes += commit_off;
    }
    let rest = &trimmed[c.stable_bytes..];
    let mut tail_state = c.stable_fence.clone();
    let mut tail_lines = markdown::render_from_state(rest, md_w, &mut tail_state);
    prefix_assistant(&mut tail_lines, c.stable_lines.is_empty());
    c.tail_lines = tail_lines;
    c.rendered_len = trimmed.len();
}

fn ensure_cache(app: &mut App, width: u16) {
    let last_idx = app.items.len().saturating_sub(1);
    let streaming_last = app.streaming();
    for i in 0..app.items.len() {
        let is_streaming_assistant = streaming_last && i == last_idx && matches!(app.items[i].kind, Kind::Assistant(_));
        if !is_streaming_assistant {
            if let Some(sc) = app.items[i].stream.take() {
                if sc.width == width && matches!(&app.items[i].kind, Kind::Assistant(t) if t.trim_end().len() == sc.rendered_len) {
                    // Move finalized lines into `cache` with zero cloning or re-parsing!
                    let mut full = sc.stable_lines;
                    full.extend(sc.tail_lines);
                    app.items[i].cache = Some((width, full));
                    continue;
                }
            }
        }
        if is_streaming_assistant {
            let item = &mut app.items[i];
            if let Kind::Assistant(text) = &item.kind {
                update_assistant_incremental(text, width, &mut item.stream);
                item.cache = None;
                continue;
            }
        }
        let running = matches!(&app.items[i].kind, Kind::Tool(t) if t.status == ToolStatus::Running);
        let fresh = matches!(&app.items[i].cache, Some((w, _)) if *w == width);
        if fresh && !running {
            continue;
        }
        // For a running tool whose body is already cached at this width, only refresh line 0 (spinner + timer).
        if fresh && running {
            let frame = app.frame;
            let item = &mut app.items[i];
            if let (Kind::Tool(t), Some((_, lines))) = (&item.kind, &mut item.cache) {
                if let Some(first) = lines.first_mut() {
                    let mut head = tool_head_line(t, width as usize, frame);
                    head.spans.insert(0, Span::raw(" "));
                    *first = head;
                    continue;
                }
            }
        }
        // The header card runs edge to edge, like the input box. Everything else keeps a one-column margin.
        let lines = if matches!(app.items[i].kind, Kind::Welcome) {
            welcome_lines(app, width as usize + 2)
        } else {
            let mut lines = item_lines(app, &app.items[i].kind, width as usize);
            for l in &mut lines {
                l.spans.insert(0, Span::raw(" "));
            }
            lines
        };
        app.items[i].cache = Some((width, lines));
    }
}

fn item_line_count(item: &Item) -> usize {
    if let Some(sc) = &item.stream {
        return sc.stable_lines.len() + sc.tail_lines.len();
    }
    item.cache.as_ref().map(|c| c.1.len()).unwrap_or(0)
}

fn for_each_item_line<'a>(item: &'a Item, skip: usize, take: usize, mut f: impl FnMut(usize, &'a Line<'static>)) {
    if take == 0 {
        return;
    }
    if let Some(sc) = &item.stream {
        let s_len = sc.stable_lines.len();
        let mut emitted = 0usize;
        if skip < s_len {
            let s_take = take.min(s_len - skip);
            for (k, l) in sc.stable_lines[skip..skip + s_take].iter().enumerate() {
                f(k, l);
            }
            emitted = s_take;
        }
        if emitted < take {
            let t_skip = skip.saturating_sub(s_len);
            let t_take = (take - emitted).min(sc.tail_lines.len().saturating_sub(t_skip));
            for (k, l) in sc.tail_lines[t_skip..t_skip + t_take].iter().enumerate() {
                f(emitted + k, l);
            }
        }
        return;
    }
    if let Some((_, lines)) = &item.cache {
        let end = (skip + take).min(lines.len());
        if skip < end {
            for (k, l) in lines[skip..end].iter().enumerate() {
                f(k, l);
            }
        }
    }
}

fn draw_transcript(f: &mut Frame, app: &mut App, area: Rect) {
    if area.height == 0 || area.width < 4 {
        return;
    }
    let width = area.width.saturating_sub(2);
    ensure_cache(app, width);
    // One blank line between items; a tool that follows a tool sits directly under it.
    let gap = |prev: &Item, next: &Item| !(matches!(prev.kind, Kind::Tool(_)) && matches!(next.kind, Kind::Tool(_)));
    // Items that draw nothing right now (thinking in progress) take no room, not even a blank line.
    let shown: Vec<&Item> = app.items.iter().filter(|i| item_line_count(i) > 0).collect();
    let mut total = 0usize;
    // The line each of the user's messages starts on, for jumping between them.
    let mut marks: Vec<usize> = Vec::new();
    for (i, item) in shown.iter().enumerate() {
        if i > 0 && gap(shown[i - 1], item) {
            total += 1;
        }
        if matches!(item.kind, Kind::User(_)) {
            marks.push(total);
        }
        total += item_line_count(item);
    }
    let height = area.height as usize;
    let max_scroll = total.saturating_sub(height);
    app.scroll = app.scroll.min(max_scroll);
    app.view = (total, height);
    app.marks = marks;
    let start = total.saturating_sub(height + app.scroll);
    let end = (start + height).min(total);

    let mut visible: Vec<Line<'static>> = Vec::with_capacity(height);
    let mut pos = 0usize;
    for (i, item) in shown.iter().enumerate() {
        if i > 0 && gap(shown[i - 1], item) {
            if pos >= start && pos < end {
                visible.push(Line::default());
            }
            pos += 1;
            if pos >= end {
                break;
            }
        }
        let n = item_line_count(item);
        if pos + n <= start {
            pos += n;
            continue;
        }
        let skip = start.saturating_sub(pos);
        let take = (end - (pos + skip)).min(n - skip);
        for_each_item_line(item, skip, take, |_, l| visible.push(l.clone()));
        pos += n;
        if pos >= end {
            break;
        }
    }
    // A selection made in the conversation is read from the conversation's own lines, so it holds
    // everything between its two ends, whether or not those lines are on the screen right now.
    app.pane = (area.y, visible.len() as u16, start);
    let mut picked: Option<String> = None;
    if let (Some((a, b)), Some((from_line, to_line))) = (app.selection, app.selected_lines) {
        let rows = visible.len().max(1);
        // While the button is held the far end follows the mouse, wherever the scrolling has put it.
        let to_line = if app.dragging { start + (b.1.saturating_sub(area.y) as usize).min(rows - 1) } else { to_line };
        app.selected_lines = Some((from_line, to_line));
        // Only materialize selected_text while dragging or about to copy, not on every idle spinner tick.
        if app.dragging || app.copy_wanted {
            let ((x0, l0), (x1, l1)) = if (from_line, a.0) <= (to_line, b.0) { ((a.0, from_line), (b.0, to_line)) } else { ((b.0, to_line), (a.0, from_line)) };
            let (x0, x1) = (x0.saturating_sub(area.x) as usize, x1.saturating_sub(area.x) as usize);
            let mut text = String::new();
            let mut pos = 0usize;
            let mut take_line = |pos: usize, line: Option<&Line<'static>>| {
                let whole: String = line.map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).unwrap_or_default();
                let (from, to) = (if pos == l0 { x0 } else { 0 }, if pos == l1 { x1 } else { usize::MAX });
                let mut col = 0usize;
                let mut row = String::new();
                for c in whole.chars() {
                    if col >= from && col <= to {
                        row.push(c);
                    }
                    col += c.width().unwrap_or(0);
                }
                text.push_str(row.trim_end());
                if pos != l1 {
                    text.push('\n');
                }
            };
            for (i, item) in shown.iter().enumerate() {
                if i > 0 && gap(shown[i - 1], item) {
                    if pos >= l0 && pos <= l1 {
                        take_line(pos, None);
                    }
                    pos += 1;
                    if pos > l1 {
                        break;
                    }
                }
                let n = item_line_count(item);
                if pos + n <= l0 {
                    pos += n;
                    continue;
                }
                let skip = l0.saturating_sub(pos);
                let limit = (l1 + 1 - (pos + skip)).min(n - skip);
                for_each_item_line(item, skip, limit, |k, l| take_line(pos + skip + k, Some(l)));
                pos += n;
                if pos > l1 {
                    break;
                }
            }
            picked = Some(text);
        }
    }
    // The conversation starts at the top of the screen, with the LS Code header first.
    let rect = Rect::new(area.x, area.y, area.width, visible.len() as u16);
    f.render_widget(Paragraph::new(visible), rect);
    if app.scroll > 0 {
        let note = format!(" ↓ {} more lines below · end jumps down ", app.scroll);
        let w = (note.width() as u16).min(area.width);
        f.render_widget(Paragraph::new(plain(note, theme::selected())), Rect::new(area.x + area.width - w, area.y + area.height - 1, w, 1));
    }
    if let Some(text) = picked {
        app.selected_text = text;
    }
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

fn mode_style(mode: PermissionMode) -> Style {
    match mode {
        PermissionMode::Ask => theme::dim(),
        PermissionMode::AutoEdit => theme::info(),
        PermissionMode::Full => theme::bad(),
        PermissionMode::Plan => theme::plum(),
    }
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    if area.height == 0 {
        return;
    }
    let line = if app.busy {
        let secs = app.turn_started.elapsed().as_secs();
        let time = if secs >= 60 { format!("{}m {:02}s", secs / 60, secs % 60) } else { format!("{secs}s") };
        let stop = if app.state.goal.as_ref().is_some_and(|g| matches!(g.phase, GoalPhase::Working | GoalPhase::Judging)) { "esc esc to pause" } else { "esc esc to stop" };
        let mut spans = vec![Span::raw(" "), pulse(app.frame), Span::styled(format!(" {}…", activity(app)), theme::accent_bold()), Span::styled(format!("  {time} · ${:.4} · {stop}", app.totals.task_usd), theme::faint())];
        if app.thinking && !app.show_thinking {
            spans.push(Span::styled(" · ctrl+o to read the thinking", theme::faint()));
        }
        // A message from the app (a key was pressed) shows beside the activity instead of waiting for it to end.
        if let Some((hint, _)) = &app.hint {
            spans.push(Span::styled(format!("   {hint}"), theme::accent()));
        }
        Line::from(spans)
    } else if let Some((hint, _)) = &app.hint {
        Line::from(Span::styled(format!(" {hint}"), theme::accent()))
    } else {
        Line::default()
    };
    f.render_widget(Paragraph::new(line), area);
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    if area.height == 0 {
        return;
    }
    let mut left = vec![Span::styled(format!(" {}", app.state.mode.label()), mode_style(app.state.mode).add_modifier(Modifier::BOLD))];
    if let Some(b) = app.state.budget_usd {
        left.push(Span::styled(format!("  ·  budget ${b:.2}"), theme::faint()));
    }
    // This terminal's own choice, shown only when there is an address to use.
    let has_proxy = app.settings.proxy.as_deref().is_some_and(|p| !p.trim().is_empty());
    match has_proxy.then_some(((), app.settings.proxy_mode)) {
        Some((_, crate::settings::ProxyMode::Always)) => left.push(Span::styled("  ·  proxy on", theme::info())),
        Some((_, crate::settings::ProxyMode::WhenNeeded)) => left.push(Span::styled("  ·  proxy when needed", theme::faint())),
        _ => {}
    }
    if app.settings.short_replies {
        left.push(Span::styled("  ·  short replies", theme::ok()));
    }
    if !app.plugin_badge.is_empty() {
        let style = if app.plugin_badge.contains("untrusted") { theme::accent() } else { theme::info() };
        left.push(Span::styled(format!("  ·  {}", app.plugin_badge), style));
    }
    if let Some(stale_ver) = &app.service_stale {
        left.push(Span::styled(format!("  ·  service {stale_ver} (/daemon)"), theme::accent_bold()));
    } else if let Some(staged) = &app.staged_version {
        left.push(Span::styled(format!("  ·  ↑ {staged} ready (reopen)"), theme::ok()));
    } else if let Some(latest) = &app.latest_version {
        let badge = if crate::store::packaged() {
            format!("  ·  ↑ {latest} (Store · /update)")
        } else {
            format!("  ·  ↑ {latest} (/update)")
        };
        left.push(Span::styled(badge, theme::accent_bold()));
    }
    // While a sent message is edited, "/" types a slash and opens no commands (the input box says how the edit ends).
    if app.editing.is_none() {
        left.push(Span::styled("  ·  / commands", theme::faint()));
    }

    let mut right_spans: Vec<Span<'static>> = Vec::new();
    let mut model_part = app.state.model.clone();
    if let Some(e) = &app.state.effort {
        model_part.push_str(&format!(" ({e})"));
    }
    right_spans.push(Span::styled(model_part, theme::dim()));
    if app.totals.context_window > 0 && app.totals.context_tokens > 0 {
        let pct = (app.totals.context_tokens * 100 / app.totals.context_window).min(100);
        let pct_style = if pct >= 85 {
            theme::bad()
        } else if pct >= 70 {
            theme::accent()
        } else {
            theme::dim()
        };
        right_spans.push(Span::styled("  ·  ", theme::dim()));
        right_spans.push(Span::styled(format!("{pct}% context"), pct_style));
    }
    if app.totals.requests > 0 {
        right_spans.push(Span::styled(
            format!("  ·  {} tok  ·  ${:.4}", fmt_tokens(app.totals.input_tokens + app.totals.output_tokens), app.totals.value_usd),
            theme::dim(),
        ));
    }
    right_spans.push(Span::raw(" "));
    let left_w: usize = left.iter().map(|s| s.content.width()).sum();
    let right_w: usize = right_spans.iter().map(|s| s.content.width()).sum();
    let total = area.width as usize;
    if left_w + right_w + 1 <= total {
        left.push(Span::raw(" ".repeat(total - left_w - right_w)));
        left.extend(right_spans);
    } else if right_w < total {
        left = vec![Span::raw(" ".repeat(total - right_w))];
        left.extend(right_spans);
    }
    f.render_widget(Paragraph::new(Line::from(left)), area);
}

/// The line under the footer: the goal and how it stands, and what is running in the background.
/// It is only there when there is something to say.
pub fn tray_spans(app: &App, width: usize) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut jobs: Vec<Span<'static>> = Vec::new();
    let n = app.state.jobs.len();
    if n > 0 {
        jobs.push(Span::styled("● ", theme::info()));
        jobs.push(Span::styled(format!("{n} running in the background"), theme::info().add_modifier(Modifier::BOLD)));
        jobs.push(Span::styled(format!(": {}", cut(&app.state.jobs.join(", "), 44)), theme::dim()));
        jobs.push(Span::styled(" · /jobs ", theme::faint()));
    }
    // Timers the AI set for itself: how many, and when the next one goes off.
    if let Some((due, _)) = app.state.timers.first() {
        use chrono::TimeZone;
        let n = app.state.timers.len();
        let at = chrono::Local.timestamp_opt(*due as i64, 0).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default();
        if !jobs.is_empty() {
            jobs.push(Span::styled("  ", theme::faint()));
        }
        jobs.push(Span::styled("◷ ", theme::info()));
        jobs.push(Span::styled(if n == 1 { format!("timer set for {at}") } else { format!("{n} timers, next at {at}") }, theme::info().add_modifier(Modifier::BOLD)));
        jobs.push(Span::styled(" · /timers ", theme::faint()));
    }
    let jobs_w: usize = jobs.iter().map(|s| s.content.width()).sum();
    if let Some(g) = &app.state.goal {
        let next = (g.round + 1).min(g.rounds);
        let (mark, style, words) = match g.phase {
            GoalPhase::Planning => (pulse(app.frame), theme::accent_bold(), "working out the finish line".to_string()),
            GoalPhase::Review => (Span::styled("●", theme::accent()), theme::accent_bold(), "waiting for your OK".to_string()),
            GoalPhase::Working => (pulse(app.frame), theme::accent_bold(), format!("working · round {next} of {}", g.rounds)),
            GoalPhase::Judging => (pulse(app.frame), theme::info().add_modifier(Modifier::BOLD), format!("the judge is checking · round {next} of {}", g.rounds)),
            GoalPhase::Paused => (Span::styled("‖", theme::plum()), theme::plum().add_modifier(Modifier::BOLD), "paused · /goal to carry on".to_string()),
            GoalPhase::Approved => (Span::styled("✓", theme::ok()), theme::ok().add_modifier(Modifier::BOLD), format!("approved by the judge in round {}", g.round.max(1))),
            GoalPhase::NotApproved => (Span::styled("✗", theme::bad()), theme::bad().add_modifier(Modifier::BOLD), format!("not approved after {} rounds · /goal", g.rounds)),
            GoalPhase::Blocked => (Span::styled("!", theme::bad()), theme::bad().add_modifier(Modifier::BOLD), "needs you · /goal when ready".to_string()),
        };
        spans.push(Span::raw(" "));
        spans.push(mark);
        spans.push(Span::styled(" Goal ", theme::bold()));
        spans.push(Span::styled(words, style));
        if g.total > 0 {
            spans.push(Span::styled(format!(" · {}/{} done", g.met, g.total), if g.met == g.total { theme::ok() } else { theme::dim() }));
            if g.failed > 0 {
                spans.push(Span::styled(format!(" · {} failed", g.failed), theme::bad()));
            }
            if g.blocked > 0 {
                spans.push(Span::styled(format!(" · {} blocked", g.blocked), theme::bad()));
            }
        }
        let used: usize = spans.iter().map(|s| s.content.width()).sum();
        // The goal's own words take whatever room is left.
        let room = width.saturating_sub(used + jobs_w + 6);
        if room >= 12 {
            spans.push(Span::styled(format!("  {}", cut(g.text.lines().next().unwrap_or(""), room)), theme::dim()));
        }
    }
    if let Some(r) = &app.state.repeat {
        if !spans.is_empty() {
            spans.push(Span::styled("  · ", theme::faint()));
        } else {
            spans.push(Span::raw(" "));
        }
        let status = match (r.runs, r.max_runs) {
            (0, Some(m)) => format!("armed (0/{m})"),
            (0, None) => "armed".to_string(),
            (n, Some(m)) => format!("round {n}/{m}"),
            (n, None) => format!("round {n}"),
        };
        spans.push(Span::styled("↻ ", theme::info()));
        spans.push(Span::styled("Repeat ", theme::bold()));
        spans.push(Span::styled(status, theme::info().add_modifier(Modifier::BOLD)));
        let used: usize = spans.iter().map(|s| s.content.width()).sum();
        let suffix = " · /repeat off";
        let room = width.saturating_sub(used + jobs_w + suffix.width() + 4);
        if room >= 10 {
            spans.push(Span::styled(format!("  {}", cut(r.prompt.lines().next().unwrap_or(""), room)), theme::dim()));
        }
        spans.push(Span::styled(suffix, theme::faint()));
    }
    if !jobs.is_empty() {
        let used: usize = spans.iter().map(|s| s.content.width()).sum();
        if used == 0 {
            spans.push(Span::raw(" "));
        } else if used + jobs_w + 2 <= width {
            spans.push(Span::raw(" ".repeat(width - used - jobs_w)));
        } else {
            spans.push(Span::raw("  "));
        }
        spans.extend(jobs);
    }
    spans
}

fn tray_height(app: &App) -> u16 {
    if app.state.goal.is_some() || app.state.repeat.is_some() || !app.state.jobs.is_empty() || !app.state.timers.is_empty() { 1 } else { 0 }
}

/// The input as visual rows of characters, and which row and column the cursor is on.
fn input_rows(text: &str, cursor: usize, width: usize) -> (Vec<String>, usize, usize) {
    let width = width.max(4);
    let mut rows = vec![String::new()];
    let mut row_w = 0usize;
    let (mut cur_row, mut cur_col) = (0usize, 0usize);
    for (i, ch) in text.char_indices() {
        if i == cursor {
            cur_row = rows.len() - 1;
            cur_col = row_w;
        }
        if ch == '\n' {
            rows.push(String::new());
            row_w = 0;
            continue;
        }
        let cw = ch.width().unwrap_or(0);
        if row_w + cw > width {
            rows.push(String::new());
            row_w = 0;
            if i == cursor {
                cur_row = rows.len() - 1;
                cur_col = 0;
            }
        }
        rows.last_mut().unwrap().push(ch);
        row_w += cw;
    }
    if cursor >= text.len() {
        cur_row = rows.len() - 1;
        cur_col = row_w;
        if cur_col >= width {
            rows.push(String::new());
            cur_row += 1;
            cur_col = 0;
        }
    }
    (rows, cur_row, cur_col)
}

fn draw_input(f: &mut Frame, app: &App, area: Rect, layout: (Vec<String>, usize, usize)) {
    let border = if app.busy { theme::faint() } else { theme::accent() };
    let mut block = Block::bordered().border_type(BorderType::Rounded).border_style(border).padding(Padding::horizontal(1));
    // A sent message being edited says so on the box itself, with the keys that end the edit (the
    // desktop app's edit box says the same). The footer line is no place for it: a long model name
    // and the costs there push its whole left side out.
    if let Some(edit) = &app.editing {
        let turns = app.user_turns.len().saturating_sub(edit.index);
        let title = if turns > 1 { format!(" Editing message #{} · replaces {turns} turns on resend ", edit.index + 1) } else { format!(" Editing message #{} ", edit.index + 1) };
        block = block.title(Span::styled(title, theme::accent_bold())).title_bottom(Span::styled(" enter save & resend · shift+enter new line · esc cancel ", theme::faint()));
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let text_w = inner.width.saturating_sub(2) as usize;
    let (rows, cur_row, cur_col) = layout;
    let visible = inner.height as usize;
    let first = if cur_row >= visible { cur_row + 1 - visible } else { 0 };
    let mut lines = Vec::new();
    if app.input.is_empty() {
        let placeholder = if app.editing.is_some() {
            "Type the new words for this message, or press esc to leave it as it was"
        } else if app.busy {
            "Type your next message; it is sent when this task finishes"
        } else {
            "What should I do?"
        };
        lines.push(Line::from(vec![Span::styled("› ", theme::accent_bold()), Span::styled(cut(placeholder, text_w), theme::faint())]));
    } else {
        for (i, row) in rows.into_iter().enumerate().skip(first).take(visible) {
            let prompt = if i == 0 { Span::styled("› ", theme::accent_bold()) } else { Span::raw("  ") };
            // A message being edited is not a command, whatever it starts with.
            let style = if app.editing.is_none() && app.input.starts_with('/') && i == 0 { theme::accent() } else { theme::text() };
            lines.push(Line::from(vec![prompt, Span::styled(row, style)]));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
    if app.overlay.is_none() {
        f.set_cursor_position((inner.x + 2 + cur_col as u16, inner.y + (cur_row - first) as u16));
    }
}

fn draw_menu(f: &mut Frame, app: &App, above: Rect) {
    let menu = app.menu();
    if menu.is_empty() || above.y < 3 {
        return;
    }
    let selected = app.menu_selected.min(menu.len() - 1);
    let typed = app.input.strip_prefix('/').unwrap_or("").trim();

    enum MenuRow<'a> {
        Header(&'a str),
        Item(usize, &'a super::MenuItem),
    }

    let mut display: Vec<MenuRow> = Vec::with_capacity(menu.len() + 6);
    let mut last_group = "";
    let mut sel_row = 0usize;
    let grouped_headers = typed.is_empty();
    for (i, item) in menu.iter().enumerate() {
        if grouped_headers && !item.group.is_empty() && item.group != last_group {
            last_group = item.group;
            display.push(MenuRow::Header(item.group));
        }
        if i == selected {
            sel_row = display.len();
        }
        display.push(MenuRow::Item(i, item));
    }

    let max_h = above.y.saturating_sub(1).min(28).max(3).min(above.y);
    let h = (display.len() as u16 + 2).min(max_h);
    let w = above.width;
    let area = Rect::new(above.x, above.y.saturating_sub(h), w, h);
    f.render_widget(Clear, area);

    let title = if typed.is_empty() {
        " Commands · ↑↓ move · tab complete · enter run ".to_string()
    } else {
        format!(" Commands · /{typed} ({} match{}) ", menu.len(), if menu.len() == 1 { "" } else { "es" })
    };
    let rows = area.height.saturating_sub(2) as usize;
    let first = if sel_row >= rows {
        sel_row + 1 - rows
    } else {
        0
    };
    // Keep the group header directly above the selected item visible when scrolling upward.
    let first = if first > 0 && matches!(display.get(first.saturating_sub(1)), Some(MenuRow::Header(_))) && sel_row == first {
        first - 1
    } else {
        first
    };
    let more_above = first > 0;
    let more_below = first + rows < display.len();
    let footer = if more_above || more_below {
        format!(
            " {}{}/settings for all options · type to filter · esc close ",
            if more_above { "↑ " } else { "" },
            if more_below { "↓ more · " } else { "" },
        )
    } else {
        " /settings for providers, MCP, skills, limits & all options · type to filter · esc close ".to_string()
    };

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::accent())
        .title(Span::styled(title, theme::accent_bold()))
        .title_bottom(Span::styled(footer, theme::faint()));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let col_w = menu.iter().map(|c| c.name.width()).max().unwrap_or(9).clamp(9, 18);
    let inner_w = inner.width as usize;
    let lines: Vec<Line> = display
        .iter()
        .skip(first)
        .take(inner.height as usize)
        .map(|row| match row {
            MenuRow::Header(g) => {
                let prefix = format!("  {g}  ");
                let rule_len = inner_w.saturating_sub(prefix.width() + 1);
                let rule = "─".repeat(rule_len);
                Line::from(vec![
                    Span::styled(prefix, theme::accent_bold()),
                    Span::styled(rule, theme::faint()),
                ])
            }
            MenuRow::Item(i, c) => {
                // Keep the explicit "›/" selection marker so selection is clear without color.
                let name = format!("{}/{:<col_w$}", if *i == selected { "›" } else { " " }, cut(&c.name, col_w));
                // When filtering, show each match's category cleanly on the right instead of repeating headers.
                let tag = if !grouped_headers && !c.group.is_empty() && inner_w >= 48 {
                    format!("  [{}] ", c.group)
                } else {
                    String::new()
                };
                let about_budget = inner_w.saturating_sub(name.width() + tag.width() + 2);
                let about = cut(&c.about, about_budget);
                let gap = " ".repeat(inner_w.saturating_sub(name.width() + about.width() + tag.width() + 1));
                if *i == selected {
                    Line::from(vec![
                        Span::styled(name, theme::selected().fg(theme::pal().amber).add_modifier(Modifier::BOLD)),
                        Span::styled(format!(" {about}{gap}{tag}"), theme::selected()),
                    ])
                } else {
                    let mut spans = vec![
                        Span::styled(name, theme::accent()),
                        Span::styled(format!(" {about}{gap}"), theme::dim()),
                    ];
                    if !tag.is_empty() {
                        spans.push(Span::styled(tag, theme::faint()));
                    }
                    Line::from(spans)
                }
            }
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_permission(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(Overlay::Permission { title, summary, detail, access, always, scroll, .. }) = app.overlay.as_mut() else { return };
    f.render_widget(Clear, area);
    let title = match (title.as_deref(), &*access) {
        (Some(t), _) => t.to_string(),
        (None, Access::Shell) => " Run this command? ".to_string(),
        (None, Access::Mcp) => " Use this tool from an MCP server? ".to_string(),
        (None, Access::Server) => " Run this command on your server? ".to_string(),
        (None, Access::Publish) => " Publish this folder to the web? ".to_string(),
        (None, Access::Database) => " Run this on your database? ".to_string(),
        (None, Access::Schedule) => " Let the AI set this up? ".to_string(),
        (None, Access::Browser) => " Allow this in your browser? ".to_string(),
        (None, Access::Channel) => " Send this outbound message? ".to_string(),
        (None, Access::Write { inside_project: false }) => " Change a file outside this project? ".to_string(),
        (None, _) => " Make this change? ".to_string(),
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::accent())
        .title(Span::styled(title, theme::accent_bold()))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 3 {
        return;
    }
    let width = inner.width as usize;
    let mut body: Vec<Line> = vec![plain(cut(summary, width), theme::bold())];
    if let Some(d) = detail {
        let is_diff = matches!(access, Access::Write { .. });
        let all: Vec<(&str, Style)> = if is_diff { diff_rows(d) } else { d.lines().map(|l| (l, theme::text())).collect() };
        // Rows inside the box: the summary, the detail, a spacer and the answers. When the detail does
        // not fit, one more row goes to the "lines x-y of z" note.
        let fits = (inner.height as usize).saturating_sub(3);
        let room = if all.len() > fits { fits.saturating_sub(1) } else { fits };
        let max_scroll = all.len().saturating_sub(room);
        *scroll = (*scroll).min(max_scroll);
        for (l, style) in all.iter().skip(*scroll).take(room) {
            body.push(Line::from(vec![Span::styled("│ ", theme::faint()), Span::styled(cut(&l.replace('\t', "    "), width.saturating_sub(2)), *style)]));
        }
        if max_scroll > 0 {
            body.push(plain(format!("  lines {}-{} of {} · ↑↓ to scroll", *scroll + 1, (*scroll + room).min(all.len()), all.len()), theme::faint()));
        }
    }
    let p = theme::pal();
    let mut options = vec![Span::styled(" y ", theme::selected().fg(p.green).add_modifier(Modifier::BOLD)), Span::styled(" yes   ", theme::text())];
    if let Some(a) = always {
        options.push(Span::styled(" a ", theme::selected().fg(p.amber).add_modifier(Modifier::BOLD)));
        options.push(Span::styled(format!(" yes, and {}   ", cut(a, width.saturating_sub(40).max(16))), theme::text()));
    }
    options.push(Span::styled(" n ", theme::selected().fg(p.red).add_modifier(Modifier::BOLD)));
    options.push(Span::styled(" no", theme::text()));
    let body_h = inner.height.saturating_sub(1);
    f.render_widget(Paragraph::new(body), Rect::new(inner.x, inner.y, inner.width, body_h));
    f.render_widget(Paragraph::new(Line::from(options)), Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1));
}

fn permission_height(app: &App, screen: Rect) -> u16 {
    let Some(Overlay::Permission { detail, access, .. }) = &app.overlay else { return 0 };
    let is_diff = matches!(access, Access::Write { .. });
    let detail_lines = detail.as_deref().map(|d| if is_diff { diff_rows(d).len() } else { d.lines().count() }).unwrap_or(0) as u16;
    (detail_lines + 5).min(screen.height * 3 / 5).max(6).min(screen.height.saturating_sub(2))
}

fn draw_picker(f: &mut Frame, app: &App, above: Rect) {
    let Some(Overlay::Picker { title, items, selected, filter, kind }) = &app.overlay else { return };
    let visible: Vec<(usize, &super::PickItem)> = items.iter().enumerate().filter(|(_, i)| super::matches_filter(i, filter)).collect();

    enum PickRow<'a> {
        Header(&'a str),
        Item(usize, &'a super::PickItem),
    }

    let show_sections = filter.is_empty();
    let mut display: Vec<PickRow> = Vec::with_capacity(visible.len() + 6);
    let mut sel_row = 0usize;
    let mut last_section = "";
    let sel_pos = visible.iter().position(|(n, _)| n == selected).unwrap_or(0);
    for (pos, (_, item)) in visible.iter().enumerate() {
        if show_sections && !item.section.is_empty() && item.section != last_section {
            last_section = item.section;
            display.push(PickRow::Header(item.section));
        }
        if pos == sel_pos {
            sel_row = display.len();
        }
        display.push(PickRow::Item(pos, item));
    }

    let h = (display.len().max(1) as u16 + 3).min(above.y.saturating_sub(1)).max(4);
    let w = above.width;
    let area = Rect::new(above.x, above.y.saturating_sub(h), w, h);
    f.render_widget(Clear, area);
    let heading = if filter.is_empty() { format!(" {title} · type to filter ") } else { format!(" {title} · {filter} ") };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::accent())
        .title(Span::styled(heading, theme::accent_bold()))
        .title_bottom(Span::styled(if *kind == super::PickKind::Answer { " ↑↓ or tab choose · a number picks · enter select · esc cancel " } else { " ↑↓ or tab choose · enter select · esc cancel " }, theme::faint()));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let rows = inner.height as usize;
    let first = if sel_row >= rows { sel_row + 1 - rows } else { 0 };
    let first = if first > 0 && matches!(display.get(first.saturating_sub(1)), Some(PickRow::Header(_))) && sel_row == first {
        first - 1
    } else {
        first
    };
    let label_w = visible.iter().map(|(_, i)| i.label.width()).max().unwrap_or(0).min((inner.width as usize).saturating_sub(24).clamp(12, 60));
    let inner_w = inner.width as usize;
    let mut lines: Vec<Line> = Vec::new();
    if visible.is_empty() {
        lines.push(plain(" Nothing matches", theme::faint()));
    }
    for row in display.iter().skip(first).take(rows) {
        match row {
            PickRow::Header(sec) => {
                let prefix = format!("  {sec}  ");
                let rule_len = inner_w.saturating_sub(prefix.width() + 1);
                lines.push(Line::from(vec![
                    Span::styled(prefix, theme::accent_bold()),
                    Span::styled("─".repeat(rule_len), theme::faint()),
                ]));
            }
            PickRow::Item(pos, item) => {
                let mark = if item.current { "✓" } else { " " };
                let label = format!("{}{mark} {:<label_w$}  ", if *pos == sel_pos { "›" } else { " " }, cut(&item.label, label_w));
                let hint = cut(&item.hint, inner_w.saturating_sub(label.width() + 1));
                if *pos == sel_pos {
                    let pad = " ".repeat(inner_w.saturating_sub(label.width() + hint.width()));
                    lines.push(Line::from(vec![Span::styled(label, theme::selected().fg(theme::pal().amber).add_modifier(Modifier::BOLD)), Span::styled(format!("{hint}{pad}"), theme::selected())]));
                } else {
                    lines.push(Line::from(vec![Span::styled(label, theme::text()), Span::styled(hint, theme::faint())]));
                }
            }
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// The end of `s` that fits in `max_cols` terminal columns, so a long value keeps in view the part
/// being typed. Columns, not characters: a CJK character or most emoji take two (Unicode UAX #11).
/// A mark that joins the character before it (an accent, U+FE0F) never starts the slice on its own.
fn tail_width(s: &str, max_cols: usize) -> &str {
    let mut w = 0;
    let mut start = s.len();
    for (idx, ch) in s.char_indices().rev() {
        let cw = ch.width().unwrap_or(0);
        if w + cw > max_cols || (cw == 0 && w == max_cols) {
            break;
        }
        w += cw;
        start = idx;
    }
    let mut tail = &s[start..];
    // Some sequences are wider than their characters added up: a heart with its picture mark
    // (U+2764 U+FE0F) is drawn two columns wide. The terminal draws the whole, so the whole must fit.
    while tail.width() > max_cols {
        let mut rest = tail.chars();
        rest.next();
        tail = rest.as_str();
    }
    if tail.len() < s.len() {
        tail = tail.trim_start_matches(|c: char| c.width() == Some(0));
    }
    tail
}

/// A value that may hold line breaks, on one row with a "↵" where each line ends. A break left in is
/// not drawn, yet it still counts as a column, which put the cursor past the end of the text.
fn one_row(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', " ↵ ")
}

fn draw_prompt(f: &mut Frame, app: &App, above: Rect) {
    let Some(Overlay::Prompt { title, hint, value, kind }) = &app.overlay else { return };
    let mark = if matches!(kind, super::PromptKind::Budget) { "$ " } else { "› " };
    let w = above.width;
    let hint_lines = wrap_spans(vec![Span::styled(hint.clone(), theme::dim())], w.saturating_sub(4) as usize, "", "", theme::dim());
    let h = hint_lines.len() as u16 + 4;
    let area = Rect::new(above.x, above.y.saturating_sub(h), w, h);
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::accent())
        .title(Span::styled(format!(" {title} "), theme::accent_bold()))
        .title_bottom(Span::styled(" enter save · esc cancel ", theme::faint()))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    f.render_widget(block, area);
    // A long value keeps its end in view, where the typing happens, with a column after it for the cursor.
    let flat = one_row(value);
    let shown = tail_width(&flat, (inner.width as usize).saturating_sub(mark.width() + 1));
    let mut lines = hint_lines;
    lines.push(Line::default());
    lines.push(Line::from(vec![Span::styled(mark, theme::accent_bold()), Span::styled(shown.to_string(), theme::text())]));
    f.render_widget(Paragraph::new(lines), inner);
    let x = inner.x + (mark.width() + shown.width()) as u16;
    f.set_cursor_position((x.min(inner.right().saturating_sub(1)), inner.y + inner.height.saturating_sub(1)));
}

fn draw_form(f: &mut Frame, app: &App, above: Rect) {
    let Some(Overlay::Form { title, fields, index }) = &app.overlay else { return };
    let w = above.width;
    let label_w = fields.iter().map(|x| x.label.width()).max().unwrap_or(0);
    let hint_lines = wrap_spans(vec![Span::styled(fields[*index].hint.clone(), theme::dim())], w.saturating_sub(4) as usize, "", "", theme::dim());
    let h = (fields.len() as u16 + hint_lines.len() as u16 + 3).min(above.y.saturating_sub(1)).max(5);
    let area = Rect::new(above.x, above.y.saturating_sub(h), w, h);
    f.render_widget(Clear, area);
    let last = *index + 1 == fields.len();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::accent())
        .title(Span::styled(format!(" {title} · {} of {} ", index + 1, fields.len()), theme::accent_bold()))
        .title_bottom(Span::styled(
            match (last, title.as_str()) {
                (false, _) => " enter next · ↑ back · esc cancel ",
                (true, super::FORM_GOAL | super::FORM_RACE) => " enter start · ↑ back · esc cancel ",
                (true, super::FORM_DEPLOY) => " enter publish · ↑ back · esc cancel ",
                (true, _) => " enter save · ↑ back · esc cancel ",
            },
            theme::faint(),
        ))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let value_w = (inner.width as usize).saturating_sub(label_w + 4);
    let mut lines: Vec<Line> = Vec::new();
    let mut cursor = (inner.x, inner.y);
    for (i, field) in fields.iter().enumerate() {
        // A value of many lines (a pasted goal) is shown on one, with a mark where each line ends.
        let char_count = field.value.chars().count();
        let shown = if field.secret {
            "•".repeat(char_count.min(value_w))
        } else {
            // Measured in columns, as the terminal draws it: a CJK character or most emoji take two.
            let flat = one_row(&field.value);
            if flat.width() > value_w {
                let note = format!("[{} lines, {char_count} characters] …", field.value.lines().count().max(1));
                let keep = value_w.saturating_sub(note.width());
                if keep >= 12 { format!("{note}{}", tail_width(&flat, keep)) } else { tail_width(&flat, value_w).to_string() }
            } else {
                flat
            }
        };
        let active = i == *index;
        if active {
            let x = inner.x + (label_w + 3 + shown.width()) as u16;
            cursor = (x.min(inner.right().saturating_sub(1)), (inner.y + i as u16).min(inner.bottom().saturating_sub(1)));
        }
        lines.push(Line::from(vec![
            Span::styled(if active { "› " } else { "  " }, theme::accent_bold()),
            Span::styled(format!("{:<label_w$} ", field.label), if active { theme::bold() } else { theme::dim() }),
            Span::styled(shown, theme::text()),
        ]));
    }
    lines.push(Line::default());
    lines.extend(hint_lines);
    f.render_widget(Paragraph::new(lines), inner);
    f.set_cursor_position(cursor);
}

/// Highlights the mouse selection and notes the words under it. It runs across lines the way reading
/// does: from the start point to the end of that row, whole rows between, then up to the end point.
fn draw_selection(f: &mut Frame, app: &mut App) {
    let Some((a, b)) = app.selection else { return };
    let area = f.area();
    // In the conversation: the part of the selection that is on the screen is highlighted. Its words
    // were already read from the conversation itself, on screen or not.
    if let Some((from_line, to_line)) = app.selected_lines {
        let (top, rows, first) = app.pane;
        let ((x0, l0), (x1, l1)) = if (from_line, a.0) <= (to_line, b.0) { ((a.0, from_line), (b.0, to_line)) } else { ((b.0, to_line), (a.0, from_line)) };
        let buf = f.buffer_mut();
        for y in top..(top + rows).min(area.height) {
            let line = first + (y - top) as usize;
            if line < l0 || line > l1 {
                continue;
            }
            let from = if line == l0 { x0 } else { 0 };
            let to = if line == l1 { x1 } else { area.width.saturating_sub(1) };
            for x in from..=to.min(area.width.saturating_sub(1)) {
                buf[(x, y)].set_style(theme::picked());
            }
        }
        return;
    }
    let ((x0, y0), (x1, y1)) = if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) };
    let buf = f.buffer_mut();
    let mut text = String::new();
    for y in y0..=y1.min(area.height.saturating_sub(1)) {
        let from = if y == y0 { x0 } else { 0 };
        let to = if y == y1 { x1 } else { area.width.saturating_sub(1) };
        let mut row = String::new();
        for x in from..=to.min(area.width.saturating_sub(1)) {
            let cell = &mut buf[(x, y)];
            row.push_str(cell.symbol());
            cell.set_style(theme::picked());
        }
        text.push_str(row.trim_end());
        if y != y1 {
            text.push('\n');
        }
    }
    app.selected_text = text;
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let screen = f.area();
    if screen.width < 20 || screen.height < 6 {
        f.render_widget(Paragraph::new("Make the window a little larger to use LS Code."), screen);
        return;
    }
    let asking = matches!(app.overlay, Some(Overlay::Permission { .. }));
    let (bottom_h, input_layout) = if asking {
        (permission_height(app, screen), None)
    } else {
        let layout = input_rows(&app.input, app.cursor, screen.width.saturating_sub(6) as usize);
        let h = layout.0.len().clamp(1, MAX_INPUT_ROWS) as u16 + 2;
        (h, Some(layout))
    };
    let [transcript, status, bottom, footer, tray] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(bottom_h), Constraint::Length(1), Constraint::Length(tray_height(app))]).areas(screen);

    draw_transcript(f, app, transcript);
    draw_status(f, app, status);
    if asking {
        draw_permission(f, app, bottom);
    } else {
        draw_input(f, app, bottom, input_layout.unwrap());
        draw_menu(f, app, bottom);
        draw_picker(f, app, bottom);
        draw_prompt(f, app, bottom);
        draw_form(f, app, bottom);
    }
    draw_footer(f, app, footer);
    if tray.height > 0 {
        f.render_widget(Paragraph::new(Line::from(tray_spans(app, tray.width as usize))), tray);
    }
    draw_selection(f, app);
    // Last of all, the colours are fitted to what this terminal can show.
    super::colors::adapt(f.buffer_mut(), super::colors::depth());
}

#[cfg(test)]
mod tests {
    use super::{input_rows, one_row, tail_width};
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn the_end_of_a_value_is_cut_by_columns_not_characters() {
        assert_eq!(tail_width("hello world", 5), "world");
        assert_eq!(tail_width("abc", 10), "abc");
        assert_eq!(tail_width("abc", 0), "");
        assert_eq!(tail_width("", 4), "");
        // CJK characters and most emoji take two columns; one that would not fit whole is left out.
        assert_eq!(tail_width("你好尾巴", 4), "尾巴");
        assert_eq!(tail_width("你好尾巴", 5), "尾巴");
        assert_eq!(tail_width("😀😀Z", 3), "😀Z");
        // A heart with its picture mark: its characters add up to one column (1 + 0), but it is drawn two wide.
        assert_eq!(tail_width("❤\u{fe0f}❤\u{fe0f}Z", 3), "❤\u{fe0f}Z");
        // An accent stays with its letter, and never starts the slice without it.
        assert_eq!(tail_width("ae\u{301}", 1), "e\u{301}");
        assert_eq!(tail_width("e\u{301}x", 1), "x");
        assert_eq!(tail_width("a你\u{301}", 1), "");
        for s in ["plain ascii text", "你好尾巴你好尾巴", "😀a😀b😀c", "❤\u{fe0f}x❤\u{fe0f}y", "e\u{301}你e\u{301}😀"] {
            for max in 0..=12 {
                let t = tail_width(s, max);
                assert!(s.ends_with(t) && t.width() <= max, "{s:?} in {max} columns gave {t:?}");
            }
        }
    }

    #[test]
    fn line_breaks_become_one_mark_each() {
        assert_eq!(one_row("a\r\nb\rc\nd"), "a ↵ b ↵ c ↵ d");
        assert_eq!(one_row("one line"), "one line");
    }

    #[test]
    fn cursor_follows_wrapping_and_newlines() {
        let (rows, r, c) = input_rows("hello world", 11, 5);
        assert_eq!(rows, vec!["hello", " worl", "d"]);
        assert_eq!((r, c), (2, 1));
        let (rows, r, c) = input_rows("ab\ncd", 3, 10);
        assert_eq!(rows, vec!["ab", "cd"]);
        assert_eq!((r, c), (1, 0));
        let (_, r, c) = input_rows("", 0, 10);
        assert_eq!((r, c), (0, 0));
    }
}
