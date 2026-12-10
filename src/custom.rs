//! The user's own commands and agents: plain files they write once and use by name.
//!
//! A **command** is a prompt saved as `<name>.md`. Typing `/<name> some words` sends its text, with
//! `$ARGUMENTS` (and `$1`, `$2`, ...) replaced by what was typed after the name:
//!
//! ```text
//! ---
//! description: Write release notes from the git log
//! argument-hint: <version>
//! ---
//! Read the commits since the last tag and write release notes for $ARGUMENTS in our house style.
//! ```
//!
//! An **agent** is a helper with its own instructions, and optionally its own model, saved as
//! `<name>.md`. The AI hands work to it through the task tool (to look into something) or the
//! delegate tool (to change files in its own copy of the project):
//!
//! ```text
//! ---
//! name: reviewer
//! description: Reviews a change for bugs and missed cases. Use after writing code.
//! model: some-model-id
//! tools: Read, Grep, Glob
//! ---
//! You review code. Report only what is wrong, with file and line, most serious first.
//! ```
//!
//! Folders looked in, first match for a name wins: `<project>/.lscode/`, `<project>/.claude/`,
//! `<project>/.opencode/`, then `~/.lscode/`, `~/.claude/` and `~/.config/opencode/`. The other
//! tools' folders are read so that someone who already wrote commands and agents for them does not
//! have to write them again.
//!
//! A project's files come from whoever wrote the project, so they are read with care: links that
//! lead out of the project are not followed, very large files are left out, and only so many files
//! are looked at. What a file asks for (a model, which tools) is only reported here; the engine
//! decides what to honour.

use std::path::{Path, PathBuf};

use crate::settings::home_dir;

/// The most of a command's or agent's text that is used. Longer files are cut, with a note.
const MAX_CHARS: usize = 24_000;
/// The most files read from one folder.
const MAX_FOUND: usize = 200;
/// A file larger than this is not read at all.
const MAX_BYTES: u64 = 256 * 1024;
/// The most entries looked at in one folder.
const MAX_ENTRIES: usize = 2_000;
/// The most agents described to the AI in its instructions.
const MAX_LISTED: usize = 40;
const MAX_NAME: usize = 48;

#[derive(Debug, Clone, PartialEq)]
pub struct UserCommand {
    pub name: String,
    pub description: String,
    pub body: String,
    /// "project" or "personal".
    pub origin: &'static str,
    /// What its file says to type after the name (`argument-hint`), for example "<version>".
    pub argument_hint: Option<String>,
    /// The file it was read from.
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UserAgent {
    pub name: String,
    pub description: String,
    /// The model its file asks for, as written. None when it names none (or says "inherit").
    /// Whether it is used is for the engine to decide.
    pub model: Option<String>,
    pub instructions: String,
    pub origin: &'static str,
    /// True when its file allows it no tool that changes files (`tools: Read, Grep`, or
    /// write and edit switched off the way opencode writes it).
    pub read_only: bool,
    /// The file it was read from.
    pub path: PathBuf,
}

/// A file that was found but is not used, and why, in words for the user.
#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    pub path: PathBuf,
    pub why: String,
}

/// A name the user can type after a slash and the AI can pass to a tool: lower-case letters (of
/// any alphabet), digits, - and _. Err says why a name cannot be used.
fn tidy_name(raw: &str) -> Result<String, &'static str> {
    let name: String = raw.trim().to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let name = name.trim_matches('-').to_string();
    if name.is_empty() {
        Err("its name has no letters or digits")
    } else if name.chars().count() > MAX_NAME {
        Err("its name is longer than 48 characters")
    } else {
        Ok(name)
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    let mut chars = v.chars();
    if let (Some(first), Some(last)) = (chars.next(), chars.next_back()) {
        if first == last && (first == '"' || first == '\'') {
            let inner = &v[1..v.len() - 1];
            return if first == '"' { inner.replace("\\\"", "\"").replace("\\n", " ") } else { inner.replace("''", "'") };
        }
    }
    v.to_string()
}

/// A `key: value` line that starts at the very beginning of the line: the key and the rest.
fn key_of(line: &str) -> Option<(&str, &str)> {
    let first = line.chars().next()?;
    if !(first.is_alphabetic() || first == '_') {
        return None;
    }
    let (key, rest) = line.split_once(':')?;
    let key = key.trim_end();
    if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.') {
        return None;
    }
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| (key, rest.trim()))
}

/// One entry of a header: its text, and its parts when it is a list or a set of pairs.
#[derive(Debug, Default)]
struct Field {
    text: String,
    items: Vec<String>,
    pairs: Vec<(String, String)>,
}

impl Field {
    /// The names in it, whether written `a, b`, `[a, b]` or as `- a` lines.
    fn names(&self) -> Vec<String> {
        if !self.items.is_empty() {
            return self.items.clone();
        }
        self.text.split(',').map(unquote).filter(|s| !s.is_empty()).collect()
    }

    fn denies(&self, key: &str) -> bool {
        self.pairs.iter().any(|(k, v)| k == key && (v == "false" || v == "deny" || v == "no" || v == "off"))
    }
}

fn pair(text: &str) -> Option<(String, String)> {
    let (k, v) = text.split_once(':')?;
    Some((unquote(k).to_lowercase(), unquote(v).to_lowercase()))
}

/// The entry of a header with this key. Only keys at the start of a line count; the indented
/// lines under one belong to it.
fn field(header: &str, key: &str) -> Option<Field> {
    let lines: Vec<&str> = header.lines().collect();
    let (at, rest) = lines.iter().enumerate().find_map(|(i, l)| key_of(l).filter(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, rest)| (i, rest)))?;
    let under: Vec<&str> = lines[at + 1..].iter().take_while(|l| l.trim().is_empty() || l.starts_with(char::is_whitespace) || l.starts_with('-')).map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let mut f = Field::default();
    let is_block = (rest.starts_with('>') || rest.starts_with('|')) && rest.len() <= 3 && rest[1..].chars().all(|c| c == '+' || c == '-' || c.is_ascii_digit());
    if is_block {
        // `>` folds the lines under it into one, `|` keeps them as lines.
        f.text = under.join(if rest.starts_with('>') { " " } else { "\n" });
    } else if rest.is_empty() {
        for l in &under {
            if let Some(item) = l.strip_prefix('-').filter(|r| r.is_empty() || r.starts_with(' ')) {
                let item = unquote(item);
                if !item.is_empty() {
                    f.items.push(item);
                }
            } else if let Some(p) = pair(l) {
                f.pairs.push(p);
            }
        }
        if f.items.is_empty() && f.pairs.is_empty() {
            f.text = under.join(" ");
        }
    } else {
        f.text = unquote(rest);
        if let Some(inner) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            f.items = inner.split(',').map(unquote).filter(|s| !s.is_empty()).collect();
        } else if let Some(inner) = rest.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
            f.pairs = inner.split(',').filter_map(pair).collect();
        } else if !under.is_empty() && !rest.starts_with(['"', '\'']) && !under.iter().any(|l| l.starts_with('-')) {
            // A plain value that runs on over the next, indented, lines.
            f.text = format!("{} {}", f.text, under.join(" "));
        }
    }
    Some(f)
}

fn header_value(header: &str, key: &str) -> Option<String> {
    field(header, key).map(|f| f.text.trim().to_string()).filter(|v| !v.is_empty())
}

/// True when the lines between two `---` lines read as a header (keys, with indented lines and
/// list items under them) and not as ordinary text that happens to sit between two rules.
fn is_header(block: &str) -> bool {
    let mut seen_key = false;
    for line in block.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if key_of(line).is_some() {
            seen_key = true;
        } else if !(seen_key && (line.starts_with(char::is_whitespace) || line == "-" || line.starts_with("- "))) {
            return false;
        }
    }
    true
}

/// Splits a file into its header (between two lines that are exactly `---`) and the rest.
fn split(text: &str) -> (&str, &str) {
    let t = text.trim_start_matches('\u{feff}');
    let whole = ("", t);
    let mut at = 0usize;
    let mut header_start: Option<usize> = None;
    for line in t.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let next = at + line.len();
        if let Some(start) = header_start {
            if trimmed.trim_end() == "---" {
                let header = &t[start..at];
                if !is_header(header) {
                    return whole;
                }
                return (header, t[next..].trim_start_matches(['\r', '\n']));
            }
        } else if !trimmed.trim().is_empty() {
            if trimmed.trim_end() != "---" {
                return whole;
            }
            header_start = Some(next);
        }
        at = next;
    }
    whole
}

fn clipped(body: &str) -> String {
    let body = body.trim();
    if body.chars().count() > MAX_CHARS {
        format!("{}\n\n(The file is longer; the rest was left out.)", body.chars().take(MAX_CHARS).collect::<String>())
    } else {
        body.to_string()
    }
}

/// What a file is about when its header does not say: its first line of real text.
fn first_line(body: &str) -> String {
    let line = body.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty() && !l.chars().all(|c| c == '-')).unwrap_or("");
    crate::tools::clip(line, 90)
}

fn is_md(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

const LINK: &str = "it is a link to somewhere else, and links inside a project are not followed";

/// Every `.md` file under a folder, with the name its place gives it: `review.md` is "review",
/// `git/commit.md` is "git-commit". `inside` is the project the folder must stay within (links
/// are then not followed); None for the user's own folders, where a link is theirs to make.
fn files(root: &Path, inside: Option<&Path>, skipped: &mut Vec<Skipped>) -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, prefix: &str, depth: usize, inside: Option<&Path>, out: &mut Vec<(String, PathBuf)>, skipped: &mut Vec<Skipped>, overflow: &mut bool) {
        if *overflow {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut paths: Vec<PathBuf> = entries.flatten().take(MAX_ENTRIES).map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if *overflow {
                return;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            let link = meta.file_type().is_symlink();
            if link && inside.is_some() {
                if is_md(&path) || path.is_dir() {
                    skipped.push(Skipped { path, why: LINK.to_string() });
                }
                continue;
            }
            if path.is_dir() {
                if depth >= 3 {
                    continue;
                }
                if let Some(project) = inside {
                    if !std::fs::canonicalize(&path).is_ok_and(|p| p.starts_with(project)) {
                        skipped.push(Skipped { path, why: LINK.to_string() });
                        continue;
                    }
                }
                let folder = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                walk(&path, &format!("{prefix}{folder}-"), depth + 1, inside, out, skipped, overflow);
            } else if is_md(&path) {
                let size = if link { std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) } else { meta.len() };
                if size > MAX_BYTES {
                    skipped.push(Skipped { path, why: "it is larger than 256 KB".to_string() });
                    continue;
                }
                if out.len() >= MAX_FOUND {
                    *overflow = true;
                    return;
                }
                let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                out.push((format!("{prefix}{stem}"), path));
            }
        }
    }
    let mut out = Vec::new();
    let mut overflow = false;
    if std::fs::symlink_metadata(root).is_err() {
        return out;
    }
    if let Some(project) = inside {
        if !std::fs::canonicalize(root).is_ok_and(|p| p.starts_with(project)) {
            skipped.push(Skipped { path: root.to_path_buf(), why: LINK.to_string() });
            return out;
        }
    }
    walk(root, "", 0, inside, &mut out, skipped, &mut overflow);
    if overflow {
        skipped.push(Skipped { path: root.to_path_buf(), why: format!("only the first {MAX_FOUND} files in this folder are read") });
    }
    out
}

/// Where the other tools keep the user's own files (`~/.claude`, `~/.config/opencode`).
#[cfg(not(test))]
fn other_home() -> Option<PathBuf> {
    dirs::home_dir()
}

/// A test never looks in the real home folder.
#[cfg(test)]
fn other_home() -> Option<PathBuf> {
    Some(home_dir().join("user-home"))
}

/// The folders a kind of thing ("commands" or "agents") is looked for in, nearest first, each
/// with where it comes from and, for a project's folders, the project they must stay inside.
fn folders(cwd: &Path, kind: &str) -> Vec<(PathBuf, &'static str, Option<PathBuf>)> {
    // opencode has used both the plural and the singular folder name.
    let singular = kind.trim_end_matches('s');
    // When the project's real place cannot be worked out, links are still not followed.
    let project = Some(std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()));
    let mut all = vec![
        (cwd.join(".lscode").join(kind), "project", project.clone()),
        (cwd.join(".claude").join(kind), "project", project.clone()),
        (cwd.join(".opencode").join(kind), "project", project.clone()),
        (cwd.join(".opencode").join(singular), "project", project),
        (home_dir().join(kind), "personal", None),
    ];
    if let Some(home) = other_home() {
        all.push((home.join(".claude").join(kind), "personal", None));
        all.push((home.join(".config").join("opencode").join(kind), "personal", None));
        all.push((home.join(".config").join("opencode").join(singular), "personal", None));
    }
    all
}

fn read_command(name: String, path: &Path, origin: &'static str) -> Result<UserCommand, String> {
    let text = std::fs::read_to_string(path).map_err(|_| "it could not be read as text".to_string())?;
    let (header, body) = split(&text);
    if body.trim().is_empty() {
        return Err("it has no text to send".to_string());
    }
    let description = header_value(header, "description").map(|d| one_line(&d)).unwrap_or_else(|| first_line(body));
    let argument_hint = header_value(header, "argument-hint").map(|h| crate::tools::clip(&one_line(&h), 80));
    Ok(UserCommand { name, description: crate::tools::clip(&description, 200), body: clipped(body), origin, argument_hint, path: path.to_path_buf() })
}

fn scan_commands(cwd: &Path, reserved: &[&str], skipped: &mut Vec<Skipped>) -> Vec<UserCommand> {
    let mut out: Vec<UserCommand> = Vec::new();
    for (folder, origin, inside) in folders(cwd, "commands") {
        for (raw, path) in files(&folder, inside.as_deref(), skipped) {
            let name = match tidy_name(&raw) {
                Ok(name) => name,
                Err(why) => {
                    skipped.push(Skipped { path, why: why.to_string() });
                    continue;
                }
            };
            if reserved.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
                skipped.push(Skipped { path, why: format!("/{name} is already a command of LS Code itself. Give the file another name to use it.") });
                continue;
            }
            if let Some(first) = out.iter().find(|c| c.name == name) {
                let why = format!("another file is already /{name} and comes first: {}", first.path.display());
                skipped.push(Skipped { path, why });
                continue;
            }
            match read_command(name, &path, origin) {
                Ok(c) => out.push(c),
                Err(why) => skipped.push(Skipped { path, why }),
            }
        }
    }
    out
}

/// The user's commands, nearest folder first.
#[allow(dead_code)]
pub fn commands(cwd: &Path) -> Vec<UserCommand> {
    commands_except(cwd, &[])
}

/// The user's commands, leaving out files named like one of `reserved` (the program's own
/// commands, which a file cannot replace).
pub fn commands_except(cwd: &Path, reserved: &[&str]) -> Vec<UserCommand> {
    scan_commands(cwd, reserved, &mut Vec::new())
}

/// The command files that were found but are not used, each with why.
pub fn skipped_commands(cwd: &Path, reserved: &[&str]) -> Vec<Skipped> {
    let mut skipped = Vec::new();
    scan_commands(cwd, reserved, &mut skipped);
    skipped
}

/// One command by name, reading only the file that has it (and not every command there is).
pub fn command_named(cwd: &Path, name: &str) -> Option<UserCommand> {
    let wanted = name.trim().trim_start_matches('/').to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let mut skipped = Vec::new();
    for (folder, origin, inside) in folders(cwd, "commands") {
        for (raw, path) in files(&folder, inside.as_deref(), &mut skipped) {
            if tidy_name(&raw).ok().as_deref() != Some(wanted.as_str()) {
                continue;
            }
            // The first file of that name with something in it, as in the full list.
            if let Ok(c) = read_command(wanted.clone(), &path, origin) {
                return Some(c);
            }
        }
    }
    None
}

/// True when an agent's header leaves it no tool that changes files.
fn read_only(header: &str) -> bool {
    const CHANGES: [&str; 11] = ["write", "edit", "multiedit", "notebookedit", "bash", "shell", "patch", "apply_patch", "write_file", "edit_file", "*"];
    let base = |n: &str| n.split('(').next().unwrap_or("").trim().to_lowercase();
    if let Some(tools) = field(header, "tools") {
        // opencode: `tools:` with `write: false` and `edit: false` under it.
        if tools.denies("write") && tools.denies("edit") {
            return true;
        }
        // The other way of writing it: the tools it may use, and none of them changes anything.
        let names = tools.names();
        if tools.pairs.is_empty() && !names.is_empty() && !names.iter().any(|n| CHANGES.contains(&base(n).as_str())) {
            return true;
        }
    }
    if field(header, "permission").is_some_and(|p| p.denies("edit")) {
        return true;
    }
    if let Some(denied) = field(header, "disallowedTools") {
        let names: Vec<String> = denied.names().iter().map(|n| base(n)).collect();
        if names.iter().any(|n| n == "write") && names.iter().any(|n| n == "edit") {
            return true;
        }
    }
    header_value(header, "permissionMode").is_some_and(|m| m.eq_ignore_ascii_case("plan"))
}

fn scan_agents(cwd: &Path, skipped: &mut Vec<Skipped>) -> Vec<UserAgent> {
    let mut out: Vec<UserAgent> = Vec::new();
    for (folder, origin, inside) in folders(cwd, "agents") {
        for (raw, path) in files(&folder, inside.as_deref(), skipped) {
            let Ok(text) = std::fs::read_to_string(&path) else {
                skipped.push(Skipped { path, why: "it could not be read as text".to_string() });
                continue;
            };
            let (header, body) = split(&text);
            let name = match tidy_name(&header_value(header, "name").unwrap_or(raw)) {
                Ok(name) => name,
                Err(why) => {
                    skipped.push(Skipped { path, why: why.to_string() });
                    continue;
                }
            };
            if body.trim().is_empty() {
                skipped.push(Skipped { path, why: "it has no instructions".to_string() });
                continue;
            }
            if header_value(header, "disable").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
                skipped.push(Skipped { path, why: "its own header switches it off (disable: true)".to_string() });
                continue;
            }
            if let Some(first) = out.iter().find(|a| a.name == name) {
                let why = format!("another agent is already called {name} and comes first: {}", first.path.display());
                skipped.push(Skipped { path, why });
                continue;
            }
            let model = header_value(header, "model").filter(|m| !m.eq_ignore_ascii_case("inherit"));
            let description = header_value(header, "description").map(|d| one_line(&d)).unwrap_or_else(|| first_line(body));
            out.push(UserAgent { name, description: crate::tools::clip(&description, 300), model, instructions: clipped(body), origin, read_only: read_only(header), path });
        }
    }
    out
}

/// The user's agents, nearest folder first.
pub fn agents(cwd: &Path) -> Vec<UserAgent> {
    scan_agents(cwd, &mut Vec::new())
}

/// The agent files that were found but are not used, each with why.
pub fn skipped_agents(cwd: &Path) -> Vec<Skipped> {
    let mut skipped = Vec::new();
    scan_agents(cwd, &mut skipped);
    skipped
}

/// What was typed after a command's name, as words. Quotes keep several words together, but only
/// a quote that starts a word and is closed at the end of one: the apostrophe in "don't" is a letter.
fn words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            if in_word {
                out.push(std::mem::take(&mut word));
                in_word = false;
            }
        } else if !in_word && (c == '"' || c == '\'') {
            let close = (i + 1..chars.len()).find(|&j| chars[j] == c && chars.get(j + 1).map_or(true, |n| n.is_whitespace()));
            match close {
                Some(j) => {
                    out.push(chars[i + 1..j].iter().collect());
                    i = j;
                }
                None => {
                    word.push(c);
                    in_word = true;
                }
            }
        } else {
            word.push(c);
            in_word = true;
        }
        i += 1;
    }
    if in_word {
        out.push(word);
    }
    out
}

enum Piece<'a> {
    Text(&'a str),
    /// `$ARGUMENTS`
    All,
    /// `$1` to `$9`
    Word(usize),
}

/// A command's text cut into plain text and the places that stand for what was typed.
fn pieces(body: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find(['$', '\\']) {
        if at > 0 {
            out.push(Piece::Text(&rest[..at]));
        }
        let after = &rest[at + 1..];
        if rest[at..].starts_with('\\') {
            // `\$` is a dollar sign that stays one.
            if let Some(tail) = after.strip_prefix('$') {
                out.push(Piece::Text("$"));
                rest = tail;
            } else {
                out.push(Piece::Text("\\"));
                rest = after;
            }
            continue;
        }
        let mut next = after.chars();
        let (first, second, third) = (next.next(), next.next(), next.next());
        if let Some(tail) = after.strip_prefix("ARGUMENTS").filter(|t| !t.starts_with(|c: char| c.is_alphanumeric() || c == '_')) {
            out.push(Piece::All);
            rest = tail;
        } else if let Some(digit) = first.filter(|c| ('1'..='9').contains(c)) {
            // "$10" and "$5.50" are amounts, not places for a word.
            let amount = second.is_some_and(|c| c.is_ascii_digit()) || (matches!(second, Some('.' | ',')) && third.is_some_and(|c| c.is_ascii_digit()));
            if amount {
                out.push(Piece::Text("$"));
                rest = after;
            } else {
                out.push(Piece::Word(digit as usize - '0' as usize));
                rest = &after[1..];
            }
        } else {
            out.push(Piece::Text("$"));
            rest = after;
        }
    }
    if !rest.is_empty() {
        out.push(Piece::Text(rest));
    }
    out
}

/// Whether a text uses the other tools' ways of pulling things in: (a command to run, a file to read).
fn pulls_in(text: &str) -> (bool, bool) {
    let runs = text.contains("!`");
    let files = text.split_whitespace().any(|w| {
        let w = w.trim_start_matches(['(', '[', '"', '\'']).trim_end_matches(['.', ',', ';', ':', ')', ']', '"', '\'', '?', '!']);
        w.strip_prefix('@').is_some_and(|p| p.starts_with(|c: char| c.is_alphanumeric() || "./~_".contains(c)) && (p.contains('/') || p.contains('.')))
    });
    (runs, files)
}

/// A command's text with what the user typed after its name put in. `$ARGUMENTS` is all of it,
/// `$1` to `$9` are its words (numbered from 1 without a gap: a lone `$5` is five dollars, and
/// `\$1` is always a dollar sign and a one). A command that names no place for what was typed
/// gets it added at the end.
pub fn expand(command: &UserCommand, typed: &str) -> String {
    let typed = typed.trim();
    let given = words(typed);
    let pieces = pieces(&command.body);
    // The numbered places that are meant: $1, and each next number while the one before it is there.
    let highest = (1..=9usize).take_while(|n| pieces.iter().any(|p| matches!(p, Piece::Word(w) if w == n))).last().unwrap_or(0);
    let mut text = String::with_capacity(command.body.len() + typed.len());
    let mut used = false;
    for piece in &pieces {
        match piece {
            Piece::Text(t) => text.push_str(t),
            Piece::All => {
                text.push_str(typed);
                used = true;
            }
            Piece::Word(n) if *n <= highest => {
                text.push_str(given.get(*n - 1).map(String::as_str).unwrap_or(""));
                used = true;
            }
            Piece::Word(n) => text.push_str(&format!("${n}")),
        }
    }
    let (runs, files) = pulls_in(&text);
    if !used && !typed.is_empty() {
        text.push_str("\n\n");
        text.push_str(typed);
    }
    // Written for a tool that runs these itself; here the AI is told what they mean.
    let note = match (runs, files) {
        (true, true) => "(In this text, !`command` means run that command and use its output, and @path means read that file.)",
        (true, false) => "(In this text, !`command` means run that command and use its output.)",
        (false, true) => "(In this text, @path means read that file.)",
        (false, false) => "",
    };
    if !note.is_empty() {
        text.push_str("\n\n");
        text.push_str(note);
    }
    text
}

/// When a message is `/<name> ...` and `<name>` is one of the user's commands: the command's name
/// and the text it stands for.
#[allow(dead_code)]
pub fn typed(cwd: &Path, message: &str) -> Option<(String, String)> {
    typed_except(cwd, message, &[])
}

/// As `typed`, but a name in `reserved` (one of the program's own commands) is never a file's.
pub fn typed_except(cwd: &Path, message: &str, reserved: &[&str]) -> Option<(String, String)> {
    let (command, args) = typed_command(cwd, message, reserved)?;
    Some((command.name.clone(), expand(&command, &args)))
}

/// When a message is `/<name> ...` for one of the user's commands: the command itself (where it
/// comes from, its file) and the words typed after its name.
pub fn typed_command(cwd: &Path, message: &str, reserved: &[&str]) -> Option<(UserCommand, String)> {
    let rest = message.trim_start().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let name = name.to_lowercase();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') || reserved.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
        return None;
    }
    Some((command_named(cwd, &name)?, args.trim().to_string()))
}

/// The part of the AI's instructions that says which of the user's agents exist.
pub fn prompt_section(agents: &[UserAgent]) -> String {
    if agents.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n# The user's agents\nThe user has set up these helpers, each with its own instructions. When a piece of work matches one, hand it over by naming it in \"agent\" on the task tool (to look into something and report) or the delegate tool (to change files). If the user asks for one by name, use it.\n");
    for a in agents.iter().take(MAX_LISTED) {
        s.push_str(&format!("- {}: {}{}\n", a.name, if a.description.is_empty() { "(no description)" } else { &a.description }, if a.read_only { " (reads only: use it with the task tool)" } else { "" }));
    }
    if agents.len() > MAX_LISTED {
        s.push_str(&format!("(and {} more, not described here)\n", agents.len() - MAX_LISTED));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lscode-custom-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.join("home")));
        dir
    }

    fn done(dir: PathBuf) {
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn command(body: &str) -> UserCommand {
        UserCommand { name: "x".into(), description: String::new(), body: body.into(), origin: "project", argument_hint: None, path: PathBuf::new() }
    }

    #[cfg(unix)]
    fn make_link(target: &Path, at: &Path) -> bool {
        std::os::unix::fs::symlink(target, at).is_ok()
    }

    #[cfg(windows)]
    fn make_link(target: &Path, at: &Path) -> bool {
        if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, at).is_ok()
        } else {
            std::os::windows::fs::symlink_file(target, at).is_ok()
        }
    }

    /// Makes a link, where the system lets a test make one. False when it does not (Windows without the right).
    fn link(target: &Path, at: &Path) -> bool {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        make_link(target, at)
    }

    #[test]
    fn commands_are_found_in_every_folder_and_the_nearest_wins() {
        let dir = folder();
        write(dir.join(".lscode/commands/notes.md"), "---\ndescription: Release notes\nargument-hint: [version] [audience]\n---\nWrite release notes for $ARGUMENTS.");
        write(dir.join(".claude/commands/notes.md"), "The other tool's notes command.");
        write(dir.join(".claude/commands/git/commit.md"), "Commit with a message about $1, then $2.\n");
        write(dir.join(".opencode/command/Fix Bug.md"), "---\r\ndescription: \"Fix one bug\"\r\n---\r\nFind and fix the bug.\r\n");
        write(dir.join("home/commands/mine.md"), "My own prompt.");
        write(dir.join(".lscode/commands/empty.md"), "---\ndescription: nothing\n---\n");
        write(dir.join(".lscode/commands/readme.txt"), "not a command");
        let found = commands(&dir);
        let names: Vec<&str> = found.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["notes", "git-commit", "fix-bug", "mine"]);
        assert_eq!((found[0].description.as_str(), found[0].origin), ("Release notes", "project"));
        assert_eq!(found[0].argument_hint.as_deref(), Some("[version] [audience]"));
        assert!(found[0].path.ends_with(".lscode/commands/notes.md") && found[1].argument_hint.is_none());
        assert_eq!(found[1].description, "Commit with a message about $1, then $2.", "with no header, the first line describes it");
        assert_eq!((found[2].description.as_str(), found[2].body.as_str()), ("Fix one bug", "Find and fix the bug."));
        assert_eq!(found[3].origin, "personal");

        assert_eq!(typed(&dir, "/notes version 2.1").unwrap(), ("notes".to_string(), "Write release notes for version 2.1.".to_string()));
        assert_eq!(typed(&dir, "  /git-commit \"the login page\" tests").unwrap().1, "Commit with a message about the login page, then tests.");
        assert_eq!(typed(&dir, "/git-commit").unwrap().1, "Commit with a message about , then .");
        // Words typed after a command that names no place for them are added at its end.
        assert_eq!(typed(&dir, "/fix-bug in checkout").unwrap().1, "Find and fix the bug.\n\nin checkout");
        assert_eq!(typed(&dir, "/FIX-BUG").unwrap().1, "Find and fix the bug.");
        assert!(typed(&dir, "/nothing here").is_none() && typed(&dir, "notes").is_none() && typed(&dir, "/").is_none() && typed(&dir, "/a/b").is_none());
        // What was typed may run over several lines.
        assert_eq!(typed(&dir, "/notes 2.1\nfor customers").unwrap().1, "Write release notes for 2.1\nfor customers.");
        done(dir);
    }

    #[test]
    fn one_command_is_found_by_name_and_reserved_names_are_left_out() {
        let dir = folder();
        write(dir.join(".lscode/commands/model.md"), "Pick a model for me.");
        write(dir.join(".lscode/commands/notes.md"), "---\ndescription: empty one\n---\n");
        write(dir.join(".claude/commands/notes.md"), "The notes that have text.");
        write(dir.join("home/commands/model.md"), "Mine.");
        let c = command_named(&dir, "Notes").unwrap();
        assert!(c.body == "The notes that have text." && c.path.ends_with(".claude/commands/notes.md"), "an empty file does not hide the next one");
        assert!(command_named(&dir, "nothing").is_none() && command_named(&dir, "").is_none());
        assert_eq!(commands(&dir).len(), 2);
        let kept = commands_except(&dir, &["model", "help"]);
        assert_eq!(kept.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["notes"]);
        assert!(typed(&dir, "/model x").is_some() && typed_except(&dir, "/model x", &["Model"]).is_none());
        let (c, args) = typed_command(&dir, "/notes  for 2.1 ", &[]).unwrap();
        assert_eq!((c.name.as_str(), c.origin, args.as_str()), ("notes", "project", "for 2.1"));
        let skipped = skipped_commands(&dir, &["model"]);
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        assert!(skipped.iter().filter(|s| s.why.contains("already a command of LS Code")).count() == 2);
        assert!(skipped.iter().any(|s| s.why == "it has no text to send" && s.path.ends_with(".lscode/commands/notes.md")));
        // Without the reserved name, the personal one is the one that is hidden, and the list says by what.
        let skipped = skipped_commands(&dir, &[]);
        assert!(skipped.iter().any(|s| s.path.ends_with("home/commands/model.md") && s.why.starts_with("another file is already /model and comes first: ")), "{skipped:?}");
        done(dir);
    }

    #[test]
    fn the_other_tools_own_folders_are_read_last() {
        let dir = folder();
        write(dir.join("home/commands/both.md"), "From LS Code's folder.");
        write(dir.join("home/user-home/.claude/commands/both.md"), "From the other tool.");
        write(dir.join("home/user-home/.claude/commands/theirs.md"), "A command written for the other tool.");
        write(dir.join("home/user-home/.config/opencode/command/open.md"), "An opencode command.");
        write(dir.join("home/user-home/.claude/agents/helper.md"), "---\ndescription: Helps\n---\nYou help.");
        write(dir.join("home/user-home/.config/opencode/agent/planner.md"), "---\ndescription: Plans\n---\nYou plan.");
        let found = commands(&dir);
        assert_eq!(found.iter().map(|c| (c.name.as_str(), c.origin)).collect::<Vec<_>>(), vec![("both", "personal"), ("theirs", "personal"), ("open", "personal")]);
        assert_eq!(found[0].body, "From LS Code's folder.");
        assert_eq!(agents(&dir).iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["helper", "planner"]);
        done(dir);
    }

    #[test]
    fn names_keep_letters_of_any_alphabet() {
        assert_eq!(tidy_name("Fix Bug"), Ok("fix-bug".to_string()));
        assert_eq!(tidy_name("Обзор кода"), Ok("обзор-кода".to_string()));
        assert_eq!(tidy_name("审查"), Ok("审查".to_string()));
        assert_eq!(tidy_name(" !!! "), Err("its name has no letters or digits"));
        assert!(tidy_name(&"a".repeat(48)).is_ok());
        assert_eq!(tidy_name(&"a".repeat(49)), Err("its name is longer than 48 characters"));
        let dir = folder();
        write(dir.join(".lscode/commands/Обзор.md"), "Сделай обзор: $ARGUMENTS");
        write(dir.join(".lscode/commands/!!!.md"), "No name.");
        write(dir.join(".lscode/commands/git/commit.md"), "In the folder.");
        write(dir.join(".lscode/commands/git-commit.md"), "Beside the folder.");
        write(dir.join(".lscode/commands/v1.2/go.md"), "A folder with a dot keeps its whole name.");
        assert_eq!(typed(&dir, "/обзор кода").unwrap().1, "Сделай обзор: кода");
        assert_eq!(typed(&dir, "/ОБЗОР").unwrap().0, "обзор");
        assert!(command_named(&dir, "v1-2-go").is_some());
        let skipped = skipped_commands(&dir, &[]);
        assert!(skipped.iter().any(|s| s.why == "its name has no letters or digits"));
        assert_eq!(skipped.iter().filter(|s| s.why.starts_with("another file is already /git-commit")).count(), 1);
        done(dir);
    }

    #[test]
    fn a_dollar_that_is_not_a_placeholder_is_left_alone() {
        let c = command("Costs $5 or $HOME, for $ARGUMENTS and $ARGUMENTS; last $");
        // A lone $5 is an amount, with few words or many.
        assert_eq!(expand(&c, "me"), "Costs $5 or $HOME, for me and me; last $");
        assert_eq!(expand(&c, "a b c d e"), "Costs $5 or $HOME, for a b c d e and a b c d e; last $");
        // The price stays and what was typed is not lost.
        assert_eq!(expand(&command("Budget is $5. Fix the bug."), "in checkout"), "Budget is $5. Fix the bug.\n\nin checkout");
        assert_eq!(expand(&command("It costs $10, or $1.50, or $2,000."), "x"), "It costs $10, or $1.50, or $2,000.\n\nx");
        // $1 followed by a full stop that ends the sentence is still a place for a word.
        assert_eq!(expand(&command("Fix $1. Then test $2, twice."), "login checkout"), "Fix login. Then test checkout, twice.");
        // Numbers count from 1 without a gap: $3 with no $2 is left as written.
        assert_eq!(expand(&command("Use $1 and $3"), "a b c"), "Use a and $3");
        // A place with no word for it is left empty, as other tools do.
        assert_eq!(expand(&command("Use $1 and $2!"), "a"), "Use a and !");
        // A backslash keeps the dollar sign, and is itself kept anywhere else.
        assert_eq!(expand(&command(r"awk '{print \$1}' C:\dir \$ARGUMENTS"), "x"), "awk '{print $1}' C:\\dir $ARGUMENTS\n\nx");
        // A longer name that only starts like the placeholder is not it.
        assert_eq!(expand(&command("$ARGUMENTS_FILE and $ARGUMENTSX but $ARGUMENTS."), "x"), "$ARGUMENTS_FILE and $ARGUMENTSX but x.");
        // What was typed is put in once: a placeholder inside it is not filled in again.
        assert_eq!(expand(&command("Do $ARGUMENTS with $1"), "$1 $ARGUMENTS"), "Do $1 $ARGUMENTS with $1");
        assert_eq!(expand(&command("Nothing to fill."), ""), "Nothing to fill.");
    }

    #[test]
    fn typed_words_keep_their_apostrophes() {
        assert_eq!(words("don't break the user's flow"), vec!["don't", "break", "the", "user's", "flow"]);
        assert_eq!(words("\"the login page\" tests 'two words'"), vec!["the login page", "tests", "two words"]);
        assert_eq!(words("'90s style isn't dead"), vec!["'90s", "style", "isn't", "dead"]);
        assert_eq!(words("say \"hello"), vec!["say", "\"hello"]);
        assert_eq!(words("\"\" b"), vec!["", "b"]);
        assert_eq!(words("  a\t b\nc  "), vec!["a", "b", "c"]);
        assert!(words("   ").is_empty());
        assert_eq!(expand(&command("First: $1. Second: $2."), "don't stop"), "First: don't. Second: stop.");
    }

    #[test]
    fn the_other_tools_ways_of_pulling_things_in_are_explained() {
        let both = expand(&command("Status: !`git status`\nRead @src/main.rs and fix $ARGUMENTS"), "it");
        assert_eq!(both, "Status: !`git status`\nRead @src/main.rs and fix it\n\n(In this text, !`command` means run that command and use its output, and @path means read that file.)");
        assert!(expand(&command("See !`git diff`"), "").ends_with("\n\n(In this text, !`command` means run that command and use its output.)"));
        // The file may be named by what was typed, and the note comes after words added at the end.
        assert_eq!(expand(&command("Review @$1"), "src/a.rs"), "Review @src/a.rs\n\n(In this text, @path means read that file.)");
        assert_eq!(expand(&command("Read (@README.md)."), "now"), "Read (@README.md).\n\nnow\n\n(In this text, @path means read that file.)");
        // A mention, an address and a doc tag are not files.
        for plain in ["Ask @team first.", "Write to me@example.com.", "Document each @param and @return", "Not `this`!"] {
            assert_eq!(expand(&command(plain), ""), plain);
        }
    }

    #[test]
    fn a_header_is_only_what_reads_as_one() {
        // The ordinary case, with a mark at the start, blank lines first, and Windows line endings.
        assert_eq!(split("\u{feff}\r\n\r\n---\r\ndescription: x\r\n---\r\n\r\nBody\r\n"), ("description: x\r\n", "Body\r\n"));
        assert_eq!(split("---\n---\nBody"), ("", "Body"));
        // Text between two rules is text.
        let rules = "---\nStep one\n---\nStep two";
        assert_eq!(split(rules), ("", rules));
        let list = "---\n- first\n- second\n---\nMore";
        assert_eq!(split(list), ("", list));
        // No closing line: all of it is the text.
        let open = "---\ndescription: x\nBody";
        assert_eq!(split(open), ("", open));
        // Four dashes, or dashes with words, neither open nor close a header.
        let four = "----\ndescription: x\n----\nBody";
        assert_eq!(split(four), ("", four));
        let wordy = "---\ndescription: x\n---- not the end\n---\nBody";
        assert_eq!(split(wordy), ("", wordy));
        assert_eq!(split("---\ndescription: x\n---\nBody\n\n---\n\nAfter a rule"), ("description: x\n", "Body\n\n---\n\nAfter a rule"));
        assert_eq!(split("No header.\n---\nname: x\n---\n").0, "");
        assert_eq!(split(""), ("", ""));

        let header = "# a comment\nname: \"Quoted \\\"name\\\"\"\ndescription: >-\n  Reviews a change\n  for bugs.\n\nnotes: |\n  one\n  two\nmodel: 'it''s'\nmetadata:\n  name: nested\n  model: nested-model\nlong: starts here\n  and goes on\nhint: [a] [b]\nempty:\nNAME: second\n";
        assert!(is_header(header));
        assert_eq!(header_value(header, "name").as_deref(), Some("Quoted \"name\""), "the first key at the start of a line, not the nested one");
        assert_eq!(header_value(header, "description").as_deref(), Some("Reviews a change for bugs."));
        assert_eq!(header_value(header, "notes").as_deref(), Some("one\ntwo"));
        assert_eq!(header_value(header, "model").as_deref(), Some("it's"));
        assert_eq!(header_value(header, "long").as_deref(), Some("starts here and goes on"));
        assert_eq!(header_value(header, "hint").as_deref(), Some("[a] [b]"));
        assert_eq!(field(header, "metadata").unwrap().pairs, vec![("name".to_string(), "nested".to_string()), ("model".to_string(), "nested-model".to_string())]);
        assert!(header_value(header, "empty").is_none() && header_value(header, "nam").is_none() && header_value(header, "names").is_none());
        // A value with a colon or a hash in it is kept whole.
        assert_eq!(header_value("description: Fix: issue #12\nother: 1", "description").as_deref(), Some("Fix: issue #12"));

        let dir = folder();
        write(dir.join(".lscode/commands/rules.md"), rules);
        write(dir.join(".lscode/commands/open.md"), open);
        write(dir.join(".lscode/commands/folded.md"), "---\ndescription: >\n  Says what\n  it does\n---\n# Title\nText");
        write(dir.join(".lscode/commands/titled.md"), "\n# Tidy the imports\nText");
        let found = commands(&dir);
        let about = |name: &str| found.iter().find(|c| c.name == name).map(|c| (c.description.clone(), c.body.clone())).unwrap();
        assert_eq!(about("rules"), ("Step one".to_string(), rules.to_string()));
        assert_eq!(about("open"), ("description: x".to_string(), open.to_string()));
        assert_eq!(about("folded"), ("Says what it does".to_string(), "# Title\nText".to_string()));
        assert_eq!(about("titled").0, "Tidy the imports");
        done(dir);
    }

    #[test]
    fn agents_carry_their_instructions_and_model() {
        let dir = folder();
        write(dir.join(".claude/agents/code-reviewer.md"), "---\nname: Reviewer\ndescription: Reviews a change for bugs.\ntools: Read, Grep, Glob\nmodel: inherit\n---\n\nYou review code. Report what is wrong.\n");
        write(dir.join(".opencode/agents/docs.md"), "---\ndescription: Writes documentation\nmodel: vendor/some-model\nmode: subagent\n---\nYou write docs.");
        write(dir.join("home/agents/reviewer.md"), "---\ndescription: The personal one, hidden by the project's\n---\nOther.");
        write(dir.join(".lscode/agents/blank.md"), "---\nname: blank\n---\n");
        write(dir.join(".lscode/agents/off.md"), "---\ndisable: true\n---\nSwitched off.");
        let found = agents(&dir);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!((found[0].name.as_str(), found[0].model.as_deref(), found[0].instructions.as_str()), ("reviewer", None, "You review code. Report what is wrong."));
        assert!(found[0].read_only && found[0].origin == "project" && found[0].path.ends_with(".claude/agents/code-reviewer.md"));
        assert_eq!((found[1].name.as_str(), found[1].model.as_deref(), found[1].read_only), ("docs", Some("vendor/some-model"), false));
        let said = prompt_section(&found);
        assert!(said.contains("- reviewer: Reviews a change for bugs. (reads only: use it with the task tool)") && said.contains("- docs: Writes documentation\n"));
        assert!(prompt_section(&[]).is_empty());
        let skipped = skipped_agents(&dir);
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        assert!(skipped.iter().any(|s| s.why == "it has no instructions") && skipped.iter().any(|s| s.why.contains("disable: true")));
        assert!(skipped.iter().any(|s| s.path.ends_with("home/agents/reviewer.md") && s.why.starts_with("another agent is already called reviewer")));
        // Only so many are described to the AI, however many a project brings.
        let many: Vec<UserAgent> = (0..MAX_LISTED + 5).map(|i| UserAgent { name: format!("a{i}"), ..found[1].clone() }).collect();
        let said = prompt_section(&many);
        assert!(said.contains(&format!("- a{}:", MAX_LISTED - 1)) && !said.contains(&format!("- a{MAX_LISTED}:")) && said.contains("(and 5 more, not described here)"));
        done(dir);
    }

    #[test]
    fn an_agent_that_may_only_read_is_known_as_such() {
        for (header, expected) in [
            ("tools: Read, Grep, Glob", true),
            ("tools: [Read, \"Grep\", WebFetch]", true),
            ("tools:\n  - Read\n  - Grep", true),
            ("tools:\n- Read\n- Glob\nmodel: x", true),
            ("tools: Read, Edit", false),
            ("tools: Read, Bash(git log:*)", false),
            ("tools:\n  - Read\n  - Write", false),
            ("tools: \"*\"", false),
            ("tools:", false),
            ("description: no tools named, so all of them", false),
            ("tools:\n  write: false\n  edit: false\n  bash: false", true),
            ("tools: { write: false, edit: false }", true),
            ("tools:\n  write: false", false),
            ("tools:\n  write: true\n  edit: false", false),
            ("permission:\n  edit: deny\n  bash:\n    \"*\": ask", true),
            ("permission:\n  edit: ask", false),
            ("disallowedTools: Write, Edit", true),
            ("disallowedTools: Write", false),
            ("permissionMode: plan", true),
            ("notes:\n  tools: Read", false),
        ] {
            assert_eq!(read_only(header), expected, "{header}");
        }
    }

    #[test]
    fn large_files_and_too_many_files_are_left_out() {
        let dir = folder();
        write(dir.join(".lscode/commands/big.md"), &"x".repeat(MAX_BYTES as usize + 1));
        write(dir.join(".lscode/commands/fits.md"), &"é".repeat(MAX_CHARS + 10));
        write(dir.join(".lscode/commands/a/b/c/kept.md"), "Three folders down.");
        write(dir.join(".lscode/commands/a/b/c/d/deep.md"), "Four folders down is too far.");
        write(dir.join(".lscode/agents/big.md"), &format!("---\ndescription: big\n---\n{}", "x".repeat(MAX_BYTES as usize)));
        let found = commands(&dir);
        assert_eq!(found.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["a-b-c-kept", "fits"]);
        assert!(found[1].body.ends_with("(The file is longer; the rest was left out.)") && found[1].body.chars().count() < MAX_CHARS + 60);
        assert!(command_named(&dir, "big").is_none() && typed(&dir, "/big").is_none());
        assert!(skipped_commands(&dir, &[]).iter().any(|s| s.why == "it is larger than 256 KB" && s.path.ends_with("big.md")));
        assert!(agents(&dir).is_empty() && skipped_agents(&dir)[0].why == "it is larger than 256 KB");

        for i in 0..MAX_FOUND + 20 {
            write(dir.join(format!(".claude/commands/many/c{i:03}.md")), "One of many.");
        }
        let mut skipped = Vec::new();
        let listed = files(&dir.join(".claude/commands"), None, &mut skipped);
        assert_eq!(listed.len(), MAX_FOUND);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].why, "only the first 200 files in this folder are read");
        done(dir);
    }

    #[test]
    fn links_out_of_a_project_are_not_followed() {
        let dir = folder();
        let outside = dir.join("outside");
        write(outside.join("secret.md"), "A file that is not the project's.");
        write(outside.join("more/inner.md"), "Another.");
        let project = dir.join("project");
        write(project.join(".lscode/commands/real.md"), "A real command.");
        if !link(&outside.join("secret.md"), &project.join(".lscode/commands/leak.md")) || !link(&outside.join("more"), &project.join(".lscode/commands/sub")) || !link(&outside, &project.join(".claude/agents")) {
            // This computer does not let a test make links.
            return done(dir);
        }
        assert_eq!(commands(&project).iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["real"]);
        assert!(command_named(&project, "leak").is_none() && command_named(&project, "sub-inner").is_none());
        assert!(agents(&project).is_empty());
        let skipped = skipped_commands(&project, &[]);
        assert_eq!(skipped.iter().filter(|s| s.why == LINK).count(), 2, "{skipped:?}");
        assert!(skipped_agents(&project).iter().any(|s| s.why == LINK && s.path.ends_with(".claude/agents")));
        // In the user's own folders a link is theirs to make, and is followed.
        assert!(link(&outside.join("secret.md"), &dir.join("home/commands/linked.md")));
        assert_eq!(command_named(&project, "linked").unwrap().body, "A file that is not the project's.");
        done(dir);
    }
}
