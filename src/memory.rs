//! Memory: persistent curated knowledge LS Code keeps between sessions, backed by
//! human-editable Markdown files AND a persistent BM25 full-text inverted index.
//!
//! Three plain-text Markdown files, one line per fact:
//! - `<project>/.lscode/memory.md` — architecture, build/test commands, conventions, and decisions for this project
//! - `~/.lscode/memory.md` — cross-project facts and global workspace notes
//! - `~/.lscode/USER.md` — persistent user profile (preferred stack, coding style, communication style, environment)
//!
//! Alongside each Markdown file sits an automatically synchronized sidecar index
//! (`memory.idx.json` / `USER.idx.json`) holding a pre-tokenized BM25 inverted index plus
//! structured metadata (`tags`, `importance`, `created_at`, `updated_at`, `access_count`,
//! `last_accessed_at`). Manual edits to the Markdown files are detected via `(mtime, size)`
//! stamps and reindexed automatically while preserving metadata for unchanged facts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::settings::home_dir;

const MAX_FACT_CHARS: usize = 300;
const MAX_FACTS: usize = 200;
const MAX_PROMPT_CHARS: usize = 7000;
const INDEX_VERSION: u32 = 2;
const BM25_K1: f64 = 1.5;
const BM25_B: f64 = 0.75;
const BM25_DELTA: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project,
    Personal,
    UserProfile,
}

impl Scope {
    pub fn from_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "user" | "profile" | "user_profile" | "user.md" => Scope::UserProfile,
            "personal" | "global" | "me" => Scope::Personal,
            _ => Scope::Project,
        }
    }

    pub fn parse_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "project" | "repo" | "workspace" => Some(Scope::Project),
            "personal" | "global" | "me" => Some(Scope::Personal),
            "user" | "profile" | "user_profile" | "user.md" => Some(Scope::UserProfile),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Personal => "personal",
            Scope::UserProfile => "user profile",
        }
    }

    pub fn api_name(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Personal => "personal",
            Scope::UserProfile => "user",
        }
    }
}

fn default_importance() -> u8 {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedFact {
    pub number: usize,
    pub text: String,
    #[serde(default)]
    pub doc_len: u32,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_importance")]
    pub importance: u8,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub access_count: u32,
    #[serde(default)]
    pub last_accessed_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ScopeIndex {
    version: u32,
    /// `(mtime_secs, mtime_nanos, byte_len)` of the Markdown file when indexed.
    source_stamp: (u64, u32, u64),
    avg_doc_len: f64,
    docs: Vec<IndexedFact>,
    /// Inverted index: normalized term -> `Vec<(doc_idx, term_freq)>`.
    inverted: BTreeMap<String, Vec<(usize, u32)>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryHit {
    pub scope: Scope,
    pub number: usize,
    pub text: String,
    pub tags: Vec<String>,
    pub importance: u8,
    pub score: f64,
    pub access_count: u32,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryStats {
    pub project_count: usize,
    pub personal_count: usize,
    pub user_count: usize,
    pub total_facts: usize,
    pub indexed_terms: usize,
    pub tagged_facts: usize,
    pub top_tags: Vec<(String, usize)>,
}

fn now_epoch() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn path(scope: Scope, cwd: &Path) -> PathBuf {
    match scope {
        Scope::Project => cwd.join(".lscode").join("memory.md"),
        Scope::Personal => home_dir().join("memory.md"),
        Scope::UserProfile => home_dir().join("USER.md"),
    }
}

pub fn index_path(scope: Scope, cwd: &Path) -> PathBuf {
    match scope {
        Scope::Project => cwd.join(".lscode").join("memory.idx.json"),
        Scope::Personal => home_dir().join("memory.idx.json"),
        Scope::UserProfile => home_dir().join("USER.idx.json"),
    }
}

fn file_stamp(p: &Path) -> (u64, u32, u64) {
    let Ok(meta) = std::fs::metadata(p) else {
        return (0, 0, 0);
    };
    let (secs, nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    (secs, nanos, meta.len())
}

fn write_atomic_str(p: &Path, content: &str) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("memory");
    let tmp = p.with_file_name(format!(".{fname}.{}.{stamp}.tmp", std::process::id()));
    if std::fs::write(&tmp, content).is_ok() {
        if std::fs::rename(&tmp, p).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(p, content).map_err(|e| format!("Could not write {}: {e}", p.display()))
}

fn cache() -> &'static Mutex<HashMap<PathBuf, ScopeIndex>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ScopeIndex>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalize_tag(raw: &str) -> Option<String> {
    let t = raw.trim().trim_start_matches('#').to_ascii_lowercase();
    let cleaned: String = t.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).take(32).collect();
    if cleaned.len() >= 2 { Some(cleaned) } else { None }
}

fn extract_inline_tags(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for word in text.split_whitespace() {
        if let Some(rest) = word.strip_prefix('#') {
            let trimmed = rest.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
            if let Some(tag) = normalize_tag(trimmed) {
                if !out.contains(&tag) {
                    out.push(tag);
                }
            }
        }
    }
    out
}

fn merge_tags(text: &str, explicit: &[String]) -> Vec<String> {
    let mut tags = extract_inline_tags(text);
    for raw in explicit {
        if let Some(t) = normalize_tag(raw) {
            if !tags.contains(&t) {
                tags.push(t);
            }
        }
    }
    tags.truncate(16);
    tags
}

/// Splits `camelCase`, `PascalCase`, and letter-digit boundaries BEFORE lowercasing, splits
/// `snake_case`/`kebab-case`, applies light stemming on both full terms and subparts, and
/// deduplicates expansions per source word so term frequencies are never artificially inflated.
fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if cur.is_empty() {
            return;
        }
        let raw = std::mem::take(cur);
        let mut emitted: Vec<String> = Vec::new();
        let mut push_once = |tok: String| {
            if tok.len() >= 2 && !emitted.contains(&tok) {
                emitted.push(tok);
            }
        };
        let low = raw.to_ascii_lowercase();
        push_once(low.clone());
        if let Some(stem) = light_stem(&low) {
            if stem.len() >= 3 {
                push_once(stem);
            }
        }
        // Split hyphen/underscore segments AND camelCase/digit transitions inside each segment.
        for seg in raw.split(['-', '_']) {
            if seg.len() < 2 {
                continue;
            }
            let seg_low = seg.to_ascii_lowercase();
            push_once(seg_low.clone());
            if let Some(stem) = light_stem(&seg_low) {
                if stem.len() >= 3 {
                    push_once(stem);
                }
            }
            let chars: Vec<char> = seg.chars().collect();
            let mut start = 0usize;
            for i in 1..chars.len() {
                let prev = chars[i - 1];
                let ch = chars[i];
                let next_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
                let boundary = (prev.is_lowercase() && ch.is_uppercase())
                    || (prev.is_uppercase() && ch.is_uppercase() && next_lower)
                    || (prev.is_ascii_alphabetic() && ch.is_ascii_digit())
                    || (prev.is_ascii_digit() && ch.is_ascii_alphabetic());
                if boundary {
                    let piece: String = chars[start..i].iter().collect::<String>().to_ascii_lowercase();
                    push_once(piece.clone());
                    if let Some(stem) = light_stem(&piece) {
                        if stem.len() >= 3 {
                            push_once(stem);
                        }
                    }
                    start = i;
                }
            }
            if start > 0 {
                let tail: String = chars[start..].iter().collect::<String>().to_ascii_lowercase();
                push_once(tail.clone());
                if let Some(stem) = light_stem(&tail) {
                    if stem.len() >= 3 {
                        push_once(stem);
                    }
                }
            }
        }
        out.extend(emitted);
    };
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            cur.push(ch);
        } else {
            flush(&mut cur, &mut tokens);
        }
    }
    flush(&mut cur, &mut tokens);
    tokens
}

fn light_stem(word: &str) -> Option<String> {
    if word.len() < 5 || !word.is_ascii() {
        return None;
    }
    for suffix in ["ings", "ing", "ies", "ed", "es", "s"] {
        if let Some(base) = word.strip_suffix(suffix) {
            if base.len() >= 3 {
                return Some(if suffix == "ies" { format!("{base}y") } else { base.to_string() });
            }
        }
    }
    None
}

fn rebuild_inverted(index: &mut ScopeIndex) {
    index.version = INDEX_VERSION;
    index.inverted.clear();
    let mut total_len = 0usize;
    for (doc_idx, doc) in index.docs.iter_mut().enumerate() {
        doc.number = doc_idx + 1;
        let mut toks = tokenize(&doc.text);
        for t in &doc.tags {
            toks.extend(tokenize(t));
        }
        doc.doc_len = toks.len() as u32;
        total_len += toks.len();
        let mut tf: HashMap<String, u32> = HashMap::new();
        for tok in toks {
            *tf.entry(tok).or_insert(0) += 1;
        }
        for (term, freq) in tf {
            index.inverted.entry(term).or_default().push((doc_idx, freq));
        }
    }
    index.avg_doc_len = if index.docs.is_empty() {
        0.0
    } else {
        total_len as f64 / index.docs.len() as f64
    };
}

fn load_sidecar(idx_path: &Path) -> Option<ScopeIndex> {
    let raw = std::fs::read_to_string(idx_path).ok()?;
    let parsed: ScopeIndex = serde_json::from_str(&raw).ok()?;
    if parsed.version == INDEX_VERSION { Some(parsed) } else { None }
}

fn save_sidecar(idx_path: &Path, idx: &ScopeIndex) {
    if let Ok(json) = serde_json::to_string(idx) {
        let _ = write_atomic_str(idx_path, &json);
    }
}

fn sync_scope_index(scope: Scope, cwd: &Path, force_rebuild: bool) -> ScopeIndex {
    let md_path = path(scope, cwd);
    let idx_path = index_path(scope, cwd);
    let stamp = file_stamp(&md_path);

    if !force_rebuild {
        if let Ok(guard) = cache().lock() {
            if let Some(hit) = guard.get(&md_path) {
                if hit.source_stamp == stamp && hit.version == INDEX_VERSION {
                    return hit.clone();
                }
            }
        }
        if let Some(disk) = load_sidecar(&idx_path) {
            if disk.source_stamp == stamp {
                if let Ok(mut guard) = cache().lock() {
                    guard.insert(md_path, disk.clone());
                }
                return disk;
            }
        }
    }

    // Reconcile current Markdown facts with any previously persisted metadata.
    let prior_docs: HashMap<String, IndexedFact> = load_sidecar(&idx_path)
        .map(|s| s.docs.into_iter().map(|d| (d.text.to_ascii_lowercase(), d)).collect())
        .unwrap_or_default();
    let lines = facts(scope, cwd);
    let now = now_epoch();
    let mut docs = Vec::with_capacity(lines.len());
    for (i, text) in lines.into_iter().enumerate() {
        let key = text.to_ascii_lowercase();
        let entry = if let Some(prev) = prior_docs.get(&key) {
            let mut tags = prev.tags.clone();
            for inline in extract_inline_tags(&text) {
                if !tags.contains(&inline) {
                    tags.push(inline);
                }
            }
            IndexedFact {
                number: i + 1,
                text,
                doc_len: 0,
                tags,
                importance: prev.importance.clamp(1, 5),
                created_at: if prev.created_at > 0 { prev.created_at } else { now },
                updated_at: if prev.updated_at > 0 { prev.updated_at } else { now },
                access_count: prev.access_count,
                last_accessed_at: prev.last_accessed_at,
            }
        } else {
            let tags = extract_inline_tags(&text);
            IndexedFact {
                number: i + 1,
                text,
                doc_len: 0,
                tags,
                importance: default_importance(),
                created_at: now,
                updated_at: now,
                access_count: 0,
                last_accessed_at: 0,
            }
        };
        docs.push(entry);
    }

    let mut idx = ScopeIndex {
        version: INDEX_VERSION,
        source_stamp: stamp,
        avg_doc_len: 0.0,
        docs,
        inverted: BTreeMap::new(),
    };
    rebuild_inverted(&mut idx);
    // Only persist sidecar if the markdown file itself exists (or already had a sidecar).
    if md_path.exists() || idx_path.exists() {
        save_sidecar(&idx_path, &idx);
    }
    if let Ok(mut guard) = cache().lock() {
        guard.insert(md_path, idx.clone());
    }
    idx
}

fn persist_scope_and_index(scope: Scope, cwd: &Path, mut docs: Vec<IndexedFact>) -> Result<(), String> {
    let lines: Vec<String> = docs.iter().map(|d| d.text.clone()).collect();
    save(scope, cwd, &lines)?;
    let md_path = path(scope, cwd);
    let idx_path = index_path(scope, cwd);
    let stamp = file_stamp(&md_path);
    for (i, d) in docs.iter_mut().enumerate() {
        d.number = i + 1;
    }
    let mut idx = ScopeIndex {
        version: INDEX_VERSION,
        source_stamp: stamp,
        avg_doc_len: 0.0,
        docs,
        inverted: BTreeMap::new(),
    };
    rebuild_inverted(&mut idx);
    save_sidecar(&idx_path, &idx);
    if let Ok(mut guard) = cache().lock() {
        guard.insert(md_path, idx);
    }
    Ok(())
}

pub fn facts(scope: Scope, cwd: &Path) -> Vec<String> {
    std::fs::read_to_string(path(scope, cwd))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().trim_start_matches(['-', '*']).trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

fn save(scope: Scope, cwd: &Path, facts: &[String]) -> Result<(), String> {
    let p = path(scope, cwd);
    let header = match scope {
        Scope::UserProfile => "# User Profile\n\n",
        Scope::Personal | Scope::Project => "",
    };
    let body: String = facts.iter().map(|f| format!("- {f}\n")).collect();
    write_atomic_str(&p, &format!("{header}{body}"))
}

fn clean_fact(raw: &str) -> Result<String, String> {
    let fact: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let fact = fact.trim_start_matches(['-', '*']).trim();
    if fact.is_empty() {
        return Err("There is nothing to remember.".to_string());
    }
    Ok(fact.chars().take(MAX_FACT_CHARS).collect())
}

/// Evicts oldest lowest-importance unpinned entries first when a scope exceeds `MAX_FACTS`,
/// ensuring pinned facts (`importance == 5`) are never dropped before lower-importance ones.
fn evict_to_cap(docs: &mut Vec<IndexedFact>) {
    while docs.len() > MAX_FACTS {
        let drop_pos = docs
            .iter()
            .enumerate()
            .min_by_key(|(i, d)| (d.importance, *i))
            .map(|(i, _)| i)
            .unwrap_or(0);
        docs.remove(drop_pos);
    }
}

/// Adds a fact. Returns false when the same fact is already there.
pub fn add(scope: Scope, cwd: &Path, fact: &str) -> Result<bool, String> {
    add_with_meta(scope, cwd, fact, &[], None)
}

/// Adds a fact with optional structured `tags` and `importance` (`1..=5`, default `3`).
/// Returns `false` if an identical fact already exists (still updating its tags/importance if given).
pub fn add_with_meta(scope: Scope, cwd: &Path, fact: &str, tags: &[String], importance: Option<u8>) -> Result<bool, String> {
    let fact = clean_fact(fact)?;
    let mut idx = sync_scope_index(scope, cwd, false);
    let now = now_epoch();
    let merged = merge_tags(&fact, tags);
    if let Some(existing) = idx.docs.iter_mut().find(|d| d.text.eq_ignore_ascii_case(&fact)) {
        let mut changed = false;
        for t in merged {
            if !existing.tags.contains(&t) {
                existing.tags.push(t);
                changed = true;
            }
        }
        if let Some(imp) = importance.map(|v| v.clamp(1, 5)) {
            if existing.importance != imp {
                existing.importance = imp;
                changed = true;
            }
        }
        if changed {
            existing.updated_at = now;
            persist_scope_and_index(scope, cwd, idx.docs)?;
        }
        return Ok(false);
    }
    idx.docs.push(IndexedFact {
        number: idx.docs.len() + 1,
        text: fact,
        doc_len: 0,
        tags: merged,
        importance: importance.map(|v| v.clamp(1, 5)).unwrap_or_else(default_importance),
        created_at: now,
        updated_at: now,
        access_count: 0,
        last_accessed_at: 0,
    });
    evict_to_cap(&mut idx.docs);
    persist_scope_and_index(scope, cwd, idx.docs)?;
    Ok(true)
}

/// Replaces the first fact containing `old_substring` (case-insensitive) with `new_fact`.
/// If no matching fact exists, appends `new_fact` so updates never silently lose information.
#[cfg(test)]
pub fn replace(scope: Scope, cwd: &Path, old_substring: &str, new_fact: &str) -> Result<String, String> {
    replace_with_meta(scope, cwd, old_substring, new_fact, &[], None)
}

/// Same as [`replace`], preserving or updating `tags` and `importance`.
pub fn replace_with_meta(
    scope: Scope,
    cwd: &Path,
    old_substring: &str,
    new_fact: &str,
    tags: &[String],
    importance: Option<u8>,
) -> Result<String, String> {
    let needle = old_substring.trim().to_ascii_lowercase();
    let replacement = clean_fact(new_fact)?;
    let mut idx = sync_scope_index(scope, cwd, false);
    let now = now_epoch();
    if !needle.is_empty() {
        if let Some(pos) = idx.docs.iter().position(|d| d.text.to_ascii_lowercase().contains(&needle)) {
            let prev = idx.docs[pos].text.clone();
            idx.docs[pos].text = replacement.clone();
            if !tags.is_empty() {
                idx.docs[pos].tags = merge_tags(&replacement, tags);
            } else {
                for inline in extract_inline_tags(&replacement) {
                    if !idx.docs[pos].tags.contains(&inline) {
                        idx.docs[pos].tags.push(inline);
                    }
                }
            }
            if let Some(imp) = importance.map(|v| v.clamp(1, 5)) {
                idx.docs[pos].importance = imp;
            }
            idx.docs[pos].updated_at = now;
            persist_scope_and_index(scope, cwd, idx.docs)?;
            return Ok(format!("Updated {} memory: \"{prev}\" → \"{replacement}\"", scope.label()));
        }
    }
    if !idx.docs.iter().any(|d| d.text.eq_ignore_ascii_case(&replacement)) {
        idx.docs.push(IndexedFact {
            number: idx.docs.len() + 1,
            text: replacement.clone(),
            doc_len: 0,
            tags: merge_tags(&replacement, tags),
            importance: importance.map(|v| v.clamp(1, 5)).unwrap_or_else(default_importance),
            created_at: now,
            updated_at: now,
            access_count: 0,
            last_accessed_at: 0,
        });
        evict_to_cap(&mut idx.docs);
        persist_scope_and_index(scope, cwd, idx.docs)?;
    }
    Ok(format!("Saved to {} memory: \"{replacement}\"", scope.label()))
}

/// Replaces the fact at `number` (starting at 1) in place while keeping its tags and importance.
pub fn update_by_number(scope: Scope, cwd: &Path, number: usize, new_fact: &str) -> Result<String, String> {
    let replacement = clean_fact(new_fact)?;
    let mut idx = sync_scope_index(scope, cwd, false);
    if number == 0 || number > idx.docs.len() {
        return Err(format!("There is no fact number {number}."));
    }
    let prev = idx.docs[number - 1].text.clone();
    idx.docs[number - 1].text = replacement.clone();
    for inline in extract_inline_tags(&replacement) {
        if !idx.docs[number - 1].tags.contains(&inline) {
            idx.docs[number - 1].tags.push(inline);
        }
    }
    idx.docs[number - 1].updated_at = now_epoch();
    persist_scope_and_index(scope, cwd, idx.docs)?;
    Ok(format!("Updated {} memory #{number}: \"{prev}\" → \"{replacement}\"", scope.label()))
}

/// Options for automatic memory curation (near-duplicate consolidation and stale-fact pruning).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CurateOptions {
    /// When true, compute changes without modifying memory files or indexes.
    #[serde(default)]
    pub dry_run: bool,
    /// Minimum normalized token Jaccard similarity (0.0..=1.0) to merge two facts (default 0.72).
    #[serde(default)]
    pub min_similarity: Option<f64>,
    /// If set, prune unpinned facts with `importance <= max_prune_importance` and `access_count == 0`
    /// that have not been updated for at least this many days.
    #[serde(default)]
    pub stale_days: Option<u64>,
    /// Highest importance eligible for stale pruning (default 2; pinned importance 5 is never pruned).
    #[serde(default)]
    pub max_prune_importance: Option<u8>,
}

/// Outcome of curating one or more memory tiers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CurateReport {
    pub before: usize,
    pub after: usize,
    pub merged: usize,
    pub pruned: usize,
    pub dry_run: bool,
    pub actions: Vec<String>,
}

fn token_set(text: &str) -> HashSet<String> {
    tokenize(text).into_iter().collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f64;
    let union = (a.len() + b.len()) as f64 - inter;
    inter / union
}

/// Consolidates exact and high-overlap near-duplicate facts within a scope (keeping the higher-importance
/// or richer/newer text while unioning tags and access counts) and optionally prunes stale low-importance entries.
pub fn curate(scope: Scope, cwd: &Path, opts: &CurateOptions) -> Result<CurateReport, String> {
    let mut idx = sync_scope_index(scope, cwd, false);
    let before = idx.docs.len();
    let threshold = opts.min_similarity.unwrap_or(0.72).clamp(0.4, 1.0);
    let now = now_epoch();
    let max_imp = opts.max_prune_importance.unwrap_or(2).min(4);
    let mut merged = 0usize;
    let mut pruned = 0usize;
    let mut actions = Vec::new();
    let mut kept: Vec<(IndexedFact, HashSet<String>)> = Vec::with_capacity(idx.docs.len());

    for doc in idx.docs.drain(..) {
        let low = doc.text.to_ascii_lowercase();
        let toks = token_set(&doc.text);
        if let Some((keeper, ktoks)) = kept.iter_mut().find(|(k, kt)| {
            let klow = k.text.to_ascii_lowercase();
            if klow == low {
                return true;
            }
            if toks.len() >= 3 && kt.len() >= 3 && jaccard(&toks, kt) >= threshold {
                return true;
            }
            // Substring containment when at least 3 meaningful tokens overlap and neither is a pinned status rule.
            toks.len() >= 3
                && kt.len() >= 3
                && (klow.contains(&low) || low.contains(&klow))
                && toks.intersection(kt).count() >= 3
        }) {
            let prefer_new = (doc.importance > keeper.importance)
                || (doc.importance == keeper.importance && doc.text.len() > keeper.text.len())
                || (doc.importance == keeper.importance && doc.text.len() == keeper.text.len() && doc.updated_at > keeper.updated_at);
            let old_text = keeper.text.clone();
            if prefer_new {
                keeper.text = doc.text.clone();
                *ktoks = toks;
            } else {
                ktoks.extend(toks);
            }
            keeper.importance = keeper.importance.max(doc.importance);
            for t in doc.tags {
                if !keeper.tags.contains(&t) {
                    keeper.tags.push(t);
                }
            }
            keeper.tags.truncate(16);
            keeper.access_count = keeper.access_count.saturating_add(doc.access_count);
            keeper.created_at = keeper.created_at.min(doc.created_at);
            keeper.updated_at = keeper.updated_at.max(doc.updated_at).max(now);
            keeper.last_accessed_at = keeper.last_accessed_at.max(doc.last_accessed_at);
            merged += 1;
            actions.push(format!("[{}] merged \"{}\" + \"{}\" → \"{}\"", scope.label(), old_text, doc.text, keeper.text));
        } else {
            kept.push((doc, toks));
        }
    }

    let mut final_docs: Vec<IndexedFact> = Vec::with_capacity(kept.len());
    for (doc, _) in kept {
        let is_stale = opts.stale_days.is_some_and(|days| {
            let cutoff = now.saturating_sub(days.min(365_000).saturating_mul(86_400) as i64);
            let last_seen = doc.updated_at.max(doc.last_accessed_at);
            doc.importance <= max_imp && last_seen > 0 && last_seen <= cutoff
        });
        if is_stale {
            pruned += 1;
            actions.push(format!("[{}] pruned stale (p{}): \"{}\"", scope.label(), doc.importance, doc.text));
        } else {
            final_docs.push(doc);
        }
    }
    let after = final_docs.len();
    if !opts.dry_run && (merged > 0 || pruned > 0) {
        persist_scope_and_index(scope, cwd, final_docs)?;
    }
    Ok(CurateReport { before, after, merged, pruned, dry_run: opts.dry_run, actions })
}

/// Curates all three memory tiers (`project`, `personal`, `user`) and returns an aggregated report.
pub fn curate_all(cwd: &Path, opts: &CurateOptions) -> Result<CurateReport, String> {
    let mut total = CurateReport { dry_run: opts.dry_run, ..Default::default() };
    for scope in [Scope::Project, Scope::Personal, Scope::UserProfile] {
        let r = curate(scope, cwd, opts)?;
        total.before += r.before;
        total.after += r.after;
        total.merged += r.merged;
        total.pruned += r.pruned;
        total.actions.extend(r.actions);
    }
    Ok(total)
}

/// Removes the fact at `number` (starting at 1) and returns it.
pub fn forget(scope: Scope, cwd: &Path, number: usize) -> Result<String, String> {
    let mut idx = sync_scope_index(scope, cwd, false);
    if number == 0 || number > idx.docs.len() {
        return Err(format!("There is no fact number {number}."));
    }
    let gone = idx.docs.remove(number - 1).text;
    persist_scope_and_index(scope, cwd, idx.docs)?;
    Ok(gone)
}

/// Removes the first fact containing `needle` (case-insensitive) and returns it.
pub fn forget_matching(scope: Scope, cwd: &Path, needle: &str) -> Result<String, String> {
    let q = needle.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Err("Specify which fact to forget.".to_string());
    }
    let mut idx = sync_scope_index(scope, cwd, false);
    let Some(pos) = idx.docs.iter().position(|d| d.text.to_ascii_lowercase().contains(&q)) else {
        return Err(format!("No {} memory matched \"{}\".", scope.label(), needle.trim()));
    };
    let gone = idx.docs.remove(pos).text;
    persist_scope_and_index(scope, cwd, idx.docs)?;
    Ok(gone)
}

/// Lists all three memory tiers cleanly for inspection by the model or user.
pub fn format_all(cwd: &Path) -> String {
    let mut sections = Vec::new();
    for (title, scope) in [
        ("Project memory (.lscode/memory.md)", Scope::Project),
        ("Personal memory (~/.lscode/memory.md)", Scope::Personal),
        ("User profile (~/.lscode/USER.md)", Scope::UserProfile),
    ] {
        let idx = sync_scope_index(scope, cwd, false);
        if idx.docs.is_empty() {
            sections.push(format!("{title}: (empty)"));
        } else {
            let mut s = format!("{title}:\n");
            for d in &idx.docs {
                let mut meta = Vec::new();
                if d.importance != default_importance() {
                    meta.push(format!("p{}", d.importance));
                }
                if !d.tags.is_empty() {
                    meta.push(d.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" "));
                }
                if meta.is_empty() {
                    s.push_str(&format!("  {}. {}\n", d.number, d.text));
                } else {
                    s.push_str(&format!("  {}. {} [{}]\n", d.number, d.text, meta.join(" · ")));
                }
            }
            sections.push(s.trim_end().to_string());
        }
    }
    sections.join("\n\n")
}

/// Pure read-only BM25+ full-text retrieval across memory tiers with zero sidecar disk writes.
/// Call [`record_hits`] explicitly only on the final facts actually surfaced to the model.
pub fn search_ranked_readonly(
    cwd: &Path,
    query: &str,
    scope: Option<Scope>,
    tag: Option<&str>,
    limit: usize,
) -> Vec<MemoryHit> {
    let scopes: Vec<Scope> = match scope {
        Some(s) => vec![s],
        None => vec![Scope::Project, Scope::UserProfile, Scope::Personal],
    };
    let tag_filter = tag.and_then(normalize_tag);
    let q_trimmed = query.trim();
    let q_low = q_trimmed.to_ascii_lowercase();
    let q_terms_raw: Vec<String> = tokenize(q_trimmed);
    let mut q_terms: Vec<String> = Vec::new();
    for t in q_terms_raw {
        if !q_terms.contains(&t) {
            q_terms.push(t);
        }
    }
    // Drop conversational filler stop-words when the query also carries specific technical terms.
    if q_terms.iter().any(|t| !is_filler(t)) {
        q_terms.retain(|t| !is_filler(t));
    }
    if q_terms.is_empty() && tag_filter.is_none() {
        return Vec::new();
    }

    let loaded: Vec<(Scope, ScopeIndex)> = scopes
        .into_iter()
        .map(|s| (s, sync_scope_index(s, cwd, false)))
        .collect();

    // Global corpus statistics for true cross-tier BM25+ IDF.
    let total_docs: usize = loaded.iter().map(|(_, idx)| idx.docs.len()).sum();
    if total_docs == 0 {
        return Vec::new();
    }
    let total_len: usize = loaded.iter().map(|(_, idx)| idx.docs.iter().map(|d| d.doc_len as usize).sum::<usize>()).sum();
    let avg_dl = (total_len as f64 / total_docs as f64).max(1.0);

    let mut df_map: HashMap<String, usize> = HashMap::new();
    for term in &q_terms {
        let mut df = 0usize;
        for (_, idx) in &loaded {
            if let Some(postings) = idx.inverted.get(term) {
                df += postings.len();
            } else {
                let mut matched_docs = HashSet::new();
                for (k, postings) in idx.inverted.range(term.clone()..) {
                    if !k.starts_with(term.as_str()) {
                        break;
                    }
                    for &(doc_idx, _) in postings {
                        matched_docs.insert(doc_idx);
                    }
                }
                df += matched_docs.len();
            }
        }
        df_map.insert(term.clone(), df);
    }

    let now = now_epoch();
    let mut hits: Vec<MemoryHit> = Vec::new();
    for (sc, idx) in &loaded {
        if idx.docs.is_empty() {
            continue;
        }
        let mut doc_scores: HashMap<usize, f64> = HashMap::new();
        if q_terms.is_empty() {
            for doc_idx in 0..idx.docs.len() {
                doc_scores.insert(doc_idx, 1.0);
            }
        } else {
            for term in &q_terms {
                let df = *df_map.get(term).unwrap_or(&0) as f64;
                let idf = (((total_docs as f64 - df + 0.5) / (df + 0.5)) + 1.0).ln().max(0.05);
                if let Some(postings) = idx.inverted.get(term) {
                    for &(doc_idx, tf) in postings {
                        let dl = (idx.docs[doc_idx].doc_len as f64).max(1.0);
                        let tf_f = tf as f64;
                        let bm25 = idf * (((tf_f * (BM25_K1 + 1.0)) / (tf_f + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avg_dl))) + BM25_DELTA);
                        *doc_scores.entry(doc_idx).or_insert(0.0) += bm25;
                    }
                } else {
                    let mut prefix_tf: HashMap<usize, u32> = HashMap::new();
                    for (k, postings) in idx.inverted.range(term.clone()..) {
                        if !k.starts_with(term.as_str()) {
                            break;
                        }
                        for &(doc_idx, tf) in postings {
                            *prefix_tf.entry(doc_idx).or_insert(0) += tf;
                        }
                    }
                    for (doc_idx, tf) in prefix_tf {
                        let dl = (idx.docs[doc_idx].doc_len as f64).max(1.0);
                        let tf_f = tf as f64;
                        let bm25 = 0.85 * idf * (((tf_f * (BM25_K1 + 1.0)) / (tf_f + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avg_dl))) + BM25_DELTA);
                        *doc_scores.entry(doc_idx).or_insert(0.0) += bm25;
                    }
                }
            }
            for (doc_idx, doc) in idx.docs.iter().enumerate() {
                if !doc_scores.contains_key(&doc_idx) && !q_low.is_empty() && doc.text.to_ascii_lowercase().contains(&q_low) {
                    doc_scores.insert(doc_idx, 1.2);
                }
            }
        }

        for (doc_idx, mut score) in doc_scores {
            let doc = &idx.docs[doc_idx];
            if let Some(ref want_tag) = tag_filter {
                if !doc.tags.iter().any(|t| t == want_tag) {
                    continue;
                }
            }
            let text_low = doc.text.to_ascii_lowercase();
            if q_low.len() >= 3 && text_low.contains(&q_low) {
                score *= 1.6;
            }
            let tag_hits = q_terms.iter().filter(|qt| doc.tags.iter().any(|t| t == *qt)).count();
            if tag_hits > 0 {
                score += 2.0 * tag_hits as f64;
            }
            let imp_mult = 1.0 + 0.12 * (doc.importance as f64 - 3.0);
            score *= imp_mult;
            if doc.updated_at > 0 && now >= doc.updated_at {
                let age_days = (now - doc.updated_at) as f64 / 86_400.0;
                score += 0.15 / (1.0 + age_days / 30.0);
            }
            let scope_bonus = match sc {
                Scope::Project => 0.03,
                Scope::UserProfile => 0.02,
                Scope::Personal => 0.0,
            };
            score += scope_bonus;

            hits.push(MemoryHit {
                scope: *sc,
                number: doc.number,
                text: doc.text.clone(),
                tags: doc.tags.clone(),
                importance: doc.importance,
                score: (score * 1000.0).round() / 1000.0,
                access_count: doc.access_count,
                updated_at: doc.updated_at,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.number.cmp(&b.number))
    });
    let cap = if limit == 0 { 20 } else { limit.min(100) };
    hits.truncate(cap);
    hits
}

/// Persists access telemetry ONLY for facts explicitly surfaced to the user or model.
pub fn record_hits(cwd: &Path, hits: &mut [MemoryHit]) {
    if hits.is_empty() {
        return;
    }
    let now = now_epoch();
    let mut by_scope: HashMap<Scope, Vec<usize>> = HashMap::new();
    for (i, h) in hits.iter().enumerate() {
        by_scope.entry(h.scope).or_default().push(i);
    }
    for (sc, indices) in by_scope {
        let md_p = path(sc, cwd);
        if !md_p.exists() {
            continue;
        }
        let mut idx = sync_scope_index(sc, cwd, false);
        let mut touched = false;
        for hi in indices {
            let num = hits[hi].number;
            if let Some(doc) = num.checked_sub(1).and_then(|i| idx.docs.get_mut(i)) {
                doc.access_count = doc.access_count.saturating_add(1);
                doc.last_accessed_at = now;
                hits[hi].access_count = doc.access_count;
                touched = true;
            }
        }
        if touched {
            save_sidecar(&index_path(sc, cwd), &idx);
            if let Ok(mut guard) = cache().lock() {
                guard.insert(md_p, idx);
            }
        }
    }
}

/// Indexed BM25+ full-text retrieval across all three memory tiers (or a single `scope`),
/// recording access telemetry for the returned explicit search results.
pub fn search_ranked(
    cwd: &Path,
    query: &str,
    scope: Option<Scope>,
    tag: Option<&str>,
    limit: usize,
) -> Vec<MemoryHit> {
    let mut hits = search_ranked_readonly(cwd, query, scope, tag, limit);
    record_hits(cwd, &mut hits);
    hits
}

/// Searches across all three memory tiers for matching facts (ranked by BM25+).
#[cfg(test)]
pub fn search(cwd: &Path, query: &str) -> Vec<(Scope, usize, String)> {
    search_ranked(cwd, query, None, None, 25)
        .into_iter()
        .map(|h| (h.scope, h.number, h.text))
        .collect()
}

/// Rebuilds the BM25 sidecar index across all three tiers and returns fresh statistics.
pub fn reindex_all(cwd: &Path) -> Result<MemoryStats, String> {
    let _ = sync_scope_index(Scope::Project, cwd, true);
    let _ = sync_scope_index(Scope::Personal, cwd, true);
    let _ = sync_scope_index(Scope::UserProfile, cwd, true);
    Ok(stats(cwd))
}

/// Returns index and metadata statistics across all three memory tiers.
pub fn stats(cwd: &Path) -> MemoryStats {
    let p = sync_scope_index(Scope::Project, cwd, false);
    let g = sync_scope_index(Scope::Personal, cwd, false);
    let u = sync_scope_index(Scope::UserProfile, cwd, false);
    let mut terms: HashSet<String> = HashSet::new();
    let mut tag_counts: HashMap<String, usize> = HashMap::new();
    let mut tagged_facts = 0usize;
    for idx in [&p, &g, &u] {
        for k in idx.inverted.keys() {
            terms.insert(k.clone());
        }
        for d in &idx.docs {
            if !d.tags.is_empty() {
                tagged_facts += 1;
                for t in &d.tags {
                    *tag_counts.entry(t.clone()).or_insert(0) += 1;
                }
            }
        }
    }
    let mut top_tags: Vec<(String, usize)> = tag_counts.into_iter().collect();
    top_tags.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top_tags.truncate(12);
    MemoryStats {
        project_count: p.docs.len(),
        personal_count: g.docs.len(),
        user_count: u.docs.len(),
        total_facts: p.docs.len() + g.docs.len() + u.docs.len(),
        indexed_terms: terms.len(),
        tagged_facts,
        top_tags,
    }
}

/// Formats ranked memory hits into a concise Markdown list for model/MCP consumption.
pub fn format_hits(hits: &[MemoryHit]) -> String {
    hits.iter()
        .map(|h| {
            let mut extras = Vec::new();
            if h.importance != default_importance() {
                extras.push(format!("p{}", h.importance));
            }
            if !h.tags.is_empty() {
                extras.push(h.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" "));
            }
            let tail = if extras.is_empty() {
                String::new()
            } else {
                format!(" [{}]", extras.join(" · "))
            };
            format!("- [{} #{} · score {:.2}] {}{}", h.scope.label(), h.number, h.score, h.text, tail)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The part of the instructions that carries what is remembered, and says when to add to it.
#[allow(dead_code)]
pub fn prompt_section(cwd: &Path) -> String {
    prompt_section_for(cwd, true)
}

/// Same as [`prompt_section`], omitting the block entirely when no facts exist (the `remember`
/// tool schema already documents all three memory tiers) to save ~130 tokens on every session.
pub fn prompt_section_for(cwd: &Path, allow_remember: bool) -> String {
    let project = sync_scope_index(Scope::Project, cwd, false).docs;
    let personal = sync_scope_index(Scope::Personal, cwd, false).docs;
    let profile = sync_scope_index(Scope::UserProfile, cwd, false).docs;
    if project.is_empty() && personal.is_empty() && profile.is_empty() {
        return String::new();
    }
    let mut s = if allow_remember {
        String::from("\n# Memory\nSaved across sessions (BM25-indexed; update/search via `remember`, recall past chats via `session_search`):\n")
    } else {
        String::from("\n# Memory\nFacts remembered from earlier sessions:\n")
    };
    // Ordinary facts share a small room. Pinned ones (importance 5) are always in, within a larger
    // room of their own: "pinned" means the user asked for it to be there every time.
    let mut used = 0usize;
    let mut used_pinned = 0usize;
    for (title, list) in [
        ("About this project", &project),
        ("User profile", &profile),
        ("About the user", &personal),
    ] {
        if list.is_empty() {
            continue;
        }
        s.push_str(&format!("\n{title}:\n"));
        // Prioritize highest-importance facts first, then newest facts, while displaying in original order.
        let mut order: Vec<usize> = (0..list.len()).collect();
        order.sort_by(|&a, &b| list[b].importance.cmp(&list[a].importance).then_with(|| b.cmp(&a)));
        let mut selected: Vec<usize> = Vec::new();
        for idx in order {
            let f = &list[idx].text;
            if list[idx].importance < 5 && (status_topic(f).is_some() || list.len() > 8 && list[idx].importance < 4 && selected.len() >= 3) {
                continue;
            }
            if list[idx].importance >= 5 {
                if used_pinned + f.len() > MAX_PROMPT_CHARS {
                    continue;
                }
                used_pinned += f.len();
            } else {
                if used + f.len() > MAX_PROMPT_CHARS.min(2200) {
                    continue;
                }
                used += f.len();
            }
            selected.push(idx);
        }
        selected.sort_unstable();
        for idx in selected {
            s.push_str(&format!("- {}\n", list[idx].text));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    struct HomeGuard;
    impl Drop for HomeGuard {
        fn drop(&mut self) {
            crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        }
    }

    #[test]
    fn facts_are_added_once_listed_updated_and_forgotten() {
        let dir = std::env::temp_dir().join(format!("lscode-memory-test-{}", uuid::Uuid::new_v4().simple()));
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
        let _guard = HomeGuard;

        assert!(add(Scope::Project, &dir, "  Tests run with\n  `cargo test`  ").unwrap());
        assert!(!add(Scope::Project, &dir, "tests run with `cargo test`").unwrap(), "the same fact is not stored twice");
        assert!(add(Scope::Project, &dir, "- Use tabs").unwrap());
        assert_eq!(facts(Scope::Project, &dir), vec!["Tests run with `cargo test`", "Use tabs"]);
        assert!(prompt_section(&dir).contains("About this project:\n- Tests run with `cargo test`\n- Use tabs"));
        let msg = replace(Scope::Project, &dir, "use tabs", "Use 4-space indentation").unwrap();
        assert!(msg.contains("Use 4-space indentation"));
        assert_eq!(facts(Scope::Project, &dir), vec!["Tests run with `cargo test`", "Use 4-space indentation"]);
        assert_eq!(search(&dir, "4-space").len(), 1);
        assert_eq!(forget_matching(Scope::Project, &dir, "4-space").unwrap(), "Use 4-space indentation");
        assert_eq!(forget(Scope::Project, &dir, 1).unwrap(), "Tests run with `cargo test`");
        assert!(forget(Scope::Project, &dir, 5).is_err());
        assert!(add(Scope::Project, &dir, "   ").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bm25_sidecar_ranks_tags_importance_phrases_and_auto_reindexes_external_edits() {
        let dir = std::env::temp_dir().join(format!("lscode-memory-bm25-{}", uuid::Uuid::new_v4().simple()));
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
        let _guard = HomeGuard;

        add_with_meta(
            Scope::Project,
            &dir,
            "Database migrations run via sqlx migrate run against postgres",
            &["database".into(), "ops".into()],
            Some(5),
        )
        .unwrap();
        add_with_meta(
            Scope::Project,
            &dir,
            "UI tests use playwright against local preview server #testing",
            &[],
            Some(2),
        )
        .unwrap();
        add_with_meta(
            Scope::UserProfile,
            &dir,
            "Prefers concise TypeScript and Rust code with zero unwrap calls",
            &["style".into()],
            Some(4),
        )
        .unwrap();

        // Sidecar index exists on disk and contains inverted terms.
        assert!(index_path(Scope::Project, &dir).exists());
        let st = stats(&dir);
        assert_eq!(st.project_count, 2);
        assert_eq!(st.user_count, 1);
        assert!(st.indexed_terms >= 10, "expected indexed terms, got {}", st.indexed_terms);

        // Stemmed BM25 query (`migration` matches `migrations`) + high importance + tag boost puts DB fact #1.
        let hits = search_ranked(&dir, "database migration", None, None, 5);
        assert!(!hits.is_empty());
        assert!(hits[0].text.contains("sqlx migrate"), "top hit: {:?}", hits[0]);
        assert_eq!(hits[0].importance, 5);
        assert_eq!(hits[0].access_count, 1);

        // Tag-filtered query isolates `#testing` fact extracted from inline hashtag.
        let tagged = search_ranked(&dir, "", Some(Scope::Project), Some("testing"), 5);
        assert_eq!(tagged.len(), 1);
        assert!(tagged[0].text.contains("playwright"));

        // External manual edit to memory.md is automatically detected and reindexed while preserving metadata!
        let md_path = path(Scope::Project, &dir);
        let mut raw = std::fs::read_to_string(&md_path).unwrap();
        raw.push_str("- Cache invalidation uses redis pubsub channel #infra\n");
        std::fs::write(&md_path, raw).unwrap();

        let redis_hits = search_ranked(&dir, "redis pubsub", Some(Scope::Project), None, 5);
        assert_eq!(redis_hits.len(), 1, "external edit must auto-reindex");
        assert!(redis_hits[0].tags.contains(&"infra".to_string()));
        // Metadata for untouched fact #1 survived the external reindex!
        let db_again = search_ranked(&dir, "sqlx", Some(Scope::Project), None, 5);
        assert_eq!(db_again[0].importance, 5);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn status_topic(text: &str) -> Option<String> {
    let low = text.to_lowercase();
    let (_, suffix) = ["crew check", "job status", "schedule check", "scheduled run", "pipeline was", "pipeline is"]
        .iter().filter_map(|pat| low.find(pat).map(|pos| (pos, &low[pos + pat.len()..]))).min_by_key(|(pos,_)|*pos)?;
    let name = suffix.trim_start_matches(|c: char| !c.is_alphanumeric())
        .split_whitespace().take_while(|w| !matches!(*w,"at"|"was"|"is"|"nothing"|"on"|"still"|"stopped"|"started"|"last"|"failed"|"finished"|"completed"|"since"|"the"))
        .take(2).collect::<Vec<_>>().join(" ");
    if !name.is_empty() {return Some(name);}
    let mut parts = low.split_whitespace();
    if let Some(previous) = parts.find(|s| s.ends_with("pipeline")) {
        let prefix = low.split_once(previous).unwrap().0;
        if let Some(job) = prefix.split_whitespace().last() {
            return Some(format!("{job} pipeline"));
        }
    }
    Some("crew".into())
}
/// Words that say nothing about what a task is about: two texts sharing one of them have nothing in common.
fn is_filler(w: &str) -> bool {
    matches!(
        w,
        "the" | "and" | "for" | "with" | "that" | "this" | "from" | "are" | "was" | "were" | "have" | "has" | "had" | "not" | "but" | "you" | "your" | "our" | "into" | "onto" | "about" | "just" | "very" | "also" | "can" | "will" | "would"
            | "could" | "should" | "been" | "being" | "what" | "when" | "where" | "which" | "there" | "their" | "then" | "than" | "them" | "they" | "some" | "more" | "only" | "each" | "does" | "did" | "how" | "why" | "who" | "all"
            | "any" | "its" | "it's" | "use" | "uses" | "used" | "using" | "always" | "never" | "before" | "after" | "here" | "now" | "new" | "old" | "one" | "two" | "out" | "off" | "get" | "got" | "let" | "make" | "made" | "need"
            | "needs" | "want" | "wants" | "please" | "like" | "must" | "may" | "might" | "these" | "those" | "over" | "under" | "again" | "still" | "every" | "other" | "such" | "same" | "while" | "because" | "between" | "most"
            | "much" | "many" | "way" | "thing" | "things" | "work" | "works" | "working" | "fix" | "add" | "change" | "update" | "check" | "look" | "see" | "show" | "tell" | "ask" | "help" | "try" | "put" | "set" | "run" | "file" | "files"
            | "code" | "project" | "user"
    )
}

/// The words of a text that can tie it to a task: no filler, and three letters or more.
fn telling_words(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')) {
        let low = word.to_ascii_lowercase();
        // A filler word is left out whole, with the shorter form the index would make of it
        // ("always" becomes "alway" there, which is in no list of filler words).
        for part in std::iter::once(low.as_str()).chain(low.split(['-', '_'])) {
            if part.len() < 3 || is_filler(part) {
                continue;
            }
            if let Some(stem) = light_stem(part).filter(|s| s.len() >= 3 && !is_filler(s)) {
                out.insert(stem);
            }
            out.insert(part.to_string());
        }
    }
    out
}

/// The saved facts that bear on the task just given and are not in the prompt already (`shown`
/// is the memory section the session started with).
///
/// A fact counts when it shares two telling words with the task, or one that few facts have. The
/// rule used to be "one shared word of five letters or more", so `test`, `lint`, `auth`, `api`,
/// `css` and `git` could never bring a fact back, while `always` or `before` brought back any fact
/// that had them. And pinned facts were left out on the belief that the prompt always has them,
/// which is not so for one pinned during the session or cut for space: such a fact was in neither.
pub fn recall_for_task(root: &Path, query: &str, shown: &str) -> String {
    if query.trim().is_empty() {
        return String::new();
    }
    let low = query.to_ascii_lowercase();
    let wanted = telling_words(&low);
    // Read-only candidate retrieval prevents 60-fact disk thrash & access-count pollution every turn.
    let mut hits = search_ranked_readonly(root, crate::tools::clip(query, 1200).as_str(), None, None, 60);
    hits.sort_by_key(|h| std::cmp::Reverse((h.updated_at, h.number)));
    // In how many of the found facts each word of the task appears: a word that is everywhere ties nothing.
    let words: Vec<HashSet<String>> = hits.iter().map(|h| telling_words(&h.text)).collect();
    let mut spread: HashMap<&String, usize> = HashMap::new();
    for w in words.iter().flat_map(|set| set.iter()).filter(|w| wanted.contains(*w)) {
        *spread.entry(w).or_insert(0) += 1;
    }
    let keep: Vec<bool> = hits
        .iter()
        .zip(&words)
        .map(|(h, set)| {
            if shown.contains(h.text.trim()) {
                return false;
            }
            let shared: Vec<&String> = set.iter().filter(|w| wanted.contains(*w)).collect();
            // A word and its own stem are one word, not two.
            let distinct = shared.iter().filter(|w| !shared.iter().any(|o| o.len() < w.len() && w.starts_with(o.as_str()))).count();
            distinct >= 2 || shared.iter().any(|w| spread.get(*w).copied().unwrap_or(0) <= 3)
        })
        .collect();
    let mut jobs = std::collections::HashSet::new();
    let mut kept = keep.into_iter();
    hits.retain(|h| {
        let tied = kept.next().unwrap_or(false);
        if let Some(topic) = status_topic(&h.text) {
            if shown.contains(h.text.trim()) {
                return false;
            }
            return (low.contains(&topic) || (low.contains("status") && topic.split_whitespace().any(|w| w.len() > 3 && low.contains(w))) || low == "job status") && jobs.insert(topic);
        }
        tied
    });
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(6);
    record_hits(root, &mut hits);
    let mut out = String::new();
    for h in hits {
        let date = chrono::DateTime::from_timestamp(h.updated_at, 0).map(|t| t.date_naive().to_string()).unwrap_or_default();
        out.push_str(&format!("\n- {:?} #{} (task match, {date}) {}", h.scope, h.number, crate::tools::clip(&h.text, 360)));
    }
    if !out.is_empty() {
        out.insert_str(0, "\nRelevant memory. Use remember to correct, pin (importance 5) or forget these facts.");
    }
    out
}

#[test]
fn recall_finds_short_technical_words_ignores_filler_and_never_loses_a_pinned_fact() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&root).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.join("home")));
    add(Scope::Project, &root, "Tests run with cargo nextest, never plain cargo test").unwrap();
    add(Scope::Project, &root, "Always ask before deleting branches").unwrap();
    add(Scope::Project, &root, "Auth uses JWT in httpOnly cookies").unwrap();
    add(Scope::Project, &root, "The API lives under /v2 and is versioned by header").unwrap();
    add(Scope::Project, &root, "CSS goes through Tailwind; no hand-written stylesheets").unwrap();
    for i in 0..9 {
        add(Scope::Project, &root, &format!("Padding fact number {i} about deployment region eu-west-{i}")).unwrap();
    }
    // Short words that name the subject bring their fact back: they could not before.
    let shown = prompt_section(&root);
    let recalled = |task: &str| recall_for_task(&root, task, &shown);
    for (task, fact) in [("how do I run a test here?", "cargo nextest"), ("fix the auth bug on login", "JWT"), ("add an api endpoint for invoices", "/v2"), ("the css of the header is off", "Tailwind")] {
        let text = if shown.contains(fact) { fact.to_string() } else { recalled(task) };
        assert!(text.contains(fact), "{task:?} should bring back the fact about {fact:?}: {text:?}");
    }
    // Filler shared with a fact brings nothing: this task has nothing to do with branches.
    let text = recalled("why is the navbar always visible before login?");
    assert!(!text.contains("deleting branches"), "{text}");
    assert!(recalled("thanks, that works now").is_empty());

    // A fact pinned after the session's prompt was made is not in that prompt. It is recalled.
    let pinned = "Database migrations are written by hand in sql/ and never generated";
    add_with_meta(Scope::Project, &root, pinned, &[], Some(5)).unwrap();
    assert!(!shown.contains(pinned));
    assert!(recalled("write the migrations for the new invoices table in the database").contains("written by hand"), "a pinned fact the prompt lacks is recalled");
    // Once it is in the prompt it is not repeated.
    let fresh = prompt_section(&root);
    assert!(fresh.contains(pinned), "a pinned fact is always in a new session's prompt");
    assert!(!recall_for_task(&root, "write the migrations for the database", &fresh).contains("written by hand"));
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pinned_facts_are_always_in_the_prompt_whatever_else_is_there() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&root).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.join("home")));
    // Nine long pinned facts: more than the room ordinary facts share. Before, the later ones were
    // dropped from the prompt, and recall refused them for being pinned.
    for i in 0..9 {
        let fact = format!("Pinned rule {i}: {}", "the deploy must go through the staging gate ".repeat(6));
        add_with_meta(Scope::Project, &root, fact.trim(), &[], Some(5)).unwrap();
    }
    add(Scope::Personal, &root, "Prefers short answers").unwrap();
    let text = prompt_section(&root);
    for i in 0..9 {
        assert!(text.contains(&format!("Pinned rule {i}:")), "pinned rule {i} is in the prompt");
    }
    assert!(text.contains("Prefers short answers"), "pinned project facts do not crowd out the other kinds");
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn curate_merges_near_duplicates_and_preserves_pinned_and_tags() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&root).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.join("home")));
    add_with_meta(Scope::Project, &root, "Run cargo test locked before committing", &["build".into()], Some(3)).unwrap();
    add_with_meta(Scope::Project, &root, "Run cargo test locked before committing changes", &["ci".into()], Some(4)).unwrap();
    add_with_meta(Scope::Project, &root, "Always use ripgrep for searching", &["tools".into()], Some(5)).unwrap();
    assert_eq!(facts(Scope::Project, &root).len(), 3);

    let dry = curate(Scope::Project, &root, &CurateOptions { dry_run: true, ..Default::default() }).unwrap();
    assert_eq!((dry.before, dry.after, dry.merged, dry.pruned), (3, 2, 1, 0));
    assert_eq!(facts(Scope::Project, &root).len(), 3, "dry run must not mutate disk");

    let live = curate(Scope::Project, &root, &CurateOptions::default()).unwrap();
    assert_eq!((live.before, live.after, live.merged, live.pruned), (3, 2, 1, 0));
    let remaining = facts(Scope::Project, &root);
    assert_eq!(remaining.len(), 2);
    assert!(remaining.iter().any(|f| f.contains("committing changes")), "{remaining:?}");
    let idx = sync_scope_index(Scope::Project, &root, false);
    let kept = idx.docs.iter().find(|d| d.text.contains("committing changes")).unwrap();
    assert!(kept.tags.contains(&"build".to_string()) && kept.tags.contains(&"ci".to_string()), "{:?}", kept.tags);
    assert_eq!(kept.importance, 4);

    update_by_number(Scope::Project, &root, 2, "Always use ripgrep (rg) for fast searching").unwrap();
    assert!(facts(Scope::Project, &root)[1].contains("ripgrep (rg)"));
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn status_is_task_scoped_and_latest() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&root).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.join("home")));
    for i in 0..13 {
        add(Scope::Project, &root, &format!("Crew check Outreach Pipeline stopped at {i}")).unwrap();
    }
    assert!(!prompt_section(&root).contains("Crew check"));
    assert!(!recall_for_task(&root, "research coding assistants", "").contains("Crew check"));
    let text = recall_for_task(&root, "Outreach Pipeline status", "");
    assert_eq!(text.matches("Crew check").count(), 1);
    assert!(text.contains("stopped at 12"));
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn camel_case_readonly_search_and_stale_pruning_behave_accurately() {
    let root = std::env::temp_dir().join(format!("lscode-mem-wave4-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&root).unwrap();
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.join("home")));
    add_with_meta(Scope::Project, &root, "Authentication helper getUserById caches tokens in redis", &[], Some(3)).unwrap();
    add_with_meta(Scope::Project, &root, "Temporary debug note about old port 9999", &[], Some(1)).unwrap();

    // camelCase splitting finds `getUserById` when searching `user` or `getuserbyid`.
    let ro = search_ranked_readonly(&root, "user redis", Some(Scope::Project), None, 5);
    assert_eq!(ro.len(), 1);
    assert!(ro[0].text.contains("getUserById"));
    assert_eq!(ro[0].access_count, 0, "readonly search must not mutate access_count");

    // Stale pruning prunes low-importance facts even if previously accessed, once older than stale_days.
    let mut idx = sync_scope_index(Scope::Project, &root, false);
    let old_ts = now_epoch() - 90 * 86_400;
    for d in &mut idx.docs {
        if d.importance == 1 {
            d.updated_at = old_ts;
            d.last_accessed_at = old_ts;
            d.access_count = 2;
        }
    }
    save_sidecar(&index_path(Scope::Project, &root), &idx);
    cache().lock().unwrap().clear();
    let rep = curate(Scope::Project, &root, &CurateOptions { stale_days: Some(30), ..Default::default() }).unwrap();
    assert_eq!(rep.pruned, 1, "previously accessed stale low-importance fact should be pruned: {rep:?}");
    assert_eq!(facts(Scope::Project, &root).len(), 1);
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
    let _ = std::fs::remove_dir_all(&root);
}
