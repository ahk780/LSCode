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
#[allow(dead_code)]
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
    pub uses: u64,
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
#[allow(dead_code)]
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
    let uses = usage_counts().get(&skill.name.to_ascii_lowercase()).copied().unwrap_or(0);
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
        uses,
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
    if file.is_file() {
        snapshot_skill_file(slug, scope, &file, "save")?;
    }
    let escaped_desc = desc.replace('\\', "\\\\").replace('"', "\\\"");
    let content = format!("---\nname: {slug}\ndescription: \"{escaped_desc}\"\n---\n\n{body}\n");
    let tmp = dir.join(format!("SKILL.{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, content).map_err(|e| format!("Could not write skill file: {e}"))?;
    if let Err(e) = std::fs::rename(&tmp, &file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Could not save skill file: {e}"));
    }
    touch_maintained(slug);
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
    let skill_md = target.join("SKILL.md");
    if skill_md.is_file() {
        let scope = if skill.origin == "project" { "project" } else { "personal" };
        snapshot_skill_file(&skill.name, scope, &skill_md, "delete")?;
    }
    std::fs::remove_dir_all(&target).map_err(|e| format!("Could not remove skill folder: {e}"))?;
    Ok(skill.name.clone())
}

// ---- Self-Improving Procedural Skills (`skill_manage`), Telemetry & Automatic Maintenance ----

fn skill_stats_path() -> PathBuf {
    home_dir().join("skill-stats.json")
}

static SKILL_STATS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SkillTelemetry {
    #[serde(default)]
    pub uses: u64,
    #[serde(default)]
    pub successes: u64,
    #[serde(default)]
    pub failures: u64,
    #[serde(default)]
    pub tool_errors: u64,
    #[serde(default)]
    pub retries: u64,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub last_used_at: i64,
    #[serde(default)]
    pub last_maintained_at: i64,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum StoredStat {
    Legacy(u64),
    Rich(SkillTelemetry),
}

fn now_epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn load_telemetry() -> std::collections::BTreeMap<String, SkillTelemetry> {
    let raw = std::fs::read_to_string(skill_stats_path()).unwrap_or_default();
    let parsed: std::collections::BTreeMap<String, StoredStat> = serde_json::from_str(&raw).unwrap_or_default();
    parsed
        .into_iter()
        .map(|(k, v)| {
            let t = match v {
                StoredStat::Legacy(n) => SkillTelemetry { uses: n, ..Default::default() },
                StoredStat::Rich(r) => r,
            };
            (k, t)
        })
        .collect()
}

fn save_telemetry_locked(stats: &std::collections::BTreeMap<String, SkillTelemetry>) {
    let p = skill_stats_path();
    if let Ok(json) = serde_json::to_string_pretty(stats) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
            let tmp = dir.join(format!("skill-stats.{}.tmp", uuid::Uuid::new_v4().simple()));
            if std::fs::write(&tmp, &json).is_ok() {
                if std::fs::rename(&tmp, &p).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                    let _ = std::fs::write(&p, &json);
                }
            }
        }
    }
}

/// Records one invocation of `skill_name` into `~/.lscode/skill-stats.json` (atomic & thread-safe).
pub fn record_use(skill_name: &str) {
    let base = skill_name.trim().split('/').next().unwrap_or("").trim();
    let key = base.to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    let _guard = SKILL_STATS_LOCK.lock().ok();
    let mut stats = load_telemetry();
    let entry = stats.entry(key).or_default();
    entry.uses += 1;
    entry.last_used_at = now_epoch_secs();
    save_telemetry_locked(&stats);
}

/// Records the turn outcome (`ok = true` for TurnEnd::Done, `false` for TurnEnd::Failed) for a
/// skill that was loaded in the session, powering automatic failure-rate detection in `audit_skills`.
#[allow(dead_code)]
pub fn record_outcome(skill_name: &str, ok: bool) {
    let base = skill_name.trim().split('/').next().unwrap_or("").trim();
    let key = base.to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    let _guard = SKILL_STATS_LOCK.lock().ok();
    let mut stats = load_telemetry();
    let entry = stats.entry(key).or_default();
    if ok {
        entry.successes += 1;
    } else {
        entry.failures += 1;
    }
    save_telemetry_locked(&stats);
}

pub fn usage_counts() -> std::collections::BTreeMap<String, u64> {
    load_telemetry().into_iter().map(|(k, v)| (k, v.uses)).collect()
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DuplicateSkillPair {
    pub a: String,
    pub b: String,
    pub similarity: f64,
    pub reason: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StaleSkill {
    pub name: String,
    pub origin: String,
    pub days_unused: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FailingSkill {
    pub name: String,
    pub uses: u64,
    pub successes: u64,
    pub failures: u64,
    pub success_rate: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BloatedSkill {
    pub name: String,
    pub lines: usize,
    pub chars: usize,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SkillMaintenanceReport {
    pub total_skills: usize,
    pub custom_skills: usize,
    pub duplicates: Vec<DuplicateSkillPair>,
    pub stale: Vec<StaleSkill>,
    pub failing: Vec<FailingSkill>,
    pub bloated: Vec<BloatedSkill>,
    pub orphan_stats: Vec<String>,
}

impl SkillMaintenanceReport {
    pub fn is_healthy(&self) -> bool {
        self.duplicates.is_empty()
            && self.stale.is_empty()
            && self.failing.is_empty()
            && self.bloated.is_empty()
            && self.orphan_stats.is_empty()
    }

    pub fn format_report(&self) -> String {
        let mut out = format!(
            "Skill maintenance audit: {} total skills ({} custom).\n",
            self.total_skills, self.custom_skills
        );
        if self.is_healthy() {
            out.push_str("All skills look clean: no duplicates, stale entries, high-failure skills, bloated files, or orphan stats found.");
            return out;
        }
        if !self.duplicates.is_empty() {
            out.push_str("\nDuplicate / overlapping custom skills (consider `skill_manage` action=consolidate):\n");
            for d in &self.duplicates {
                out.push_str(&format!("- `{}` ↔ `{}` ({:.0}% overlap — {})\n", d.a, d.b, d.similarity * 100.0, d.reason));
            }
        }
        if !self.failing.is_empty() {
            out.push_str("\nHigh-failure skills (consider refining with `skill_manage` action=patch):\n");
            for f in &self.failing {
                out.push_str(&format!(
                    "- `{}` ({} uses, {}/{} succeeded = {:.0}%)\n",
                    f.name, f.uses, f.successes, f.successes + f.failures, f.success_rate * 100.0
                ));
            }
        }
        if !self.bloated.is_empty() {
            out.push_str("\nBloated custom skills (tighten or split into parts/):\n");
            for b in &self.bloated {
                out.push_str(&format!("- `{}` ({} lines, {} chars)\n", b.name, b.lines, b.chars));
            }
        }
        if !self.stale.is_empty() {
            out.push_str("\nStale custom skills (unused for 45+ days):\n");
            for s in &self.stale {
                out.push_str(&format!("- `{}` ({}, unused ~{} days)\n", s.name, s.origin, s.days_unused));
            }
        }
        if !self.orphan_stats.is_empty() {
            out.push_str(&format!(
                "\nOrphan telemetry entries ({} — clean up with `skill_manage` action=prune_stale): {}\n",
                self.orphan_stats.len(),
                self.orphan_stats.join(", ")
            ));
        }
        out.trim_end().to_string()
    }
}

fn token_set(text: &str) -> std::collections::HashSet<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "into", "when", "then", "your", "have",
        "will", "use", "run", "not", "are", "all", "can", "should", "must", "before", "after",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_ascii_lowercase())
        .filter(|w| w.len() >= 3 && !STOP.contains(&w.as_str()))
        .collect()
}

fn jaccard(a: &std::collections::HashSet<String>, b: &std::collections::HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union == 0.0 { 0.0 } else { inter / union }
}

/// Audits installed skills for overlapping duplicates, stale unused custom skills, high failure
/// rates, oversized bodies, and orphaned telemetry entries.
pub fn audit_skills(cwd: &Path) -> SkillMaintenanceReport {
    let all = discover_all(cwd);
    let telemetry = load_telemetry();
    let now = now_epoch_secs();
    let mut report = SkillMaintenanceReport {
        total_skills: all.len(),
        custom_skills: all.iter().filter(|s| s.builtin.is_none() && s.origin != "built-in").count(),
        ..Default::default()
    };

    let custom: Vec<(&Skill, String, std::collections::HashSet<String>, std::collections::HashSet<String>)> = all
        .iter()
        .filter(|s| s.builtin.is_none() && s.origin != "built-in")
        .map(|s| {
            let raw = std::fs::read_to_string(s.dir.join("SKILL.md")).unwrap_or_default();
            let (_, body) = split(&raw);
            let body_s = body.to_string();
            let full_toks = token_set(&format!("{} {} {}", s.name, s.description, body_s));
            let desc_toks = token_set(&format!("{} {}", s.name, s.description));
            (s, body_s, full_toks, desc_toks)
        })
        .collect();

    // 1. Overlapping / duplicate custom skills
    for i in 0..custom.len() {
        for j in (i + 1)..custom.len() {
            let full_sim = jaccard(&custom[i].2, &custom[j].2);
            let desc_sim = jaccard(&custom[i].3, &custom[j].3);
            if full_sim >= 0.50 || desc_sim >= 0.70 {
                let sim = full_sim.max(desc_sim);
                let reason = if full_sim >= 0.50 {
                    "high instruction-body token overlap".to_string()
                } else {
                    "nearly identical trigger descriptions".to_string()
                };
                report.duplicates.push(DuplicateSkillPair {
                    a: custom[i].0.name.clone(),
                    b: custom[j].0.name.clone(),
                    similarity: (sim * 1000.0).round() / 1000.0,
                    reason,
                });
            }
        }
    }

    // 2. Bloated & stale custom skills
    for (s, body, _, _) in &custom {
        let lines = body.lines().count();
        let chars = body.len();
        if lines > 350 || chars > 18_000 {
            report.bloated.push(BloatedSkill { name: s.name.clone(), lines, chars });
        }
        let key = s.name.to_ascii_lowercase();
        let last_activity = telemetry
            .get(&key)
            .map(|t| t.last_used_at.max(t.last_maintained_at))
            .filter(|&ts| ts > 0)
            .or_else(|| {
                std::fs::metadata(s.dir.join("SKILL.md"))
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
            })
            .unwrap_or(now);
        let days = (now - last_activity).max(0) / 86_400;
        if days >= 45 {
            report.stale.push(StaleSkill {
                name: s.name.clone(),
                origin: s.origin.to_string(),
                days_unused: days,
            });
        }
    }

    // 3. High-failure skills (all skills, including built-in)
    let known: std::collections::HashSet<String> = all.iter().map(|s| s.name.to_ascii_lowercase()).collect();
    for (slug, t) in &telemetry {
        if !known.contains(slug) {
            report.orphan_stats.push(slug.clone());
            continue;
        }
        let total_outcomes = t.successes + t.failures;
        if t.failures >= 2 && total_outcomes > 0 {
            let rate = t.successes as f64 / total_outcomes as f64;
            if rate < 0.60 {
                report.failing.push(FailingSkill {
                    name: slug.clone(),
                    uses: t.uses,
                    successes: t.successes,
                    failures: t.failures,
                    success_rate: (rate * 1000.0).round() / 1000.0,
                });
            }
        }
    }
    report.orphan_stats.sort();
    report
}

/// Consolidates two custom skills by merging unique sections/lines from `merge_name` into
/// `keep_name`, combining their usage telemetry atomically, and removing `merge_name`.
pub fn consolidate_skills(cwd: &Path, keep_name: &str, merge_name: &str) -> Result<String, String> {
    let keep_q = keep_name.trim();
    let merge_q = merge_name.trim();
    if keep_q.is_empty() || merge_q.is_empty() {
        return Err("Provide both `keep` (target skill) and `merge` (duplicate skill to fold in).".to_string());
    }
    if keep_q.eq_ignore_ascii_case(merge_q) {
        return Err("`keep` and `merge` must be two different skills.".to_string());
    }
    let all = discover_all(cwd);
    let Some(keep) = all.iter().find(|s| s.name.eq_ignore_ascii_case(keep_q)) else {
        return Err(format!("Target skill \"{keep_q}\" does not exist."));
    };
    let Some(merge) = all.iter().find(|s| s.name.eq_ignore_ascii_case(merge_q)) else {
        return Err(format!("Source skill \"{merge_q}\" does not exist."));
    };
    if keep.builtin.is_some() || keep.origin == "built-in" || merge.builtin.is_some() || merge.origin == "built-in" {
        return Err("Built-in skills cannot be consolidated; only custom personal or project skills can be merged.".to_string());
    }
    let keep_raw = std::fs::read_to_string(keep.dir.join("SKILL.md")).map_err(|e| format!("Could not read {}: {e}", keep.name))?;
    let merge_raw = std::fs::read_to_string(merge.dir.join("SKILL.md")).map_err(|e| format!("Could not read {}: {e}", merge.name))?;
    let (_, keep_body) = split(&keep_raw);
    let (_, merge_body) = split(&merge_raw);

    let existing_norm: std::collections::HashSet<String> = keep_body
        .lines()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty())
        .collect();
    let unique_lines: Vec<&str> = merge_body
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !existing_norm.contains(&t.to_ascii_lowercase())
        })
        .collect();

    let merged_body = if unique_lines.is_empty() {
        keep_body.trim().to_string()
    } else {
        format!(
            "{}\n\n## Consolidated from {}\n\n{}",
            keep_body.trim(),
            merge.name,
            unique_lines.join("\n")
        )
    };
    let combined_desc = if keep.description.len() >= merge.description.len() || merge.description.is_empty() {
        keep.description.clone()
    } else {
        format!("{} ({})", keep.description, merge.description)
    };
    let scope = if keep.origin == "project" { "project" } else { "personal" };
    save_skill(cwd, scope, &keep.name, &combined_desc, &merged_body)?;
    delete_skill(cwd, &merge.name)?;

    // Merge telemetry counters atomically.
    let _guard = SKILL_STATS_LOCK.lock().ok();
    let mut stats = load_telemetry();
    let old_stat = stats.remove(&merge.name.to_ascii_lowercase()).unwrap_or_default();
    let dst = stats.entry(keep.name.to_ascii_lowercase()).or_default();
    dst.uses += old_stat.uses;
    dst.successes += old_stat.successes;
    dst.failures += old_stat.failures;
    dst.last_used_at = dst.last_used_at.max(old_stat.last_used_at);
    dst.last_maintained_at = now_epoch_secs();
    save_telemetry_locked(&stats);

    Ok(format!(
        "Consolidated \"{}\" into \"{}\" ({} unique line{} merged) and removed \"{}\".",
        merge.name,
        keep.name,
        unique_lines.len(),
        if unique_lines.len() == 1 { "" } else { "s" },
        merge.name
    ))
}

/// Removes telemetry entries for skills that no longer exist on disk.
pub fn prune_orphan_stats(cwd: &Path) -> Result<usize, String> {
    let all = discover_all(cwd);
    let known: std::collections::HashSet<String> = all.iter().map(|s| s.name.to_ascii_lowercase()).collect();
    let _guard = SKILL_STATS_LOCK.lock().ok();
    let mut stats = load_telemetry();
    let before = stats.len();
    stats.retain(|k, _| known.contains(k));
    let removed = before.saturating_sub(stats.len());
    if removed > 0 {
        save_telemetry_locked(&stats);
    }
    Ok(removed)
}

/// Patches an existing custom skill's body in place (`old_string` -> `new_string`), enabling the
/// agent's closed-loop self-improvement workflow without rewriting the entire skill from scratch.
pub fn patch_skill(cwd: &Path, name: &str, old_string: &str, new_string: &str) -> Result<PathBuf, String> {
    let all = discover_all(cwd);
    let Some(skill) = all.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())) else {
        return Err(format!("There is no skill called \"{}\".", name.trim()));
    };
    if skill.builtin.is_some() || skill.origin == "built-in" {
        return Err("Built-in skills cannot be patched directly; create a custom project or personal skill instead.".to_string());
    }
    let file = skill.dir.join("SKILL.md");
    if std::fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("Refused to patch a symlinked SKILL.md.".to_string());
    }
    if new_string.contains(crate::secrets::HIDDEN) {
        return Err(format!("Refused to write secret stand-in {} into SKILL.md.", crate::secrets::HIDDEN));
    }
    let raw_disk = std::fs::read_to_string(&file).map_err(|e| format!("Could not read {}: {e}", file.display()))?;
    let had_crlf = raw_disk.contains("\r\n");
    let raw = raw_disk.replace("\r\n", "\n");
    let old_norm = old_string.replace("\r\n", "\n");
    let new_norm = new_string.replace("\r\n", "\n");
    if old_norm.is_empty() {
        return Err("old_string must not be empty.".to_string());
    }
    let count = raw.matches(&old_norm).count();
    if count == 0 {
        return Err("old_string was not found in SKILL.md.".to_string());
    }
    if count > 1 {
        return Err(format!("old_string matched {count} times in SKILL.md; include more context so it matches once."));
    }
    let mut updated = raw.replacen(&old_norm, &new_norm, 1);
    if had_crlf {
        updated = updated.replace('\n', "\r\n");
    }
    let scope = if skill.origin == "project" { "project" } else { "personal" };
    let _ = snapshot_skill_file(&skill.name, scope, &file, "patch");
    let tmp = skill.dir.join(format!("SKILL.{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, &updated).map_err(|e| format!("Could not write {}: {e}", file.display()))?;
    if let Err(e) = std::fs::rename(&tmp, &file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Could not update {}: {e}", file.display()));
    }
    touch_maintained(&skill.name);
    Ok(file)
}

// ---- Automatic Skill Snapshots, Rollback & Autonomous Maintenance Proposals ----

fn touch_maintained(name: &str) {
    let key = name.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    let _guard = SKILL_STATS_LOCK.lock().ok();
    let mut map = load_telemetry();
    let entry = map.entry(key).or_default();
    entry.last_maintained_at = now_epoch_secs();
    save_telemetry_locked(&map);
}

/// Records detailed per-turn skill telemetry (only called for skills actually used during that turn).
pub fn record_outcome_detailed(name: &str, ok: bool, tool_errors: u64, retries: u64, error_note: Option<&str>) {
    let key = name.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    let _guard = SKILL_STATS_LOCK.lock().ok();
    let mut map = load_telemetry();
    let entry = map.entry(key).or_default();
    if ok {
        entry.successes += 1;
    } else {
        entry.failures += 1;
    }
    entry.tool_errors += tool_errors;
    entry.retries += retries;
    if let Some(note) = error_note.filter(|s| !s.trim().is_empty()) {
        entry.last_error = crate::tools::clip(note.trim(), 240);
    }
    entry.last_used_at = now_epoch_secs();
    save_telemetry_locked(&map);
}

fn backups_root() -> PathBuf {
    home_dir().join("skill-backups")
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillSnapshot {
    pub id: String,
    pub skill_name: String,
    pub scope: String,
    pub op: String,
    pub created_at: i64,
    pub bytes: u64,
    #[serde(default)]
    pub owner: Option<String>,
}

// A skill is a package. A backup that omitted its templates or references
// could not safely undo a delete. Reject an oversized package before mutation.
fn skill_package(root: &Path) -> Result<crate::tools::Snapshot, String> {
    let mut files = crate::tools::Snapshot::new();
    let mut remaining = 8 * 1024 * 1024usize;
    let mut dirs = vec![root.to_path_buf()];
    while let Some(path) = dirs.pop() {
        for entry in std::fs::read_dir(&path).map_err(|e| e.to_string())? {
            let p = entry.map_err(|e| e.to_string())?.path();
            let meta = std::fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
            if meta.is_symlink() {
                return Err("Cannot back up a linked skill asset.".into());
            }
            if meta.is_dir() {
                dirs.push(p);
                continue;
            }
            if !meta.is_file() || meta.len() > remaining as u64 || files.len() >= 256 {
                return Err("Skill backup limit is 256 files and 8 MiB.".into());
            }
            let rel = p.strip_prefix(root).map_err(|e| e.to_string())?.to_owned();
            let data = std::fs::read(p).map_err(|e| e.to_string())?;
            remaining = remaining.checked_sub(data.len()).ok_or("Skill changed during backup")?;
            files.insert(rel, Some(data));
        }
    }
    Ok(files)
}

fn snapshot_skill_file(skill_name: &str, scope: &str, file: &Path, op: &str) -> Result<SkillSnapshot, String> {
    let raw = std::fs::read(file).map_err(|e| e.to_string())?;
    let slug = skill_name.trim().to_ascii_lowercase();
    let ts = now_epoch_secs();
    let short_uid = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let id = format!("{ts}-{op}-{short_uid}");
    let dir = backups_root().join(&slug).join(&id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let package = skill_package(file.parent().ok_or("Missing skill folder")?)?;
    let assets = dir.join("package");
    for (rel, bytes) in &package {
        let dst = assets.join(rel);
        std::fs::create_dir_all(dst.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(dst, bytes.as_deref().unwrap_or_default()).map_err(|e| e.to_string())?;
    }
    std::fs::write(dir.join("SKILL.md"), &raw).map_err(|e| e.to_string())?;
    let snap = SkillSnapshot {
        id: id.clone(),
        skill_name: skill_name.trim().to_string(),
        scope: scope.to_string(),
        op: op.to_string(),
        created_at: ts,
        bytes: package.values().flatten().map(|b| b.len() as u64).sum(),
        owner: (scope == "project").then(|| project_key(file)),
    };
    crate::mcp_auth::write_private(&dir.join("meta.json"), &serde_json::to_string_pretty(&snap).unwrap()).map_err(|e| e.to_string())?;
    // Retain at most 10 newest snapshots per skill.
    let skill_root = backups_root().join(&slug);
    if let Ok(rd) = std::fs::read_dir(&skill_root) {
        let mut dirs: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
            .collect();
        dirs.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, old) in dirs.into_iter().skip(10) {
            let _ = std::fs::remove_dir_all(old);
        }
    }
    Ok(snap)
}

pub fn list_snapshots(name_filter: Option<&str>) -> Vec<SkillSnapshot> {
    let root = backups_root();
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let want = name_filter.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    let mut out = Vec::new();
    for sk_dir in rd.flatten() {
        let slug = sk_dir.file_name().to_string_lossy().to_ascii_lowercase();
        if let Some(ref w) = want {
            if slug != *w {
                continue;
            }
        }
        let Ok(snaps) = std::fs::read_dir(sk_dir.path()) else { continue };
        for s in snaps.flatten() {
            let meta = s.path().join("meta.json");
            if let Ok(raw) = std::fs::read_to_string(&meta) {
                if let Ok(snap) = serde_json::from_str::<SkillSnapshot>(&raw) {
                    out.push(snap);
                }
            }
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));
    out
}

pub fn rollback_skill(cwd: &Path, name: &str, snapshot_id: Option<&str>) -> Result<String, String> {
    let slug = name.trim().to_ascii_lowercase();
    let snaps = list_snapshots(Some(&slug));
    let snap = match snapshot_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(wanted) => snaps.into_iter().find(|s| s.id == wanted).ok_or_else(|| format!("Snapshot \"{wanted}\" not found for skill \"{name}\"."))?,
        None => snaps.into_iter().next().ok_or_else(|| format!("No backup snapshots exist for skill \"{name}\"."))?,
    };
    if let Some(owner) = &snap.owner
        && owner != &project_key(&cwd.join(".lscode/skills").join(name).join("SKILL.md"))
    {
        return Err("This snapshot belongs to a different project.".into());
    }
    let src = backups_root().join(&slug).join(&snap.id).join("SKILL.md");
    let content = std::fs::read_to_string(&src).map_err(|e| format!("Could not read snapshot {}: {e}", snap.id))?;
    let (hdr, body) = split(&content);
    let desc = hdr
        .lines()
        .find_map(|l| l.trim().strip_prefix("description:"))
        .map(|s| s.trim().trim_matches('"').to_string())
        .unwrap_or_default();
    let target_scope = if snap.scope == "project" && cwd.is_dir() { "project" } else { "personal" };
    if !valid_skill_name(&snap.skill_name) || !snap.skill_name.eq_ignore_ascii_case(name) {
        return Err("Invalid skill snapshot.".into());
    }
    let package = src.parent().unwrap().join("package");
    if package.is_dir() {
        let base = if target_scope == "project" { cwd.join(".lscode") } else { home_dir() };
        let target = base.join("skills").join(&snap.skill_name);

        let mut restored = crate::tools::Snapshot::new();
        for (rel, body) in skill_package(&package)? {
            let p = target.join(rel);
            if !crate::tools::inside(&base, &p) {
                return Err("Refused path outside the skill package.".into());
            }
            restored.insert(p, body);
        }
        if !restored.contains_key(&target.join("SKILL.md")) {
            return Err("Incomplete skill backup.".into());
        }
        if target.join("SKILL.md").is_file() {
            snapshot_skill_file(&snap.skill_name, target_scope, &target.join("SKILL.md"), "undo")?;
        }
        let before = crate::tools::snapshot(restored.keys().cloned())?;
        crate::tools::commit(&before, &restored)?;
    } else {
        save_skill(cwd, target_scope, &snap.skill_name, &desc, &body)?;
    }
    Ok(format!("Rolled back skill \"{}\" to snapshot {} ({}).", snap.skill_name, snap.id, snap.op))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    Create,
    Refine,
    Consolidate,
    Prune,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Pending,
    Approved,
    Dismissed,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillProposal {
    pub id: String,
    pub kind: ProposalKind,
    pub skill_name: String,
    #[serde(default)]
    pub target_skill: Option<String>,
    #[serde(default)]
    pub scope: String,
    pub title: String,
    pub reason: String,
    #[serde(default)]
    pub draft_description: String,
    #[serde(default)]
    pub draft_body: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub source_runs: Vec<String>,
    #[serde(default)]
    pub trial: Option<String>,
    pub created_at: i64,
    pub status: ProposalStatus,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct MaintenanceStore {
    #[serde(default)]
    turns_since_audit: u64,
    #[serde(default)]
    last_audit_at: i64,
    #[serde(default)]
    proposals: Vec<SkillProposal>,
    #[serde(default)]
    rejected: Vec<String>,
}

static MAINTENANCE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn maintenance_path() -> PathBuf {
    home_dir().join("skill-proposals.json")
}

fn load_maintenance() -> MaintenanceStore {
    std::fs::read_to_string(maintenance_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_maintenance_locked(st: &MaintenanceStore) {
    let p = maintenance_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = p.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4().simple()));
    if let Ok(body) = serde_json::to_string_pretty(st) {
        if std::fs::write(&tmp, body).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// Summary of one completed agent turn, fed into autonomous skill maintenance & crystallization.
#[derive(Clone)]
pub struct TurnSkillObservation {
    pub run_id: String,
    pub ok: bool,
    pub user_prompt: String,
    pub turn_skills: Vec<String>,
    pub tool_calls: usize,
    pub tool_errors: u64,
    pub verify_retries: u64,
    pub edited_files: Vec<String>,
    pub verification_cmds: Vec<String>,
    pub last_error: Option<String>,
}

fn slugify_proposal_name(prompt: &str) -> String {
    let words: Vec<String> = prompt
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3 && !matches!(*w, "the" | "and" | "for" | "with" | "that" | "this" | "please" | "make" | "sure" | "want" | "need" | "from" | "into"))
        .take(4)
        .map(str::to_string)
        .collect();
    if words.is_empty() {
        return "project-workflow".to_string();
    }
    let joined = words.join("-");
    joined.chars().take(48).collect()
}

/// Runs automatic post-turn skill maintenance:
/// 1. Attributes per-turn outcomes (including tool errors & retries) strictly to skills used in this turn.
/// 2. Auto-proposes a `Refine` update when a loaded custom skill correlated with errors/retries/failure.
/// 3. Auto-crystallizes a reusable `Create` skill proposal after complex novel passing workflows.
/// 4. Periodically audits skills (every 15 turns or 24h), prunes orphan stats, and proposes consolidations.
pub fn record_turn_maintenance(cwd: &Path, obs: &TurnSkillObservation) -> Option<String> {
    let mut clean = obs.clone();
    clean.last_error = obs.last_error.as_deref().map(|message| crate::secrets::redact(message).0);
    clean.user_prompt = crate::secrets::redact(&obs.user_prompt).0;
    clean.verification_cmds = obs.verification_cmds.iter().map(|c| crate::secrets::redact(c).0).collect();
    let obs = &clean;
    // 1. Accurate per-turn telemetry attribution.
    for sk in &obs.turn_skills {
        record_outcome_detailed(sk, obs.ok, obs.tool_errors, obs.verify_retries, obs.last_error.as_deref());
    }

    let _guard = MAINTENANCE_LOCK.lock().ok();
    let mut store = load_maintenance();
    let now = now_epoch_secs();
    let mut notices: Vec<String> = Vec::new();
    let all = discover_all(cwd);

    let project = Some(project_key(cwd));
    let slug = slugify_proposal_name(&obs.user_prompt);
    for p in store.proposals.iter_mut().filter(|p| p.project == project && p.status == ProposalStatus::Pending) {
        let another = p.kind == ProposalKind::Create && p.skill_name == slug && obs.ok && !obs.verification_cmds.is_empty()
            || p.kind == ProposalKind::Refine && obs.turn_skills.contains(&p.skill_name) && (!obs.ok || obs.tool_errors >= 2 || obs.verify_retries >= 1);
        if another && !p.source_runs.contains(&obs.run_id) && p.source_runs.len() < 12 {
            p.source_runs.push(obs.run_id.clone());
        }
    }
    let has_pending = |props: &[SkillProposal], kind: &ProposalKind, name: &str| {
        props.iter().any(|p| {
            p.status == ProposalStatus::Pending && p.project==project
                && p.kind == *kind
                && p.skill_name.eq_ignore_ascii_case(name)
        })
    };

    // 2. Error-correlated self-healing (`Refine` proposal for custom skills that struggled).
    if !obs.ok || obs.tool_errors >= 2 || obs.verify_retries >= 1 {
        for sk_name in &obs.turn_skills {
            if let Some(sk) = all.iter().find(|s| s.name.eq_ignore_ascii_case(sk_name) && s.builtin.is_none() && s.origin != "built-in") {
                if !has_pending(&store.proposals, &ProposalKind::Refine, &sk.name) {
                    let note = obs.last_error.as_deref().unwrap_or("Repeated tool errors or verification retries occurred.");
                    let scope = if sk.origin == "project" { "project" } else { "personal" };
                    let addendum = format!(
                        "\n## Guardrails (auto-learned)\n- Avoid repeating failure pattern observed during task \"{}\": {}\n- Verify edited files with project checks before completing.",
                        crate::tools::clip(obs.user_prompt.trim(), 90),
                        crate::tools::clip(note, 180)
                    );
                    store.proposals.push(SkillProposal {
                        project: project.clone(),
                        source_runs: vec![obs.run_id.clone()],
                        trial: None,
                        id: format!("sp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                        kind: ProposalKind::Refine,
                        skill_name: sk.name.clone(),
                        target_skill: None,
                        scope: scope.to_string(),
                        title: format!("Refine skill \"{}\"", sk.name),
                        reason: format!("Skill correlated with {} tool error(s) and {} verification retr(y/ies).", obs.tool_errors, obs.verify_retries),
                        draft_description: sk.description.clone(),
                        draft_body: addendum,
                        created_at: now,
                        status: ProposalStatus::Pending,
                    });
                    notices.push(format!("queued self-healing refinement for skill `{}`", sk.name));
                }
            }
        }
    }

    // 3. Autonomous procedural crystallization (`Create` proposal for complex novel passing tasks).
    if obs.ok
        && obs.turn_skills.is_empty()
        && obs.tool_calls >= 5
        && (obs.edited_files.len() >= 2 || !obs.verification_cmds.is_empty())
        && obs.user_prompt.trim().len() >= 18
    {
        let slug = slugify_proposal_name(&obs.user_prompt);
        let exists = all.iter().any(|s| s.name.eq_ignore_ascii_case(&slug));
        if !exists && !has_pending(&store.proposals, &ProposalKind::Create, &slug) {
            let files_md = if obs.edited_files.is_empty() {
                "- Inspect related source files before editing.".to_string()
            } else {
                obs.edited_files.iter().take(8).map(|f| format!("- `{f}`")).collect::<Vec<_>>().join("\n")
            };
            let verify_md = if obs.verification_cmds.is_empty() {
                "- Run the project's build and test suite before finishing.".to_string()
            } else {
                obs.verification_cmds.iter().take(4).map(|c| format!("- `{c}`")).collect::<Vec<_>>().join("\n")
            };
            let body = format!(
                "## When to use\nReusable procedure crystallized from a {} tool-step task: {}\n\n## Key Files\n{}\n\n## Verification\n{}\n",
                obs.tool_calls,
                crate::tools::clip(obs.user_prompt.trim(), 160),
                files_md,
                verify_md
            );
            store.proposals.push(SkillProposal {
                project: project.clone(),
                source_runs: vec![obs.run_id.clone()],
                trial: None,
                id: format!("sp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                kind: ProposalKind::Create,
                skill_name: slug.clone(),
                target_skill: None,
                scope: "project".to_string(),
                title: format!("Crystallize reusable skill \"{slug}\""),
                reason: format!("Completed a {}-step workflow touching {} file(s) with passing verification.", obs.tool_calls, obs.edited_files.len()),
                draft_description: format!("Reusable workflow for {}", crate::tools::clip(obs.user_prompt.trim(), 120)),
                draft_body: body,
                created_at: now,
                status: ProposalStatus::Pending,
            });
            notices.push(format!("drafted new reusable skill `{slug}`"));
        }
    }

    // 4. Periodic automatic audit & duplicate consolidation proposals (every 15 turns or 24h).
    store.turns_since_audit += 1;
    let due = store.turns_since_audit >= 15 || (now - store.last_audit_at) >= 86_400;
    if due {
        store.turns_since_audit = 0;
        store.last_audit_at = now;
        let _ = prune_orphan_stats(cwd);
        let report = audit_skills(cwd);
        for dup in report.duplicates.iter().filter(|d| d.similarity >= 0.55).take(3) {
            if !has_pending(&store.proposals, &ProposalKind::Consolidate, &dup.a) {
                store.proposals.push(SkillProposal {
                    project: project.clone(),
                    source_runs: vec![obs.run_id.clone()],
                    trial: None,
                    id: format!("sp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                    kind: ProposalKind::Consolidate,
                    skill_name: dup.a.clone(),
                    target_skill: Some(dup.b.clone()),
                    scope: "personal".to_string(),
                    title: format!("Consolidate \"{}\" + \"{}\"", dup.a, dup.b),
                    reason: format!("{:.0}% overlapping instructions detected by automatic skill audit.", dup.similarity * 100.0),
                    draft_description: String::new(),
                    draft_body: String::new(),
                    created_at: now,
                    status: ProposalStatus::Pending,
                });
                notices.push(format!("found duplicate skills `{}` / `{}`", dup.a, dup.b));
            }
        }
    }

    let before = store.proposals.len();
    store.proposals.retain(|p| p.status != ProposalStatus::Pending || !store.rejected.contains(&proposal_hash(p)));
    if store.proposals.len() != before && notices.len() == 1 {
        notices.clear();
    }
    // Keep queue bounded cleanly (newest 50 proposals).
    if store.proposals.len() > 50 {
        let drop_n = store.proposals.len() - 50;
        store.proposals.drain(0..drop_n);
    }
    save_maintenance_locked(&store);

    if notices.is_empty() {
        None
    } else {
        Some(format!("Skill maintenance: {} (review via `/skills proposals` or Settings → Skills).", notices.join("; ")))
    }
}

fn project_key(cwd: &Path) -> String {
    crate::update::sha256_hex(cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf()).to_string_lossy().as_bytes())
}

impl SkillProposal {
    pub fn applies_to(&self, cwd: &Path) -> bool {
        self.project.as_ref().is_none_or(|key| *key == project_key(cwd))
    }
}

// Consume independent grader results. The proposal cannot execute commands or broaden its own permissions.
#[derive(serde::Deserialize)]
pub struct Trial {
    example: String,
    baseline: bool,
    candidate: bool,
    held_out: bool,
    authority_changed: bool,
    #[serde(default)]
    before_corrections: u32,
    #[serde(default)]
    after_corrections: u32,
}
fn assess(sources: &[String], trials: &[Trial]) -> Result<String, String> {
    let mut seen = std::collections::HashSet::new();
    let mut wins = 0;
    if sources.iter().collect::<std::collections::HashSet<_>>().len() < 2 {
        return Err("At least two independent source runs are required.".into());
    }
    for t in trials {
        if !t.held_out || t.example.trim().is_empty() || sources.contains(&t.example) || !seen.insert(&t.example) {
            return Err("Use distinct held-out examples outside the source runs.".into());
        }
        if t.authority_changed || t.baseline && !t.candidate || t.after_corrections > t.before_corrections {
            return Err("Trial rejected due to changed authority, a regression or extra corrections.".into());
        }
        if t.candidate && (!t.baseline || t.after_corrections < t.before_corrections) {
            wins += 1;
        }
    }
    if wins < 2 {
        return Err("Two held-out wins required.".into());
    }
    Ok(format!("{wins} wins on {} held-out examples. No observed regressions or additional permissions.", seen.len()))
}
pub fn trial(cwd: &Path, id: &str, file: &Path) -> Result<String, String> {
    let data = std::fs::read(file).map_err(|e| e.to_string())?;
    let examples: Vec<Trial> = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    let _guard = MAINTENANCE_LOCK.lock().ok();
    let mut store = load_maintenance();
    let p = store.proposals.iter_mut().find(|p| p.id == id && p.applies_to(cwd) && p.status == ProposalStatus::Pending).ok_or("Unknown pending proposal")?;
    let result = assess(&p.source_runs, &examples);
    p.trial = Some(match &result {
        Ok(note) => format!("Passed · {note}"),
        Err(note) => format!("Rejected · {note}"),
    });
    save_maintenance_locked(&store);
    result
}

#[test]
fn trial_requires_distinct_held_out_wins() {
    let sources = ["one".to_owned(), "two".to_owned()];
    let case = |n: &str| Trial {
        example: n.to_owned(),
        held_out: true,
        baseline: false,
        candidate: true,
        authority_changed: false,
        before_corrections: 0,
        after_corrections: 0,
    };
    let mut runs = [case("a"), case("b")];
    assert!(assess(&sources, &runs).is_ok());
    runs[0].authority_changed = true;
    assert!(assess(&sources, &runs).is_err());
    assert!(assess(&sources, &[case("one"), case("b")]).is_err());
    assert!(assess(&sources, &[case("b"), case("b")]).is_err());
}

pub fn list_proposals(include_resolved: bool) -> Vec<SkillProposal> {
    let _guard = MAINTENANCE_LOCK.lock().ok();
    let store = load_maintenance();
    store
        .proposals
        .into_iter()
        .filter(|p| include_resolved || p.status == ProposalStatus::Pending)
        .rev()
        .collect()
}

pub fn approve_proposal(cwd: &Path, id: &str) -> Result<String, String> {
    let wanted = id.trim();
    let proposal = {
        let _guard = MAINTENANCE_LOCK.lock().ok();
        let store = load_maintenance();
        store
            .proposals
            .into_iter()
            .find(|p| p.id == wanted && p.status == ProposalStatus::Pending)
            .ok_or_else(|| format!("Pending skill proposal \"{wanted}\" not found."))?
    };

    if !proposal.applies_to(cwd) {
        return Err("This proposal belongs to a different project.".into());
    }
    if proposal.trial.as_deref().is_some_and(|r| r.starts_with("Rejected")) {
        return Err("This draft failed evaluation. Review it and rerun the trial.".into());
    }
    let outcome = match proposal.kind {
        ProposalKind::Create => {
            let scope = if proposal.scope == "project" && cwd.is_dir() { "project" } else { "personal" };
            save_skill(cwd, scope, &proposal.skill_name, &proposal.draft_description, &proposal.draft_body)?;
            format!("Created skill \"{}\" ({scope}).", proposal.skill_name)
        }
        ProposalKind::Refine => {
            let all = discover_all(cwd);
            let sk = all
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&proposal.skill_name) && s.builtin.is_none())
                .ok_or_else(|| format!("Custom skill \"{}\" no longer exists.", proposal.skill_name))?;
            let raw = std::fs::read_to_string(sk.dir.join("SKILL.md")).map_err(|e| e.to_string())?;
            let (_, body) = split(&raw);
            let next_body = format!("{}\n{}", body.trim(), proposal.draft_body.trim());
            let scope = if sk.origin == "project" { "project" } else { "personal" };
            save_skill(cwd, scope, &sk.name, &sk.description, &next_body)?;
            format!("Refined skill \"{}\" (previous version backed up in snapshots).", sk.name)
        }
        ProposalKind::Consolidate => {
            let merge = proposal.target_skill.as_deref().ok_or("Missing merge target on consolidation proposal.")?;
            consolidate_skills(cwd, &proposal.skill_name, merge)?
        }
        ProposalKind::Prune => {
            delete_skill(cwd, &proposal.skill_name)?;
            format!("Pruned skill \"{}\" (previous version backed up in snapshots).", proposal.skill_name)
        }
    };

    let _guard = MAINTENANCE_LOCK.lock().ok();
    let mut store = load_maintenance();
    if let Some(p) = store.proposals.iter_mut().find(|p| p.id == wanted) {
        p.status = ProposalStatus::Approved;
    }
    save_maintenance_locked(&store);
    Ok(outcome)
}

fn proposal_hash(p: &SkillProposal) -> String {
    crate::update::sha256_hex(format!("{:?}|{:?}|{}|{}|{}|{}", p.project, p.kind, p.scope, p.skill_name, p.draft_description, p.draft_body).as_bytes())
}

pub fn dismiss_proposal(id: &str) -> Result<String, String> {
    let wanted = id.trim();
    let _guard = MAINTENANCE_LOCK.lock().ok();
    let mut store = load_maintenance();
    let Some(p) = store.proposals.iter_mut().find(|p| p.id == wanted) else {
        return Err(format!("Skill proposal \"{wanted}\" not found."));
    };
    p.status = ProposalStatus::Dismissed;
    let rejected = proposal_hash(p);
    let title = p.title.clone();
    store.rejected.push(rejected);
    if store.rejected.len() > 256 {
        store.rejected.remove(0);
    }
    save_maintenance_locked(&store);
    Ok(format!("Dismissed proposal \"{title}\"."))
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
        let root = std::env::temp_dir().join(format!("lscode-skill-test-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        let _ = std::fs::remove_dir_all(&root);
        let fake_home = root.join("home");
        let proj = root.join("proj");
        let dir = proj.join(".lscode").join("skills").join("deploy");
        std::fs::create_dir_all(&fake_home).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        struct HomeGuard;
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
            }
        }
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(fake_home.clone()));
        let _home_guard = HomeGuard;

        std::fs::write(dir.join("SKILL.md"), "---\nname: deploy\ndescription: Ship to staging\n---\nRun the deploy script.").unwrap();
        let found: Vec<Skill> = discover_all(&proj).into_iter().filter(|s| s.origin == "project").collect();
        assert_eq!(found.len(), 1);
        // The user's own skills are on from the start; of ours, only the planning one.
        let mut settings = crate::settings::Settings::default();
        let on: Vec<String> = discover_all(&proj).into_iter().filter(|s| is_on(s, &settings)).map(|s| s.name).collect();
        assert_eq!(on, vec!["deploy".to_string(), "plan".to_string(), "frontend-design".to_string()]);
        // Switching one on, and the default one off, is remembered; switching back leaves nothing saved.
        let everything = discover_all(&proj);
        let (debug, plan) = (everything.iter().find(|s| s.name == "debug").unwrap(), everything.iter().find(|s| s.name == "plan").unwrap());
        toggle(debug, &mut settings);
        toggle(plan, &mut settings);
        assert!(is_on(debug, &settings) && !is_on(plan, &settings));
        assert_eq!((settings.enabled_skills.clone(), settings.disabled_skills.clone()), (vec!["debug".to_string()], vec!["plan".to_string()]));
        toggle(debug, &mut settings);
        toggle(plan, &mut settings);
        assert!(settings.enabled_skills.is_empty() && settings.disabled_skills.is_empty());
        // The built-in pack is there too, each with a name, a description that says when to use it, and real instructions.
        let all = discover_all(&proj);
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
        let own = proj.join(".lscode").join("skills").join("debug");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("SKILL.md"), "---\nname: debug\ndescription: Our way\n---\nAsk Sam first.").unwrap();
        let again = discover_all(&proj);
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

    #[test]
    fn patch_skill_updates_body_and_tracks_usage() {
        let home = std::env::temp_dir().join(format!("lscode-skill-patch-{}", uuid::Uuid::new_v4()));
        let cwd = home.join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));

        save_skill(&cwd, "project", "release-check", "Pre-release checklist", "# Steps\n1. Run cargo check\n2. Tag release\n").unwrap();
        let patched = patch_skill(&cwd, "release-check", "1. Run cargo check", "1. Run cargo test --locked").unwrap();
        assert!(patched.is_file());
        let detail = read_detail(&cwd, "release-check", None).unwrap();
        assert!(detail.body.contains("cargo test --locked"), "{}", detail.body);
        assert!(!detail.body.contains("cargo check"), "{}", detail.body);
        assert!(patch_skill(&cwd, "release-check", "NONEXISTENT", "x").is_err());

        record_use("release-check");
        record_use("release-check");
        let counts = usage_counts();
        assert_eq!(counts.get("release-check").copied(), Some(2));

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn skill_maintenance_migrates_legacy_stats_audits_duplicates_and_consolidates() {
        let home = std::env::temp_dir().join(format!("lscode-skill-maint-{}", uuid::Uuid::new_v4().simple()));
        let cwd = home.join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
            }
        }
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        let _g = Guard;

        // 1. Legacy plain u64 stats file migrates cleanly without losing counts.
        std::fs::write(home.join("skill-stats.json"), r#"{"deploy-prod": 4, "deleted-orphan": 2}"#).unwrap();
        assert_eq!(usage_counts().get("deploy-prod").copied(), Some(4));

        // 2. Two overlapping custom skills trigger duplicate detection in `audit_skills`.
        save_skill(
            &cwd,
            "project",
            "deploy-prod",
            "Deploy production docker release to kubernetes cluster",
            "# Production deploy\n1. Build docker container image\n2. Push image to registry\n3. Apply kubernetes deployment manifest\n",
        )
        .unwrap();
        save_skill(
            &cwd,
            "project",
            "prod-deploy-k8s",
            "Deploy production docker release to kubernetes cluster",
            "# Production deploy\n1. Build docker container image\n2. Push image to registry\n3. Apply kubernetes deployment manifest\n4. Verify pod rollout status\n",
        )
        .unwrap();

        // Record outcomes so `deploy-prod` triggers high-failure detection (1 ok, 3 failures -> 25%).
        record_use("prod-deploy-k8s");
        record_outcome("deploy-prod", true);
        record_outcome("deploy-prod", false);
        record_outcome("deploy-prod", false);
        record_outcome("deploy-prod", false);

        let report = audit_skills(&cwd);
        assert!(!report.is_healthy());
        assert_eq!(report.duplicates.len(), 1, "expected 1 duplicate pair: {:?}", report.duplicates);
        assert!(report.failing.iter().any(|f| f.name == "deploy-prod"), "{:?}", report.failing);
        assert_eq!(report.orphan_stats, vec!["deleted-orphan".to_string()]);
        assert!(report.format_report().contains("consolidate"));

        // 3. Consolidate merges unique step #4, sums telemetry (4 + 1 = 5), and deletes duplicate.
        let msg = consolidate_skills(&cwd, "deploy-prod", "prod-deploy-k8s").unwrap();
        assert!(msg.contains("Consolidated"), "{msg}");
        let kept = read_detail(&cwd, "deploy-prod", None).unwrap();
        assert!(kept.body.contains("Verify pod rollout status"), "{}", kept.body);
        assert!(read_detail(&cwd, "prod-deploy-k8s", None).is_err());
        assert_eq!(usage_counts().get("deploy-prod").copied(), Some(5));

        // 4. Prune orphan telemetry removes deleted-orphan.
        assert_eq!(prune_orphan_stats(&cwd).unwrap(), 1);
        assert!(audit_skills(&cwd).orphan_stats.is_empty());

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn wave6_skill_snapshots_rollback_and_autonomous_maintenance_proposals() {
        let root = std::env::temp_dir().join(format!("lscode-skills-w6-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let cwd = root.join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home.clone()));
        struct Guard;
        impl Drop for Guard { fn drop(&mut self) { crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None); } }
        let _g = Guard;

        // 1. Pre-mutation snapshots + rollback restore exact earlier content.
        save_skill(&cwd, "project", "release-flow", "Initial release flow", "# v1\nStep 1: build\n").unwrap();
        let asset = cwd.join(".lscode/skills/release-flow/template.txt");
        std::fs::write(&asset, "original").unwrap();
        save_skill(&cwd, "project", "release-flow", "Updated release flow", "# v2\nStep 1: broken\n").unwrap();
        let snaps = list_snapshots(Some("release-flow"));
        assert_eq!(snaps.len(), 1, "updating a custom skill must save a pre-mutation backup snapshot");
        std::fs::write(&asset, "later").unwrap();
        let rb = rollback_skill(&cwd, "release-flow", None).unwrap();
        assert_eq!(std::fs::read_to_string(&asset).unwrap(), "original");
        assert!(rb.contains("Rolled back"), "{rb}");
        let restored = read_detail(&cwd, "release-flow", None).unwrap();
        assert!(restored.body.contains("# v1"), "rollback must restore v1 body: {}", restored.body);

        // 2. Complex novel passing turn crystallizes a reusable `Create` proposal automatically.
        let obs_create = TurnSkillObservation {
            run_id: "create".into(),
            ok: true,
            user_prompt: "Migrate postgres billing schema with zero downtime".into(),
            turn_skills: Vec::new(),
            tool_calls: 6,
            tool_errors: 0,
            verify_retries: 0,
            edited_files: vec!["migrations/001.sql".into(), "src/billing.rs".into()],
            verification_cmds: vec!["cargo test".into()],
            last_error: None,
        };
        let notice = record_turn_maintenance(&cwd, &obs_create);
        assert!(notice.is_some(), "complex novel turn should draft a skill proposal");
        let props = list_proposals(false);
        assert_eq!(props.len(), 1);
        assert_eq!(props[0].kind, ProposalKind::Create);
        let create_id = props[0].id.clone();
        let create_slug = props[0].skill_name.clone();
        assert!(approve_proposal(&cwd.join("elsewhere"), &create_id).is_err());
        assert!(rollback_skill(&cwd.join("elsewhere"), "release-flow", None).is_err());
        approve_proposal(&cwd, &create_id).unwrap();
        assert!(read_detail(&cwd, &create_slug, None).is_ok(), "approving Create proposal must write SKILL.md");

        // 3. Error-correlated turn using a custom skill queues a `Refine` self-healing proposal (and attributes strictly to that skill!).
        let obs_refine = TurnSkillObservation {
            run_id: "refine".into(),
            ok: false,
            user_prompt: "Run release flow".into(),
            turn_skills: vec!["release-flow".into()],
            tool_calls: 4,
            tool_errors: 2,
            verify_retries: 1,
            edited_files: vec!["Cargo.toml".into()],
            verification_cmds: Vec::new(),
            last_error: Some("missing --locked flag on release build".into()),
        };
        let refine_note = record_turn_maintenance(&cwd, &obs_refine);
        assert!(refine_note.as_deref().is_some_and(|n| n.contains("release-flow")), "{refine_note:?}");
        let pending = list_proposals(false);
        assert!(pending.iter().any(|p| p.kind == ProposalKind::Refine && p.skill_name == "release-flow"), "{pending:?}");
        let t_rel = load_telemetry().get("release-flow").cloned().unwrap();
        assert_eq!(t_rel.failures, 1);
        assert_eq!(t_rel.tool_errors, 2);
        assert_eq!(t_rel.retries, 1);
        let t_other = load_telemetry().get(&create_slug).cloned().unwrap_or_default();
        assert_eq!((t_other.uses, t_other.failures, t_other.tool_errors, t_other.retries), (0, 0, 0, 0), "unrelated skill must NOT be blamed for another turn's failure");

        // Approve refinement -> appends auto-learned guardrail and backs up pre-refinement snapshot.
        let ref_id = pending.iter().find(|p| p.kind == ProposalKind::Refine).unwrap().id.clone();
        approve_proposal(&cwd, &ref_id).unwrap();
        let after_ref = read_detail(&cwd, "release-flow", None).unwrap();
        assert!(after_ref.body.contains("Guardrails (auto-learned)"), "{}", after_ref.body);

        let _ = std::fs::remove_dir_all(&root);
    }
}
