//! Draws whole screens into an in-memory terminal and checks what a user would see.
//! Run with `cargo test screen -- --nocapture` to look at the screens.

use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::UnboundedReceiver;
use unicode_width::UnicodeWidthStr;

use super::{App, Item, Kind, Overlay, render};
use crate::agent::{Command, Decision, EngineHandle, Event, State, Totals, TurnEnd};
use crate::api::{Capabilities, EffortLevel, ModelInfo, Pricing};
use crate::settings::{PermissionMode, Settings};
use crate::tools::Access;

/// Tests that write the settings files take this first: they share one folder.
static FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn model(id: &str, name: &str, tools: bool) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        name: name.into(),
        description: None,
        context_length: 200_000,
        max_output_tokens: 8192,
        pricing: Pricing { input_per_1m: 1.0, output_per_1m: 5.0 },
        capabilities: Capabilities { vision: false, video: false, audio: false, tools, reasoning: false },
        effort_levels: vec![EffortLevel { id: "low".into(), name: "Low".into() }, EffortLevel { id: "high".into(), name: "High".into() }],
        default_effort: None,
        free: false,
        free_until: String::new(),
        provider: String::new(),
        local: false,
        local_runtime: String::new(),
        local_size: String::new(),
        subscription: String::new(),
        team_name: String::new(),
        team_provider: String::new(),
        team_provider_id: String::new(),
        max_images: None,
        max_image_bytes: None,
        max_single_image_bytes: None,
    }
}

fn app() -> (App, UnboundedReceiver<Command>) {
    // Settings are saved when a choice is made; keep that away from the real home folder.
    unsafe { std::env::set_var("LSCODE_HOME", std::env::temp_dir().join("lscode-screen-tests")) };
    // And each test has a folder to itself, so tests running side by side do not write over each other.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let home = std::env::temp_dir().join("lscode-screen-tests").join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
    let (handle, rx) = EngineHandle::detached();
    let app = App {
        cwd: PathBuf::from("/home/sam/projects/shop-api"),
        email: "sam@example.com".into(),
        plan: "Pro".into(),
        models: vec![model("ls-coder", "LS Coder", true), model("ls-ultra", "LS Ultra", true), model("ls-lite", "LS Lite", false)],
        settings: Settings::default(),
        settings_seen: Settings::default(),
        waiting: None,
        asked_model: None,
        settings_rev: 0,
        handle,
        items: vec![Item::new(Kind::Welcome)],
        input: String::new(),
        cursor: 0,
        history: Vec::new(),
        history_pos: None,
        busy: false,
        thinking: false,
        show_thinking: false,
        expand_tools: false,
        settings_page: String::new(),
        pasted: Vec::new(),
        question: None,
        selection: None,
        selected_lines: None,
        dragging: false,
        pane: (0, 0, 0),
        selected_text: String::new(),
        copy_wanted: false,
        turn_started: Instant::now(),
        frame: 0,
        state: State { session: String::new(), title: String::new(), model: "ls-coder".into(), effort: None, mode: PermissionMode::Ask, budget_usd: None, goal: None, repeat: None, jobs: Vec::new(), timers: Vec::new(), settings: None, settings_rev: 0, cwd: String::new() },
        totals: Totals::default(),
        checkpoints: Vec::new(),
        mcp: Vec::new(),
        skills: Vec::new(),
        plugin_badge: String::new(),
        latest_version: None,
        staged_version: None,
        service_stale: None,
        daemon_session_id: None,
        async_tx: tokio::sync::mpsc::unbounded_channel().0,
        replaying: false,
        own_messages: std::collections::VecDeque::new(),
        user_turns: Vec::new(),
        editing: None,
        remote_available: true,
        own_allowed: true,
        local_allowed: true,
        provider_form: String::new(),
        notes: tokio::sync::mpsc::unbounded_channel().0,
        paste_tx: tokio::sync::mpsc::unbounded_channel().0,
        farewell: None,
        scroll: 0,
        overlay: None,
        menu_selected: 0,
        streaming: false,
        last_ctrl_c: None,
        paste_at: None,
        last_esc: None,
        view: (0, 0),
        marks: Vec::new(),
        wheel: (None, 0),
        hint: None,
        quit: false,
        signed_out: false,
        dirty: true,
    };
    (app, rx)
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| render::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        let mut line = String::new();
        for x in 0..w {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    println!("{}\n{out}{}", "=".repeat(w as usize), "=".repeat(w as usize));
    out
}

/// Each row as a terminal shows it (a wide character is one symbol over two cells), and where the cursor is.
fn rows_and_cursor(app: &mut App, w: u16, h: u16) -> (Vec<String>, (u16, u16)) {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| render::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer().clone();
    let rows: Vec<String> = (0..h)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < w {
                let symbol = buf[(x, y)].symbol();
                row.push_str(symbol);
                x += (symbol.width() as u16).max(1);
            }
            row
        })
        .collect();
    let at = terminal.backend().cursor_position();
    println!("{}\n{}\ncursor at x={} y={}", "=".repeat(w as usize), rows.join("\n"), at.x, at.y);
    (rows, (at.x, at.y))
}

/// The column just after the last `end` in a row from `rows_and_cursor`.
fn column_after(row: &str, end: &str) -> usize {
    let at = row.rfind(end).unwrap_or_else(|| panic!("{end:?} is not on the row: {row}"));
    row[..at + end.len()].width()
}

fn key(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn presses(text: &str) -> Vec<TermEvent> {
    text.chars().map(|c| TermEvent::Key(KeyEvent::new(if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) }, KeyModifiers::NONE))).collect()
}

#[test]
fn pasted_lines_that_arrive_as_key_presses_stay_one_message() {
    let (mut app, mut rx) = app();
    // A paste arrives all at once, and in more than one piece when it is long.
    app.on_terminal_batch(presses("first line\nsecond line\n\nfou"));
    app.on_terminal_batch(presses("rth line\n"));
    app.on_terminal_batch(presses("\nlast"));
    assert_eq!(app.input, "first line\nsecond line\n\nfourth line\n\nlast");
    assert!(recv(&mut rx).is_err(), "nothing is sent until enter is really pressed");

    // Typing, one key at a time, still sends on enter.
    let (mut app, mut rx) = super::screen_tests::app();
    for ev in presses("hi") {
        app.on_terminal_batch(vec![ev]);
    }
    app.on_terminal_batch(presses("\n"));
    assert!(app.input.is_empty() && recv(&mut rx).is_ok(), "enter sent the message");
}

#[test]
fn a_paste_into_the_goal_form_stays_in_the_goal_line() {
    let (mut app, mut rx) = app();
    app.open_goal_form();
    let brief = format!("Build the thing.\n\n1. first point\n2. second point\n{}", "long words ".repeat(900));
    // It arrives in pieces, one of them starting with a line break.
    let (a, rest) = brief.split_at(21);
    let (b, c) = rest.split_at(4000);
    for part in [a, b, c] {
        app.on_terminal_batch(presses(part));
    }
    let Some(Overlay::Form { fields, index, .. }) = &app.overlay else { panic!("the form is still open") };
    assert_eq!(*index, 0, "still on the goal line");
    assert_eq!(fields[0].value, brief, "all of it, line breaks included");
    assert!(fields[1].value.is_empty() && fields[2].value.is_empty(), "spending limit and rounds are untouched");
    let s = screen(&mut app, 100, 30);
    assert!(s.contains("lines, ") && s.contains("characters]"), "the form says how much was pasted: {s}");

    // A paste of several lines into a one-line answer stays there too.
    key(&mut app, KeyCode::Enter);
    app.on_terminal_batch(presses("12\n34\n"));
    let Some(Overlay::Form { fields, index, .. }) = &app.overlay else { panic!("the form is still open") };
    assert_eq!((*index, fields[1].value.as_str(), fields[2].value.as_str()), (1, "12 34", ""));
    assert!(recv(&mut rx).is_err(), "nothing was started by pasting");
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        key(app, KeyCode::Char(c));
    }
}

const DIFF: &str = "--- src/calc.py\n+++ src/calc.py\n@@ -1,2 +1,2 @@\n def add(a, b):\n-    return a - b\n+    return a + b\n";

#[test]
fn screen_welcome_and_slash_menu() {
    let (mut app, _rx) = app();
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("LS Code") && s.contains("sam@example.com · Pro plan") && s.contains("What should I do?"));
    assert!(s.contains("ask") && s.contains("ls-coder"));

    // Pressing "/" opens the clean, grouped menu of primary daily commands (settings-only options live in /settings).
    type_text(&mut app, "/");
    let s = screen(&mut app, 100, 34);
    for group in ["Models & mode", "Work & verify", "Session", "Workspace"] {
        assert!(s.contains(group), "slash menu shows group header {group}\n{s}");
    }
    for c in super::COMMANDS.iter().filter(|c| c.in_root) {
        assert!(s.contains(&format!("/{}", c.name)), "root slash menu lists /{}", c.name);
    }
    assert!(!s.contains("/proxy"), "settings-only /proxy stays out of the clean root / menu");
    assert!(!s.contains("/temperature"), "settings-only /temperature stays out of the clean root / menu");
    assert!(s.contains("Choose the model that does the work"));

    // Filtering after "/" searches ALL commands (including settings shortcuts) cleanly.
    type_text(&mut app, "mo");
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("/model") && s.contains("/mode") && !s.contains("/budget"));

    key(&mut app, KeyCode::Backspace);
    key(&mut app, KeyCode::Backspace);
    type_text(&mut app, "pr");
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("/providers") && s.contains("/proxy") && s.contains("Settings & setup"), "filtering surfaces settings commands under Settings & setup:\n{s}");

    // Non-ASCII case-expanding slash input and leading spaces after "/" must never panic.
    key(&mut app, KeyCode::Esc);
    type_text(&mut app, "/İa");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "/  cost");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("This session:"), "leading-space /  cost parsed cleanly:\n{s}");
}

#[test]
fn screen_model_picker_selects_and_tells_the_engine() {
    let (mut app, mut rx) = app();
    type_text(&mut app, "/model");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("LS Coder") && s.contains("LS Ultra"), "models are listed");
    assert!(s.contains("LS Lite"), "a model without tools is offered too");
    assert!(s.contains("✓ LS Coder"));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    assert!(app.overlay.is_none());
    assert!(matches!(recv(&mut rx), Ok(Command::SetModel(m)) if m == "ls-ultra"));
}

#[test]
fn screen_conversation_with_tools_and_permission() {
    let (mut app, mut rx) = app();
    type_text(&mut app, "Fix the failing test");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::Submit(t)) if t == "Fix the failing test"));
    app.on_engine(Event::TurnStarted);
    app.on_engine(Event::Text("I'll look at the test first.".into()));
    app.on_engine(Event::ToolStarted { id: "1".into(), summary: "Read test_calc.py".into(), detail: None, access: Access::Read });
    app.on_engine(Event::ToolFinished { id: "1".into(), ok: true, output: "...".into() });
    app.on_engine(Event::PermissionNeeded { id: 7, summary: "Edit src/calc.py".into(), detail: Some(DIFF.into()), access: Access::Write { inside_project: true }, call: None, guarded: false });
    let s = screen(&mut app, 100, 28);
    assert!(s.contains("› Fix the failing test") && s.contains("● Read test_calc.py"));
    assert!(s.contains("Make this change?") && s.contains("-    return a - b") && s.contains("+    return a + b"));
    assert!(s.contains("yes, and don't ask again for edits in this project"));
    assert!(s.contains("Waiting for your answer"));

    key(&mut app, KeyCode::Char('a'));
    assert!(matches!(recv(&mut rx), Ok(Command::Permission { id: 7, decision: Decision::Always })));
    app.on_engine(Event::ToolStarted { id: "2".into(), summary: "Edit src/calc.py".into(), detail: Some(DIFF.into()), access: Access::Write { inside_project: true } });
    app.on_engine(Event::ToolFinished { id: "2".into(), ok: true, output: "Edited src/calc.py.".into() });
    app.on_engine(Event::ToolStarted { id: "3".into(), summary: "Run python test_calc.py".into(), detail: Some("python test_calc.py".into()), access: Access::Shell });
    app.on_engine(Event::ToolFinished { id: "3".into(), ok: true, output: "all tests passed".into() });
    app.on_engine(Event::Text("Fixed. The bug was in `add` at src/calc.py:2:\n\n- it **subtracted** instead of adding\n\n```python\nreturn a + b\n```".into()));
    app.on_engine(Event::Usage(Totals { requests: 4, input_tokens: 9200, output_tokens: 410, value_usd: 0.0123, task_usd: 0.0123, context_tokens: 3100, context_window: 200_000, ..Default::default() }));
    app.on_engine(Event::TurnFinished(TurnEnd::Done));
    let s = screen(&mut app, 100, 30);
    assert!(s.contains("⎿ all tests passed"), "command output is shown");
    assert!(s.contains("• it subtracted instead of adding") && s.contains("│ return a + b"));
    assert!(s.contains("$0.0123") && s.contains("9.6k tok") && s.contains("1% context"));
    assert!(!s.contains("Working"));
}

#[test]
fn screen_a_change_shows_every_line_it_removes_or_adds_whatever_the_line_starts_with() {
    // GNU diffutils: "--- name" and "+++ name" head a file only before its first "@@" hunk. Inside one, a removed SQL
    // comment is written "--- note", a removed Markdown "---" "----" and an added "++i;" "+++i;". They were all left
    // out as if they were headings, so "Make this change?" asked about a change that seemed to remove nothing.
    let sql = "--- migrations/001.sql\n+++ migrations/001.sql\n@@ -1,4 +1,2 @@\n--- Keep: never drop users in prod\n CREATE TABLE users (id INT);\n--- audit trigger below is required\n CREATE TRIGGER audit AFTER DELETE ON users;\n";
    let (mut app, mut rx) = app();
    app.on_engine(Event::TurnStarted);
    app.on_engine(Event::PermissionNeeded { id: 9, summary: "Edit migrations/001.sql".into(), detail: Some(sql.into()), access: Access::Write { inside_project: true }, call: None, guarded: false });
    let s = screen(&mut app, 100, 30);
    assert!(s.contains("Make this change?") && s.contains("│ @@ -1,4 +1,2 @@"), "{s}");
    assert!(s.contains("│ --- Keep: never drop users in prod") && s.contains("│ --- audit trigger below is required"), "both removed comments are in the box:\n{s}");
    assert!(!s.contains("--- migrations/001.sql") && !s.contains("+++ migrations/001.sql"), "the file's own headings stay out:\n{s}");
    // In a short window the box scrolls, and its count takes in the removed lines too: 5 lines under the headings.
    let s = screen(&mut app, 100, 14);
    assert!(s.contains("of 5 · ↑↓ to scroll"), "{s}");
    key(&mut app, KeyCode::Char('y'));
    assert!(matches!(recv(&mut rx), Ok(Command::Permission { id: 9, decision: Decision::Once })));

    // The step's own card shows the same lines: a Markdown front matter fence taken out and a "++i;" put in.
    let md = "--- posts/hello.md\n+++ posts/hello.md\n@@ -1,5 +1,3 @@\n----\n title: Post\n draft: true\n----\n # Hello\n";
    let c = "--- main.c\n+++ main.c\n@@ -1,2 +1,3 @@\n int i = 0;\n+++i;\n loop();\n";
    app.on_engine(Event::ToolStarted { id: "1".into(), summary: "Edit posts/hello.md".into(), detail: Some(md.into()), access: Access::Write { inside_project: true } });
    app.on_engine(Event::ToolFinished { id: "1".into(), ok: true, output: "Edited posts/hello.md.".into() });
    app.on_engine(Event::ToolStarted { id: "2".into(), summary: "Edit main.c".into(), detail: Some(c.into()), access: Access::Write { inside_project: true } });
    app.on_engine(Event::ToolFinished { id: "2".into(), ok: true, output: "Edited main.c.".into() });
    let s = screen(&mut app, 100, 40);
    assert_eq!(s.matches("│ ----\n").count(), 2, "both front matter fences are shown as removed:\n{s}");
    assert!(s.contains("│ +++i;") && s.contains("│  int i = 0;"), "the added ++i; is shown:\n{s}");
    assert!(!s.contains("--- posts/hello.md") && !s.contains("+++ main.c"), "{s}");
}

#[test]
fn screen_shell_permission_and_denial() {
    let (mut app, mut rx) = app();
    app.on_engine(Event::TurnStarted);
    app.on_engine(Event::PermissionNeeded { id: 3, summary: "Run rm -rf build".into(), detail: Some("rm -rf build".into()), access: Access::Shell, call: None, guarded: false });
    let s = screen(&mut app, 90, 20);
    assert!(s.contains("Run this command?") && s.contains("rm -rf build"));
    assert!(!s.contains("don't ask again"), "a risky command has no always option");
    key(&mut app, KeyCode::Char('a'));
    assert!(app.overlay.is_some(), "a does nothing when always is not offered");
    key(&mut app, KeyCode::Esc);
    assert!(matches!(recv(&mut rx), Ok(Command::Permission { id: 3, decision: Decision::Deny })));

    app.on_engine(Event::PermissionNeeded { id: 4, summary: "Run cargo test".into(), detail: Some("cargo test".into()), access: Access::Shell, call: None, guarded: false });
    let s = screen(&mut app, 90, 20);
    assert!(s.contains("don't ask again for \"cargo test\" commands"));
}

#[test]
fn screen_small_window_and_long_input_do_not_break() {
    let (mut app, _rx) = app();
    type_text(&mut app, &"word ".repeat(120));
    for (w, h) in [(40u16, 12u16), (24, 8), (19, 5), (200, 50)] {
        let _ = screen(&mut app, w, h);
    }
    app.overlay = Some(Overlay::Permission { id: 1, title: None, summary: "Edit x".into(), detail: Some("+a\n".repeat(300)), access: Access::Write { inside_project: true }, always: None, scroll: 9999 });
    app.busy = true;
    let s = screen(&mut app, 60, 16);
    assert!(s.contains("of 300"));
}

#[test]
fn mode_cycles_with_shift_tab_and_budget_is_validated() {
    let (mut app, mut rx) = app();
    key(&mut app, KeyCode::BackTab);
    assert!(matches!(recv(&mut rx), Ok(Command::SetMode(PermissionMode::AutoEdit))));
    type_text(&mut app, "/budget abc");
    key(&mut app, KeyCode::Enter);
    assert!(recv(&mut rx).is_err(), "a budget that is not a number is not sent");
    type_text(&mut app, "/budget 1.5");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::SetBudget(Some(b))) if (b - 1.5).abs() < 1e-9));
}

#[test]
fn screen_goal_review_judge_and_subagents() {
    let (mut app, mut rx) = app();
    type_text(&mut app, "/goal make the tests pass");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::Goal(t)) if t == "make the tests pass"));
    app.on_engine(Event::TurnStarted);
    app.on_engine(Event::GoalReview { id: 9, criteria: vec!["python test_calc.py exits with code 0".into(), "The add function returns the sum".into()] });
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("Work until a judge confirms all of this?"));
    assert!(s.contains("1. python test_calc.py exits with code 0") && s.contains("2. The add function returns the sum"));
    key(&mut app, KeyCode::Char('y'));
    assert!(matches!(recv(&mut rx), Ok(Command::Permission { id: 9, decision: Decision::Once })));

    app.on_engine(Event::ToolStarted { id: "a".into(), summary: "Subagent: find the add function".into(), detail: None, access: Access::Read });
    app.on_engine(Event::ToolStarted { id: "b".into(), summary: "Subagent: read the tests".into(), detail: None, access: Access::Read });
    app.on_engine(Event::ToolProgress { id: "a".into(), text: "Search for def add".into() });
    app.on_engine(Event::ToolProgress { id: "a".into(), text: "Read src/calc.py".into() });
    app.on_engine(Event::ToolProgress { id: "b".into(), text: "Read test_calc.py".into() });
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("Read src/calc.py · step 2") && s.contains("Read test_calc.py · step 1"), "each subagent shows its own latest step");
    app.on_engine(Event::ToolFinished { id: "a".into(), ok: true, output: "3 requests, $0.0012".into() });
    app.on_engine(Event::ToolFinished { id: "b".into(), ok: true, output: "2 requests, $0.0008".into() });
    app.on_engine(Event::Judge { approved: false, round: 1, text: "- Not met: python test_calc.py exits with code 0 (ran it: AssertionError)".into(), from_report: false });
    app.on_engine(Event::Judge { approved: true, round: 2, text: "Every criterion verified.".into(), from_report: false });
    app.on_engine(Event::TurnFinished(TurnEnd::Done));
    let s = screen(&mut app, 100, 26);
    assert!(s.contains("2 steps · 3 requests, $0.0012"));
    assert!(s.contains("✗ Judge: not finished yet (round 1)") && s.contains("ran it: AssertionError"));
    assert!(s.contains("✓ Judge approved (round 2)"));
}

#[test]
fn screen_thinking_activity_and_wheel() {
    use crossterm::event::{Event as TermEvent, MouseEvent, MouseEventKind};
    let wheel = |app: &mut App, kind| app.on_terminal(TermEvent::Mouse(MouseEvent { kind, column: 10, row: 5, modifiers: KeyModifiers::NONE }));
    let (mut app, _rx) = app();
    type_text(&mut app, "Why does add() fail?");
    key(&mut app, KeyCode::Enter);
    app.on_engine(Event::TurnStarted);
    app.on_engine(Event::Reasoning("The test expects 5 but gets -1.\n".into()));
    app.on_engine(Event::Reasoning("So add() must be subtracting.".into()));
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("Thinking…") && s.contains("ctrl+o to read"), "thinking is visible while it happens");
    assert_eq!(s.matches("Thinking…").count(), 1, "and it is said once, not twice");
    assert!(!s.contains("must be subtracting"), "the thinking itself is folded away by default");

    app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("│ The test expects 5 but gets -1.") && s.contains("│ So add() must be subtracting."), "ctrl+o shows it");

    app.on_engine(Event::ToolStarted { id: "1".into(), summary: "Edit src/calc.py".into(), detail: Some(DIFF.into()), access: Access::Write { inside_project: true } });
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("Coding…") && s.contains("Thought for"), "the activity names what is happening; finished thinking says how long it took");
    app.on_engine(Event::ToolFinished { id: "1".into(), ok: true, output: String::new() });
    app.on_engine(Event::ToolStarted { id: "2".into(), summary: "Run python test_calc.py".into(), detail: None, access: Access::Shell });
    assert!(screen(&mut app, 100, 24).contains("Running a command…"));
    app.on_engine(Event::ToolFinished { id: "2".into(), ok: true, output: "ok".into() });
    app.on_engine(Event::Text("Fixed it.".into()));
    assert!(screen(&mut app, 100, 24).contains("Writing…"));
    app.on_engine(Event::TurnFinished(TurnEnd::Done));
    app.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("◆ Fixed it.") && !s.contains("must be subtracting"), "ctrl+o folds the thinking again");

    // The wheel moves the conversation, not the input's history.
    for n in 0..30 {
        app.on_engine(Event::Notice(format!("filler line {n}")));
    }
    let before = app.input.clone();
    assert!(screen(&mut app, 100, 24).contains("filler line 29"));
    wheel(&mut app, MouseEventKind::ScrollUp);
    wheel(&mut app, MouseEventKind::ScrollUp);
    assert_eq!(app.scroll, 6);
    let s = screen(&mut app, 100, 24);
    assert!(!s.contains("filler line 29") && s.contains("more lines below"), "scrolling up moves the conversation");
    assert_eq!(app.input, before, "and leaves the input alone");
    for _ in 0..5 {
        wheel(&mut app, MouseEventKind::ScrollDown);
    }
    assert_eq!(app.scroll, 0);
}

#[test]
fn screen_drag_selects_text_across_lines() {
    use crossterm::event::{Event as TermEvent, MouseButton, MouseEvent, MouseEventKind};
    let mouse = |app: &mut App, kind, column, row| app.on_terminal(TermEvent::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }));
    let (mut app, _rx) = app();
    app.items.clear();
    app.on_engine(Event::Notice("alpha beta gamma".into()));
    app.on_engine(Event::Notice("delta epsilon".into()));
    let s = screen(&mut app, 60, 12);
    let rows: Vec<&str> = s.lines().collect();
    let first = rows.iter().position(|r| r.contains("alpha beta gamma")).unwrap() as u16;
    let col = rows[first as usize].find("beta").unwrap() as u16;
    let second = rows.iter().position(|r| r.contains("delta epsilon")).unwrap() as u16;
    let end = rows[second as usize].find("delta").unwrap() as u16 + 4;

    // From the "b" of beta to the end of "delta", two rows further down (a blank line sits between).
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col, first);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), end, second);
    screen(&mut app, 60, 12);
    assert_eq!(app.selected_text, "beta gamma\n\n delta");
    // Dragging backwards selects the same text.
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), end, second);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), col, first);
    screen(&mut app, 60, 12);
    assert_eq!(app.selected_text, "beta gamma\n\n delta");
    // A plain click selects nothing, and typing clears the highlight.
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 3, 3);
    mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 3, 3);
    assert!(app.selection.is_none());
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col, first);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), col + 3, first);
    key(&mut app, KeyCode::Char('x'));
    assert!(app.selection.is_none() && app.input == "x");
}

#[test]
fn one_esc_does_not_stop_a_task_two_do() {
    let (mut app, _rx) = app();
    app.on_engine(Event::TurnStarted);
    let s = screen(&mut app, 100, 20);
    assert!(s.contains("esc esc to stop"));
    key(&mut app, KeyCode::Esc);
    assert!(app.last_esc.is_some(), "the first press only arms it");
    assert!(screen(&mut app, 100, 20).contains("Press esc again to stop the task"));
    assert!(app.busy);
    key(&mut app, KeyCode::Esc);
    assert!(app.last_esc.is_none(), "the second press went through");
    // A press long after the first one counts as a first press again.
    key(&mut app, KeyCode::Esc);
    app.last_esc = Some(Instant::now() - std::time::Duration::from_secs(10));
    key(&mut app, KeyCode::Esc);
    assert!(app.last_esc.map(|t| t.elapsed().as_secs() < 2).unwrap_or(false));
}

#[test]
fn screen_the_ai_asks_a_question_with_choices() {
    let (mut app, mut rx) = app();
    app.on_engine(Event::TurnStarted);
    app.on_engine(Event::Question { id: 4, question: "Which database should the new service use?".into(), options: vec!["PostgreSQL (recommended)".into(), "SQLite".into()] });
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("The AI asks: Which database should the new service use?"));
    assert!(s.contains("PostgreSQL (recommended)") && s.contains("SQLite") && s.contains("Something else"));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::Answer { id: 4, text }) if text == "SQLite"));
    assert!(app.overlay.is_none() && app.question.is_none());
    assert!(app.waiting.is_none());

    // "Something else" lets the user type the answer.
    app.on_engine(Event::Question { id: 5, question: "What should the page title be?".into(), options: vec!["Home".into(), "Welcome".into()] });
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    assert!(app.overlay.is_none() && app.question.is_some());
    type_text(&mut app, "Our shop");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::Answer { id: 5, text }) if text == "Our shop"));
    assert!(app.question.is_none());
    assert!(app.waiting.is_none());
    // A question left open when the task ends is put away.
    app.on_engine(Event::Question { id: 6, question: "Go on?".into(), options: vec!["Yes".into(), "No".into()] });
    app.on_engine(Event::TurnFinished(TurnEnd::Cancelled));
    assert!(app.overlay.is_none() && app.question.is_none());
}

#[test]
fn a_pasted_picture_shows_as_a_tag_and_is_sent_as_its_file() {
    let (mut app, mut rx) = app();
    app.pasted.push(PathBuf::from("/home/sam/.lscode/pastes/paste-1.png"));
    type_text(&mut app, "Why is [Image #1] cut off?");
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 100, 20).contains("› Why is [Image #1] cut off?"), "the conversation keeps the short tag");
    let sent = match recv(&mut rx) {
        Ok(Command::Submit(t)) => t,
        other => panic!("{other:?}"),
    };
    assert!(sent.starts_with("Why is \"") && sent.contains("paste-1.png\" cut off?") && !sent.contains("[Image"), "{sent}");
}

#[test]
fn screen_settings_lists_and_toggles() {
    let (mut app, mut rx) = app();
    app.settings.secrets_hidden = true;
    app.settings.disabled_skills.clear();
    app.settings.enabled_skills.clear();
    type_text(&mut app, "/settings");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 40);
    for row in ["Model", "Permission mode", "Proxy", "Skills", "MCP servers", "Secret firewall", "Auto routing", "Remote control", "Scheduled tasks"] {
        assert!(s.contains(row), "{row}");
    }
    assert!(s.contains("Secret firewall") && s.contains("on  ·  hides keys"));
    // The box runs the full width of the screen, like the input box.
    let top = s.lines().find(|l| l.contains("Settings ·") || l.contains(" Settings ")).unwrap();
    assert!(top.trim_end().chars().count() >= 108, "{top}");

    // Choosing the secret firewall row switches it and brings the list back on that row.
    // (Found by its name, so rows added above it do not move the test off it.)
    let row = match &app.overlay {
        Some(Overlay::Picker { items, .. }) => items.iter().position(|i| i.label == "Secret firewall").unwrap(),
        _ => panic!("the settings list is not open"),
    };
    for _ in 0..row {
        key(&mut app, KeyCode::Down);
    }
    key(&mut app, KeyCode::Enter);
    assert!(!app.settings.secrets_hidden, "the firewall is now off");
    assert!(matches!(&app.overlay, Some(Overlay::Picker { items, selected, .. }) if items[*selected].label == "Secret firewall" && items[*selected].hint.starts_with("off")));
    key(&mut app, KeyCode::Enter);
    assert!(app.settings.secrets_hidden, "and on again");

    // The skills page switches a skill on (ours start off, except plan) and tells the engine to reread them.
    app.open_settings("skills", "skill:debug");
    let s = screen(&mut app, 110, 40);
    assert!(s.contains("debug") && s.contains("Back"));
    key(&mut app, KeyCode::Enter);
    assert!(app.settings.enabled_skills.contains(&"debug".to_string()));
    assert!(matches!(recv(&mut rx), Ok(Command::ReloadSkills)));
    key(&mut app, KeyCode::Enter);
    assert!(app.settings.enabled_skills.is_empty() && app.settings.disabled_skills.is_empty());
    // The planning skill starts on, so choosing it switches it off.
    app.open_settings("skills", "skill:plan");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.disabled_skills, vec!["plan".to_string()]);
    key(&mut app, KeyCode::Enter);
    assert!(app.settings.disabled_skills.is_empty());

    // The proxy page asks for the address in a box of its own.
    app.open_settings("proxy", "proxy:set");
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 110, 40).contains("Proxy address"));
    type_text(&mut app, "10.0.0.5:8080:sam:pw123456");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.proxy.as_deref(), Some("http://sam:pw123456@10.0.0.5:8080"));
    let s = screen(&mut app, 110, 40);
    assert!(s.contains("Settings · Proxy") && s.contains("sam:****@10.0.0.5:8080"), "back on the proxy page with the password hidden");
    app.settings.proxy = None;
    app.save_settings();
}

#[test]
fn the_header_and_the_command_list_run_the_full_width() {
    let (mut app, _rx) = app();
    let s = screen(&mut app, 120, 20);
    let card = s.lines().find(|l| l.contains("LS Code")).unwrap();
    assert!(card.trim_end().chars().count() >= 118, "{card}");
    type_text(&mut app, "/");
    let s = screen(&mut app, 120, 40);
    let menu_top = s.lines().find(|l| l.starts_with('╭') && !l.contains("LS Code")).unwrap();
    assert!(menu_top.trim_end().chars().count() >= 118, "{menu_top}");
}

#[test]
fn setup_commands_open_a_screen_instead_of_printing_help() {
    let (mut app, _rx) = app();
    for (cmd, title) in [("/proxy", "Settings · Proxy"), ("/mcp", "Settings · MCP servers"), ("/skills", "Settings · Skills"), ("/server", "Settings · Servers"), ("/db", "Settings · Databases"), ("/channel", "Settings · Channels"), ("/remote", "Settings · Remote control")] {
        type_text(&mut app, cmd);
        key(&mut app, KeyCode::Enter);
        let s = screen(&mut app, 110, 40);
        assert!(s.contains(title), "{cmd} opens {title}");
        key(&mut app, KeyCode::Esc);
    }
    // /proxy: enter on the address row asks for it, enter saves it, and the list is back.
    app.settings.proxy = None;
    type_text(&mut app, "/proxy");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 110, 40).contains("Proxy address"));
    type_text(&mut app, "10.0.0.9:3128");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 40);
    assert!(s.contains("Settings · Proxy") && s.contains("10.0.0.9:3128") && s.contains("Forget the address"));
    app.settings.proxy = None;
    app.save_settings();
    key(&mut app, KeyCode::Esc);
    // The server list offers to add one, and that opens the form.
    type_text(&mut app, "/server");
    key(&mut app, KeyCode::Enter);
    if let Some(Overlay::Picker { items, selected, .. }) = &mut app.overlay {
        *selected = items.iter().position(|i| i.label == "Add a server").unwrap();
    }
    key(&mut app, KeyCode::Enter);
    assert!(matches!(&app.overlay, Some(Overlay::Form { title, .. }) if title == "Save a server"));
    key(&mut app, KeyCode::Esc);
    // Typed forms still work as before.
    type_text(&mut app, "/mcp catalog");
    key(&mut app, KeyCode::Enter);
    assert!(app.overlay.is_none());
    // The catalog really lists Semgrep, which is the security scanner the site and the skills promise.
    assert!(screen(&mut app, 120, 60).contains("semgrep"));
}

#[test]
fn the_header_card_lines_up_with_the_input_box_on_both_sides() {
    let (mut app, _rx) = app();
    let s = screen(&mut app, 100, 24);
    let tops: Vec<&str> = s.lines().filter(|l| l.contains('╭')).collect();
    assert!(tops.len() >= 2, "the header card and the input box");
    for l in &tops {
        let chars: Vec<char> = l.chars().collect();
        assert_eq!(chars[0], '╭', "{l}");
        assert_eq!(chars[99], '╮', "{l}");
    }
}

#[test]
fn the_connecting_line_gives_way_to_the_result() {
    let (mut app, _rx) = app();
    app.on_engine(Event::Notice("Connecting to 2 MCP servers...".into()));
    assert!(screen(&mut app, 110, 30).contains("Connecting to 2 MCP servers..."));
    app.on_engine(Event::Notice("MCP servers connected: context7 (2 tools), playwright (21 tools).".into()));
    let s = screen(&mut app, 110, 30);
    assert!(s.contains("MCP servers connected: context7 (2 tools), playwright (21 tools).") && !s.contains("Connecting to"), "{s}");
}

#[test]
fn skills_and_mcp_tools_show_what_they_are_doing() {
    let (mut app, _rx) = app();
    app.on_engine(Event::TurnStarted);
    // A skill: its own step, with what it is for and that it is now in use.
    app.on_engine(Event::ToolStarted { id: "s1".into(), summary: "Skill debug".into(), detail: Some("Find the real cause of a bug before changing code".into()), access: Access::Read });
    app.on_engine(Event::ToolFinished { id: "s1".into(), ok: true, output: "Loaded 28 lines of instructions. Following them now.".into() });
    // An MCP tool while it runs: which server, what it was asked, and the status line names the server.
    app.on_engine(Event::ToolStarted { id: "m1".into(), summary: "MCP context7: resolve-library-id".into(), detail: Some("libraryName: \"next.js\"".into()), access: Access::Mcp });
    let s = screen(&mut app, 110, 30);
    assert!(s.contains("● Skill debug") && s.contains("⎿ Find the real cause of a bug before changing code") && s.contains("⎿ Loaded 28 lines of instructions. Following them now."), "{s}");
    assert!(s.contains("MCP context7: resolve-library-id") && s.contains("⎿ libraryName: \"next.js\""), "{s}");
    assert!(s.contains("Using context7…"), "{s}");
    // Once it has been running a while, the step shows for how long.
    if let Some(Item { kind: Kind::Tool(t), .. }) = app.items.last_mut() {
        t.started = Instant::now() - std::time::Duration::from_secs(7);
    }
    assert!(screen(&mut app, 110, 30).contains("MCP context7: resolve-library-id · 7s"));
    // Finished: the start of what came back, and how long it took.
    app.on_engine(Event::ToolFinished { id: "m1".into(), ok: true, output: "Next.js (/vercel/next.js)\nThe React framework\n(41 lines, 3.2 KB in all)".into() });
    let s = screen(&mut app, 110, 30);
    assert!(s.contains("● MCP context7: resolve-library-id · 7s") && s.contains("⎿ Next.js (/vercel/next.js)") && s.contains("⎿ (41 lines, 3.2 KB in all)"), "{s}");
    assert!(!s.contains("Using context7…"));
    // A failed one says why.
    app.on_engine(Event::ToolStarted { id: "m2".into(), summary: "MCP github: list_issues".into(), detail: None, access: Access::Mcp });
    app.on_engine(Event::ToolFinished { id: "m2".into(), ok: false, output: "The github server failed: no answer after 60 seconds".into() });
    assert!(screen(&mut app, 110, 30).contains("⎿ The github server failed: no answer after 60 seconds"));
}

fn goal_state(phase: crate::agent::GoalPhase, round: u32) -> State {
    State { session: String::new(), title: String::new(), model: "ls-coder".into(), effort: None, mode: PermissionMode::Ask, budget_usd: None, goal: Some(crate::agent::GoalState { text: "make every test pass".into(), phase, round, rounds: 8, ..Default::default() }), repeat: None, jobs: Vec::new(), timers: Vec::new(), settings: None, settings_rev: 0, cwd: String::new() }
}

#[test]
fn screen_the_browser_pointer_and_windows_are_switched_in_settings_and_by_command() {
    let _files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, mut rx) = app();
    Settings::default().save().unwrap();
    // As it comes: the pointer is on, and the AIs share one browser window.
    assert!(!app.settings.browser_pointer_off && !app.settings.browser_windows);
    let open_before = Settings::for_new_session();
    // What the engine was last told, which is what the browser is run with.
    fn told(rx: &mut UnboundedReceiver<Command>) -> Option<Settings> {
        let mut last = None;
        while let Ok(c) = rx.try_recv() {
            if let Command::Settings { settings, .. } = c {
                last = Some(*settings);
            }
        }
        last
    }

    type_text(&mut app, "/settings");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 150, 46);
    assert!(s.lines().any(|l| l.contains("Browser pointer") && l.contains("on  ·  shows where the AI clicks and scrolls")), "{s}");
    assert!(s.lines().any(|l| l.contains("Browser windows") && l.contains("one, shared  ·  a window for each AI")), "{s}");
    // Choosing a row switches it, brings the list back on that row saying how it is now, and tells the engine.
    let go_to = |app: &mut App, label: &str| {
        let (row, at) = match &app.overlay {
            Some(Overlay::Picker { items, selected, .. }) => (items.iter().position(|i| i.label == label).unwrap(), *selected),
            _ => panic!("the settings list is not open"),
        };
        for _ in 0..row.abs_diff(at) {
            key(app, if row > at { KeyCode::Down } else { KeyCode::Up });
        }
        key(app, KeyCode::Enter);
    };
    go_to(&mut app, "Browser pointer");
    assert!(app.settings.browser_pointer_off);
    assert!(matches!(&app.overlay, Some(Overlay::Picker { items, selected, .. }) if items[*selected].label == "Browser pointer" && items[*selected].hint.starts_with("off")));
    assert!(told(&mut rx).is_some_and(|s| s.browser_pointer_off && !s.browser_windows));
    go_to(&mut app, "Browser windows");
    assert!(app.settings.browser_windows);
    assert!(matches!(&app.overlay, Some(Overlay::Picker { items, selected, .. }) if items[*selected].label == "Browser windows" && items[*selected].hint.starts_with("one for each AI")));
    assert!(told(&mut rx).is_some_and(|s| s.browser_pointer_off && s.browser_windows));
    // Both are where new sessions start; a session that was already open keeps its own.
    let next = Settings::for_new_session();
    assert!(next.browser_pointer_off && next.browser_windows);
    assert!(!open_before.browser_pointer_off && !open_before.browser_windows);
    key(&mut app, KeyCode::Esc);

    // The same by command: named on or off, or switched to the other when neither is named.
    for (typed, pointer_off, windows, says) in [
        ("/browser pointer on", false, true, "The browser pointer is on"),
        ("/browser pointer off", true, true, "The browser pointer is off"),
        ("/browser pointer", false, true, "The browser pointer is on"),
        ("/browser windows off", false, false, "The AIs share one browser window again"),
        ("/browser windows on", false, true, "Each AI now works in a browser window of its own"),
        ("/browser windows", false, false, "The AIs share one browser window again"),
        ("/browser cursor off", true, false, "The browser pointer is off"),
        ("/browser pointer on", false, false, "The browser pointer is on"),
    ] {
        type_text(&mut app, typed);
        key(&mut app, KeyCode::Enter);
        assert_eq!((app.settings.browser_pointer_off, app.settings.browser_windows), (pointer_off, windows), "{typed}");
        assert!(matches!(app.items.last().map(|i| &i.kind), Some(Kind::Notice(t)) if t.starts_with(says)), "{typed}");
        assert!(told(&mut rx).is_some_and(|s| (s.browser_pointer_off, s.browser_windows) == (pointer_off, windows)), "{typed}: the engine is told");
        let next = Settings::for_new_session();
        assert_eq!((next.browser_pointer_off, next.browser_windows), (pointer_off, windows), "{typed}: saved for new sessions");
    }
    // Neither changes which browser is used, and the plain command says how both are set.
    assert!(!app.settings.browser_own);
    type_text(&mut app, "/browser");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(app.items.last().map(|i| &i.kind), Some(Kind::Notice(t)) if t.contains("/browser pointer on|off") && t.contains("(now on)") && t.contains("/browser windows on|off") && t.contains("(now off)")));
}

#[test]
fn screen_goal_is_asked_for_step_by_step() {
    let (mut app, mut rx) = app();
    type_text(&mut app, "/goal");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("New goal · 1 of 3") && s.contains("What should be true when this is finished?"), "the first question is the goal itself");
    // Nothing typed: enter does not move on.
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 100, 24).contains("New goal · 1 of 3"));
    type_text(&mut app, "make every test pass");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("New goal · 2 of 3") && s.contains("Blank = no limit"));
    type_text(&mut app, "3");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("New goal · 3 of 3") && s.contains("Blank = 8") && s.contains("enter start"));
    type_text(&mut app, "5");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::SetBudget(Some(b))) if (b - 3.0).abs() < 1e-9), "the limit that was typed is set first");
    assert!(matches!(recv(&mut rx), Ok(Command::GoalStart { text, rounds: Some(5) }) if text == "make every test pass"));
    assert!(app.overlay.is_none());

    // A wrong number does not start anything.
    type_text(&mut app, "/goal");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "x");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "900");
    key(&mut app, KeyCode::Enter);
    assert!(recv(&mut rx).is_err());
    assert!(screen(&mut app, 100, 24).contains("Rounds is a whole number from 1 to 50"));
}

#[test]
fn screen_goal_status_pause_and_resume() {
    use crate::agent::GoalPhase;
    let (mut app, mut rx) = app();
    // No goal and no jobs: the line is not there at all.
    let s = screen(&mut app, 110, 20);
    assert!(!s.contains("Goal ") && s.lines().last().unwrap().contains("ls-coder"), "the footer is the last line when there is nothing to report");

    app.on_engine(Event::TurnStarted);
    app.on_engine(Event::State(goal_state(GoalPhase::Working, 1)));
    let s = screen(&mut app, 110, 20);
    let last = s.lines().last().unwrap().to_string();
    assert!(last.contains("Goal working · round 2 of 8") && last.contains("make every test pass"), "{last}");
    assert!(s.contains("esc esc to pause"));

    // /goal while it runs offers to pause; pausing stops the work.
    type_text(&mut app, "/goal");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 24);
    assert!(s.contains("Pause the goal") && s.contains("Keep going"));
    key(&mut app, KeyCode::Esc);

    app.on_engine(Event::State(goal_state(GoalPhase::Judging, 1)));
    assert!(screen(&mut app, 110, 20).lines().last().unwrap().contains("the judge is checking · round 2 of 8"));

    app.on_engine(Event::State(goal_state(GoalPhase::Paused, 1)));
    app.on_engine(Event::TurnFinished(TurnEnd::Cancelled));
    let s = screen(&mut app, 110, 20);
    assert!(s.contains("Goal paused. Nothing is lost") && !s.contains("Stopped."));
    assert!(s.lines().last().unwrap().contains("‖ Goal paused · /goal to carry on"));

    // /goal on a paused goal: carry on, another one, or drop it.
    type_text(&mut app, "/goal");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 24);
    assert!(s.contains("Carry on with the goal") && s.contains("Start a different goal") && s.contains("Drop the goal"));
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::GoalResume)));

    type_text(&mut app, "/goal drop");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::GoalDrop)));

    app.on_engine(Event::State(goal_state(GoalPhase::Approved, 3)));
    assert!(screen(&mut app, 110, 20).lines().last().unwrap().contains("✓ Goal approved by the judge in round 3"));
    app.on_engine(Event::State(goal_state(GoalPhase::NotApproved, 8)));
    assert!(screen(&mut app, 110, 20).lines().last().unwrap().contains("✗ Goal not approved after 8 rounds"));
    app.on_engine(Event::State(goal_state(GoalPhase::Blocked, 2)));
    assert!(screen(&mut app, 110, 20).lines().last().unwrap().contains("! Goal needs you"));
}

#[test]
fn screen_background_jobs_show_under_the_footer() {
    use crate::agent::GoalPhase;
    let (mut app, _rx) = app();
    let mut st = goal_state(GoalPhase::Working, 0);
    st.goal = None;
    st.jobs = vec!["npm run dev".into(), "cargo watch -x test".into()];
    app.on_engine(Event::State(st.clone()));
    let s = screen(&mut app, 110, 20);
    let last = s.lines().last().unwrap().to_string();
    assert!(last.contains("2 running in the background: npm run dev, cargo watch -x test") && last.contains("/jobs"), "{last}");
    // With a goal as well, both fit on the one line; on a narrow screen the goal's words give way first.
    st.goal = goal_state(GoalPhase::Working, 0).goal;
    app.on_engine(Event::State(st));
    let last = screen(&mut app, 120, 20).lines().last().unwrap().to_string();
    assert!(last.contains("Goal working · round 1 of 8") && last.contains("2 running in the background"), "{last}");
    let last = screen(&mut app, 70, 20).lines().last().unwrap().to_string();
    assert!(last.contains("Goal working") && last.contains("2 running in the background"), "{last}");
}

#[test]
fn screen_deploy_and_race_ask_instead_of_printing_instructions() {
    let (mut app, mut rx) = app();
    type_text(&mut app, "/deploy");
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 100, 24).contains("Publish a site · 1 of 2"));
    type_text(&mut app, "dist");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "shop");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::Deploy { folder, name: Some(n) }) if folder == "dist" && n == "shop"));

    type_text(&mut app, "/race");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("Race two models · 1 of 3") && s.contains("Models you can race: ls-coder, ls-ultra"));
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "add a test");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::Race { models, task }) if models == vec!["ls-coder".to_string(), "ls-ultra".to_string()] && task == "add a test"));
}

#[test]
fn screen_limits_are_changed_in_settings() {
    let (mut app, _rx) = app();
    assert_eq!(app.settings.limit("judge"), 100, "the judge gets 100 steps unless told otherwise");
    assert_eq!((app.settings.limit("rounds"), app.settings.limit("research")), (8, 40));
    app.open_settings("limits", "");
    let s = screen(&mut app, 110, 24);
    assert!(s.contains("Settings · Limits") && s.contains("Judge steps") && s.contains("100 (the default)") && s.contains("Goal rounds") && s.contains("Research steps"));
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 24);
    assert!(matches!(&app.overlay, Some(Overlay::Prompt { title, value, .. }) if title == "Judge steps" && value == "100"), "choosing a limit asks for its new value");
    assert!(s.contains("Judge steps") && s.contains("Leave blank for the default, 100"));
    for _ in 0..3 {
        key(&mut app, KeyCode::Backspace);
    }
    type_text(&mut app, "250");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.limit("judge"), 250);
    assert!(screen(&mut app, 110, 24).contains("250  ·  steps"), "the page shows the new value");
    // Out of range is refused and nothing changes; blank goes back to the default.
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "9");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.limit("judge"), 250);
    key(&mut app, KeyCode::Enter);
    for _ in 0..3 {
        key(&mut app, KeyCode::Backspace);
    }
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.limit("judge"), 100);
    assert!(app.settings.judge_max_steps.is_none());
}

#[test]
fn screen_a_session_can_be_named() {
    let (mut app, mut rx) = app();
    // With the name after the command, it is sent straight away.
    type_text(&mut app, "/rename Payment bug in checkout");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::Rename(n)) if n == "Payment bug in checkout"));
    // The engine reports the name back; /rename alone then asks, starting from that name.
    let mut st = app.state.clone();
    st.title = "Payment bug in checkout".into();
    app.on_engine(Event::State(st));
    type_text(&mut app, "/rename");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 24);
    assert!(matches!(&app.overlay, Some(Overlay::Prompt { title, value, .. }) if title == "Name this session" && value == "Payment bug in checkout"));
    assert!(s.contains("Name this session") && s.contains("what /resume lists this session under"));
    type_text(&mut app, " v2");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::Rename(n)) if n == "Payment bug in checkout v2"));
    assert!(app.overlay.is_none());
}

#[test]
fn screen_a_long_value_of_wide_characters_keeps_its_end_and_the_cursor_in_the_box() {
    // CJK characters and most emoji take two columns (Unicode UAX #11), so a value that fits by its
    // number of characters can still be twice as wide as the box. 40 columns leave 33 for the value.
    for (typed, end) in [
        (format!("{}好尾巴", "你".repeat(27)), "好尾巴"),
        (format!("{}Z", "😀".repeat(19)), "😀Z"),
        // A heart with its picture mark (U+FE0F) is two characters and two columns.
        (format!("{}Z", "❤\u{fe0f}".repeat(20)), "❤\u{fe0f}Z"),
    ] {
        let (mut app, _rx) = app();
        type_text(&mut app, "/rename");
        key(&mut app, KeyCode::Enter);
        app.on_terminal_batch(vec![TermEvent::Paste(typed.clone())]);
        assert!(matches!(&app.overlay, Some(Overlay::Prompt { value, .. }) if *value == typed), "all of it was taken");
        let (rows, (x, y)) = rows_and_cursor(&mut app, 40, 12);
        let row = &rows[y as usize];
        assert!(row.contains("› ") && row.contains(end), "the end of what was typed is in view: {row}");
        assert!(row.trim_end().ends_with('│'), "the box keeps its right side: {row}");
        assert_eq!(x as usize, column_after(row, end), "the cursor sits right after the last character: {row}");
        assert!(x < 39, "the cursor is inside the box (x = {x})");
    }
}

#[test]
fn screen_a_form_line_of_wide_characters_keeps_its_end_and_the_cursor_in_the_box() {
    let (mut app, _rx) = app();
    app.open_goal_form();
    // 30 characters fit the 38 columns this line has at 60 wide by count, but they take 60 columns.
    let goal = format!("{}好尾巴", "你".repeat(27));
    app.on_terminal_batch(vec![TermEvent::Paste(goal.clone())]);
    assert!(matches!(&app.overlay, Some(Overlay::Form { fields, .. }) if fields[0].value == goal));
    let (rows, (x, y)) = rows_and_cursor(&mut app, 60, 20);
    let row = &rows[y as usize];
    assert!(row.contains("Goal") && row.contains("[1 lines, 30 characters] …") && row.contains("好尾巴"), "the form says how much there is and shows its end: {row}");
    assert!(row.trim_end().ends_with('│'), "the box keeps its right side: {row}");
    assert_eq!(x as usize, column_after(row, "好尾巴"), "the cursor sits right after the last character: {row}");
}

#[test]
fn screen_a_one_line_box_shows_a_value_of_several_lines_on_one_row_with_a_mark_where_each_line_ends() {
    // A name given on another screen can hold a line break; /rename starts from it. (A sent message is
    // edited in the input instead, where its lines stay lines: see the /edit tests below.)
    let (mut app, _rx) = app();
    app.state.title = "first line\nsecond line".into();
    type_text(&mut app, "/rename");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(&app.overlay, Some(Overlay::Prompt { value, .. }) if value == "first line\nsecond line"), "the value is there to edit, line break and all");
    let (rows, (x, y)) = rows_and_cursor(&mut app, 80, 14);
    let row = &rows[y as usize];
    assert!(row.contains("› first line ↵ second line"), "the line break is shown as a mark: {row}");
    assert_eq!(x as usize, column_after(row, "second line"), "the cursor sits right after the last character: {row}");
}

/// The row that holds `text`, and its number.
fn row_with<'a>(rows: &'a [String], text: &str) -> (usize, &'a String) {
    rows.iter().enumerate().find(|(_, r)| r.contains(text)).unwrap_or_else(|| panic!("no row holds {text:?}:\n{}", rows.join("\n")))
}

#[test]
fn screen_edit_puts_the_message_in_the_input_with_its_lines_cursor_keys_paste_and_no_length_cap() {
    let (mut app, mut rx) = app();
    app.user_turns = vec!["fix the build\nthen run tests\nEND".into(), "second message".into()];
    type_text(&mut app, "/edit 1");
    key(&mut app, KeyCode::Enter);
    assert!(app.overlay.is_none(), "no one-line box: the input itself is the editor");
    assert!(matches!(&app.editing, Some(e) if e.index == 0));
    assert_eq!((app.input.as_str(), app.cursor), ("fix the build\nthen run tests\nEND", app.input.len()), "the whole message, cursor at its end");

    // Each line on a row of its own, the box says what is going on, and the cursor is right after the text.
    let (rows, (x, y)) = rows_and_cursor(&mut app, 60, 20);
    let (top, _) = row_with(&rows, "› fix the build");
    assert!(rows[top + 1].contains("  then run tests") && rows[top + 2].contains("  END"), "the line breaks are kept:\n{}", rows.join("\n"));
    assert_eq!((y as usize, x as usize), (top + 2, column_after(&rows[top + 2], "END")), "the cursor sits right after the last character");
    assert!(rows[top - 1].contains("Editing message #1 · replaces 2 turns on resend"), "the box says which message: {}", rows[top - 1]);
    assert!(rows[top + 3].contains("enter save & resend") && rows[top + 3].contains("esc cancel"), "and how to finish: {}", rows[top + 3]);
    assert!(!rows.iter().any(|r| r.contains("↵")), "no marks in place of line breaks");
    assert!(rows[top + 4].contains("ask") && !rows[top + 4].contains("/ commands"), "the footer does not offer commands that an edit turns off: {}", rows[top + 4]);
    // A narrow window cuts the words on the border short, never the box or the cursor.
    for w in [20u16, 28, 40] {
        let (rows, (x, _)) = rows_and_cursor(&mut app, w, 16);
        assert!(rows.iter().any(|r| r.contains("Editing")), "{w} columns:\n{}", rows.join("\n"));
        assert!(x < w - 1, "the cursor is inside the box at {w} columns (x = {x})");
    }

    // A word at the start is fixed where it is: up twice keeps the column, and the history ("/edit 1") is not walked.
    key(&mut app, KeyCode::Up);
    key(&mut app, KeyCode::Up);
    for _ in 0.."fix".len() {
        key(&mut app, KeyCode::Backspace);
    }
    type_text(&mut app, "repair");
    // Home, ctrl+arrows and end move inside the message too.
    key(&mut app, KeyCode::Home);
    assert_eq!(app.cursor, 0);
    app.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL));
    assert_eq!(&app.input[..app.cursor], "repair");
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    key(&mut app, KeyCode::End);
    // A pasted snippet keeps its lines.
    app.on_terminal_batch(vec![TermEvent::Paste("\n  cargo test\n  cargo clippy".into())]);
    assert_eq!(app.input, "repair the build\nthen run tests\n  cargo test\n  cargo clippy\nEND");
    assert!(recv(&mut rx).is_err(), "nothing is sent while editing");

    // Enter puts the edited text in the message's place and resends from there.
    key(&mut app, KeyCode::Enter);
    match recv(&mut rx) {
        Ok(Command::EditMessage { index: 0, text, resend: true }) => assert_eq!(text, "repair the build\nthen run tests\n  cargo test\n  cargo clippy\nEND"),
        other => panic!("expected the edit to be sent, got {:?}", other.map(|_| "another command")),
    }
    assert!(app.editing.is_none() && app.input.is_empty(), "the input is free again");

    // A one-line message: up and down do not swap it for an earlier message.
    type_text(&mut app, "/edit 2");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Up);
    key(&mut app, KeyCode::Down);
    assert_eq!(app.input, "second message");

    // A message far longer than the old 4000-character box still takes more typing.
    let log = "error: something failed\n".repeat(220);
    assert!(log.chars().count() > 4000);
    app.user_turns.push(log.clone());
    key(&mut app, KeyCode::Esc);
    type_text(&mut app, "/edit 3");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "x");
    assert_eq!(app.input, format!("{log}x"));
    let (rows, (_, y)) = rows_and_cursor(&mut app, 60, 20);
    assert!(rows[y as usize].contains("  x"), "the input follows the cursor to the end: {}", rows[y as usize]);
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::EditMessage { index: 2, text, resend: true }) if text == format!("{log}x").trim_end()));
}

#[test]
fn screen_edit_from_the_list_and_the_ways_out_of_an_edit() {
    let (mut app, mut rx) = app();
    app.user_turns = vec!["/goal ship it".into(), "make the tests pass".into()];
    // From the list: the newest message comes first.
    type_text(&mut app, "/edit");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(&app.overlay, Some(Overlay::Picker { .. })));
    key(&mut app, KeyCode::Enter);
    assert!(app.overlay.is_none() && matches!(&app.editing, Some(e) if e.index == 1) && app.input == "make the tests pass");
    let s = screen(&mut app, 80, 16);
    assert!(s.contains("Editing message #2 ") && !s.contains("replaces"), "the newest message replaces nothing after it: {s}");

    // A message that starts with "/" is still the message, not a command: cut down to "/goal" it opens
    // no menu, and enter resends it instead of starting a goal. The draft from before comes back.
    key(&mut app, KeyCode::Esc);
    type_text(&mut app, "half-typed idea");
    for _ in 0.."idea".len() {
        key(&mut app, KeyCode::Left);
    }
    let cursor = app.cursor;
    app.start_edit(0);
    assert_eq!(app.input, "/goal ship it");
    app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    key(&mut app, KeyCode::Backspace);
    assert_eq!(app.input, "/goal");
    assert!(app.menu().is_empty(), "no command menu while editing");
    let s = screen(&mut app, 80, 24);
    assert!(!s.contains("Work until a judge confirms"), "no command menu over it: {s}");
    assert!(!s.contains("Edit cancelled"), "the note about the edit before is gone: {s}");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::EditMessage { index: 0, text, resend: true }) if text == "/goal"));
    assert!(app.overlay.is_none(), "the goal form did not open");
    assert!(app.editing.is_none() && app.input == "half-typed idea" && app.cursor == cursor, "the draft is back, cursor and all");

    // Esc gives up: the message stays as it was, nothing is sent, and the draft comes back.
    app.start_edit(1);
    type_text(&mut app, " now");
    key(&mut app, KeyCode::Esc);
    assert!(app.editing.is_none() && app.input == "half-typed idea" && app.cursor == cursor);
    assert!(app.hint.as_ref().is_some_and(|(h, _)| h.contains("Edit cancelled")));
    assert!(recv(&mut rx).is_err());

    // Ctrl+c gives up too, as it closes a box.
    app.start_edit(1);
    app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app.editing.is_none() && app.input == "half-typed idea");

    // An empty message is refused, and the edit stays open to type into.
    app.start_edit(1);
    app.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert!(app.input.is_empty());
    assert!(screen(&mut app, 80, 16).contains("Type the new words for this message"));
    key(&mut app, KeyCode::Enter);
    assert!(app.editing.is_some() && app.hint.as_ref().is_some_and(|(h, _)| h == "Message cannot be empty; use /delete to remove it"));
    assert!(recv(&mut rx).is_err());

    // While a task runs the session refuses edits, so the text waits here instead of being lost.
    type_text(&mut app, "make every test pass");
    app.on_engine(Event::TurnStarted);
    key(&mut app, KeyCode::Enter);
    assert!(app.editing.is_some() && app.input == "make every test pass" && recv(&mut rx).is_err());
    assert!(app.hint.as_ref().is_some_and(|(h, _)| h.contains("ctrl+c")));
    // One esc ends the edit and nothing else; the next one is the first of the two that stop the task.
    key(&mut app, KeyCode::Esc);
    assert!(app.editing.is_none() && app.input == "half-typed idea");
    key(&mut app, KeyCode::Esc);
    assert!(app.hint.as_ref().is_some_and(|(h, _)| h.starts_with("Press esc again to stop the task")), "{:?}", app.hint);

    // When the conversation changes under the edit (cleared on another screen), the edit stops and the text stays.
    app.busy = false;
    app.start_edit(1);
    type_text(&mut app, " now");
    app.on_engine(Event::Cleared);
    assert!(app.editing.is_none() && app.input == "make the tests pass now");
    assert!(app.hint.as_ref().is_some_and(|(h, _)| h.contains("editing stopped")));

    // The shorthands still send at once.
    app.input.clear();
    app.cursor = 0;
    app.user_turns = vec!["one".into(), "two".into()];
    type_text(&mut app, "/edit 1 uno");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::EditMessage { index: 0, text, resend: true }) if text == "uno"));
    type_text(&mut app, "/edit 2 --only dos");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::EditMessage { index: 1, text, resend: false }) if text == "dos"));
    assert!(app.editing.is_none());
}

#[test]
fn screen_temperature_is_set_in_settings() {
    let (mut app, _rx) = app();
    assert!(app.settings.temperature().is_none(), "the model's own default unless told otherwise");
    type_text(&mut app, "/settings");
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 110, 40).lines().any(|l| l.contains("Temperature") && l.contains("the model's default")));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 30);
    assert!(matches!(&app.overlay, Some(Overlay::Prompt { title, value, .. }) if title == "Temperature" && value.is_empty()), "choosing the row asks for a value");
    assert!(s.contains("A number from 0 to 2") && s.contains("Leave blank for the model's own default"));
    type_text(&mut app, "0.2");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.temperature(), Some(0.2));
    assert!(screen(&mut app, 110, 30).contains("Temperature is now 0.2"));
    // Typed after the command works too; out of range is refused and nothing changes; "off" hands it back.
    type_text(&mut app, "/temperature 1.5");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.temperature(), Some(1.5));
    type_text(&mut app, "/temperature 3");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.temperature(), Some(1.5));
    assert!(screen(&mut app, 110, 30).contains("Temperature is a number from 0 to 2"));
    type_text(&mut app, "/temperature off");
    key(&mut app, KeyCode::Enter);
    assert!(app.settings.temperature.is_none());
    assert!(screen(&mut app, 110, 30).contains("back to the model's own default"));
}

#[test]
fn screen_judge_ruling_shows_goal_proof_and_what_is_missing() {
    let (mut app, _rx) = app();
    app.on_engine(Event::Judge {
        approved: false,
        round: 1,
        from_report: false,
        text: "Goal: Add a health route\nAchieved: The route exists but the tests fail.\nChecked: 1 of 2 points hold\n✓ GET /health returns 200\nProof: ran curl: HTTP 200\n✗ npm test passes\nFound: ran npm test: 1 failed\nMissing: health.test.ts expects a JSON body.\nNext: sent back to be fixed, then checked again (round 2 of up to 8).".into(),
    });
    app.on_engine(Event::Judge {
        approved: true,
        round: 2,
        from_report: false,
        text: "Goal: Add a health route\nAchieved: The route answers and the tests pass.\nChecked: 2 of 2 points hold\n✓ GET /health returns 200\nProof: ran curl: HTTP 200\n✓ npm test passes\nProof: ran npm test: 42 passed\nWhy it is finished: Both points were seen to hold.\nNext: nothing. The goal is finished, approved in round 2.".into(),
    });
    let s = screen(&mut app, 100, 34);
    for want in [
        "✗ Judge: not finished yet (round 1)",
        "  Goal: Add a health route",
        "  Achieved: The route exists but the tests fail.",
        "  Checked: 1 of 2 points hold",
        "  ✓ GET /health returns 200",
        "    Proof: ran curl: HTTP 200",
        "  ✗ npm test passes",
        "    Found: ran npm test: 1 failed",
        "  Missing: health.test.ts expects a JSON body.",
        "  Next: sent back to be fixed, then checked again (round 2 of up to 8).",
        "✓ Judge approved (round 2)",
        "    Proof: ran npm test: 42 passed",
        "  Why it is finished: Both points were seen to hold.",
    ] {
        assert!(s.contains(want), "missing {want:?} in\n{s}");
    }
}

#[test]
fn screen_long_conversations_are_crossed_quickly() {
    let (mut app, _rx) = app();
    for n in 1..=6 {
        app.items.push(Item::new(Kind::User(format!("question number {n}"))));
        app.items.push(Item::new(Kind::Assistant((1..=30).map(|l| format!("answer {n} line {l}")).collect::<Vec<_>>().join("\n\n"))));
    }
    let s = screen(&mut app, 100, 30);
    assert!(s.contains("answer 6 line 30") && app.scroll == 0, "it opens on the newest line");
    let (total, height) = app.view;
    assert!(total > 300 && height > 10 && app.marks.len() == 6);

    // Page up moves a whole screen, not ten lines.
    key(&mut app, KeyCode::PageUp);
    screen(&mut app, 100, 30);
    assert_eq!(app.scroll, height - 2);
    assert!(screen(&mut app, 100, 30).contains("end jumps down"));

    // Home goes straight to the start, End straight back to the newest line.
    key(&mut app, KeyCode::Home);
    let s = screen(&mut app, 100, 30);
    assert!(s.contains("LS Code") && s.contains("question number 1") && app.scroll == total - height);
    key(&mut app, KeyCode::End);
    let s = screen(&mut app, 100, 30);
    assert!(app.scroll == 0 && s.contains("answer 6 line 30") && !s.contains("more lines below"));

    // Alt+up walks back through the user's own messages, putting each on the top line.
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    let s = screen(&mut app, 100, 30);
    assert!(s.lines().next().unwrap().contains("question number 6"), "{}", s.lines().next().unwrap());
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    assert!(screen(&mut app, 100, 30).lines().next().unwrap().contains("question number 5"));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL));
    assert!(screen(&mut app, 100, 30).lines().next().unwrap().contains("question number 6"));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT));
    screen(&mut app, 100, 30);
    assert_eq!(app.scroll, 0, "past the last message is the bottom");

    // While a message is being typed, Home and End move in the line; ctrl+End still jumps down.
    key(&mut app, KeyCode::PageUp);
    type_text(&mut app, "draft");
    screen(&mut app, 100, 30);
    key(&mut app, KeyCode::PageUp);
    screen(&mut app, 100, 30);
    let before = app.scroll;
    key(&mut app, KeyCode::Home);
    assert!(app.cursor == 0 && app.scroll == before);
    app.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL));
    screen(&mut app, 100, 30);
    assert_eq!(app.scroll, 0);

    // The wheel: one turn is three lines, a quick spin covers far more than three per turn.
    app.input.clear();
    app.cursor = 0;
    app.on_wheel(true);
    assert_eq!(app.scroll, 3);
    app.scroll = 0;
    app.wheel = (None, 0);
    for _ in 0..10 {
        app.on_wheel(true);
    }
    assert!(app.scroll > 60, "ten quick turns moved {} lines", app.scroll);
}

#[test]
fn a_table_in_an_answer_is_drawn_as_a_grid_and_as_rows_when_the_window_is_narrow() {
    let (mut app, _rx) = app();
    app.on_engine(Event::TurnStarted);
    // The answer arrives in pieces, as it does from a model; a half-arrived table must not break the screen.
    let pieces = [
        "Ranked by what each change costs:\n\n| # | Change | Evidence ",
        "| Cost |\n|---|---|---|",
        "---|\n| 1 | **Zoom**: re-query a crop | Misses are one row off, mostly one row up, which is a resolution bug | about 150 lines |\n",
        "| 2 | Bigger canvas | A 4K screen is *downscaled* twice | 1 night |\n\nNot worth doing now: a bigger backbone.",
    ];
    for p in pieces {
        app.on_engine(Event::Text(p.into()));
        let _ = screen(&mut app, 110, 30);
    }
    app.on_engine(Event::TurnFinished(TurnEnd::Done));
    let s = screen(&mut app, 110, 30);
    assert!(s.contains("┌───┬") && s.contains("│ # │ Change") && s.contains("│ 1 │ Zoom: re-query a crop │") && s.contains("└───┴"), "{s}");
    assert!(s.contains("│ 2 │ Bigger canvas") && s.contains("downscaled twice") && !s.contains("|---") && !s.contains("**Zoom**"), "{s}");
    assert!(s.contains("Not worth doing now: a bigger backbone."));
    // In a narrow window the same table becomes one short block per row, with nothing lost.
    let s = screen(&mut app, 48, 40);
    assert!(!s.contains('┌') && s.contains("Change") && s.contains("Zoom: re-query a crop") && s.contains("Cost") && s.contains("1 night"), "{s}");
    assert!(s.contains("resolution bug"), "{s}");
}

#[test]
fn a_change_of_settings_goes_to_this_session_and_an_older_state_does_not_undo_it() {
    let (mut app, mut rx) = app();
    let state = |rev: u64, temperature: Option<f32>| State {
        session: String::new(),
        title: String::new(),
        model: "ls-coder".into(),
        effort: None,
        mode: PermissionMode::Ask,
        budget_usd: None,
        goal: None,
        repeat: None,
        jobs: Vec::new(),
        timers: Vec::new(),
        settings: Some(Box::new(Settings { temperature, auto_route: true, ..Settings::default() })),
        settings_rev: rev,
        cwd: String::new(),
    };
    // A screen that attaches takes the session's own settings, whatever its own file said.
    app.on_engine(Event::State(state(0, Some(1.2))));
    assert_eq!((app.settings.temperature(), app.settings.auto_route), (Some(1.2), true));

    // The computer's own settings are not the session's to change.
    app.settings.proxy = Some("http://user:secret@10.0.0.1:8080".into());
    app.settings.remote_enabled = true;

    type_text(&mut app, "/temperature 0.3");
    key(&mut app, KeyCode::Enter);
    let sent = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|c| match c {
        Command::Settings { rev, settings } => Some((rev, settings)),
        _ => None,
    });
    let (rev, sent) = sent.expect("the change is sent to the session");
    assert_eq!((rev, sent.temperature(), sent.auto_route), (1, Some(0.3), true));
    // The proxy and its password never travel with a session's settings.
    assert!(sent.proxy.is_none() && !sent.remote_enabled);

    // A state the session sent before it heard of the change must not put the old value back on screen.
    app.on_engine(Event::State(state(0, Some(1.2))));
    assert_eq!(app.settings.temperature(), Some(0.3));
    // Its answer to the change is taken, and so is a later change made from another screen on the same session.
    app.on_engine(Event::State(state(1, Some(0.3))));
    app.on_engine(Event::State(state(2, Some(0.7))));
    assert_eq!(app.settings.temperature(), Some(0.7));
    // Through all of it the computer's own settings stayed.
    assert!(app.settings.proxy.as_deref() == Some("http://user:secret@10.0.0.1:8080") && app.settings.remote_enabled);

    // The settings screen says whose settings these are.
    type_text(&mut app, "/settings");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 120, 40);
    assert!(s.contains("for this session, and where new sessions start") && s.contains("shared by every session"), "{s}");
}

/// The next command a screen sent, leaving out the settings it sends along with every change:
/// those have a test of their own.
fn recv(rx: &mut UnboundedReceiver<Command>) -> Result<Command, tokio::sync::mpsc::error::TryRecvError> {
    loop {
        match rx.try_recv() {
            Ok(Command::Settings { .. }) => continue,
            other => return other,
        }
    }
}

#[test]
fn the_chosen_row_of_a_menu_is_marked_not_only_coloured() {
    let (mut app, _rx) = app();
    type_text(&mut app, "/");
    let s = screen(&mut app, 100, 30);
    let marked: Vec<&str> = s.lines().filter(|l| l.contains("›/")).collect();
    assert_eq!(marked.len(), 1, "{s}");
    let first = marked[0].to_string();
    key(&mut app, KeyCode::Down);
    let s = screen(&mut app, 100, 30);
    let marked: Vec<&str> = s.lines().filter(|l| l.contains("›/")).collect();
    assert!(marked.len() == 1 && marked[0] != first, "the mark moves with the arrow keys\n{s}");

    // The same in the lists that open over the input, such as the settings.
    let (mut app, _rx) = super::screen_tests::app();
    type_text(&mut app, "/settings");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 120, 40);
    assert!(s.lines().filter(|l| l.contains("│›")).count() == 1 && s.contains("│›  Model"), "{s}");
    key(&mut app, KeyCode::Down);
    let s = screen(&mut app, 120, 40);
    assert!(s.contains("│›  Thinking effort") && !s.contains("│›  Model"), "{s}");
}

#[test]
fn a_report_sent_back_on_reading_is_not_shown_as_a_round_verdict() {
    let (mut app, _rx) = app();
    app.on_engine(Event::Judge { approved: false, round: 2, text: "Missing: the tests".into(), from_report: true });
    app.on_engine(Event::Judge { approved: false, round: 2, text: "Checked: 1 of 2 points hold".into(), from_report: false });
    let s = screen(&mut app, 110, 20);
    assert!(s.contains("✗ Judge read the report: not finished yet (before the check of round 2)"), "{s}");
    assert!(s.contains("✗ Judge: not finished yet (round 2)"), "{s}");
}

#[test]
fn screen_a_selection_reaches_past_what_the_screen_shows() {
    use crossterm::event::{Event as TermEvent, MouseButton, MouseEvent, MouseEventKind};
    let mouse = |app: &mut App, kind, column, row| app.on_terminal(TermEvent::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }));
    let (mut app, _rx) = app();
    app.items.clear();
    app.items.push(Item::new(Kind::Assistant((1..=80).map(|l| format!("line number {l} of the answer")).collect::<Vec<_>>().join("\n\n"))));
    let s = screen(&mut app, 100, 20);
    let rows: Vec<&str> = s.lines().collect();
    let row = rows.iter().position(|r| r.contains("line number 80 ")).unwrap() as u16;
    let col = rows[row as usize].find("line number").unwrap() as u16;

    // Press on line 80, turn the wheel up with the button held, and let go further up.
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col + 30, row);
    for _ in 0..12 {
        mouse(&mut app, MouseEventKind::ScrollUp, col, row);
    }
    let s = screen(&mut app, 100, 20);
    assert!(!s.contains("line number 80 "), "line 80 has scrolled off the screen");
    let rows: Vec<&str> = s.lines().collect();
    let (top_row, top_line) = rows.iter().enumerate().find_map(|(i, r)| r.split("line number ").nth(1).and_then(|t| t.split(' ').next()).and_then(|n| n.parse::<u32>().ok()).map(|n| (i as u16, n))).unwrap();
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), col, top_row);
    mouse(&mut app, MouseEventKind::Up(MouseButton::Left), col, top_row);
    screen(&mut app, 100, 20);
    let got = app.selected_text.clone();
    assert!(got.starts_with(&format!("line number {top_line} of the answer")), "{got}");
    assert!(got.trim_end().ends_with("line number 80 of the answer"), "{got}");
    for n in top_line..=80 {
        assert!(got.contains(&format!("line number {n} of the answer")), "line {n} is missing");
    }
    assert!(app.copy_wanted, "letting go copies it");

    // Scrolling afterwards leaves the selection on the same words.
    app.copy_wanted = false;
    mouse(&mut app, MouseEventKind::ScrollDown, col, row);
    screen(&mut app, 100, 20);
    assert_eq!(app.selected_text, got);

    // Holding the drag at the top edge scrolls by itself and takes the lines that come into view.
    app.scroll = 0;
    screen(&mut app, 100, 20);
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col + 30, row);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), col, 0);
    for _ in 0..15 {
        app.drag_scroll();
        screen(&mut app, 100, 20);
    }
    assert_eq!(app.scroll, 30);
    mouse(&mut app, MouseEventKind::Up(MouseButton::Left), col, 0);
    screen(&mut app, 100, 20);
    assert!(app.selected_text.lines().filter(|l| l.contains("line number")).count() > 20, "{}", app.selected_text);
    assert!(app.selected_text.trim_end().ends_with("line number 80 of the answer"));
}

#[test]
fn screen_subagents_and_the_judge_get_their_own_model_and_effort() {
    let (mut app, _rx) = app();
    // The settings page has a row for each.
    app.run_slash("settings", "");
    let s = screen(&mut app, 120, 40);
    for row in ["Judge model", "Judge effort", "Subagent model", "Subagent effort"] {
        assert!(s.contains(row), "missing the {row} row in\n{s}");
    }
    app.overlay = None;

    // A model for subagents: chosen from a list, or named.
    app.run_slash("subagent", "");
    let s = screen(&mut app, 120, 40);
    assert!(s.contains("Subagent model") && s.contains("LS Ultra") && !s.contains("LS Lite"), "only models that can use tools are offered\n{s}");
    app.overlay = None;
    app.run_slash("subagent", "ls-ultra");
    assert_eq!(app.settings.model_subagent.as_deref(), Some("ls-ultra"));
    app.run_slash("subagent", "ls-lite");
    assert_eq!(app.settings.model_subagent.as_deref(), Some("ls-ultra"), "a model without tools is refused");
    app.run_slash("subagent", "no-such-model");
    assert_eq!(app.settings.model_subagent.as_deref(), Some("ls-ultra"));

    // Effort for subagents and for the judge, each on its own.
    app.run_slash("subagent", "effort high");
    app.run_slash("judge", "effort low");
    assert_eq!((app.settings.effort_subagent.as_deref(), app.settings.effort_judge.as_deref(), app.settings.effort.as_deref()), (Some("high"), Some("low"), None));
    app.run_slash("judge", "effort extreme");
    assert_eq!(app.settings.effort_judge.as_deref(), Some("low"), "a level no model has is refused");
    app.run_slash("judge-effort", "");
    let s = screen(&mut app, 120, 40);
    assert!(s.contains("Judge effort") && s.contains("Low") && s.contains("High") && s.contains("Default"), "{s}");
    app.overlay = None;

    // Back to the defaults.
    app.run_slash("subagent", "default");
    app.run_slash("subagent", "effort default");
    app.run_slash("judge", "effort default");
    assert_eq!((app.settings.model_subagent.clone(), app.settings.effort_subagent.clone(), app.settings.effort_judge.clone()), (None, None, None));

    // Free models say so in the list.
    app.models[1].free = true;
    app.models[1].free_until = "until December 5".into();
    app.run_slash("model", "");
    let s = screen(&mut app, 120, 40);
    assert!(s.contains("FREE until December 5"), "{s}");
}

#[test]
fn a_mode_chosen_while_a_task_runs_shows_at_once_and_an_older_state_does_not_undo_it() {
    let (mut app, mut rx) = app();
    let state = |rev: u64, mode: PermissionMode| State {
        session: String::new(),
        title: String::new(),
        model: "ls-coder".into(),
        effort: None,
        mode,
        budget_usd: None,
        goal: None,
        repeat: None,
        jobs: Vec::new(),
        timers: Vec::new(),
        settings: Some(Box::new(Settings { permission_mode: mode, ..Settings::default() })),
        settings_rev: rev,
        cwd: String::new(),
    };
    app.on_engine(Event::State(state(0, PermissionMode::Ask)));
    app.on_engine(Event::TurnStarted);
    assert!(app.busy);

    // Shift+tab twice while the task runs: each press moves on from the one before, not from
    // what the session last reported.
    key(&mut app, KeyCode::BackTab);
    assert_eq!(app.state.mode, PermissionMode::AutoEdit);
    key(&mut app, KeyCode::BackTab);
    assert_eq!(app.state.mode, PermissionMode::Full);
    let modes: Vec<PermissionMode> = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|c| match c {
        Command::SetMode(m) => Some(m),
        _ => None,
    }).collect();
    assert_eq!(modes, vec![PermissionMode::AutoEdit, PermissionMode::Full], "both choices went to the session");
    assert!(screen(&mut app, 100, 24).contains("full access"));

    // The session is in the middle of a step and reports something else (a job started): it has
    // not read the change yet, and the footer must not jump back.
    app.on_engine(Event::State(state(0, PermissionMode::Ask)));
    assert_eq!(app.state.mode, PermissionMode::Full);
    // Once it has read it, its word counts again.
    app.on_engine(Event::State(state(app.settings_rev, PermissionMode::Full)));
    assert_eq!(app.state.mode, PermissionMode::Full);
    app.on_engine(Event::State(state(app.settings_rev, PermissionMode::Plan)));
    assert_eq!(app.state.mode, PermissionMode::Plan, "a change made from another screen is taken");
}

#[test]
fn turning_the_proxy_off_is_remembered_for_new_sessions() {
    use crate::settings::ProxyMode;
    let _files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, mut rx) = app();
    Settings::update_file(|f| {
        f.proxy = Some("http://10.0.0.1:8080".into());
        f.proxy_mode = ProxyMode::Always;
    })
    .unwrap();
    assert_eq!(Settings::for_new_session().proxy_mode, ProxyMode::Always);

    type_text(&mut app, "/proxy off");
    key(&mut app, KeyCode::Enter);
    // This session is told, and the choice is what the next session starts with.
    let sent = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|c| match c {
        Command::Settings { settings, .. } => Some(settings),
        _ => None,
    });
    assert_eq!(sent.expect("the session is told").proxy_mode, ProxyMode::Off);
    let next = Settings::for_new_session();
    assert_eq!(next.proxy_mode, ProxyMode::Off, "a new session starts with the proxy off");
    assert_eq!(next.proxy.as_deref(), Some("http://10.0.0.1:8080"), "the address stays saved");

    type_text(&mut app, "/proxy ai");
    key(&mut app, KeyCode::Enter);
    assert_eq!(Settings::for_new_session().proxy_mode, ProxyMode::WhenNeeded);
    Settings::update_file(|f| {
        f.proxy = None;
        f.proxy_mode = ProxyMode::default();
    })
    .unwrap();
}

#[test]
fn a_session_opened_from_another_folder_moves_the_screen_there() {
    let (mut app, _rx) = app();
    let other = std::env::temp_dir();
    assert!(!crate::history::same_folder(&other.display().to_string(), &app.cwd));
    app.on_engine(Event::State(State { session: String::new(), title: String::new(), model: "ls-coder".into(), effort: None, mode: PermissionMode::Ask, budget_usd: None, goal: None, repeat: None, jobs: Vec::new(), timers: Vec::new(), settings: None, settings_rev: 0, cwd: other.display().to_string() }));
    assert!(crate::history::same_folder(&other.display().to_string(), &app.cwd));
}

#[test]
fn what_is_changed_in_a_session_is_where_new_sessions_start_and_open_ones_keep_their_own() {
    use crate::mcp::{McpConfig, parse_target};
    let _files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, _rx) = app();
    Settings::default().save().unwrap();
    let mut servers = McpConfig::default();
    servers.servers.insert("docs".into(), parse_target(&["https://example.com/mcp".to_string()]).unwrap());
    servers.save().unwrap();
    // A terminal that was opened before any of the changes below. It stays as it started.
    let open_before = Settings::for_new_session();
    assert!(!open_before.mcp_is_off("docs", false) && !open_before.auto_route && !open_before.sounds_off);

    // A switch flipped in the settings screen.
    app.settings.auto_route = true;
    app.save_settings();
    assert!(Settings::for_new_session().auto_route, "a new session starts with it on");
    // A slash command.
    type_text(&mut app, "/sound off");
    key(&mut app, KeyCode::Enter);
    assert!(Settings::for_new_session().sounds_off);
    // The mode. Full access takes a protection away, so it stays with this session...
    app.set_mode(PermissionMode::Full);
    assert_eq!(Settings::for_new_session().permission_mode, PermissionMode::Ask, "full access is never carried over by itself");
    assert!(app.items.iter().any(|i| matches!(&i.kind, Kind::Notice(t) if t.starts_with("Full access is for this session only"))), "and the user is told");
    // ...while a safer choice is carried over like the rest.
    app.set_mode(PermissionMode::AutoEdit);
    assert_eq!(Settings::for_new_session().permission_mode, PermissionMode::AutoEdit);
    // The secret firewall is off unless switched on, and switching it on is carried over like the rest.
    assert!(!Settings::default().secrets_hidden);
    app.settings.secrets_hidden = true;
    app.save_settings();
    assert!(Settings::for_new_session().secrets_hidden);

    // An MCP server switched off: off here and in new sessions, still on in the terminal that was already open.
    type_text(&mut app, "/mcp off docs");
    key(&mut app, KeyCode::Enter);
    let saved_off = McpConfig::load().servers["docs"].disabled;
    assert!(saved_off, "the saved list has it off now");
    assert!(app.settings.mcp_is_off("docs", saved_off));
    assert!(Settings::for_new_session().mcp_is_off("docs", saved_off), "a new session starts with it off");
    assert!(!open_before.mcp_is_off("docs", saved_off), "the session that was open keeps it on");
    assert!(!open_before.auto_route && !open_before.sounds_off);
    // Back on: the same, the other way round.
    type_text(&mut app, "/mcp on docs");
    key(&mut app, KeyCode::Enter);
    assert!(!Settings::for_new_session().mcp_is_off("docs", McpConfig::load().servers["docs"].disabled));

    // An earlier session is opened: it comes back with its own settings, and those are not written
    // down as anyone's new starting point.
    let mut theirs = Settings::for_new_session().session_part();
    theirs.temperature = Some(1.5);
    theirs.auto_route = false;
    theirs.set_mcp("docs", true);
    let rev = app.settings_rev + 1;
    app.on_engine(Event::State(State { session: String::new(), title: String::new(), model: "ls-coder".into(), effort: None, mode: PermissionMode::Ask, budget_usd: None, goal: None, repeat: None, jobs: Vec::new(), timers: Vec::new(), settings: Some(Box::new(theirs)), settings_rev: rev, cwd: String::new() }));
    assert_eq!(app.settings.temperature, Some(1.5), "the screen shows the resumed session's own settings");
    assert!(app.settings.mcp_is_off("docs", false), "with its own word on each server");
    let usual = Settings::for_new_session();
    assert!(usual.temperature.is_none() && usual.auto_route && !usual.mcp_is_off("docs", McpConfig::load().servers["docs"].disabled), "new sessions are untouched by it");
    // One thing is then changed in it: only that one thing is carried over.
    app.settings.compact_off = true;
    app.save_settings();
    let usual = Settings::for_new_session();
    assert!(usual.compact_off && usual.temperature.is_none() && usual.auto_route);

    Settings::default().save().unwrap();
    McpConfig::default().save().unwrap();
}

#[test]
fn attaching_restores_the_turn_clock_without_restarting_prompt_sounds() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let (mut app, _rx) = app();
    app.replaying = true;
    app.on_engine(Event::TurnStarted);
    app.on_engine(Event::GoalReview { id: 1, criteria: vec!["Tests pass".into()] });
    assert!(app.waiting.is_none());
    app.on_engine(Event::PermissionOver { id: 1 });
    app.on_engine(Event::Question { id: 2, question: "Which branch?".into(), options: vec![] });
    assert!(app.waiting.is_none());
    let since = (SystemTime::now() - Duration::from_secs(15)).duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    app.on_engine(Event::Replayed { pending: Some(2), queued: vec![], busy_since_ms: Some(since) });
    assert!(app.busy && app.turn_started.elapsed() >= Duration::from_secs(14));
    assert!(app.question.is_some() && app.waiting.is_none());
    app.on_engine(Event::PermissionOver { id: 2 });
    app.on_engine(Event::Question { id: 3, question: "Which folder?".into(), options: vec![] });
    assert!(app.waiting.is_some(), "a new live prompt still calls for the user");
    app.on_engine(Event::PermissionOver { id: 2 });
    assert!(app.waiting.is_some(), "an older answer cannot silence a new prompt");
    app.on_engine(Event::PermissionOver { id: 3 });
    assert!(app.waiting.is_none());
}

#[test]
fn muted_or_answered_approvals_leave_no_reminders() {
    let (mut app, _rx) = app();
    let request = |id| Event::PermissionNeeded { id, summary: "Run tests".into(), detail: None, access: Access::Shell, call: None, guarded: false };
    app.settings.sounds_off = true;
    app.on_engine(request(1));
    app.settings.sounds_off = false;
    assert!(app.waiting.is_none());
    app.on_engine(Event::PermissionOver { id: 1 });
    app.on_engine(request(2));
    assert!(app.waiting.is_some());
    key(&mut app, KeyCode::Enter);
    assert!(app.waiting.is_none());
    app.on_engine(request(3));
    app.on_engine(Event::PermissionOver { id: 3 });
    assert!(app.waiting.is_none());
}

#[test]
fn a_sound_calls_for_the_user_and_is_repeated_only_while_they_have_not_answered() {
    use crate::sound::Cue;
    use std::time::Duration;
    let (mut app, _rx) = app();
    app.on_engine(Event::Question { id: 7, question: "Which database?".into(), options: vec!["Postgres".into(), "SQLite".into()] });
    assert!(matches!(app.waiting, Some((Cue::Question, _, 1))));
    // Not yet: the first reminder comes after 20 seconds.
    app.remind();
    assert!(matches!(app.waiting, Some((_, _, 1))));
    app.waiting = Some((Cue::Question, Instant::now() - Duration::from_secs(21), 1));
    app.remind();
    assert!(matches!(app.waiting, Some((_, _, 2))), "played again");
    // The second one waits longer than the first.
    app.waiting = Some((Cue::Question, Instant::now() - Duration::from_secs(21), 2));
    app.remind();
    assert!(matches!(app.waiting, Some((_, _, 2))));
    // Answered: nothing more is played.
    type_text(&mut app, "Postgres");
    key(&mut app, KeyCode::Enter);
    app.remind();
    assert!(app.waiting.is_none());
    // A request for a yes calls with its own sound, and the end of the task clears it.
    app.on_engine(Event::PermissionNeeded { id: 8, summary: "Run npm test".into(), detail: None, access: Access::Shell, call: None, guarded: false });
    assert!(matches!(app.waiting, Some((Cue::Attention, _, 1))));
    app.on_engine(Event::TurnFinished(TurnEnd::Done));
    assert!(app.waiting.is_none());
    // It stops by itself after six times.
    app.on_engine(Event::Question { id: 9, question: "Still there?".into(), options: vec![] });
    app.waiting = Some((Cue::Question, Instant::now() - Duration::from_secs(600), 6));
    app.remind();
    assert!(app.waiting.is_none());
}

#[test]
fn screen_models_of_the_users_own_follow_lessstricts_and_say_whose_they_are() {
    let (mut app, mut rx) = app();
    let mut own = model("openai:gpt-5.2", "GPT-5.2", true);
    own.provider = "OpenAI".into();
    let mut other = model("anthropic:claude-opus-5-5", "Claude Opus 5.5", true);
    other.provider = "Anthropic".into();
    app.models.extend([own, other]);
    type_text(&mut app, "/model");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 30);
    assert!(s.contains("GPT-5.2") && s.contains("OpenAI (your key)  ·  openai:gpt-5.2"), "{s}");
    assert!(!s.contains("$1.00 in / $5.00 out per 1M  ·  200k context\n") || s.find("GPT-5.2").unwrap() > s.find("LS Coder").unwrap_or(0), "LessStrict's models come first");
    // Typing narrows a long list: by the provider's name too.
    for c in "anthropic".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    let s = screen(&mut app, 110, 30);
    assert!(s.contains("Claude Opus 5.5") && !s.contains("GPT-5.2"), "{s}");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::SetModel(m)) if m == "anthropic:claude-opus-5-5"));
}

#[test]
fn screen_providers_are_added_from_a_list() {
    let (mut app, _rx) = app();
    // Switched off at the site: the page says so, and the command does too.
    app.own_allowed = false;
    type_text(&mut app, "/providers");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 120, 24);
    assert!(s.contains("Your own models") && s.contains("Switched off at LessStrict"), "{s}");
    key(&mut app, KeyCode::Esc);
    type_text(&mut app, "/providers add openai");
    key(&mut app, KeyCode::Enter);
    assert!(app.overlay.is_none(), "no form opens while the feature is off");
    assert!(screen(&mut app, 120, 24).contains("switched off at LessStrict"));

    // Switched on: every provider LS Code knows is offered, OpenRouter both ways, and any other server.
    app.own_allowed = true;
    app.open_settings("provider-add", "");
    let s = screen(&mut app, 130, 30);
    for name in ["OpenAI", "Anthropic", "Google Gemini", "xAI", "DeepSeek", "Mistral", "Groq", "OpenRouter (sign in)", "OpenRouter (API key)", "Custom"] {
        assert!(s.contains(name), "{name} is offered\n{s}");
    }
    key(&mut app, KeyCode::Esc);
    // Choosing one asks for its key, and nothing else. The key is not shown as it is typed.
    type_text(&mut app, "/providers add anthropic");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(&app.overlay, Some(Overlay::Form { title, fields, .. }) if title == super::FORM_PROVIDER && fields.len() == 1 && fields[0].secret), "the key is asked for in a form");
    assert_eq!(app.provider_form, "add anthropic");
    for c in "sk-secret".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    let s = screen(&mut app, 120, 24);
    assert!(s.contains("platform.claude.com") && !s.contains("sk-secret"), "{s}");
    key(&mut app, KeyCode::Esc);
    // A name LS Code does not know is answered with the ones it does.
    type_text(&mut app, "/providers add nobody");
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 140, 24).contains("Unknown provider \"nobody\""));
    // Another server: its name, where it is, a key if it needs one, and how much its models hold.
    type_text(&mut app, "/providers add other");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(&app.overlay, Some(Overlay::Form { title, fields, .. }) if title == super::FORM_PROVIDER_OTHER && fields.len() == 4 && fields[2].secret && !fields[1].secret));
    assert_eq!(app.provider_form, "add other", "a new custom provider replaces none");
    key(&mut app, KeyCode::Esc);
    // A custom provider added before (its Change key row runs "add <id>"): the form changes that
    // one, filled in with what it has, and says when the saved key is kept.
    std::fs::write(crate::settings::home_dir().join("providers.json"), r#"{"providers":[{"id":"work-gateway","preset":"custom","name":"Work Gateway","base":"http://127.0.0.1:9/v1","wire":"openai","context":64000}]}"#).unwrap();
    type_text(&mut app, "/providers add work-gateway");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.provider_form, "edit work-gateway");
    assert!(
        matches!(&app.overlay, Some(Overlay::Form { title, fields, .. }) if title == super::FORM_PROVIDER_EDIT && fields.len() == 4 && fields[0].value == "Work Gateway" && fields[1].value == "http://127.0.0.1:9/v1" && fields[2].secret && fields[2].value.is_empty() && fields[2].hint.contains("Leave blank to keep the saved key while the Base URL stays the same") && fields[3].value == "64000"),
        "the edit form is filled in"
    );
    key(&mut app, KeyCode::Esc);
    // "other" stays a new provider even with one saved.
    type_text(&mut app, "/providers add other");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(&app.overlay, Some(Overlay::Form { title, fields, .. }) if title == super::FORM_PROVIDER_OTHER && fields[0].value.is_empty()));
    assert_eq!(app.provider_form, "add other");
}

#[test]
fn screen_a_long_list_of_models_is_found_by_typing_and_crossed_by_arrow() {
    let (mut app, mut rx) = app();
    // Three hundred models of the user's own, after LessStrict's.
    for n in 1..=300 {
        let mut m = model(&format!("openrouter:maker/model-{n:03}"), &format!("Maker Model {n:03}"), true);
        m.provider = "OpenRouter".into();
        app.models.push(m);
    }
    type_text(&mut app, "/model");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 30);
    assert!(s.lines().count() == 30 && !s.contains("Maker Model 200"), "the list shows what fits, not all of it");
    // Going down a long way keeps the chosen row on screen.
    for _ in 0..150 {
        key(&mut app, KeyCode::Down);
    }
    let chosen = match &app.overlay {
        Some(Overlay::Picker { items, selected, .. }) => items[*selected].label.clone(),
        _ => panic!("the list of models is not open"),
    };
    let s = screen(&mut app, 110, 30);
    assert!(chosen.starts_with("Maker Model") && s.contains(&chosen), "{chosen}\n{s}");
    // Typing a part of the name or the ID leaves the one that fits.
    for c in "model-287".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    let s = screen(&mut app, 110, 30);
    assert!(s.contains("Maker Model 287") && !s.contains("Maker Model 286") && s.contains("OpenRouter (your key)"), "{s}");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::SetModel(m)) if m == "openrouter:maker/model-287"));
}

#[test]
fn screen_a_providers_models_are_shown_hidden_and_added_one_by_one() {
    // Each test has a home folder of its own (see app()); the saved providers go there.
    let (mut app, mut rx) = app();
    let dir = crate::settings::home_dir();
    let saved = serde_json::json!({ "providers": [
        { "id": "mine", "preset": "custom", "name": "Mine", "base": "http://localhost:1/v1", "wire": "openai", "models": [{ "id": "alpha", "name": "Alpha" }, { "id": "beta" }], "hidden": ["beta"] },
        { "id": "openrouter", "preset": "openrouter", "name": "OpenRouter", "base": "https://openrouter.ai/api/v1", "wire": "openai", "chosen": ["a/one"], "models": [{ "id": "a/one", "name": "One" }, { "id": "a/two", "name": "Two" }, { "id": "a/chat", "tools": false }] },
    ] });
    std::fs::write(dir.join("providers.json"), saved.to_string()).unwrap();
    let chosen_now = || {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("providers.json")).unwrap()).unwrap();
        (v["providers"][0]["hidden"].clone(), v["providers"][1]["chosen"].clone())
    };
    let pick = |app: &mut App, label: &str| {
        let at = match &app.overlay {
            Some(Overlay::Picker { items, .. }) => items.iter().position(|i| i.label == label).unwrap_or_else(|| panic!("no row called {label}")),
            _ => panic!("no list is open"),
        };
        if let Some(Overlay::Picker { selected, .. }) = &mut app.overlay {
            *selected = at;
        }
        key(app, KeyCode::Enter);
    };

    // The list of providers: how many of each one's models are in the lists, and a missing key.
    app.open_settings("providers", "");
    let s = screen(&mut app, 120, 20);
    assert!(s.contains("Mine") && s.contains("1 of 2 models") && s.contains("OpenRouter") && s.contains("API key missing") && s.contains("Add provider"), "{s}");
    assert!(s.contains("1 of 3 models"), "every model a provider lists is counted, tools or not");

    // A provider that lists all its models: a hidden one is shown again with enter.
    app.open_settings("provider:mine", "");
    let s = screen(&mut app, 120, 20);
    assert!(s.contains("Alpha") && s.contains("enter removes it") && s.contains("hidden  ·  enter shows it") && s.contains("Show all models") && s.contains("Change key") && s.contains("Remove provider"), "{s}");
    pick(&mut app, "beta");
    assert!(matches!(recv(&mut rx), Ok(Command::ReloadProviders)), "the session's list of models follows");
    assert_eq!(chosen_now().0, serde_json::json!([]));
    assert!(matches!(&app.overlay, Some(Overlay::Picker { title, .. }) if title.contains("Provider")), "the page stays open");

    // One whose models are added one by one: only those are listed, and a form adds another by its ID.
    app.open_settings("provider:openrouter", "");
    let s = screen(&mut app, 120, 20);
    assert!(s.contains("Add a model") && s.contains("One") && !s.contains("a/two") && s.contains("off  ·  only the models you add are listed"), "{s}");
    pick(&mut app, "Add a model");
    assert!(matches!(&app.overlay, Some(Overlay::Form { title, .. }) if title == super::FORM_PROVIDER_MODEL));
    for c in "two".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::ReloadProviders)));
    assert_eq!(chosen_now().1, serde_json::json!(["a/one", "a/two"]));
    assert!(screen(&mut app, 120, 20).contains("Added a/two. Pick it with /model."));
    // An ID the provider does not list is taken at the user's word: a new model may not be listed yet.
    type_text(&mut app, "/providers model openrouter nothing-like-it");
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 120, 20).contains("Added nothing-like-it. Pick it with /model."));
    // A model that cannot call tools is added too.
    type_text(&mut app, "/providers model openrouter a/chat");
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 120, 20).contains("Added a/chat. Pick it with /model."));
    // Removing takes it out of the lists again.
    app.open_settings("provider:openrouter", "");
    pick(&mut app, "One");
    assert_eq!(chosen_now().1, serde_json::json!(["a/two", "nothing-like-it", "a/chat"]));
    // Removing the provider forgets it.
    while recv(&mut rx).is_ok() {}
    app.open_settings("provider:mine", "");
    pick(&mut app, "Remove provider");
    assert!(matches!(recv(&mut rx), Ok(Command::ReloadProviders)));
    assert_eq!(crate::providers::load().providers.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["openrouter"]);
}

#[test]
fn screen_repeat_command_menu_form_and_tray() {
    let (mut app, mut rx) = app();
    // 1. Bare "/" lists /repeat under Work & verify.
    key(&mut app, KeyCode::Char('/'));
    let s = screen(&mut app, 110, 32);
    assert!(s.contains("/repeat") && s.contains("Work & verify"), "{s}");
    key(&mut app, KeyCode::Esc);

    // 2. Typing "/repeat keep auditing" sends Command::RepeatSet with start_now = true when idle.
    type_text(&mut app, "/repeat keep auditing");
    key(&mut app, KeyCode::Enter);
    assert!(
        matches!(recv(&mut rx), Ok(Command::RepeatSet { ref prompt, max_runs: None, start_now: true }) if prompt == "keep auditing"),
        "expected RepeatSet command"
    );

    // 3. Engine broadcasts Event::Repeat -> tray immediately renders round status & /repeat off hint.
    app.on_engine(Event::Repeat(Some(crate::agent::RepeatState {
        prompt: "keep auditing".into(),
        runs: 2,
        max_runs: Some(5),
    })));
    let s = screen(&mut app, 110, 24);
    assert!(s.contains("Repeat") && s.contains("round 2/5") && s.contains("keep auditing") && s.contains("/repeat off"), "{s}");

    // 4. Running "/repeat" while active opens the picker with Turn off / Edit actions.
    type_text(&mut app, "/repeat");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 110, 24);
    assert!(s.contains("Turn off repeat") && s.contains("Edit repeat prompt"), "{s}");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(recv(&mut rx), Ok(Command::RepeatStop)));

    // 5. Event::Repeat(None) clears the tray cleanly.
    app.on_engine(Event::Repeat(None));
    let s = screen(&mut app, 110, 24);
    assert!(!s.contains("round 2/5"), "{s}");
}

#[test]
fn screen_short_replies_toggle_persists_and_shows_in_footer() {
    let (mut app, mut rx) = app();
    assert!(!app.settings.short_replies, "short replies starts off by default");
    assert!(!screen(&mut app, 110, 24).contains("short replies"));

    // Turning on via /short on persists to settings.json and shows in the footer.
    type_text(&mut app, "/short on");
    key(&mut app, KeyCode::Enter);
    assert!(app.settings.short_replies);
    assert!(Settings::load().short_replies, "short_replies=true must persist to settings.json");
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok()).any(|c| matches!(c, Command::Settings { settings, .. } if settings.short_replies)),
        "must sync short_replies=true to engine"
    );
    let s = screen(&mut app, 110, 24);
    assert!(s.contains("short replies"), "{s}");

    // Turning off via /short off persists false and clears the footer pill.
    type_text(&mut app, "/short off");
    key(&mut app, KeyCode::Enter);
    assert!(!app.settings.short_replies);
    assert!(!Settings::load().short_replies, "short_replies=false must persist to settings.json");
    let s = screen(&mut app, 110, 24);
    assert!(!s.contains("short replies"), "{s}");
}

#[test]
fn screen_marketplace_and_channels_tui_parity_and_session_sync() {
    let _files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, mut rx) = app();

    // 1. Bare /marketplace opens the interactive Settings · Marketplace screen.
    type_text(&mut app, "/marketplace");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 120, 34);
    assert!(s.contains("Settings · Marketplace") && s.contains("Add plugin source"), "{s}");
    key(&mut app, KeyCode::Esc);

    // 2. /marketplace disable skill syncs disabled_skills to the live engine WITHOUT clobbering session-only settings!
    app.settings.permission_mode = PermissionMode::Full;
    app.settings.temperature = Some(0.9);
    app.settings.guard_off = true;
    type_text(&mut app, "/marketplace disable skill plan");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.settings.permission_mode, PermissionMode::Full, "must preserve session permission mode");
    assert_eq!(app.settings.temperature, Some(0.9), "must preserve session temperature");
    assert!(app.settings.guard_off, "must preserve session guard setting");
    assert!(app.settings.disabled_skills.iter().any(|s| s == "plan"), "plan skill disabled in session");
    let cmds: Vec<Command> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        cmds.iter().any(|c| matches!(c, Command::Settings { settings, .. } if settings.disabled_skills.iter().any(|s| s == "plan"))),
        "must push updated disabled_skills to engine before ReloadSkills"
    );
    assert!(cmds.iter().any(|c| matches!(c, Command::ReloadSkills)), "must trigger ReloadSkills");

    // Re-enable plan cleanly so disk settings are restored.
    type_text(&mut app, "/marketplace enable skill plan");
    key(&mut app, KeyCode::Enter);
    assert!(!app.settings.disabled_skills.iter().any(|s| s == "plan"));

    // 3. Settings · MCP server (mcpx) offers live Test connection.
    let mut mcps = crate::mcp::McpConfig::default();
    mcps.servers.insert("docs".into(), crate::mcp::parse_target(&["https://example.com/mcp".to_string()]).unwrap());
    mcps.save().unwrap();
    app.open_settings("mcpx:docs", "");
    let s = screen(&mut app, 110, 24);
    assert!(s.contains("Test connection") && s.contains("Switched on") && s.contains("Remove it"), "{s}");
    key(&mut app, KeyCode::Esc);

    // 4. Settings · Channels shows all platforms, firewall contacts & activity log entries.
    type_text(&mut app, "/channel");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 120, 34);
    assert!(s.contains("Settings · Channels") && s.contains("WhatsApp") && s.contains("Outbound AI contacts") && s.contains("Activity & firewall log"), "{s}");
    key(&mut app, KeyCode::Esc);

    // 5. Team-shared models clearly display their Team workspace badge in /model picker.
    let mut tm = model("team:acme/claude-sonnet", "Claude Sonnet (Team)", true);
    tm.team_name = "Acme".into();
    tm.team_provider = "Anthropic".into();
    app.models.push(tm);
    type_text(&mut app, "/model");
    key(&mut app, KeyCode::Enter);
    let s = screen(&mut app, 120, 28);
    assert!(s.contains("Team Acme (via Anthropic)"), "{s}");
    key(&mut app, KeyCode::Esc);

    // 6. Filtering "/" finds /team and /marketplace cleanly without polluting the bare root "/" menu.
    type_text(&mut app, "/team");
    let s = screen(&mut app, 110, 24);
    assert!(s.contains("/team") && s.contains("Settings & setup"), "{s}");
}

/// Every letter drawn in a colour of the theme, measured against what is behind it: the cell's own
/// background, or the terminal's (`page`) where none is drawn. The ones under 4.5:1 (WCAG 2.2 SC
/// 1.4.3) are returned. Letters in the terminal's own colour, and the 16 basic colours, which are
/// the terminal's to choose, are not measured.
fn unreadable(app: &mut App, w: u16, h: u16, page: (u8, u8, u8)) -> Vec<String> {
    use super::theme::measure::{ratio, rgb};
    use ratatui::style::Color;
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| render::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer().clone();
    let mut bad = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let cell = &buf[(x, y)];
            let Some(fg) = rgb(cell.fg) else { continue };
            let Some(bg) = (if cell.bg == Color::Reset { Some(page) } else { rgb(cell.bg) }) else { continue };
            let r = ratio(fg, bg);
            if !cell.symbol().trim().is_empty() && r < 4.5 {
                bad.push(format!("({x},{y}) {:?} {:?} on {:?}: {r:.2}:1", cell.symbol(), cell.fg, cell.bg));
            }
        }
    }
    bad
}

#[test]
fn screen_every_coloured_letter_is_readable_on_a_dark_and_on_a_light_terminal() {
    use super::theme::{self, Mode};
    // Windows Terminal's dark default, and a white light terminal.
    for (mode, page) in [(Mode::Dark, (12u8, 12u8, 12u8)), (Mode::Light, (255u8, 255u8, 255u8))] {
        theme::set_mode(mode);
        let (mut app, _rx) = app();
        let mut bad: Vec<String> = Vec::new();
        let mut look = |app: &mut App, what: &str| bad.extend(unreadable(app, 100, 30, page).into_iter().map(|b| format!("{mode:?} {what}: {b}")));

        // The welcome card, and what is being typed.
        type_text(&mut app, "then add a test for it");
        look(&mut app, "typing");
        app.input.clear();
        app.cursor = 0;
        // The menu that opens on "/".
        type_text(&mut app, "/");
        look(&mut app, "slash menu");
        key(&mut app, KeyCode::Esc);
        app.input.clear();
        app.cursor = 0;

        // A conversation: the user's band, steps, a reply with every kind of Markdown, notices.
        type_text(&mut app, "Fix the failing test");
        key(&mut app, KeyCode::Enter);
        app.on_engine(Event::TurnStarted);
        app.on_engine(Event::ToolStarted { id: "1".into(), summary: "Read test_calc.py".into(), detail: None, access: Access::Read });
        app.on_engine(Event::ToolFinished { id: "1".into(), ok: true, output: "...".into() });
        app.on_engine(Event::ToolStarted { id: "2".into(), summary: "Run pytest".into(), detail: Some("pytest".into()), access: Access::Shell });
        app.on_engine(Event::ToolFinished { id: "2".into(), ok: false, output: "1 failed".into() });
        app.on_engine(Event::Text("# The fix\n\nIt **subtracted** in `src/calc.py`:\n\n- one\n- two\n\n> a quoted note\n\n```python\ndef add(a, b):\n    return a + b  # fixed\n```\n\n```diff\n@@ -1 +1 @@\n-    return a - b\n+    return a + b\n```\n".into()));
        app.push(Kind::Notice("Room was made: older output was cleared.".into()));
        app.push(Kind::Error("The provider did not answer.".into()));
        look(&mut app, "conversation");

        // The Ask box for a command (with "always"), then for an edit.
        app.on_engine(Event::PermissionNeeded { id: 4, summary: "Run cargo test --workspace".into(), detail: Some("# Running the tests\ncargo test --workspace".into()), access: Access::Shell, call: None, guarded: false });
        look(&mut app, "ask for a command");
        key(&mut app, KeyCode::Char('y'));
        app.on_engine(Event::PermissionNeeded { id: 5, summary: "Edit src/calc.py".into(), detail: Some(DIFF.into()), access: Access::Write { inside_project: true }, call: None, guarded: false });
        look(&mut app, "ask for an edit");
        key(&mut app, KeyCode::Char('n'));
        app.on_engine(Event::TurnFinished(TurnEnd::Done));

        // The settings list, and text picked with the mouse.
        app.open_settings("main", "");
        look(&mut app, "settings");
        key(&mut app, KeyCode::Esc);
        app.selection = Some(((2, 3), (40, 6)));
        look(&mut app, "mouse selection");
        app.selection = None;

        theme::set_mode(Mode::Dark);
        assert!(bad.is_empty(), "{} letters are too faint:\n{}", bad.len(), bad.join("\n"));
    }
}

#[test]
fn screen_theme_switches_the_colours_now_and_for_new_sessions() {
    use super::theme::{self, Mode};
    let (mut app, mut rx) = app();
    assert_eq!(theme::mode(), Mode::Dark);
    let _ = screen(&mut app, 100, 24);
    let cached_dark = app.items[0].cache.as_ref().map(|(_, l)| l.iter().flat_map(|l| l.spans.iter().filter_map(|s| s.style.fg)).collect::<Vec<_>>()).unwrap();
    assert!(cached_dark.contains(&theme::DARK.amber), "the welcome card is drawn in the dark palette");

    type_text(&mut app, "/theme light");
    key(&mut app, KeyCode::Enter);
    assert_eq!(theme::mode(), Mode::Light);
    assert_eq!(app.settings.tui_theme.as_deref(), Some("light"));
    assert_eq!(Settings::load().tui_theme.as_deref(), Some("light"), "remembered for new sessions");
    assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|c| matches!(c, Command::Settings { settings, .. } if settings.tui_theme.as_deref() == Some("light"))));
    // What was already on screen is drawn again in the new colours.
    let s = screen(&mut app, 100, 24);
    assert!(s.contains("Colours: light (your choice), here and in new sessions."), "{s}");
    let welcome: Vec<_> = app.items[0].cache.as_ref().unwrap().1.iter().flat_map(|l| l.spans.iter().filter_map(|s| s.style.fg)).collect();
    assert!(welcome.contains(&theme::LIGHT.amber) && !welcome.contains(&theme::DARK.amber), "{welcome:?}");

    // /settings shows it and cycles it: light, dark, auto.
    app.open_settings("main", "toggle:theme");
    let s = screen(&mut app, 120, 40);
    assert!(s.contains("›  Colours") && s.contains("light  ·  match your terminal's background"), "{s}");
    app.settings_action("toggle:theme".into());
    assert_eq!((theme::mode(), app.settings.tui_theme.as_deref()), (Mode::Dark, Some("dark")));
    app.settings_action("toggle:theme".into());
    assert_eq!(app.settings.tui_theme, None, "auto");
    assert_eq!(Settings::load().tui_theme, None);
    assert_eq!(theme::mode(), theme::choose(|k| std::env::var(k).ok(), None).0, "auto asks the terminal again");
    key(&mut app, KeyCode::Esc);

    // A word it does not know changes nothing and says what can be chosen.
    let before = theme::mode();
    type_text(&mut app, "/theme solarized");
    key(&mut app, KeyCode::Enter);
    assert_eq!((theme::mode(), app.settings.tui_theme.as_deref()), (before, None));
    let s = screen(&mut app, 100, 30);
    assert!(s.contains("/theme light") && s.contains("/theme auto"), "{s}");
    theme::set_mode(Mode::Dark);
}

#[test]
fn screen_command_palette_inline_shell_and_new_slash_commands() {
    let (mut app, mut rx) = app();
    // 1. Ctrl+K opens the searchable Command Palette with quick actions & commands.
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
    let s = screen(&mut app, 110, 32);
    assert!(s.contains("Command palette"), "{s}");
    assert!(s.contains("@ Mention file / git / diagnostics"), "{s}");
    key(&mut app, KeyCode::Esc);

    // 2. Ctrl+P also opens the Command Palette.
    app.on_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(matches!(app.overlay, Some(Overlay::Picker { .. })));
    key(&mut app, KeyCode::Esc);

    // 3. `!git status` dispatches Command::RunShellInline cleanly.
    type_text(&mut app, "!git status");
    key(&mut app, KeyCode::Enter);
    let cmds: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(cmds.iter().any(|c| matches!(c, Command::RunShellInline(s) if s == "git status")), "{cmds:?}");

    // 4. `/fork` and `/stats 7` and `/lsp` and `/rules` dispatch their respective Commands.
    type_text(&mut app, "/fork branch-a");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "/stats 7");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "/lsp");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "/rules");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "/instructions");
    key(&mut app, KeyCode::Enter);
    let cmds2: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(cmds2.iter().any(|c| matches!(c, Command::Fork { index: None, label: Some(l) } if l == "branch-a")), "{cmds2:?}");
    assert!(cmds2.iter().any(|c| matches!(c, Command::Stats(Some(7)))), "{cmds2:?}");
    assert!(cmds2.iter().any(|c| matches!(c, Command::LspStatus)), "{cmds2:?}");
    assert!(cmds2.iter().any(|c| matches!(c, Command::Rules(a) if a.is_empty())), "{cmds2:?}");
    assert!(cmds2.iter().any(|c| matches!(c, Command::Instructions)), "{cmds2:?}");

    // 5. Turn-timeline jump picker (Ctrl+G) lists user turns and jumps cleanly.
    app.push(Kind::User("First user prompt about database".into()));
    app.on_engine(Event::Text("Sure, checking database.".into()));
    app.push(Kind::User("Second user prompt about frontend".into()));
    let _ = screen(&mut app, 110, 32);
    app.on_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    let j = screen(&mut app, 110, 32);
    assert!(j.contains("Jump to turn"), "{j}");
    assert!(j.contains("First user prompt") && j.contains("Second user prompt"), "{j}");
    // Section header must appear ONCE, never duplicated above every item!
    assert_eq!(j.matches("Conversation turns").count(), 1, "picker section header must not repeat:\n{j}");
    key(&mut app, KeyCode::Esc);

    // 6. `@symbol:` mention omits trailing space so `@symbol:Name` stays one valid mention token.
    type_text(&mut app, "inspect @sym");
    key(&mut app, KeyCode::Tab);
    let m = screen(&mut app, 110, 32);
    assert!(m.contains("@symbol:"), "{m}");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.input, "inspect @symbol:", "symbol: prefix must not append trailing space");
}

#[test]
fn screen_wave4_streamed_diff_fence_context_ctrl_t_and_multiline_history() {
    let (mut app, mut rx) = app();

    // 1. Multi-chunk streamed ```diff code fence preserves fence state across chunks AND after TurnFinished!
    app.on_engine(Event::Text("Changes:\n```diff\n@@ -1,2 +1,2 @@\n".into()));
    let _ = screen(&mut app, 100, 30);
    app.on_engine(Event::Text("-old_val = 1\n+new_val = 2\n```\nDone.".into()));
    let mid = screen(&mut app, 100, 30);
    assert!(mid.contains("-old_val = 1") && mid.contains("+new_val = 2") && mid.contains("Done."), "{mid}");
    app.on_engine(Event::Usage(Totals {
        input_tokens: 12_000,
        output_tokens: 800,
        cached_tokens: 6_000,
        context_tokens: 40_000,
        context_window: 100_000,
        breakdown: Some(crate::agent::ContextBreakdown {
            system: 2_000,
            instructions: 1_200,
            skills: 400,
            builtin_tools: 3_000,
            mcp_tools: 500,
            conversation: 32_900,
        }),
        ..Totals::default()
    }));
    app.on_engine(Event::TurnFinished(TurnEnd::Done));
    let done = screen(&mut app, 100, 30);
    assert!(done.contains("-old_val = 1") && done.contains("+new_val = 2") && done.contains("40% context"), "{done}");

    // 2. /context renders stacked context bar & per-category token breakdown!
    type_text(&mut app, "/context");
    key(&mut app, KeyCode::Enter);
    let ctx_s = screen(&mut app, 100, 34);
    assert!(ctx_s.contains("Context window") && ctx_s.contains("Project instructions") && ctx_s.contains("Conversation & outputs"), "{ctx_s}");

    // 3. /diff, /undo, /check, /test dispatch cleanly to Engine!
    type_text(&mut app, "/diff --staged");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "/undo 2");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "/check lint");
    key(&mut app, KeyCode::Enter);
    type_text(&mut app, "/test fix");
    key(&mut app, KeyCode::Enter);
    let cmds: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(cmds.iter().any(|c| matches!(c, Command::Diff(a) if a == "--staged")), "{cmds:?}");
    assert!(cmds.iter().any(|c| matches!(c, Command::Undo(Some(2)))), "{cmds:?}");
    assert!(cmds.iter().any(|c| matches!(c, Command::Check(a) if a == "lint")), "{cmds:?}");
    assert!(cmds.iter().any(|c| matches!(c, Command::Check(a) if a == "test fix")), "{cmds:?}");

    // 4. Ctrl+T toggles expanded tool output cleanly.
    assert!(!app.expand_tools);
    app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert!(app.expand_tools);
    app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert!(!app.expand_tools);

    // 5. Multi-line prompt history: Up at first line recalls previous multi-line prompt;
    //    Up inside line 2 moves within the prompt instead of overwriting it!
    app.history.push("line one\nline two".into());
    app.history.push("second prompt".into());
    app.input.clear();
    app.cursor = 0;
    key(&mut app, KeyCode::Up);
    assert_eq!(app.input, "second prompt");
    key(&mut app, KeyCode::Up);
    assert_eq!(app.input, "line one\nline two");
    // Cursor is at end (line 2); ArrowDown is at last line so it moves forward in history to "second prompt"!
    key(&mut app, KeyCode::Down);
    assert_eq!(app.input, "second prompt");
}

#[test]
fn footer_shows_update_and_stale_service_badges() {
    let (mut app, _rx) = app();
    app.latest_version = Some("0.99.0".into());
    let s1 = screen(&mut app, 120, 30);
    assert!(s1.contains("↑ 0.99.0 (/update)"), "{s1}");

    app.staged_version = Some("0.99.1".into());
    let s2 = screen(&mut app, 120, 30);
    assert!(s2.contains("↑ 0.99.1 ready (reopen)"), "{s2}");

    app.service_stale = Some("0.56.5".into());
    let s3 = screen(&mut app, 120, 30);
    assert!(s3.contains("service 0.56.5 (/daemon)"), "{s3}");
}
