//! Per-turn coding assignments. A participant can change only named text files in its own
//! checkout. The parent alone can apply a patch to the user's files.
use super::*;
use crate::rules::{Effect, RuleSet};
use crate::worktree::{Changes, Tree};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) const TOOLS: &[&str] = &["read_file", "edit_file", "write_file"];
// Language servers may spawn processes or follow definitions outside the workspace.
pub(super) const READ_TOOLS: &[&str] = &["read_file", "list_dir", "glob", "grep", "repo_map", "web_search", "web_fetch"];

fn allowed_read(rules: &RuleSet, tool: &str, target: &str) -> bool {
    let permits = |name: &str, path: &str| rules.evaluate(name, path).is_none_or(|m| m.effect == Effect::Allow);
    Path::new(target)
        .ancestors()
        .filter_map(Path::to_str)
        .filter(|p| !p.is_empty())
        .all(|path| permits(tool, path) && (tool == "read_file" || permits("read_file", path)))
}

fn shared_path(root: &Path, canonical: &Path, path: &Path, rules: &RuleSet, tool: &str) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return false };
    let Ok(actual) = std::fs::canonicalize(path) else { return false };
    if actual.strip_prefix(canonical).ok() != Some(rel) {
        return false;
    }
    if rel.as_os_str().is_empty() {
        return allowed_read(rules, tool, ".");
    }
    let Some(target) = rel.to_str() else { return false };
    let target = target.replace('\\', "/");
    valid_path(&target)
        && allowed_read(rules, tool, &target)
        && path
            .ancestors()
            .take_while(|p| *p != root)
            .all(|p| std::fs::symlink_metadata(p).is_ok_and(|m| !linked_or_hidden(&m) && (m.is_file() || (m.is_dir() && !p.join(".git").exists()))))
}

/// Check every read, including each descendant visited during a search. Both the
/// lexical path and its actual destination must be the same inside this project.
pub(super) async fn read(call: &ToolCall, ctx: &ToolContext, rules: &RuleSet, progress: &impl Fn(String)) -> ToolOutput {
    let name = call.name.as_str();
    if !READ_TOOLS.contains(&name) || ctx.cancel.is_cancelled() {
        return ToolOutput::err("This participant may only read project files and research.");
    }
    let args = match serde_json::from_str::<Value>(if call.arguments.trim().is_empty() { "{}" } else { &call.arguments }) {
        Ok(args) => args,
        Err(e) => return ToolOutput::err(e.to_string()),
    };
    let prepared = match tools::prepare(name, &args, ctx) {
        Ok(p) => p,
        Err(reason) => return ToolOutput::err(reason),
    };
    if matches!(prepared.access, Access::Web) {
        let key = if name == "web_search" { "query" } else { "url" };
        let target = args[key].as_str().unwrap_or_default().trim();
        if rules.evaluate(name, target).is_some_and(|m| m.effect != Effect::Allow) {
            return ToolOutput::err("This web request requires permission or is blocked.");
        }
        progress(crate::secrets::guard(prepared.summary, false));
        return tools::execute(name, &args, ctx).await;
    }
    let root = tools::resolve(&ctx.cwd, ".");
    let Ok(canonical) = std::fs::canonicalize(&root) else {
        return ToolOutput::err("This workspace is unavailable.");
    };
    let requested = tools::resolve(&ctx.cwd, args["path"].as_str().unwrap_or("."));
    if !shared_path(&root, &canonical, &requested, rules, name)
        || (requested != root && Tree::check_visible(&root, &[tools::display_path(&root, &requested)]).await.is_err())
    {
        return ToolOutput::err("This path is unavailable to this participant.");
    }
    let rules = rules.clone();
    let tool = call.name.clone();
    let allowed = move |path: &Path| shared_path(&root, &canonical, path, &rules, &tool);
    progress(crate::secrets::guard(prepared.summary, false));
    let mut result = tools::filtered_read(name, &args, ctx, Arc::new(allowed)).await;
    result.content = crate::secrets::guard(result.content, false);
    result
}

pub(super) struct WriteScope {
    project: PathBuf,
    checkout: PathBuf,
    files: Vec<String>,
}

/// Require literal, portable paths. In particular, no Git pathspecs, Windows streams,
/// alternate separators, dot components, or private configuration.
fn valid_path(file: &str) -> bool {
    if file.len() > 512 || file.chars().any(char::is_control) || file.contains(['\\', ':', '*', '?', '"', '<', '>', '|']) {
        return false;
    }
    file.split('/').all(|part| {
        let name = part.to_lowercase();
        !part.is_empty()
            && part.trim() == part
            && !part.ends_with('.')
            && !part.starts_with('.')
            && !matches!(name.as_str(), "credentials.json" | "id_rsa" | "id_ed25519" | "id_ecdsa" | "id_dsa")
            && !name.ends_with(".env")
            && !matches!(name.rsplit('.').next(), Some("key" | "pem" | "pfx" | "p12" | "jks"))
            && !matches!(name.split('.').next(), Some("nul" | "con" | "prn" | "aux" | "conin$" | "conout$"))
            && !["com", "lpt"].iter().any(|prefix| name.strip_prefix(prefix).is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit())))
    })
}

/// Validate before launching *any* writer. Never let two workers own the same path,
/// even if they differ in case, or one expects a file where the other needs a directory.
pub(super) fn validate_assignments(groups: &[Vec<String>]) -> Result<(), String> {
    let mut seen = Vec::<PathBuf>::new();
    for files in groups {
        if files.len() > 16 {
            return Err("Keep each writing assignment to at most 16 specific files.".into());
        }
        for file in files {
            if !valid_path(file) {
                return Err(format!("Cannot assign {file}. Use ordinary project-relative file names."));
            }
            let path = PathBuf::from(file.to_lowercase());
            if seen.iter().any(|prev| path.starts_with(prev) || prev.starts_with(&path)) {
                return Err(format!("Overlapping assignments at {file}. Leave this work to the lead."));
            }
            seen.push(path);
        }
    }
    Ok(())
}

fn linked_or_hidden(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & (0x400 | 0x2) != 0 // Reparse points (including junctions) and hidden files.
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

/// Reject links even when dangling. Check the actual bytes before a file is copied to
/// a worktree, read by another model, staged in Git or included in a saved patch.
async fn input(root: &Path, file: &str) -> Result<Option<Vec<u8>>, String> {
    if !valid_path(file) || tools::is_binary_ext(Path::new(file)) {
        return Err(format!("This participant cannot access {file}."));
    }
    let mut path = root.to_owned();
    for part in file.split('/') {
        path.push(part);
        match tokio::fs::symlink_metadata(&path).await {
            Ok(meta) if linked_or_hidden(&meta) => return Err(format!("{file} is hidden or goes through a link.")),
            Ok(meta) if meta.is_dir() => {
                if path.join(".git").exists() {
                    return Err(format!("{file} is inside another repository."));
                }
            }
            Ok(meta) if meta.is_file() && meta.len() <= 2 * 1024 * 1024 => {}
            Ok(_) => return Err(format!("{file} is not a small regular file.")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("Cannot inspect {file}: {e}")),
        }
    }
    let bytes = tokio::fs::read(&path).await.map_err(|e| format!("Cannot read {file}: {e}"))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| format!("Cannot assign binary file {file}."))?;
    if text.contains('\0') || crate::secrets::redact(text).1 > 0 {
        return Err(format!("Skipped {file} because it may contain sensitive or binary data."));
    }
    Ok(Some(bytes))
}

/// The lead's instruction bundle can contain personal and ancestor instructions.
/// Include only visible, project-level instruction files with shared read access.
pub(super) async fn project_instructions(cwd: &Path, rules: &RuleSet) -> String {
    const SHARED: &[&str] = &["LSCODE.md", "AGENTS.md", "AGENTS.override.md", "CLAUDE.md", "GEMINI.md"];
    let Ok(mut entries) = tokio::fs::read_dir(cwd).await else { return String::new() };
    let mut sources = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(name) = entry.file_name().into_string() else { continue };
        if SHARED.iter().any(|n| n.eq_ignore_ascii_case(&name)) && entry.file_type().await.is_ok_and(|ty| ty.is_file()) {
            sources.push(format!("@\"{name}\""));
        }
    }
    sources.sort();
    let instructions = mentioned_files(cwd, &sources.join(" "), rules).await;
    tools::clip(&instructions, 4_000)
}

/// Resolve only explicit file slices and directory names. The main conversation's
/// expanded prompt can also contain diffs, diagnostics and private agent instructions.
pub(super) async fn mentioned_files(cwd: &Path, text: &str, rules: &RuleSet) -> String {
    let root = tools::resolve(cwd, ".");
    let Ok(canonical) = std::fs::canonicalize(&root) else { return String::new() };
    let mut brief = String::new();
    let mut seen = HashSet::new();
    let mut remaining = 16_000usize;
    let mut attached = 0;
    for mention in crate::mentions::extract_mention_tokens(text).into_iter().take(64) {
        if attached == 10 || remaining < 200 {
            break;
        }
        if matches!(mention.to_ascii_lowercase().as_str(), "git" | "diff" | "staged" | "diagnostics" | "errors") {
            continue;
        }
        let (file, range) = crate::mentions::split_line_range(&mention);
        let file = file.replace('\\', "/");
        if file.is_empty() || file.split('/').any(|p| p == "..") {
            continue;
        }
        let path = tools::resolve(&root, &file);
        if !path.starts_with(&root) || !seen.insert((path.clone(), range)) {
            continue;
        }
        let dir = path.is_dir();
        let name = tools::display_path(&root, &path);
        if !shared_path(&root, &canonical, &path, rules, if dir { "list_dir" } else { "read_file" })
            || (path != root && Tree::check_visible(&root, std::slice::from_ref(&name)).await.is_err())
        {
            continue;
        }
        let selected = if dir && range.is_none() {
            let (base, canon, rules) = (root.clone(), canonical.clone(), rules.clone());
            tokio::task::spawn_blocking(move || {
                let project = base.clone();
                let walk = ignore::WalkBuilder::new(path)
                    .max_depth(Some(3))
                    .require_git(false)
                    .filter_entry(move |e| shared_path(&base, &canon, e.path(), &rules, "list_dir"))
                    .build();
                let entries = walk
                    .flatten()
                    .skip(1)
                    .take(80)
                    .map(|entry| {
                        let suffix = if entry.file_type().is_some_and(|ty| ty.is_dir()) { "/" } else { "" };
                        format!("{}{suffix}", tools::display_path(&project, entry.path()))
                    })
                    .collect::<Vec<_>>();
                tools::clip(&entries.join("\n"), 4_000)
            })
            .await
            .unwrap_or_default()
        } else {
            if dir || tools::is_binary_ext(&path) {
                continue;
            }
            let Ok(Some(bytes)) = input(&root, &name).await else { continue };
            let Ok(content) = String::from_utf8(bytes) else { continue };
            match range {
                Some((start, end)) => {
                    content.lines().enumerate().skip(start - 1).take(end - start + 1).map(|(i, line)| format!("{} | {line}", i + 1)).collect::<Vec<_>>().join("\n")
                }
                None => content,
            }
        };
        if selected.is_empty() {
            continue;
        }
        let header = format!("\n\n@{mention}\n");
        let max = remaining.saturating_sub(header.chars().count() + 3).min(12_000);
        if max == 0 {
            break;
        }
        let excerpt = tools::clip(&selected, max);
        remaining = remaining.saturating_sub(header.chars().count() + excerpt.chars().count());
        brief.push_str(&header);
        brief.push_str(&excerpt);
        attached += 1;
    }
    brief
}

pub(super) async fn prepare(cwd: &Path, files: &[String]) -> Result<(Tree, WriteScope), String> {
    if files.is_empty() {
        return Err("The worker has no file assignment.".into());
    }
    validate_assignments(&[files.to_vec()])?;
    let project = tools::canonical_or_ancestor(cwd);
    let (rules, warnings) = RuleSet::load_checked(&project);
    if !warnings.is_empty() || files.iter().any(|f| !allowed_read(&rules, "read_file", f)) {
        return Err("Cannot confirm read permissions for all assigned files.".into());
    }
    Tree::check_assignment(&project, files).await?;
    let mut originals = BTreeMap::new();
    for file in files {
        originals.insert(file.clone(), input(&project, file).await?);
    }
    let tree = Tree::scoped(&project, originals).await?;
    let scope = WriteScope { project, checkout: tree.cwd.clone(), files: files.to_vec() };
    Ok((tree, scope))
}

impl WriteScope {
    pub(super) fn instructions(&self) -> String {
        format!(
            "\n\nWork in your private copy. Use read_file, edit_file and write_file with exact relative paths. You may change only {}. Read other project source files by path if needed. The lead applies and tests your patch later. Report your changes and any remaining checks.",
            self.files.join(", ")
        )
    }

    pub(super) async fn execute(&self, call: &ToolCall, ctx: &ToolContext, rules: &RuleSet, progress: &impl Fn(String)) -> ToolOutput {
        match self.checked_call(call, ctx, rules, progress).await {
            Ok(out) => out,
            Err(error) => ToolOutput::err(error),
        }
    }

    async fn checked_call(&self, call: &ToolCall, ctx: &ToolContext, rules: &RuleSet, progress: &impl Fn(String)) -> Result<ToolOutput, String> {
        let name = call.name.as_str();
        if !TOOLS.contains(&name) || ctx.cwd != self.checkout {
            return Err("Only assigned worktree file edits and project source reads are available.".into());
        }
        let args: Value = serde_json::from_str(&call.arguments).map_err(|e| e.to_string())?;
        let path = args.get("path").and_then(Value::as_str).filter(|p| valid_path(p)).ok_or("Use a literal project-relative path.")?;
        let owned = self.files.iter().any(|f| f == path);
        if name != "read_file" && !owned {
            return Err(format!("{path} is outside your assignment. Leave this change for the lead."));
        }
        // An edit can reveal the old contents too. Ask-only reads stay with the lead.
        if !allowed_read(rules, "read_file", path)
            || rules.evaluate(name, path).is_some_and(|m| m.effect == Effect::Deny)
            || (name != "read_file" && rules.evaluate("apply_patch", path).is_some_and(|m| m.effect == Effect::Deny))
        {
            return Err(format!("Project permissions restrict access to {path}."));
        }
        let mut local = ctx.clone();
        if !owned {
            Tree::check_assignment(&self.project, &[path.to_string()]).await?;
            local.cwd = self.project.clone();
        }
        let before = input(&local.cwd, path).await?;
        if before.is_none() && name != "write_file" {
            return Err(format!("{path} is unavailable. Only write_file can create a new assigned file."));
        }
        if ctx.cancel.is_cancelled() {
            return Err("The worker was stopped.".into());
        }
        let prepared = tools::prepare(name, &args, &local)?;
        if !matches!(prepared.access, Access::Read | Access::Write { inside_project: true }) {
            return Err("Outside the project.".into());
        }
        progress(prepared.summary);
        Ok(tools::execute(name, &args, &local).await)
    }
}

/// Keep the patch available for manual review if a previously approved integration fails.
async fn conflict(changes: &Changes, reason: String) -> String {
    let dir = crate::settings::home_dir().join("worktrees").join("patches");
    let path = dir.join(format!("{}.patch", uuid::Uuid::new_v4().simple()));
    let save = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(&path, &changes.patch).await
    }
    .await;
    match save {
        Ok(()) => format!("{reason} The proposed patch is saved at {}.", path.display()),
        Err(e) => format!("{reason} Could not save the proposed patch: {e}."),
    }
}

/// The worktree diff is untrusted input. Check it against the actual project and the
/// original assignment, including when LS Code started in a subdirectory.
async fn proposed(tree: &Tree, project: &Path, files: &[String]) -> Result<(Changes, Vec<String>), String> {
    validate_assignments(&[files.to_vec()])?;
    let originals = tree.originals.as_ref().ok_or("Missing the assignment snapshot.")?;
    if files.len() != originals.len() || files.iter().any(|f| !originals.contains_key(f)) {
        return Err("The assignment changed. Nothing was applied.".into());
    }
    for file in files {
        if input(&tree.cwd, file).await?.is_none() && originals[file].is_some() {
            return Err(format!("The worker removed {file}. Only edits and new files are permitted."));
        }
    }
    let normalize = |p: &Path| -> String {
        let mut cur = p.to_path_buf();
        let mut tail = Vec::new();
        while !cur.exists() {
            let Some(name) = cur.file_name() else { break };
            tail.push(name.to_os_string());
            if !cur.pop() {
                break;
            }
        }
        let mut resolved = std::fs::canonicalize(&cur).unwrap_or(cur);
        for part in tail.into_iter().rev() {
            resolved.push(part);
        }
        let s = resolved.to_string_lossy().replace('\\', "/");
        let s = s.strip_prefix("//?/").unwrap_or(&s).to_string();
        if cfg!(windows) { s.to_ascii_lowercase() } else { s }
    };
    let changes = tree.changes().await?;
    let mut changed = Vec::new();
    for path in tree.project_paths(&changes) {
        let want = normalize(&path);
        let Some(file) = files.iter().find(|file| normalize(&project.join(file)) == want) else {
            return Err(format!("The patch includes an unassigned file: {}.", path.display()));
        };
        changed.push(file.clone());
    }
    Ok((changes, changed))
}

async fn unchanged(tree: &Tree, project: &Path, changed: &[String]) -> Result<(), String> {
    let originals = tree.originals.as_ref().ok_or("Missing the assignment snapshot.")?;
    Tree::check_assignment(project, changed).await?;
    for file in changed {
        if input(project, file).await? != originals[file] {
            return Err(format!("{file} changed while the worker was running. Nothing was applied."));
        }
    }
    Ok(())
}

/// A rule may restrict a specific operation or the entire patch. Do not treat a
/// partial allow as consent to every file, or a prior allow as overriding a new deny.
fn patch_rules(rules: &RuleSet, changed: &[String]) -> Result<Option<Effect>, String> {
    let mut ask = false;
    let mut all_allowed = !changed.is_empty();
    for file in changed {
        if !allowed_read(rules, "read_file", file) {
            return Err(format!("Read permission changed for {file}. No patch was applied."));
        }
        let mut allowed = false;
        for tool in ["apply_patch", "write_file", "edit_file"] {
            if let Some(m) = rules.evaluate(tool, file) {
                match m.effect {
                    Effect::Deny => return Err(format!("Blocked by {} permission rule for {file}.", m.source)),
                    Effect::Ask => ask = true,
                    Effect::Allow => allowed |= tool == "apply_patch",
                }
            }
        }
        all_allowed &= allowed;
    }
    Ok(if ask { Some(Effect::Ask) } else { all_allowed.then_some(Effect::Allow) })
}

fn current_policy(project: &Path, session: &RuleSet, changed: &[String]) -> Result<Option<Effect>, String> {
    let (disk, warnings) = RuleSet::load_checked(project);
    if !warnings.is_empty() {
        return Err("Cannot verify current permission rules for this patch.".into());
    }
    let policy = [patch_rules(session, changed)?, patch_rules(&disk, changed)?];
    Ok(if policy.contains(&Some(Effect::Ask)) { Some(Effect::Ask) } else { policy.iter().all(|e| *e == Some(Effect::Allow)).then_some(Effect::Allow) })
}

impl Engine {
    pub(super) async fn apply_collab_tree(&mut self, tree: &Tree, files: &[String], cancel: &CancellationToken, revision: bool) -> Result<String, String> {
        let project = tools::canonical_or_ancestor(&self.cwd);
        let access = Access::Write { inside_project: true };
        let gate = self.gate(&access, &Value::Null);
        if let Gate::Refuse(why) = gate {
            return Err(why);
        }
        if cancel.is_cancelled() {
            return Err("Stopped before applying the worker's changes.".into());
        }
        let (changes, changed) = proposed(tree, &project, files).await?;
        // A revision may confirm an already applied change. It need not
        // manufacture an extra diff or request a second approval in that case.
        if revision && changed.is_empty() && changes.patch.is_empty() {
            return Ok("No additional changes proposed.".into());
        }
        if changed.is_empty() || changes.patch.is_empty() {
            return Err("The worker produced no file changes.".into());
        }
        let policy = current_policy(&project, &self.rules, &changed)?;
        let ask = policy == Some(Effect::Ask) || (matches!(gate, Gate::Ask) && policy != Some(Effect::Allow));
        let danger = if guard_holds(self.settings.guard_off, self.mode) { changed.iter().find_map(|f| crate::guard::file(&project.join(f))) } else { None };
        let diff = String::from_utf8_lossy(&changes.patch);
        let args = json!({"patch": &*diff});
        if self.plugins.active_count() > 0 {
            match self.plugins.run_before_tool(&self.cwd, "apply_patch", &args, cancel).await {
                crate::plugins::BeforeToolDecision::Allow => {}
                crate::plugins::BeforeToolDecision::Block(why) => return Err(why),
                crate::plugins::BeforeToolDecision::Modify(_) => return Err("A plugin requested a different patch. The lead must review this change.".into()),
            }
        }
        let summary = format!("Apply worker changes to {} (+{} -{})", changed.join(", "), changes.added, changes.removed);
        let mut remember = false;
        let requested = ask || danger.is_some();
        if requested {
            if self.plugins.active_count() > 0 {
                if let Some(why) = self.plugins.run_on_permission(&self.cwd, "apply_patch", &summary, cancel).await {
                    return Err(why);
                }
            }
            let id = self.next_permission_id;
            self.next_permission_id += 1;
            let title = match &danger {
                Some(reason) => format!("{summary}  ·  Careful: {reason}"),
                None => summary.clone(),
            };
            self.emit(Event::PermissionNeeded {
                id,
                summary: title,
                detail: Some(tools::clip_middle(&diff, 12_000)),
                access: access.clone(),
                call: None,
                guarded: danger.is_some(),
            });
            let decision = if policy == Some(Effect::Ask) || danger.is_some() { self.wait_decision(id, cancel).await } else { self.wait_gate(id, cancel).await };
            match decision {
                Decision::Deny if cancel.is_cancelled() => {
                    self.emit(Event::PermissionOver { id });
                    return Err("Stopped before applying the worker's changes.".into());
                }
                Decision::Deny => return Err("The worker patch was declined. Do not reapply it.".into()),
                Decision::Always if danger.is_none() && policy != Some(Effect::Ask) => remember = true,
                _ => {}
            }
        }
        if cancel.is_cancelled() {
            return Err("Stopped before applying the worker's changes.".into());
        }
        let paths = changed.iter().map(|f| tools::resolve(&self.cwd, f)).collect::<Vec<_>>();
        let hooks = crate::hooks::Hooks::load()?;
        // Never run edit hooks against a stale file. Re-check both permissions and
        // exact original bytes after a hook or an approval dialog took time.
        let mut before_hook = !hooks.before_edit.is_empty();
        loop {
            if let Err(reason) = unchanged(tree, &project, &changed).await {
                return Err(conflict(&changes, reason).await);
            }
            self.pump();
            if cancel.is_cancelled() {
                return Err("Stopped before applying the worker's changes.".into());
            }
            let gate = self.gate(&access, &args);
            if let Gate::Refuse(why) = gate {
                return Err(why);
            }
            let current = current_policy(&project, &self.rules, &changed)?;
            if (current == Some(Effect::Ask) && policy != Some(Effect::Ask))
                || (!requested && matches!(gate, Gate::Ask) && current != Some(Effect::Allow))
                || (danger.is_none() && guard_holds(self.settings.guard_off, self.mode) && paths.iter().any(|p| crate::guard::file(p).is_some()))
            {
                return Err("Permission settings changed. The lead must ask before applying this patch.".into());
            }
            if !before_hook {
                break;
            }
            before_hook = false;
            for path in &paths {
                crate::hooks::before_edit(&hooks, &self.cwd, path, cancel).await?;
            }
        }
        if cancel.is_cancelled() {
            return Err("Stopped before applying the worker's changes.".into());
        }
        // Snapshot pre-edit LSP diagnostics before modifying project files so new errors introduced
        // by this worker patch can be separated from pre-existing ones.
        self.lsp.baseline(&self.cwd, paths.iter().cloned()).await;
        if let Err(reason) = tree.apply(&changes).await {
            return Err(conflict(&changes, reason).await);
        }
        self.allow_edits |= remember;
        // The exact preimages are already available. Do not create a checkpoint until
        // the patch succeeds, since rewinding a rejected patch could undo a user's edit.
        if let (Some(cp), Some(originals)) = (self.checkpoints.last_mut(), &tree.originals) {
            for (file, path) in changed.iter().zip(&paths) {
                cp.files.entry(path.clone()).or_insert_with(|| originals[file].clone());
                cp.after.insert(path.clone(), std::fs::read(path).ok());
            }
        }
        self.persist_journal();
        self.emit_checkpoints();
        let mut diag_notes = Vec::new();
        for (file, path) in changed.iter().zip(&paths) {
            self.invalidate_read_cache_path(path);
            self.ledger.note("edit_file", &json!({"path": file}), true);
            if !self.turn_edited_files.contains(file) {
                self.turn_edited_files.push(file.clone());
            }
            if let Some(problem) = crate::hooks::after_edit(&hooks, &self.cwd, path, cancel).await {
                self.emit(Event::Notice(problem));
            }
            if diag_notes.len() < 4 {
                if let Some(diag) = self.lsp.post_edit_diagnostics(&self.cwd, path).await {
                    diag_notes.push(diag);
                }
            }
        }
        let mut result = format!("Applied {} (+{} -{}). The lead must check the combined changes.", changed.join(", "), changes.added, changes.removed);
        for d in diag_notes {
            result.push_str(&d);
        }
        if self.plugins.active_count() > 0 {
            self.plugins.run_on_file_edit(&self.cwd, "apply_patch", &paths, cancel).await;
            if let Some(note) = self.plugins.run_after_tool(&self.cwd, "apply_patch", &args, true, &result, cancel).await {
                self.emit(Event::Notice(note));
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::Quiet;
    use std::fs;

    struct Workspace(PathBuf);

    impl Workspace {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("lscode-collab-{}", uuid::Uuid::new_v4().simple()));
            fs::create_dir_all(dir.join("project/src")).unwrap();
            crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.join("home")));
            Self(dir)
        }

        fn project(&self) -> PathBuf {
            self.0.join("project")
        }

        fn git(&self, args: &[&str]) -> String {
            let output = std::process::Command::new("git").quiet().args(args).current_dir(self.project()).output().unwrap();
            assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).unwrap()
        }

        fn repository(&self) {
            self.git(&["init", "-q"]);
            self.git(&["config", "user.email", "test@example.org"]);
            self.git(&["config", "user.name", "Test"]);
            self.git(&["config", "core.autocrlf", "false"]);
            self.git(&["config", "commit.gpgsign", "false"]);
            fs::write(self.project().join(".gitignore"), "ignored.txt\n").unwrap();
            fs::write(self.project().join("src/a.rs"), "initial\n").unwrap();
            self.git(&["add", "-A"]);
            self.git(&["commit", "-qm", "initial"]);
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git_available() -> bool {
        std::process::Command::new("git").quiet().arg("--version").output().is_ok()
    }

    fn context(cwd: PathBuf) -> ToolContext {
        ToolContext {
            cwd,
            api: Api::new_with_base("http://127.0.0.1:1".into(), None),
            cancel: CancellationToken::new(),
            jobs: crate::background::Jobs::default(),
            proxy: crate::settings::ProxyMode::Off,
            progress: None,
        }
    }

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall { id: "test".into(), name: name.into(), arguments: args.to_string() }
    }

    #[test]
    fn assignments_are_disjoint_and_literal() {
        assert!(validate_assignments(&[vec![], vec!["file name.txt".into()], vec!["src/[id]/index.ts".into()]]).is_ok());
        for path in [
            "",
            "../a",
            "./foo",
            "E:/work",
            "/foo",
            "src\\a",
            "foo//bar",
            ".git/config",
            "src/.env.local",
            "key.pem",
            "src/../foo",
            "con.txt",
            "file:stream",
            "src/*",
            "foo.",
        ] {
            assert!(validate_assignments(&[vec![path.to_owned()]]).is_err(), "{path}");
        }
        for other in ["A", "a", "a/x"] {
            assert!(validate_assignments(&[vec!["a".into()], vec![other.into()]]).is_err());
        }
    }

    #[test]
    fn approval_rules_cover_every_file_and_recheck_changes_on_disk() {
        let w = Workspace::new();
        let root = w.project();
        let files = vec!["src/a.rs".into(), "src/b.rs".into()];
        let rule = |tool: &str, pattern: &str, effect| crate::rules::Rule { tool: tool.into(), pattern: pattern.into(), effect, note: None };
        let partial = RuleSet::from_parts(vec![rule("apply_patch", "src/a.rs", Effect::Allow)], vec![]);
        assert_eq!(patch_rules(&partial, &files).unwrap(), None);
        let all = RuleSet::from_parts(vec![rule("apply_patch", "src/*", Effect::Allow)], vec![]);
        assert_eq!(patch_rules(&all, &files).unwrap(), Some(Effect::Allow));
        let path = crate::rules::project_path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec(&[rule("edit", "src/b.rs", Effect::Ask)]).unwrap()).unwrap();
        assert_eq!(current_policy(&root, &all, &files).unwrap(), Some(Effect::Ask));
        fs::write(&path, serde_json::to_vec(&[rule("write_file", "src/b.rs", Effect::Deny)]).unwrap()).unwrap();
        assert!(current_policy(&root, &all, &files).is_err());
        fs::write(&path, "invalid configuration").unwrap();
        assert!(current_policy(&root, &all, &files).is_err());
    }

    #[tokio::test]
    async fn project_instructions_exclude_global_ancestor_local_and_restricted_sources() {
        let w = Workspace::new();
        let project = w.project();
        fs::create_dir_all(w.0.join("home")).unwrap();
        fs::create_dir_all(project.join(".lscode")).unwrap();
        for path in [w.0.join("home/AGENTS.md"), w.0.join("AGENTS.md"), project.join(".lscode/AGENTS.md"), project.join("LSCODE.local.md")] {
            fs::write(path, "personal notes").unwrap();
        }
        fs::write(project.join("AGENTS.md"), "public conventions").unwrap();
        fs::write(project.join("AGENTS.override.md"), "API_KEY=mocksecretvalue123456789\n").unwrap();
        fs::write(project.join("CLAUDE.md"), "denied conventions").unwrap();
        fs::write(project.join("LSCODE.md"), "ask conventions").unwrap();
        fs::write(project.join("GEMINI.md"), "ignored conventions").unwrap();
        fs::write(project.join(".gitignore"), "GEMINI.md\n").unwrap();
        let rule = |pattern: &str, effect| crate::rules::Rule { tool: "read_file".into(), pattern: pattern.into(), effect, note: None };
        let rules = RuleSet::from_parts(vec![rule("CLAUDE.md", Effect::Deny), rule("LSCODE.md", Effect::Ask)], vec![]);
        let instructions = project_instructions(&project, &rules).await;
        assert!(instructions.contains("public conventions"), "{instructions}");
        for omitted in ["personal", "mocksecret", "denied", "ask conventions", "ignored"] {
            assert!(!instructions.contains(omitted), "{instructions}");
        }
    }

    #[tokio::test]
    async fn mentions_share_only_allowed_slices_and_directory_names() {
        let w = Workspace::new();
        let project = w.project();
        fs::write(project.join("src/one file.txt"), "private line\nchosen line\nother line\n").unwrap();
        fs::write(project.join("src/blocked.txt"), "blocked bytes").unwrap();
        fs::write(project.join("src/ask.txt"), "ask bytes").unwrap();
        fs::write(project.join("src/ignored.txt"), "ignored bytes").unwrap();
        fs::write(project.join("src/.gitignore"), "ignored.txt\n").unwrap();
        fs::write(project.join("src/other.txt"), "list names only").unwrap();
        fs::write(project.join("git"), "literal git file").unwrap();
        fs::write(project.join("asset.pdf"), "media bytes").unwrap();
        fs::write(project.join(".env"), "hidden bytes").unwrap();
        let rule = |pattern: &str, effect| crate::rules::Rule { tool: "read_file".into(), pattern: pattern.into(), effect, note: None };
        let rules = RuleSet::from_parts(vec![rule("src/blocked.txt", Effect::Deny), rule("src/ask.txt", Effect::Ask)], vec![]);
        let text = r#"@missing1 @missing2 @missing3 @missing4 @missing5 @.env @git @asset.pdf @src/blocked.txt @src/ask.txt @src/ignored.txt @"src/one file.txt:2-2" @"src/one file.txt:2-2" @src/"#;
        let excerpts = mentioned_files(&project, text, &rules).await;
        assert_eq!(excerpts.matches("chosen line").count(), 1, "{excerpts}");
        assert!(excerpts.contains("src/other.txt"), "{excerpts}");
        for omitted in ["private line", "other line", "blocked", "ask.txt", "ignored", "list names only", "literal git", "media bytes", "hidden bytes"] {
            assert!(!excerpts.contains(omitted), "{omitted}: {excerpts}");
        }
        let ctx = context(project);
        for tool in ["read_file", "grep"] {
            let out = read(&call(tool, json!({"path":"src/ignored.txt","pattern":"ignored"})), &ctx, &rules, &|_| {}).await;
            assert!(!out.ok, "{}", out.content);
        }
    }

    #[tokio::test]
    async fn an_unavailable_assignment_cannot_revive_a_staged_deletion() {
        if !git_available() {
            return;
        }
        let w = Workspace::new();
        w.repository();
        let project = w.project();
        fs::remove_file(project.join("src/a.rs")).unwrap();
        w.git(&["add", "-A"]);
        fs::write(project.join("src/a.rs"), "new local version\n").unwrap();
        let before = w.git(&["status", "--porcelain"]);
        assert!(prepare(&project, &["src/a.rs".into()]).await.is_err());
        assert_eq!(before, w.git(&["status", "--porcelain"]));
        assert_eq!(fs::read_to_string(project.join("src/a.rs")).unwrap(), "new local version\n");
        assert_eq!(w.git(&["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    }

    #[tokio::test]
    async fn participant_search_checks_files_and_links_not_just_the_root() {
        let w = Workspace::new();
        let dir = w.project();
        fs::write(dir.join("src/yes.rs"), "fn find_this_visible() {}\n").unwrap();
        fs::write(dir.join("config.txt"), "API_KEY=mocksecretvalue123456789\n").unwrap();
        fs::write(dir.join("multi.txt"), "-----BEGIN RSA PRIVATE KEY-----\nmocksecretbytes\n-----END RSA PRIVATE KEY-----\n").unwrap();
        fs::write(dir.join("src/no.rs"), "fn find_this_denied() {}\n").unwrap();
        fs::write(dir.join("ask.rs"), "fn find_this_ask() {}\n").unwrap();
        fs::write(dir.join(".private"), "find_this_hidden").unwrap();
        fs::write(w.0.join("outside.rs"), "find_this_outside").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(w.0.join("outside.rs"), dir.join("linked.rs")).unwrap();
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_file(w.0.join("outside.rs"), dir.join("linked.rs"));
        let ctx = context(dir);
        let rule = |pattern: &str, effect| crate::rules::Rule { tool: "read_file".into(), pattern: pattern.into(), effect, note: None };
        let rules = RuleSet::from_parts(vec![rule("src/no.rs", Effect::Deny), rule("ask.rs", Effect::Ask)], vec![]);
        let out = read(&call("read_file", json!({"path":"multi.txt", "offset":2, "limit":1})), &ctx, &rules, &|_| {}).await;
        assert!(!out.content.contains("mocksecret"), "{}", out.content);
        for path in ["../outside.rs", "linked.rs", ".private", "src/no.rs", "ask.rs"] {
            let out = read(&call("read_file", json!({"path":path})), &ctx, &rules, &|_| {}).await;
            assert!(!out.ok, "{path}: {}", out.content);
        }
        let out = read(&call("grep", json!({"pattern":"find_this"})), &ctx, &rules, &|_| {}).await;
        assert!(out.ok && out.content.contains("find_this_visible"), "{}", out.content);
        assert_eq!(out.content.matches("find_this").count(), 1, "{}", out.content);
        for path in [".", "config.txt"] {
            let out = read(&call("grep", json!({"pattern":"API_KEY","path":path})), &ctx, &rules, &|_| {}).await;
            assert!(out.ok && out.content.contains(crate::secrets::HIDDEN) && !out.content.contains("mocksecret"), "{}", out.content);
        }
        for (name, args) in [("list_dir", json!({})), ("glob", json!({"pattern":"*"})), ("repo_map", json!({}))] {
            let out = read(&call(name, args), &ctx, &rules, &|_| {}).await;
            assert!(out.ok && !["ask.rs", "no.rs", ".private", "linked.rs"].iter().any(|p| out.content.contains(p)), "{name}: {}", out.content);
        }
    }

    #[tokio::test]
    async fn git_workers_use_dirty_files_and_apply_disjoint_changes_without_touching_the_index() {
        if !git_available() {
            return;
        }
        let w = Workspace::new();
        w.repository();
        let project = w.project().join("src");
        fs::write(project.join("a.rs"), "staged\n").unwrap();
        w.git(&["add", "src/a.rs"]);
        fs::write(project.join("a.rs"), "staged\ndirty\n").unwrap();
        fs::write(project.join("b.rs"), "untracked\n").unwrap();
        fs::write(project.join("ignored.txt"), "private\n").unwrap();
        fs::write(project.join("x.rs"), "API_KEY=mocksecretvalue123456789\n").unwrap();
        for bad in ["x.rs", "ignored.txt", ".env"] {
            assert!(prepare(&project, &[bad.into()]).await.is_err(), "{bad}");
        }
        let first = vec!["a.rs".into(), "folder/new.rs".into()];
        let second = vec!["b.rs".into()];
        let (left, right) = tokio::join!(prepare(&project, &first), prepare(&project, &second));
        let (one, scope) = left.unwrap();
        let (two, _) = right.unwrap();
        assert_eq!(fs::read_to_string(one.cwd.join("a.rs")).unwrap(), "staged\ndirty\n");
        assert_eq!(fs::read_to_string(two.cwd.join("b.rs")).unwrap(), "untracked\n");
        for other in ["ignored.txt", "x.rs", "b.rs"] {
            assert!(!one.cwd.join(other).exists());
        }
        let ctx = context(one.cwd.clone());
        let rules = RuleSet::default();
        for name in ["shell", "apply_patch", "multi_edit", "delegate"] {
            let out = scope.execute(&call(name, json!({})), &ctx, &rules, &|_| {}).await;
            assert!(!out.ok, "{name}");
        }
        for path in ["b.rs", "../escape", "folder/../a.rs", ".git/config"] {
            let req = call("write_file", json!({"path":path, "content":"unassigned"}));
            assert!(!scope.execute(&req, &ctx, &rules, &|_| {}).await.ok);
        }
        let req = call("edit_file", json!({"path":"a.rs","old_string":"dirty","new_string":"integrated"}));
        let edited = scope.execute(&req, &ctx, &rules, &|_| {}).await;
        assert!(edited.ok, "{}", edited.content);
        let req = call("write_file", json!({"path":"folder/new.rs","content":"new\n"}));
        assert!(scope.execute(&req, &ctx, &rules, &|_| {}).await.ok);
        fs::write(two.cwd.join("b.rs"), "untracked\nalso edited\n").unwrap();
        assert_eq!(fs::read_to_string(project.join("a.rs")).unwrap(), "staged\ndirty\n");
        let (patch, paths) = proposed(&one, &project, &first).await.unwrap();
        unchanged(&one, &project, &paths).await.unwrap();
        one.apply(&patch).await.unwrap();
        let (patch, paths) = proposed(&two, &project, &second).await.unwrap();
        unchanged(&two, &project, &paths).await.unwrap();
        two.apply(&patch).await.unwrap();
        assert_eq!(w.git(&["show", ":src/a.rs"]), "staged\n");
        assert_eq!(fs::read_to_string(project.join("a.rs")).unwrap(), "staged\nintegrated\n");
        assert_eq!(fs::read_to_string(project.join("folder/new.rs")).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(project.join("b.rs")).unwrap(), "untracked\nalso edited\n");
        one.remove_scoped().await.unwrap();
        two.remove_scoped().await.unwrap();
        assert!(!one.cwd.exists() && !two.cwd.exists());
        assert_eq!(w.git(&["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    }

    #[tokio::test]
    async fn a_newly_occupied_path_blocks_the_entire_patch() {
        if !git_available() {
            return;
        }
        let w = Workspace::new();
        w.repository();
        let project = w.project();
        let files = vec!["src/a.rs".into(), "src/z.rs".into()];
        let (tree, _) = prepare(&project, &files).await.unwrap();
        fs::write(tree.cwd.join("src/a.rs"), "edited by worker\n").unwrap();
        fs::write(tree.cwd.join("src/z.rs"), "created by worker\n").unwrap();
        let (change, paths) = proposed(&tree, &project, &files).await.unwrap();
        assert_eq!(paths.len(), 2);
        unchanged(&tree, &project, &paths).await.unwrap();
        fs::write(project.join("src/z.rs"), "created by user\n").unwrap();
        assert!(unchanged(&tree, &project, &paths).await.is_err());
        // Also exercise Git's atomic preflight if the conflict appears after our own check.
        assert!(tree.apply(&change).await.is_err());
        assert_eq!(fs::read_to_string(project.join("src/a.rs")).unwrap(), "initial\n");
        assert_eq!(fs::read_to_string(project.join("src/z.rs")).unwrap(), "created by user\n");
        assert!(w.git(&["diff", "--cached", "--name-only"]).is_empty());
        tree.remove_scoped().await.unwrap();
    }

    #[tokio::test]
    async fn conflict_preserves_the_users_file_and_an_approved_patch() {
        if !git_available() {
            return;
        }
        let w = Workspace::new();
        let project = w.project();
        let files = vec!["src/a.rs".into()];
        assert!(prepare(&project, &files).await.is_err());
        w.repository();
        let (tree, _) = prepare(&project, &files).await.unwrap();
        fs::write(tree.cwd.join("src/a.rs"), "by worker\n").unwrap();
        let (change, paths) = proposed(&tree, &project, &files).await.unwrap();
        fs::write(project.join("src/a.rs"), "by user\n").unwrap();
        let reason = unchanged(&tree, &project, &paths).await.unwrap_err();
        assert!(conflict(&change, reason).await.contains("saved"));
        let saved = fs::read_dir(w.0.join("home/worktrees/patches")).unwrap().next().unwrap().unwrap().path();
        assert_eq!(fs::read(saved).unwrap(), change.patch);
        assert_eq!(fs::read_to_string(project.join("src/a.rs")).unwrap(), "by user\n");
        fs::write(tree.cwd.join("oops.txt"), "accidental edit\n").unwrap();
        assert!(proposed(&tree, &project, &files).await.is_err());
        tree.remove_scoped().await.unwrap();
    }
}
