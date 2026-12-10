//! Saving a conversation as a file a person can read, keep or send: Markdown, with what was asked,
//! what was answered and the steps taken in between.

use std::path::{Path, PathBuf};

use crate::agent::Event;

/// The conversation as Markdown. Steps are a short list between the question and the answer; their
/// raw output is left out, as it is on screen. What looks like a secret (a key, a token, a
/// password in an address) is hidden, because the file is made to be passed on.
pub fn markdown(title: &str, folder: &Path, model: &str, when: &str, events: &[Event]) -> String {
    let mut out = String::new();
    let title = if title.trim().is_empty() { "A conversation with LS Code" } else { title.trim() };
    out.push_str(&format!("# {title}\n\n"));
    out.push_str(&format!("- Saved: {when}\n- Folder: `{}`\n", folder.display()));
    if !model.is_empty() {
        out.push_str(&format!("- Model: {model}\n"));
    }
    if starts_partway(events) {
        out.push_str("- The earliest part of this conversation is no longer kept, so this file starts partway through.\n");
    }
    // What is open at the moment: an answer being put together, or a list of steps.
    let mut answer = String::new();
    let mut steps: Vec<(String, String, Option<bool>)> = Vec::new();
    fn close(out: &mut String, answer: &mut String, steps: &mut Vec<(String, String, Option<bool>)>) {
        if !steps.is_empty() {
            out.push_str("\n**Steps**\n\n");
            for (_, summary, ok) in steps.drain(..) {
                out.push_str(&format!("- {}{}\n", one_line(&summary), if ok == Some(false) { " (did not work)" } else { "" }));
            }
        }
        if !answer.trim().is_empty() {
            out.push_str(&format!("\n## LS Code\n\n{}\n", answer.trim()));
        }
        answer.clear();
    }
    for ev in events {
        match ev {
            Event::UserMessage(text) => {
                close(&mut out, &mut answer, &mut steps);
                out.push_str(&format!("\n## You\n\n{}\n", text.trim()));
                // The picture itself is not in the file; the reader is told one was there.
                match crate::images::mentioned(folder, text).len() {
                    0 => {}
                    1 => out.push_str("\n[picture attached]\n"),
                    n => out.push_str(&format!("\n[{n} pictures attached]\n")),
                }
            }
            Event::Text(text) => {
                // Words said before a run of steps stay above the steps.
                if !steps.is_empty() {
                    close(&mut out, &mut answer, &mut steps);
                }
                answer.push_str(text);
            }
            Event::ToolStarted { id, summary, .. } => {
                if !answer.trim().is_empty() {
                    close(&mut out, &mut answer, &mut steps);
                }
                steps.push((id.clone(), summary.clone(), None));
            }
            Event::ToolFinished { id, ok, .. } => {
                if let Some(step) = steps.iter_mut().rev().find(|(sid, _, _)| sid == id) {
                    step.2 = Some(*ok);
                }
            }
            Event::Error(text) => {
                close(&mut out, &mut answer, &mut steps);
                out.push_str(&format!("\n> **Problem:** {}\n", one_line(text)));
            }
            Event::Judge { approved, round, text, .. } => {
                close(&mut out, &mut answer, &mut steps);
                out.push_str(&format!("\n> **Judge, round {round}:** {}\n", if *approved { "finished" } else { "not finished yet" }));
                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                    out.push_str(&format!("> {}\n", line.trim()));
                }
            }
            // Other notices are left out, but not these two: without them the file would show
            // work that was taken back as if it still stood.
            Event::Notice(text) => {
                if let Some(line) = undo_line(text) {
                    close(&mut out, &mut answer, &mut steps);
                    out.push_str(&format!("\n> {line}\n"));
                }
            }
            _ => {}
        }
    }
    close(&mut out, &mut answer, &mut steps);
    let (hidden, n) = crate::secrets::redact(&out);
    if n == 0 {
        return out;
    }
    format!("{hidden}\n> LS Code hid {n} secret value{} in this file; each shows as {}.\n", if n == 1 { "" } else { "s" }, crate::secrets::HIDDEN)
}

/// The line an export shows where a rewind happened, or where one was taken back.
fn undo_line(notice: &str) -> Option<String> {
    if let Some(rest) = notice.strip_prefix("Rewound to before \"") {
        return Some(match rest.split_once("\":") {
            Some((label, _)) => format!("**Undone:** everything from \"{}\" down to here was taken back with /rewind.", one_line(label)),
            None => "**Undone:** the work above, back to an earlier task, was taken back with /rewind.".to_string(),
        });
    }
    if notice.starts_with("Put back what the rewind") || notice.starts_with("Redone:") {
        return Some("**Redone:** the rewind above was itself taken back with /redo, so that work stands again.".to_string());
    }
    None
}

/// A saved session keeps only its most recent part once it is very long. A conversation begins
/// with something the user said; one that begins with an answer or a step has lost its start.
fn starts_partway(events: &[Event]) -> bool {
    events
        .iter()
        .find(|e| matches!(e, Event::UserMessage(_) | Event::Text(_) | Event::ToolStarted { .. } | Event::ToolFinished { .. } | Event::Judge { .. }))
        .is_some_and(|e| !matches!(e, Event::UserMessage(_)))
}

fn one_line(text: &str) -> String {
    crate::tools::clip(&text.split_whitespace().collect::<Vec<_>>().join(" "), 200)
}

/// A file name made from the conversation's title: letters (of any alphabet), digits and hyphens.
fn slug(title: &str) -> String {
    let mut s = String::new();
    let mut n = 0;
    for c in title.trim().to_lowercase().chars() {
        if c.is_alphanumeric() {
            s.push(c);
            n += 1;
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
            n += 1;
        }
        if n >= 48 {
            break;
        }
    }
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "conversation".to_string() } else { s }
}

/// The endings an export may have. It is Markdown whatever it is called, so anything else would
/// be a file that does not open as what its name says.
const ENDINGS: [&str; 3] = ["md", "markdown", "txt"];

fn has_known_ending(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ENDINGS.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// `~` and `~/...` mean the user's home folder, as they do in a shell.
fn expand_home(asked: &str) -> PathBuf {
    let rest = if asked == "~" { Some("") } else { asked.strip_prefix("~/").or_else(|| asked.strip_prefix("~\\")) };
    match (rest, dirs::home_dir()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(asked),
    }
}

/// Where an export goes. With a name the user gave, there (inside the project unless it is a full
/// path or starts with `~`; `.md` is added unless it ends in .md, .markdown or .txt). Without one,
/// the user's Documents, in "LS Code".
pub fn place(cwd: &Path, asked: &str, title: &str, stamp: &str) -> PathBuf {
    let asked = asked.trim().trim_matches('"');
    if !asked.is_empty() {
        let mut path = crate::tools::resolve(cwd, &expand_home(asked).to_string_lossy());
        if path.is_dir() || asked.ends_with(['/', '\\']) {
            path = path.join(format!("{}-{stamp}.md", slug(title)));
        } else if !has_known_ending(&path) {
            // Added to the whole name, so "v1.2 notes" and "talk.json" keep what was typed.
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| slug(title));
            path.set_file_name(format!("{name}.md"));
        }
        return path;
    }
    let base = dirs::document_dir().map(|d| d.join("LS Code")).unwrap_or_else(|| cwd.to_path_buf());
    base.join(format!("{}-{stamp}.md", slug(title)))
}

/// What to tell the user about the name, when the file did not get the ending they typed. For the
/// notice the engine shows after saving.
pub fn ending_note(asked: &str, saved: &Path) -> Option<String> {
    let asked = asked.trim().trim_matches('"');
    if asked.is_empty() || asked == "." || asked.ends_with(['/', '\\']) || has_known_ending(Path::new(asked)) {
        return None;
    }
    // Only a name that had another ending is worth a word: "notes" becoming "notes.md" is what was meant.
    Path::new(asked).extension()?;
    let name = saved.file_name()?.to_string_lossy().into_owned();
    Some(format!("It is a Markdown file, so it was saved as {name}."))
}

/// Why a name cannot be a file, in plain words, when that is known before trying.
fn bad_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    if cfg!(windows) {
        if let Some(c) = name.chars().find(|c| "<>:\"|?*".contains(*c) || c.is_control()) {
            let shown = if c.is_control() { "a character that cannot be typed".to_string() } else { c.to_string() };
            return Some(format!("A file name on Windows cannot have {shown} in it (none of < > : \" | ? *). Choose another name."));
        }
        if name.ends_with('.') || name.ends_with(' ') {
            return Some("A file name on Windows cannot end with a dot or a space. Choose another name.".to_string());
        }
    }
    if name.len() > 240 {
        return Some("That file name is too long. Choose a shorter one.".to_string());
    }
    None
}

/// The reason the system gave, in everyday words.
fn why(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "you are not allowed to write there, or it is read-only".to_string(),
        std::io::ErrorKind::NotFound => "that place is not there".to_string(),
        std::io::ErrorKind::AlreadyExists => "something else already has that name".to_string(),
        std::io::ErrorKind::StorageFull => "the disk is full".to_string(),
        std::io::ErrorKind::InvalidInput => "the name has something in it that a file name cannot have".to_string(),
        _ => e.to_string(),
    }
}

/// Writes the file, making its folder first. A file already there is never written over: the new
/// one gets a number.
pub fn write(path: &Path, text: &str) -> Result<PathBuf, String> {
    use std::io::Write;
    if let Some(problem) = bad_name(path) {
        return Err(problem);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("The folder {} could not be made: {}.", parent.display(), why(&e)))?;
    }
    let mut target = path.to_path_buf();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "md".to_string());
    let mut n = 2;
    loop {
        // create_new fails when the name is taken, so nothing is written over even if another
        // program makes the file between looking and writing.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut file) => {
                file.write_all(text.as_bytes()).map_err(|e| format!("The file {} could not be written: {}.", target.display(), why(&e)))?;
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists || target.exists() => {
                target = path.with_file_name(format!("{stem}-{n}.{ext}"));
                n += 1;
                if n > 500 {
                    return Err(format!("There are too many files called {stem} in that folder."));
                }
            }
            Err(e) => return Err(format!("The file {} could not be written: {}.", target.display(), why(&e))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Access;

    #[test]
    fn a_conversation_reads_as_questions_steps_and_answers() {
        let started = |id: &str, summary: &str| Event::ToolStarted { id: id.into(), summary: summary.into(), detail: Some("raw detail".into()), access: Access::Read };
        let events = vec![
            Event::Notice("Connected.".into()),
            Event::UserMessage("Add a login page".into()),
            Event::Text("I'll look at ".into()),
            Event::Text("the routes first.".into()),
            started("1", "Read src/routes.ts"),
            Event::ToolFinished { id: "1".into(), ok: true, output: "200 lines of code".into() },
            started("2", "Run npm\n  test"),
            Event::ToolFinished { id: "2".into(), ok: false, output: "1 failed".into() },
            Event::Text("The login page is added.\n\n- one\n- two".into()),
            Event::UserMessage("Thanks".into()),
            Event::Error("The model did not answer.".into()),
        ];
        let text = markdown("Add a login page", Path::new("C:/work/site"), "Some Model", "2026-11-26 14:05", &events);
        assert_eq!(
            text,
            "# Add a login page\n\n- Saved: 2026-11-26 14:05\n- Folder: `C:/work/site`\n- Model: Some Model\n\n## You\n\nAdd a login page\n\n## LS Code\n\nI'll look at the routes first.\n\n**Steps**\n\n- Read src/routes.ts\n- Run npm test (did not work)\n\n## LS Code\n\nThe login page is added.\n\n- one\n- two\n\n## You\n\nThanks\n\n> **Problem:** The model did not answer.\n"
        );
        assert!(!text.contains("raw detail") && !text.contains("200 lines") && !text.contains("Connected."), "what is not shown on screen is not exported");
        assert!(markdown("", Path::new("."), "", "now", &[]).starts_with("# A conversation with LS Code\n"));
    }

    #[test]
    fn an_export_never_writes_over_a_file() {
        let dir = std::env::temp_dir().join(format!("lscode-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(place(&dir, "notes", "x", "s"), dir.join("notes.md"));
        assert_eq!(place(&dir, "out/talk.txt", "x", "s"), dir.join("out").join("talk.txt"));
        assert_eq!(place(&dir, ".", "Fix: the Login  page!", "2026-01-02-0304"), dir.join("fix-the-login-page-2026-01-02-0304.md"));
        assert!(place(&dir, "", "", "s").ends_with("conversation-s.md"));
        let first = write(&dir.join("out").join("talk.md"), "one").unwrap();
        let second = write(&dir.join("out").join("talk.md"), "two").unwrap();
        assert_eq!((first.file_name().unwrap().to_str(), second.file_name().unwrap().to_str()), (Some("talk.md"), Some("talk-2.md")));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(second).unwrap(), "two");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_name_asked_for_becomes_a_markdown_file_in_the_right_place() {
        let dir = std::env::temp_dir().join(format!("lscode-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Only Markdown and plain text endings are kept; anything else gets .md after it.
        assert_eq!(place(&dir, "talk.json", "x", "s"), dir.join("talk.json.md"));
        assert_eq!(place(&dir, "v1.2 notes", "x", "s"), dir.join("v1.2 notes.md"));
        assert_eq!(place(&dir, "Talk.MD", "x", "s"), dir.join("Talk.MD"));
        assert_eq!(place(&dir, "a.markdown", "x", "s"), dir.join("a.markdown"));
        assert_eq!(place(&dir, "new-folder/", "My talk", "s"), dir.join("new-folder").join("my-talk-s.md"));
        assert_eq!(ending_note("talk.json", &dir.join("talk.json.md")).as_deref(), Some("It is a Markdown file, so it was saved as talk.json.md."));
        assert!(ending_note("notes", &dir.join("notes.md")).is_none() && ending_note("", &dir.join("x.md")).is_none() && ending_note("a.txt", &dir.join("a.txt")).is_none());
        // ~ is the home folder, never a folder called "~" inside the project.
        if let Some(home) = dirs::home_dir() {
            assert_eq!(place(&dir, "~/talks/one.md", "x", "s"), home.join("talks").join("one.md"));
            assert_eq!(place(&dir, "~\\one", "x", "s"), home.join("one.md"));
            assert!(!place(&dir, "~/one.md", "x", "s").starts_with(&dir));
        }
        // A title in another alphabet keeps its letters.
        assert_eq!(slug("إصلاح صفحة الدخول"), "إصلاح-صفحة-الدخول");
        assert_eq!(slug("Größe ändern: Schritt 2"), "größe-ändern-schritt-2");
        assert_eq!(slug("  ?!  "), "conversation");
        assert!(slug(&"long word ".repeat(20)).chars().count() <= 48);
        // A name that cannot be a file says why, in plain words.
        if cfg!(windows) {
            let said = write(&dir.join("what?.md"), "x").unwrap_err();
            assert!(said.contains("cannot have ? in it"), "{said}");
        }
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, "a file where a folder is wanted").unwrap();
        let said = write(&blocker.join("talk.md"), "x").unwrap_err();
        assert!(said.starts_with("The folder ") && said.contains("could not be made: "), "{said}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn secrets_pictures_and_rewinds_are_handled_for_a_file_that_gets_passed_on() {
        let dir = std::env::temp_dir().join(format!("lscode-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("shot.png"), [0u8; 4]).unwrap();
        let events = vec![
            Event::UserMessage("Why does shot.png look wrong? My key is sk-proj-abcdefghijklmnopqrstuvwx1234".into()),
            Event::ToolStarted { id: "1".into(), summary: "Run curl -H \"Authorization: Bearer ghp_abcdefghijklmnopqrstuvwxyz0123456789\" https://example.com".into(), detail: None, access: Access::Shell },
            Event::ToolFinished { id: "1".into(), ok: true, output: String::new() },
            Event::Text("Fixed.".into()),
            Event::Notice("Rewound to before \"Why does shot.png look wrong?\": 1 file restored. Anything commands did outside those files is not undone.".into()),
            Event::Notice("Put back what the rewind to before \"Why does shot.png look wrong?\" took away: 1 file as it was before it, and the conversation with them.".into()),
            Event::Notice("Refreshed: 12 skills.".into()),
        ];
        let text = markdown("t", &dir, "", "now", &events);
        assert!(text.contains("\n[picture attached]\n"), "{text}");
        assert!(!text.contains("sk-proj-") && !text.contains("ghp_") && text.contains("[hidden secret]"), "{text}");
        assert!(text.ends_with("> LS Code hid 2 secret values in this file; each shows as [hidden secret].\n"), "{text}");
        assert!(text.contains("\n> **Undone:** everything from \"Why does shot.png look wrong?\" down to here was taken back with /rewind.\n"), "{text}");
        assert!(text.contains("\n> **Redone:** the rewind above was itself taken back with /redo, so that work stands again.\n"), "{text}");
        assert!(!text.contains("Refreshed") && !text.contains("no longer kept"), "{text}");
        // A session so long that its start fell away begins with an answer, not a question.
        let cut = vec![Event::Notice("n".into()), Event::Text("...and that is why.".into()), Event::UserMessage("Thanks".into())];
        assert!(markdown("t", &dir, "", "now", &cut).contains("- The earliest part of this conversation is no longer kept, so this file starts partway through.\n"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
