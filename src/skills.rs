//! Skills: folders of instructions the model can load when a task calls for them.
//!
//! A skill is a folder with a `SKILL.md` that starts with a short header:
//!
//! ```text
//! ---
//! name: release-notes
//! description: Write release notes from the git log in our house style
//! ---
//! (the instructions)
//! ```
//!
//! Only names and descriptions go into every request; the full text is loaded on demand, so having
//! many skills costs almost nothing. Folders looked in, first match for a name wins:
//! `<project>/.lscode/skills`, `<project>/.claude/skills`, `~/.lscode/skills`.

use std::path::{Path, PathBuf};

use crate::settings::home_dir;

/// How much of a skill's instructions are handed to the model at once. A skill is
/// only loaded when a task calls for it, so the ceiling is generous: the SEO skill
/// carries its two helper programs inline and runs to about 48,000 characters.
/// Cutting it shorter would silently drop the end of those programs.
const MAX_SKILL_CHARS: usize = 64_000;

/// Max file size accepted for a user/project skill file.
const MAX_SKILL_BYTES: u64 = 256 * 1024;
/// How much of SKILL.md to read when only scanning headers during discovery.
const MAX_HEADER_BYTES: usize = 8 * 1024;
/// Max entries scanned in a single skills root directory.
const MAX_DIR_ENTRIES: usize = 200;
/// Cap how many skills are listed in the system prompt so huge skill packs stay token-efficient.
const MAX_PROMPT_SKILLS: usize = 50;
const MAX_PROMPT_CHARS: usize = 6_000;

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    /// "project", "personal" or "built-in".
    pub origin: &'static str,
    /// The instructions of a skill that comes with LS Code. None for one read from a folder.
    pub builtin: Option<&'static str>,
}

/// Full skill content & metadata for the Settings viewer/editor.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SkillDetail {
    pub name: String,
    pub description: String,
    pub body: String,
    pub origin: &'static str,
    pub builtin: bool,
    pub editable: bool,
    pub path: String,
    pub parts: Vec<String>,
    pub chars: usize,
    pub lines: usize,
    pub tokens: usize,
}

fn unquote_yaml(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        return inner.replace("\\\"", "\"").replace("\\n", "\n").replace("\\\\", "\\");
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return s[1..s.len() - 1].replace("''", "'");
    }
    s.to_string()
}

#[cfg_attr(not(test), allow(dead_code))]
fn header_value<'a>(header: &'a str, key: &str) -> Option<&'a str> {
    header.lines().find_map(|l| {
        let trimmed = l.trim_start();
        let rest = trimmed.get(..key.len()).filter(|k| k.eq_ignore_ascii_case(key)).map(|_| &trimmed[key.len()..])?;
        let val = rest.trim_start().strip_prefix(':')?.trim();
        let val = if val.len() >= 2 && ((val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\''))) {
            &val[1..val.len() - 1]
        } else {
            val
        };
        Some(val)
    })
}

/// Parses a YAML frontmatter key, supporting case-insensitive names, paired quotes, and
/// multiline block scalars (`>`, `>-`, `|`, `|-`) as well as indented continuations.
fn header_field(header: &str, key: &str) -> Option<String> {
    let lines: Vec<&str> = header.lines().collect();
    for (idx, raw) in lines.iter().enumerate() {
        if raw.starts_with([' ', '\t']) {
            continue;
        }
        let Some((k, rest)) = raw.split_once(':') else { continue };
        if !k.trim().eq_ignore_ascii_case(key) {
            continue;
        }
        let val = rest.trim();
        let is_folded = matches!(val, ">" | ">-" | ">+");
        let is_literal = matches!(val, "|" | "|-" | "|+");
        if is_folded || is_literal {
            let mut block: Vec<&str> = Vec::new();
            let mut min_indent: Option<usize> = None;
            for cont in &lines[idx + 1..] {
                if cont.trim().is_empty() {
                    block.push("");
                    continue;
                }
                let indent = cont.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                if indent == 0 {
                    break;
                }
                min_indent = Some(min_indent.map_or(indent, |m| m.min(indent)));
                block.push(*cont);
            }
            while block.last().is_some_and(|l| l.is_empty()) {
                block.pop();
            }
            let strip = min_indent.unwrap_or(0);
            let cleaned: Vec<&str> = block
                .into_iter()
                .map(|l| if l.len() >= strip { &l[strip..] } else { l.trim_start() })
                .collect();
            let joined = if is_folded {
                cleaned
                    .into_iter()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                cleaned.join("\n")
            };
            return Some(joined.trim().to_string());
        }
        if !val.is_empty() {
            return Some(unquote_yaml(val));
        }
        // Empty inline value followed by indented continuation line(s)
        let mut parts = Vec::new();
        for cont in &lines[idx + 1..] {
            if !cont.starts_with([' ', '\t']) {
                break;
            }
            let t = cont.trim();
            if !t.is_empty() {
                parts.push(unquote_yaml(t));
            }
        }
        if !parts.is_empty() {
            return Some(parts.join(" "));
        }
        return Some(String::new());
    }
    None
}

/// Splits a SKILL.md into its header and its instructions.
fn split(text: &str) -> (&str, &str) {
    let t = text.trim_start_matches('\u{feff}');
    // Allow leading blank lines before the opening `---` fence.
    let mut start = 0;
    for line in t.split_inclusive('\n') {
        if line.trim().is_empty() {
            start += line.len();
        } else {
            break;
        }
    }
    let after_blank = &t[start..];
    let Some(first_end) = after_blank.find('\n') else { return ("", t) };
    if after_blank[..first_end].trim() != "---" {
        return ("", t);
    }
    let rest = &after_blank[first_end + 1..];
    // Match a closing `---` line cleanly (handles CRLF and avoids matching `----` markdown dividers).
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]).trim();
        if trimmed == "---" {
            let body = &rest[offset + line.len()..];
            return (&rest[..offset], body);
        }
        offset += line.len();
    }
    ("", t)
}

/// Validates a skill folder/command slug (`a-z`, `0-9`, `-`, `_`, 1..=64 chars).
pub fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn tidy_skill_name(raw: &str, fallback: &str) -> String {
    let pick = |s: &str| {
        let cleaned: String = s
            .trim()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
            .collect();
        let trimmed = cleaned.trim_matches('-').to_string();
        if valid_skill_name(&trimmed) { Some(trimmed) } else { None }
    };
    pick(raw).or_else(|| pick(fallback)).unwrap_or_default()
}

/// Reads only the opening header bytes of a SKILL.md so discovering many skills stays instant.
fn read_head(path: &Path, allow_symlink: bool) -> Option<String> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() && !allow_symlink {
        return None;
    }
    let target_meta = if meta.file_type().is_symlink() { std::fs::metadata(path).ok()? } else { meta };
    if !target_meta.is_file() || target_meta.len() > MAX_SKILL_BYTES {
        return None;
    }
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity((target_meta.len() as usize).min(MAX_HEADER_BYTES));
    (&mut f).take(MAX_HEADER_BYTES as u64).read_to_end(&mut buf).ok()?;
    // Trim any split trailing UTF-8 sequence when capped at MAX_HEADER_BYTES.
    while !buf.is_empty() && std::str::from_utf8(&buf).is_err() {
        buf.pop();
    }
    String::from_utf8(buf).ok()
}

fn read_bounded(path: &Path, allow_symlink: bool) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("Could not read the skill: {e}"))?;
    if meta.file_type().is_symlink() && !allow_symlink {
        return Err("Refused to follow symlink inside project skills folder.".to_string());
    }
    let target_meta = if meta.file_type().is_symlink() {
        std::fs::metadata(path).map_err(|e| format!("Could not read the skill: {e}"))?
    } else {
        meta
    };
    if !target_meta.is_file() {
        return Err("Skill file is not a regular file.".to_string());
    }
    if target_meta.len() > MAX_SKILL_BYTES {
        return Err(format!("Skill file is larger than {} KB.", MAX_SKILL_BYTES / 1024));
    }
    std::fs::read_to_string(path).map_err(|e| format!("Could not read the skill: {e}"))
}

fn clip_skill(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() > MAX_SKILL_CHARS {
        let mut s: String = trimmed.chars().take(MAX_SKILL_CHARS).collect();
        s.push_str(&format!("\n\n[Truncated at {MAX_SKILL_CHARS} characters.]"));
        s
    } else {
        trimmed.to_string()
    }
}

fn read_dir(root: &Path, project_bound: Option<&Path>, origin: &'static str, out: &mut Vec<Skill>) {
    if let Some(bound) = project_bound {
        // Ensure a project's `.lscode/skills` or `.claude/skills` directory itself cannot symlink outside the repo.
        let Ok(canon_root) = std::fs::canonicalize(root) else { return };
        let Ok(canon_bound) = std::fs::canonicalize(bound) else { return };
        if !canon_root.starts_with(&canon_bound) {
            return;
        }
    }
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let allow_symlink = origin != "project";
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .take(MAX_DIR_ENTRIES)
        .filter_map(|e| {
            let path = e.path();
            let meta = std::fs::symlink_metadata(&path).ok()?;
            // Skip symlinks inside cloned project folders so they cannot escape the repo.
            if !allow_symlink && meta.file_type().is_symlink() {
                return None;
            }
            let is_dir = if meta.file_type().is_symlink() { path.is_dir() } else { meta.is_dir() };
            if is_dir { Some(path) } else { None }
        })
        .collect();
    dirs.sort();
    for dir in dirs {
        let Some(text) = read_head(&dir.join("SKILL.md"), allow_symlink) else { continue };
        let (header, _) = split(&text);
        let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let raw_name = header_field(header, "name").unwrap_or_default();
        let name = tidy_skill_name(&raw_name, &folder);
        let description = header_field(header, "description").unwrap_or_default();
        if name.is_empty() || out.iter().any(|s| s.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        out.push(Skill { name, description: description.chars().take(400).collect(), dir, origin, builtin: None });
    }
}

/// Home directory for cross-tool personal skills (`~/.claude/skills`, `~/.agents/skills`).
/// Under `#[cfg(test)]`, only reads `TEST_HOME` when explicitly isolated so host skills never leak into unit tests.
fn cross_tool_home() -> Option<PathBuf> {
    #[cfg(test)]
    {
        crate::settings::TEST_HOME.with(|h| h.borrow().clone())
    }
    #[cfg(not(test))]
    {
        dirs::home_dir()
    }
}

/// Estimated system-prompt token footprint of one skill's summary line.
pub fn approx_prompt_tokens(skill: &Skill) -> usize {
    (skill.name.len() + skill.description.len() + 6).div_ceil(4)
}

/// Lists optional supporting parts (`<part>.md` or `references/<part>.md`) available for a skill.
pub fn parts_of(skill: &Skill) -> Vec<String> {
    if skill.builtin.is_some() {
        return if skill.name == "frontend-design" {
            crate::design_skill::PARTS.iter().map(|p| p.name.to_string()).collect()
        } else {
            Vec::new()
        };
    }
    let mut parts = Vec::new();
    let allow_symlink = skill.origin != "project";
    let mut scan = |folder: &Path, prefix: &str| {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        for e in entries.flatten().take(64) {
            let p = e.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
            if meta.file_type().is_symlink() && !allow_symlink {
                continue;
            }
            if !p.is_file() {
                continue;
            }
            let Some(fname) = p.file_name().and_then(|n| n.to_str()) else { continue };
            if prefix.is_empty() && fname.eq_ignore_ascii_case("SKILL.md") {
                continue;
            }
            if let Some(stem) = fname.strip_suffix(".md").or_else(|| fname.strip_suffix(".MD")) {
                if !stem.is_empty() && stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    parts.push(if prefix.is_empty() { stem.to_string() } else { format!("{prefix}/{stem}") });
                }
            }
        }
    };
    scan(&skill.dir, "");
    let refs = skill.dir.join("references");
    if refs.is_dir() && (allow_symlink || !std::fs::symlink_metadata(&refs).is_ok_and(|m| m.file_type().is_symlink())) {
        scan(&refs, "references");
    }
    parts.sort();
    parts
}

/// The skills that come with LS Code and are on without the user asking. Every skill that is on adds
/// a line to each request, so the rest wait until the user switches them on in /settings.
pub const DEFAULT_ON: &[&str] = &["plan", "frontend-design"];

/// Whether a skill is on when the user has not chosen: their own skills are, and of ours only DEFAULT_ON.
pub fn on_by_default(skill: &Skill) -> bool {
    skill.origin != "built-in" || DEFAULT_ON.contains(&skill.name.as_str())
}

/// Whether a skill is offered to the model: the user's own choice if they made one, else the default.
pub fn is_on(skill: &Skill, settings: &crate::settings::Settings) -> bool {
    if settings.disabled_skills.iter().any(|o| o == &skill.name) {
        return false;
    }
    settings.enabled_skills.iter().any(|o| o == &skill.name) || on_by_default(skill)
}

/// Switches a skill on or off in the settings, keeping only choices that differ from the default.
pub fn toggle(skill: &Skill, settings: &mut crate::settings::Settings) {
    let turn_on = !is_on(skill, settings);
    settings.disabled_skills.retain(|o| o != &skill.name);
    settings.enabled_skills.retain(|o| o != &skill.name);
    if turn_on != on_by_default(skill) {
        if turn_on { &mut settings.enabled_skills } else { &mut settings.disabled_skills }.push(skill.name.clone());
    }
}

/// The skills in use: the ones that are switched on in this session.
pub fn discover(cwd: &Path, settings: &crate::settings::Settings) -> Vec<Skill> {
    discover_all(cwd).into_iter().filter(|s| is_on(s, settings)).collect()
}

/// Personal and built-in skills only (never scans project directories — safe for automated `one_shot` reviews).
pub fn discover_own() -> Vec<Skill> {
    let mut out = Vec::new();
    read_dir(&home_dir().join("skills"), None, "personal", &mut out);
    if let Some(home) = cross_tool_home() {
        read_dir(&home.join(".claude").join("skills"), None, "personal", &mut out);
        read_dir(&home.join(".agents").join("skills"), None, "personal", &mut out);
    }
    for b in crate::builtin_skills::ALL {
        if !out.iter().any(|s| s.name.eq_ignore_ascii_case(b.name)) {
            out.push(Skill { name: b.name.to_string(), description: b.description.to_string(), dir: PathBuf::new(), origin: "built-in", builtin: Some(b.body) });
        }
    }
    out
}

/// Every skill found, switched on or not.
pub fn discover_all(cwd: &Path) -> Vec<Skill> {
    let mut out = Vec::new();
    if !cwd.as_os_str().is_empty() && cwd.is_dir() {
        for rel in [".lscode", ".claude", ".agents", ".cursor"] {
            read_dir(&cwd.join(rel).join("skills"), Some(cwd), "project", &mut out);
        }
    }
    read_dir(&home_dir().join("skills"), None, "personal", &mut out);
    if let Some(home) = cross_tool_home() {
        read_dir(&home.join(".claude").join("skills"), None, "personal", &mut out);
        read_dir(&home.join(".agents").join("skills"), None, "personal", &mut out);
    }
    // The ones that come with LS Code, unless the user or the project has their own by that name.
    for b in crate::builtin_skills::ALL {
        if !out.iter().any(|s| s.name.eq_ignore_ascii_case(b.name)) {
            out.push(Skill { name: b.name.to_string(), description: b.description.to_string(), dir: PathBuf::new(), origin: "built-in", builtin: Some(b.body) });
        }
    }
    out
}

/// The part of the system prompt that tells the model which skills exist (bounded for token efficiency).
pub fn prompt_section(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n# Skills\nThese skills are available. When a task matches one, load it with the skill tool before you start and follow it. The user can also ask for one by name.\n");
    let mut listed = 0usize;
    for k in skills {
        let line = format!("- {}: {}\n", k.name, if k.description.is_empty() { "(no description)" } else { &k.description });
        if listed >= MAX_PROMPT_SKILLS || (listed > 0 && s.len() + line.len() > MAX_PROMPT_CHARS) {
            let left = skills.len() - listed;
            s.push_str(&format!("- ...and {left} more skill{}. Ask the skill tool by name if needed.\n", if left == 1 { "" } else { "s" }));
            break;
        }
        s.push_str(&line);
        listed += 1;
    }
    s
}

/// The full instructions of a skill, as the skill tool returns them.
pub fn load(skills: &[Skill], name: &str) -> Result<String, String> {
    // "name/part" asks for one part of a skill that is split into several.
    let (wanted, part) = match name.trim().split_once('/') {
        Some((skill, part)) => (skill.trim(), Some(part.trim())),
        None => (name.trim(), None),
    };
    let Some(skill) = skills.iter().find(|s| s.name.eq_ignore_ascii_case(wanted)) else {
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        return Err(if names.is_empty() { "No skills are set up.".to_string() } else { format!("There is no skill called {wanted}. Available: {}.", names.join(", ")) });
    };
    if let Some(part) = part {
        return load_part(skill, part);
    }
    if let Some(body) = skill.builtin {
        let body = if skill.name == "frontend-design" { crate::design_skill::core() } else { body.trim().to_string() };
        return Ok(format!("Skill: {}\n\n{}", skill.name, body.trim()));
    }
    let text = read_bounded(&skill.dir.join("SKILL.md"), skill.origin != "project")?;
    let (_, body) = split(&text);
    let body = clip_skill(body);
    let parts = parts_of(skill);
    let parts_hint = if parts.is_empty() {
        String::new()
    } else {
        format!("\nSupporting parts (load as \"{}/<part>\"): {}", skill.name, parts.join(", "))
    };
    Ok(format!("Skill: {}\nIts files are in: {}\n(Paths inside the skill are relative to that folder.){parts_hint}\n\n{}", skill.name, skill.dir.display(), body))
}

/// One part of a skill: a built-in one, `<part>.md` beside SKILL.md, or `references/<part>.md`.
fn load_part(skill: &Skill, part: &str) -> Result<String, String> {
    if skill.builtin.is_some() {
        let parts: &[crate::design_skill::Part] = if skill.name == "frontend-design" { crate::design_skill::PARTS } else { &[] };
        return match parts.iter().find(|p| p.name.eq_ignore_ascii_case(part)) {
            Some(p) => Ok(format!("Skill: {}, part {}\n\n{}", skill.name, p.name, p.body.trim())),
            None if parts.is_empty() => Err(format!("The skill {} has no parts. Load it as {}.", skill.name, skill.name)),
            None => Err(format!("The skill {} has no part called {part}. Its parts: {}.", skill.name, parts.iter().map(|p| p.name).collect::<Vec<_>>().join(", "))),
        };
    }
    let safe_seg = |seg: &str| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let rel = match part.split_once('/') {
        None if safe_seg(part) => PathBuf::from(format!("{part}.md")),
        Some(("references", sub)) if safe_seg(sub) => PathBuf::from("references").join(format!("{sub}.md")),
        _ => return Err(format!("The skill {} has no part called {part}.", skill.name)),
    };
    let text = read_bounded(&skill.dir.join(rel), skill.origin != "project").map_err(|_| format!("The skill {} has no part called {part}.", skill.name))?;
    Ok(format!("Skill: {}, part {part}\n\n{}", skill.name, clip_skill(&text)))
}

/// Reads full skill details (or one part's body) for inspecting/editing in the desktop UI.
pub fn read_detail(cwd: &Path, name: &str, part: Option<&str>) -> Result<SkillDetail, String> {
    let all = discover_all(cwd);
    let Some(skill) = all.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())) else {
        return Err(format!("There is no skill called \"{}\".", name.trim()));
    };
    let parts = parts_of(skill);
    let body = if let Some(p) = part.map(str::trim).filter(|p| !p.is_empty()) {
        load_part(skill, p)?
    } else if let Some(b) = skill.builtin {
        if skill.name == "frontend-design" { crate::design_skill::core() } else { b.trim().to_string() }
    } else {
        let raw = read_bounded(&skill.dir.join("SKILL.md"), skill.origin != "project")?;
        split(&raw).1.trim().to_string()
    };
    let chars = body.chars().count();
    let lines = body.lines().count();
    Ok(SkillDetail {
        name: skill.name.clone(),
        description: skill.description.clone(),
        body,
        origin: skill.origin,
        builtin: skill.builtin.is_some(),
        editable: skill.builtin.is_none(),
        path: if skill.dir.as_os_str().is_empty() { String::new() } else { skill.dir.join("SKILL.md").display().to_string() },
        parts,
        chars,
        lines,
        tokens: approx_prompt_tokens(skill),
    })
}

/// Creates or updates a project or personal skill on disk (`.lscode/skills/<name>/SKILL.md` or `~/.lscode/skills/<name>/SKILL.md`).
pub fn save_skill(cwd: &Path, scope: &str, name: &str, description: &str, body: &str) -> Result<PathBuf, String> {
    let slug = name.trim();
    if !valid_skill_name(slug) {
        return Err("Skill name must use letters, digits, - or _ (1 to 64 characters).".to_string());
    }
    let desc = description.trim().replace(['\r', '\n'], " ");
    let desc: String = desc.chars().take(400).collect();
    let body = body.trim();
    if body.is_empty() {
        return Err("Write the skill's instructions before saving.".to_string());
    }
    let root = if scope == "project" {
        if cwd.as_os_str().is_empty() || !cwd.is_dir() {
            return Err("No valid project folder is open for a project skill.".to_string());
        }
        cwd.join(".lscode").join("skills")
    } else {
        crate::settings::ensure_home().map_err(|e| format!("Could not prepare settings folder: {e}"))?;
        home_dir().join("skills")
    };
    let dir = root.join(slug);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create skill folder: {e}"))?;
    let file = dir.join("SKILL.md");
    let escaped_desc = desc.replace('\\', "\\\\").replace('"', "\\\"");
    let content = format!("---\nname: {slug}\ndescription: \"{escaped_desc}\"\n---\n\n{body}\n");
    let tmp = dir.join(format!("SKILL.{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, content).map_err(|e| format!("Could not write skill file: {e}"))?;
    if let Err(e) = std::fs::rename(&tmp, &file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Could not save skill file: {e}"));
    }
    Ok(file)
}

/// Deletes a custom project or personal skill directory safely (refuses built-in skills).
pub fn delete_skill(cwd: &Path, name: &str) -> Result<String, String> {
    let all = discover_all(cwd);
    let Some(skill) = all.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())) else {
        return Err(format!("There is no skill called \"{}\".", name.trim()));
    };
    if skill.builtin.is_some() || skill.origin == "built-in" {
        return Err("Built-in skills cannot be deleted. Switch them off instead.".to_string());
    }
    let allowed_roots: Vec<PathBuf> = [
        cwd.join(".lscode").join("skills"),
        cwd.join(".claude").join("skills"),
        cwd.join(".agents").join("skills"),
        cwd.join(".cursor").join("skills"),
        home_dir().join("skills"),
    ]
    .into_iter()
    .filter_map(|p| std::fs::canonicalize(p).ok())
    .collect();
    let target = std::fs::canonicalize(&skill.dir).map_err(|_| "That skill folder no longer exists.".to_string())?;
    if !allowed_roots.iter().any(|r| target.starts_with(r) && target != *r) {
        return Err("Refused to delete a folder outside the skills directory.".to_string());
    }
    std::fs::remove_dir_all(&target).map_err(|e| format!("Could not remove skill folder: {e}"))?;
    Ok(skill.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_header_and_body() {
        let (h, b) = split("---\nname: release-notes\ndescription: \"Write notes\"\n---\n# Steps\nDo it.\n");
        assert_eq!(header_value(h, "name"), Some("release-notes"));
        assert_eq!(header_value(h, "description"), Some("Write notes"));
        assert_eq!(b, "# Steps\nDo it.\n");
        let (h, b) = split("No header here");
        assert!(h.is_empty() && b == "No header here");
    }

    #[test]
    fn discovers_project_skills_and_loads_one() {
        let root = std::env::temp_dir().join(format!("lscode-skill-test-{}", std::process::id()));
        let dir = root.join(".lscode").join("skills").join("deploy");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: deploy\ndescription: Ship to staging\n---\nRun the deploy script.").unwrap();
        let found: Vec<Skill> = discover_all(&root).into_iter().filter(|s| s.origin == "project").collect();
        assert_eq!(found.len(), 1);
        // The user's own skills are on from the start; of ours, only the planning one.
        let mut settings = crate::settings::Settings::default();
        let on: Vec<String> = discover_all(&root).into_iter().filter(|s| is_on(s, &settings)).map(|s| s.name).collect();
        assert_eq!(on, vec!["deploy".to_string(), "plan".to_string(), "frontend-design".to_string()]);
        // Switching one on, and the default one off, is remembered; switching back leaves nothing saved.
        let everything = discover_all(&root);
        let (debug, plan) = (everything.iter().find(|s| s.name == "debug").unwrap(), everything.iter().find(|s| s.name == "plan").unwrap());
        toggle(debug, &mut settings);
        toggle(plan, &mut settings);
        assert!(is_on(debug, &settings) && !is_on(plan, &settings));
        assert_eq!((settings.enabled_skills.clone(), settings.disabled_skills.clone()), (vec!["debug".to_string()], vec!["plan".to_string()]));
        toggle(debug, &mut settings);
        toggle(plan, &mut settings);
        assert!(settings.enabled_skills.is_empty() && settings.disabled_skills.is_empty());
        // The built-in pack is there too, each with a name, a description that says when to use it, and real instructions.
        let all = discover_all(&root);
        let builtin: Vec<&Skill> = all.iter().filter(|s| s.origin == "built-in").collect();
        assert!(builtin.len() >= 12);
        for b in &builtin {
            assert!(b.name.chars().all(|c| c.is_ascii_lowercase() || c == '-') && b.description.len() > 30 && b.builtin.unwrap().len() > 600, "{}", b.name);
        }
        assert!(load(&all, "debug").unwrap().contains("no fix until you can say why"));
        // The design skill is a core that lists its parts, and each part loads by name.
        let design = load(&all, "frontend-design").unwrap();
        assert!(design.contains("Step 9. Check before you say it is done") && design.contains("- `frontend-design/native-mobile`:") && design.contains("design_check"));
        for p in crate::design_skill::PARTS {
            let text = load(&all, &format!("frontend-design/{}", p.name)).unwrap();
            assert!(text.starts_with(&format!("Skill: frontend-design, part {}", p.name)) && text.len() > 1200 && p.when.len() > 15, "{}", p.name);
        }
        assert!(load(&all, "frontend-design/nope").unwrap_err().contains("Its parts: landing, web-app"));
        assert!(load(&all, "debug/extra").unwrap_err().contains("has no parts"));
        // The core has to stay small enough to be read in full by a small model.
        assert!(design.len() < 13_000, "{}", design.len());
        // The SEO skill carries the offline local style analyzer as a fenced python block, and
        // the whole body has to stay under the loader's cap so nothing is silently cut off.
        let seo = load(&all, "seo").unwrap();
        assert!(seo.len() < MAX_SKILL_CHARS, "{}", seo.len());
        let fence = seo.find("### `seo/human_check.py`").expect("the seo skill does not embed human_check.py");
        let code = &seo[fence..];
        let open = code.find("```python\n").expect("the block is not fenced");
        let body = &code[open + 10..];
        let close = body.find("\n```").expect("the block is not closed");
        assert!(body[..close].contains("def analyse") && body[..close].contains("def main"), "human_check.py is not the program");
        assert!(seo.contains("python seo\\human_check.py"), "the seo skill does not say how to run human_check.py");
        // A project skill with a built-in's name takes its place.
        let own = root.join(".lscode").join("skills").join("debug");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("SKILL.md"), "---\nname: debug\ndescription: Our way\n---\nAsk Sam first.").unwrap();
        let again = discover_all(&root);
        assert_eq!(again.iter().filter(|s| s.name == "debug").count(), 1);
        assert!(load(&again, "debug").unwrap().contains("Ask Sam first."));
        assert!(prompt_section(&found).contains("- deploy: Ship to staging"));
        let text = load(&found, "Deploy").unwrap();
        assert!(text.contains("Run the deploy script.") && !text.contains("description:"));
        assert!(load(&found, "nope").unwrap_err().contains("Available: deploy"));
        // The user's own skill can have parts too: a file beside SKILL.md.
        std::fs::write(dir.join("rollback.md"), "Run the rollback script.").unwrap();
        assert!(load(&found, "deploy/rollback").unwrap().contains("Run the rollback script."));
        assert!(load(&found, "deploy/../secret").is_err() && load(&found, "deploy/missing").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_multiline_yaml_nested_references_and_skill_crud() {
        // Multiline YAML folded & literal scalars + leading blank line + inner quotes
        let md = "\n---  \nName: api-guide\nDescription: >\n  Write clean \"REST\" APIs\n  with strict validation.\n---\n# Guide\nFollow these rules.\n";
        let (h, b) = split(md);
        assert_eq!(header_field(h, "name").as_deref(), Some("api-guide"));
        assert_eq!(header_field(h, "description").as_deref(), Some("Write clean \"REST\" APIs with strict validation."));
        assert!(b.starts_with("# Guide"));

        // Save, inspect, references/<part>.md, case-insensitive dedup, and delete
        let home = std::env::temp_dir().join(format!("lscode-skill-crud-{}", uuid::Uuid::new_v4()));
        let cwd = home.join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));

        let saved = save_skill(&cwd, "project", "api-guide", "Write \"clean\" APIs", "# Steps\nCheck status codes.").unwrap();
        assert!(saved.is_file());
        let refs_dir = saved.parent().unwrap().join("references");
        std::fs::create_dir_all(&refs_dir).unwrap();
        std::fs::write(refs_dir.join("errors.md"), "Always return structured JSON errors.").unwrap();

        let detail = read_detail(&cwd, "api-guide", None).unwrap();
        assert_eq!(detail.origin, "project");
        assert!(detail.editable && !detail.builtin);
        assert_eq!(detail.parts, vec!["references/errors".to_string()]);
        assert!(detail.body.contains("Check status codes."));

        let all = discover_all(&cwd);
        assert!(load(&all, "api-guide").unwrap().contains("Supporting parts"));
        assert!(load(&all, "api-guide/references/errors").unwrap().contains("structured JSON errors"));
        assert!(load(&all, "api-guide/references/../SKILL").is_err());

        // One-shot discover_own never loads project skills
        assert!(!discover_own().iter().any(|s| s.name == "api-guide"));
        assert!(discover_own().iter().any(|s| s.name == "code-review" && s.origin == "built-in"));

        // Refuses deleting built-ins, deletes custom project skill cleanly
        assert!(delete_skill(&cwd, "debug").is_err());
        assert_eq!(delete_skill(&cwd, "api-guide").unwrap(), "api-guide");
        assert!(!saved.exists());

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }
}
