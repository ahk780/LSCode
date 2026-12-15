//! Saved sessions, so a conversation can be picked up again later (`/resume`, `lscode --continue`).
//!
//! After every task the engine writes the session to `~/.lscode/sessions/<id>.json`: the
//! conversation the model sees, and the transcript the screen shows. Sessions are listed per folder,
//! newest first. Old ones are pruned so the folder does not grow without end.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agent::{Event, Totals};
use crate::api::Msg;
use crate::settings::home_dir;

/// Saved sessions kept in total, across all folders.
const KEEP: usize = 300;

/// Serializable file stamp `(mtime_secs, mtime_nanos, byte_len)` for exact cache validation across processes.
type FileStamp = (u64, u32, u64);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IndexRow {
    mtime_secs: u64,
    mtime_nanos: u32,
    len: u64,
    info: Option<SavedInfo>,
}

/// Cached metadata per session file, keyed by (mtime_secs, mtime_nanos, byte_len), so listing conversations
/// never re-reads or re-parses hundreds of multi-MB JSON files on startup or across daemon saves.
static META_CACHE: LazyLock<Mutex<HashMap<PathBuf, (FileStamp, Option<SavedInfo>)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static INDEX_STATE: LazyLock<Mutex<(Option<PathBuf>, Option<FileStamp>)>> = LazyLock::new(|| Mutex::new((None, None)));
static LAST_PRUNE: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn file_stamp(meta: &std::fs::Metadata) -> Option<FileStamp> {
    let mtime = meta.modified().ok()?;
    let dur = mtime.duration_since(UNIX_EPOCH).unwrap_or_default();
    Some((dur.as_secs(), dur.subsec_nanos(), meta.len()))
}

fn index_path(d: &Path) -> PathBuf {
    // Non-.json extension keeps older LSCode versions from treating the cache as a session file.
    d.join(".index.idx")
}

/// Hydrates or refreshes `META_CACHE` from `~/.lscode/sessions/.index.idx` whenever the on-disk
/// index file was written by another process (e.g. the background daemon saving a multi-MB session).
fn sync_index_from_disk(d: &Path) {
    let idx = index_path(d);
    let disk_stamp = std::fs::metadata(&idx).ok().and_then(|m| file_stamp(&m));
    let need_load = if let Ok(mut st) = INDEX_STATE.lock() {
        let dir_changed = st.0.as_deref() != Some(d);
        let stamp_changed = disk_stamp.is_some() && st.1 != disk_stamp;
        if !dir_changed && !stamp_changed {
            false
        } else {
            st.0 = Some(d.to_path_buf());
            st.1 = disk_stamp;
            disk_stamp.is_some()
        }
    } else {
        false
    };
    if !need_load {
        return;
    }
    let Ok(bytes) = std::fs::read(&idx) else { return };
    let Ok(rows) = serde_json::from_slice::<HashMap<String, IndexRow>>(&bytes) else { return };
    if let Ok(mut cache) = META_CACHE.lock() {
        for (name, row) in rows {
            let p = d.join(name);
            let stamp = (row.mtime_secs, row.mtime_nanos, row.len);
            let replace = match cache.get(&p) {
                Some((cur, _)) => *cur != stamp,
                None => true,
            };
            if replace {
                cache.insert(p, (stamp, row.info));
            }
        }
    }
}

/// Atomically persists the compact metadata index (~40 KB for 300 sessions) for instant cold starts
/// and zero-parse cross-process updates.
fn persist_index(d: &Path) {
    let rows: HashMap<String, IndexRow> = {
        let Ok(cache) = META_CACHE.lock() else { return };
        cache
            .iter()
            .filter_map(|(path, (stamp, info))| {
                if path.parent() != Some(d) {
                    return None;
                }
                let name = path.file_name()?.to_str()?.to_string();
                Some((
                    name,
                    IndexRow {
                        mtime_secs: stamp.0,
                        mtime_nanos: stamp.1,
                        len: stamp.2,
                        info: info.clone(),
                    },
                ))
            })
            .collect()
    };
    let idx = index_path(d);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = d.join(format!(".index.{}.{}.tmp", std::process::id(), seq));
    let written = (|| -> std::io::Result<()> {
        let f = std::fs::File::create(&tmp)?;
        let mut w = std::io::BufWriter::with_capacity(32 * 1024, f);
        serde_json::to_writer(&mut w, &rows).map_err(std::io::Error::other)?;
        use std::io::Write;
        w.flush()
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, &idx).is_ok() {
        let new_stamp = std::fs::metadata(&idx).ok().and_then(|m| file_stamp(&m));
        if let Ok(mut st) = INDEX_STATE.lock() {
            st.0 = Some(d.to_path_buf());
            st.1 = new_stamp;
        }
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Lightweight partial view used when scanning the sessions folder: skips full message/event payloads
/// with zero intermediate JSON AST allocations (unlike `#[serde(untagged)]`).
#[derive(Deserialize)]
struct SavedHeader {
    id: String,
    cwd: String,
    title: String,
    #[serde(default)]
    named: bool,
    updated: u64,
    #[serde(default, deserialize_with = "deserialize_non_empty_seq")]
    messages: bool,
    #[serde(default, deserialize_with = "deserialize_user_task_count")]
    transcript: usize,
    #[serde(default)]
    parent_session: Option<String>,
}

fn deserialize_non_empty_seq<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a sequence of messages")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
            let mut any = false;
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                any = true;
            }
            Ok(any)
        }
    }
    d.deserialize_seq(V)
}

fn deserialize_user_task_count<'de, D: serde::Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
    struct Entry(bool);
    impl<'de> Deserialize<'de> for Entry {
        fn deserialize<D2: serde::Deserializer<'de>>(d2: D2) -> Result<Self, D2::Error> {
            struct EvVisitor;
            impl<'de> serde::de::Visitor<'de> for EvVisitor {
                type Value = Entry;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a transcript event")
                }
                fn visit_str<E>(self, _: &str) -> Result<Entry, E> {
                    Ok(Entry(false))
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Entry, A::Error> {
                    let mut is_user = false;
                    while let Some(k) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                        if k == "UserMessage" {
                            is_user = true;
                        }
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                    Ok(Entry(is_user))
                }
            }
            d2.deserialize_any(EvVisitor)
        }
    }
    struct SeqVisitor;
    impl<'de> serde::de::Visitor<'de> for SeqVisitor {
        type Value = usize;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a transcript sequence")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
            let mut count = 0usize;
            while let Some(Entry(is_user)) = seq.next_element()? {
                if is_user {
                    count += 1;
                }
            }
            Ok(count)
        }
    }
    d.deserialize_seq(SeqVisitor)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Saved {
    pub id: String,
    pub cwd: String,
    /// The name the user gave the session, or else the first thing they asked.
    pub title: String,
    /// True when the user chose the title themselves (/rename).
    #[serde(default)]
    pub named: bool,
    /// Seconds since 1970, when it was last saved.
    pub updated: u64,
    pub model: String,
    pub messages: Vec<Msg>,
    pub transcript: Vec<Event>,
    pub totals: Totals,
    /// A goal that was paused or not yet approved when the session was saved, so it can be carried on later.
    #[serde(default)]
    pub goal: Option<crate::agent::ActiveGoal>,
    /// The session's own settings (never the proxy's address; whether it is used, yes), so it comes back as it was left.
    #[serde(default)]
    pub settings: Option<crate::settings::Settings>,
    /// The running summary of the part of the conversation that was summarized, if any.
    #[serde(default)]
    pub summary: Option<String>,
    /// What LS Code recorded for certain: files changed, commands run, skills loaded, the task list.
    #[serde(default)]
    pub ledger: crate::compact::Ledger,
    /// Timers the model set that have not gone off yet.
    #[serde(default)]
    pub timers: crate::wake::Timers,
    /// Native session IDs for connected subscription CLIs (claude, gemini, agy) so multi-turn
    /// conversations resume seamlessly across turns and saved sessions.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub external_sessions: HashMap<String, String>,
    /// When this conversation was forked with `/fork`, the ID of the parent session it branched from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedInfo {
    pub id: String,
    /// The folder the session worked in.
    pub cwd: String,
    pub title: String,
    /// The user named it themselves.
    pub named: bool,
    pub updated: u64,
    /// How many tasks the user gave in it.
    pub tasks: usize,
    /// Parent session ID when this conversation was branched with `/fork`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
    /// True when the user pinned this conversation to the top of the sidebar (also exempts it from pruning).
    #[serde(default)]
    pub pinned: bool,
}

fn pinned_path(d: &Path) -> PathBuf {
    // Dot-prefixed so older LSCode versions and session scanners ignore it.
    d.join(".pinned.json")
}

/// Returns the set of pinned session IDs in `d`.
pub fn load_pinned_in(d: &Path) -> HashSet<String> {
    let Ok(bytes) = std::fs::read(pinned_path(d)) else { return HashSet::new() };
    serde_json::from_slice::<HashSet<String>>(&bytes).unwrap_or_default()
}

pub fn is_pinned_in(d: &Path, id: &str) -> bool {
    load_pinned_in(d).contains(id)
}

/// Pins or unpins a session without touching its JSON file or `updated` timestamp (so open windows
/// never see a false conflict stamp and conversation ordering stays truthful).
pub fn set_pinned(id: &str, pinned: bool) -> Result<bool, String> {
    set_pinned_in(&dir(), id, pinned)
}

pub fn set_pinned_in(d: &Path, id: &str, pinned: bool) -> Result<bool, String> {
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    if safe.is_empty() {
        return Err("Invalid conversation ID.".to_string());
    }
    let mut set = load_pinned_in(d);
    let changed = if pinned { set.insert(safe) } else { set.remove(&safe) };
    if !changed {
        return Ok(pinned);
    }
    std::fs::create_dir_all(d).map_err(|e| format!("could not create {}: {e}", d.display()))?;
    let path = pinned_path(d);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = d.join(format!(".pinned.{}.{}.tmp", std::process::id(), seq));
    let mut sorted: Vec<&str> = set.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let written = (|| -> std::io::Result<()> {
        let f = std::fs::File::create(&tmp)?;
        let mut w = std::io::BufWriter::new(f);
        serde_json::to_writer(&mut w, &sorted).map_err(std::io::Error::other)?;
        use std::io::Write;
        w.flush()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not save pinned sessions: {e}"));
    }
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("could not save pinned sessions: {e}")
    })?;
    Ok(pinned)
}

pub fn sessions_dir() -> PathBuf {
    home_dir().join("sessions")
}

fn dir() -> PathBuf {
    sessions_dir()
}

fn file_in(d: &Path, id: &str) -> PathBuf {
    // Ids are made by LS Code; anything else is refused rather than turned into a path.
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    d.join(format!("{safe}.json"))
}

fn file(id: &str) -> PathBuf {
    file_in(&dir(), id)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Folders compare equal however they were typed (slashes, case on Windows).
pub fn same_folder(a: &str, b: &Path) -> bool {
    let norm = |s: &str| {
        let s = s.replace('\\', "/").trim_end_matches('/').to_string();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(&b.display().to_string())
}

pub fn save(s: &Saved) -> Result<(), String> {
    save_in(&dir(), s)
}

pub fn save_in(d: &Path, s: &Saved) -> Result<(), String> {
    std::fs::create_dir_all(d).map_err(|e| format!("could not create {}: {e}", d.display()))?;
    let path = file_in(d, &s.id);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
    {
        let f = std::fs::File::create(&tmp).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
        let mut w = std::io::BufWriter::with_capacity(64 * 1024, f);
        serde_json::to_writer(&mut w, s).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })?;
        use std::io::Write;
        w.flush().map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("could not write {}: {e}", tmp.display())
        })?;
    }
    #[cfg(unix)]
    {
        // Conversations can contain anything the user pasted; only they may read them.
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("could not write {}: {e}", path.display())
    })?;
    // Keep the metadata cache + persistent index fresh immediately so other processes (like lscode app)
    // pick up the new mtime/size/title without re-parsing this multi-MB session JSON.
    if let Ok(meta) = std::fs::metadata(&path) {
        if let Some(stamp) = file_stamp(&meta) {
            let info = if s.messages.is_empty() {
                None
            } else {
                Some(SavedInfo {
                    tasks: s.transcript.iter().filter(|e| matches!(e, Event::UserMessage(_))).count(),
                    id: s.id.clone(),
                    cwd: s.cwd.clone(),
                    title: s.title.clone(),
                    named: s.named,
                    updated: s.updated,
                    parent_session: s.parent_session.clone(),
                    pinned: false,
                })
            };
            sync_index_from_disk(d);
            if let Ok(mut cache) = META_CACHE.lock() {
                cache.insert(path.clone(), (stamp, info));
            }
            persist_index(d);
        }
    }
    maybe_prune_in(d);
    Ok(())
}

/// The most one session's word-for-word record may grow to.
const MAX_ARCHIVE_BYTES: u64 = 40 * 1024 * 1024;

fn archive_file(id: &str) -> PathBuf {
    file(id).with_extension("history.jsonl")
}

/// Adds messages that are about to be summarized away to the session's word-for-word record: one
/// message per line. The model is told where it is, so an exact earlier detail can be looked up.
pub fn archive(id: &str, messages: &[Msg]) -> Result<PathBuf, String> {
    use std::io::Write;
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| format!("could not create {}: {e}", d.display()))?;
    let path = archive_file(id);
    if std::fs::metadata(&path).map(|m| m.len() > MAX_ARCHIVE_BYTES).unwrap_or(false) {
        return Ok(path);
    }
    let mut out = String::new();
    for m in messages {
        // Pictures are large and useless as text; a note stands in for each.
        let line = match m {
            Msg::Images { content, images } => serde_json::to_string(&Msg::User { content: format!("{content} ({} picture{} left out of this record)", images.len(), if images.len() == 1 { "" } else { "s" }) }),
            other => serde_json::to_string(other),
        };
        if let Ok(line) = line {
            out.push_str(&line);
            out.push('\n');
        }
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        // Conversations can contain anything the user pasted; only they may read them.
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    f.write_all(out.as_bytes()).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(path)
}

/// When a session's file was last written, as the file itself says. An engine remembers this after
/// each save; a different time means someone else has saved the same session since.
pub fn stamp(id: &str) -> Option<SystemTime> {
    stamp_in(&dir(), id)
}

pub fn stamp_in(d: &Path, id: &str) -> Option<SystemTime> {
    std::fs::metadata(file_in(d, id)).ok()?.modified().ok()
}

pub fn load(id: &str) -> Result<Saved, String> {
    load_in(&dir(), id)
}

pub fn load_in(d: &Path, id: &str) -> Result<Saved, String> {
    let bytes = std::fs::read(file_in(d, id)).map_err(|_| "That session is no longer saved.".to_string())?;
    serde_json::from_slice(&bytes).map_err(|_| "That session's file could not be read.".to_string())
}

/// Fast single-session metadata lookup using the cached index, avoiding scanning all saved sessions.
pub fn info(id: &str) -> Option<SavedInfo> {
    let d = dir();
    sync_index_from_disk(&d);
    let path = file(id);
    let (mut info, parsed) = read_info(&path);
    if parsed {
        persist_index(&d);
    }
    if let Some(ref mut i) = info {
        i.pinned = is_pinned_in(&d, &i.id);
    }
    info
}

/// Streams a saved session's `transcript` for the first `UserMessage` or `Text` containing `query_lower`,
/// skipping `messages` (including base64 screenshots), `ledger`, and `totals` with zero full-AST allocation.
pub fn find_snippet(id: &str, query_lower: &str) -> Option<String> {
    if query_lower.is_empty() {
        return None;
    }
    let f = std::fs::File::open(file(id)).ok()?;
    let reader = std::io::BufReader::with_capacity(64 * 1024, f);
    let mut de = serde_json::Deserializer::from_reader(reader);

    struct RootVisitor<'a> {
        q: &'a str,
    }
    impl<'de, 'a> serde::de::Visitor<'de> for RootVisitor<'a> {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a saved session object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut found: Option<String> = None;
            while let Some(k) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                if k == "transcript" && found.is_none() {
                    found = map.next_value_seed(TranscriptSeed { q: self.q })?;
                } else {
                    let _ = map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(found)
        }
    }

    struct TranscriptSeed<'a> {
        q: &'a str,
    }
    impl<'de, 'a> serde::de::DeserializeSeed<'de> for TranscriptSeed<'a> {
        type Value = Option<String>;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            struct SeqV<'a> {
                q: &'a str,
            }
            impl<'de, 'a> serde::de::Visitor<'de> for SeqV<'a> {
                type Value = Option<String>;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a transcript array")
                }
                fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                    let mut found: Option<String> = None;
                    while let Some(hit) = if found.is_none() {
                        seq.next_element_seed(EventSeed { q: self.q })?
                    } else {
                        seq.next_element::<serde::de::IgnoredAny>()?.map(|_| None)
                    } {
                        if hit.is_some() {
                            found = hit;
                        }
                    }
                    Ok(found)
                }
            }
            d.deserialize_seq(SeqV { q: self.q })
        }
    }

    struct EventSeed<'a> {
        q: &'a str,
    }
    impl<'de, 'a> serde::de::DeserializeSeed<'de> for EventSeed<'a> {
        type Value = Option<String>;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            struct EvV<'a> {
                q: &'a str,
            }
            impl<'de, 'a> serde::de::Visitor<'de> for EvV<'a> {
                type Value = Option<String>;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a transcript event")
                }
                fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                    Ok(None)
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut found: Option<String> = None;
                    while let Some(k) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                        if found.is_none() && (k == "UserMessage" || k == "Text") {
                            let text: std::borrow::Cow<'de, str> = map.next_value()?;
                            found = extract_snippet(&text, self.q);
                        } else {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                    Ok(found)
                }
            }
            d.deserialize_any(EvV { q: self.q })
        }
    }

    serde::Deserializer::deserialize_map(&mut de, RootVisitor { q: query_lower }).ok().flatten()
}

fn extract_snippet(text: &str, query_lower: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let idx = lower.find(query_lower)?;
    // Preserve original casing when case-folding did not shift byte offsets; otherwise slice `lower` safely.
    let src = if lower.len() == text.len() && text.is_char_boundary(idx) { text } else { lower.as_str() };
    let start = src[..idx].char_indices().rev().nth(40).map(|(i, _)| i).unwrap_or(0);
    let end = src[idx..].char_indices().nth(110).map(|(i, _)| idx + i).unwrap_or(src.len());
    let s = src.get(start..end).unwrap_or("").replace(['\r', '\n'], " ");
    Some(format!("{}{}{}", if start > 0 { "…" } else { "" }, s.trim(), if end < src.len() { "…" } else { "" }))
}

/// The conversations saved for this folder, newest first.
pub fn list(cwd: &Path) -> Vec<SavedInfo> {
    conversations().into_iter().filter(|s| same_folder(&s.cwd, cwd)).collect()
}

/// What a scheduled task's runs are saved under: one slot per task, written again by every run.
pub fn scheduled_slot(job: &str) -> String {
    format!("s_sched_{job}")
}

/// Whether a saved session is a run of a scheduled task, not a conversation the user started.
pub fn is_scheduled(id: &str) -> bool {
    id.starts_with("s_sched_")
}

/// The user's own conversations, whichever folder they worked in, newest first. The runs of
/// scheduled tasks are not among them: nobody started those, and a list of conversations that
/// grows a row by itself every few hours reads as a fault. They are shown with the task instead.
pub fn conversations() -> Vec<SavedInfo> {
    list_all().into_iter().filter(|s| !is_scheduled(&s.id)).collect()
}

/// Removes a saved session for good. True when there was one.
pub fn delete(id: &str) -> Result<bool, String> {
    let path = file(id);
    if !path.is_file() {
        return Ok(false);
    }
    let res = std::fs::remove_file(&path).map(|()| true).map_err(|e| format!("The conversation could not be deleted: {e}"));
    if res.is_ok() {
        let d = dir();
        if let Ok(mut cache) = META_CACHE.lock() {
            cache.remove(&path);
        }
        if is_pinned_in(&d, id) {
            let _ = set_pinned_in(&d, id, false);
        }
        persist_index(&d);
    }
    res
}

fn read_info(path: &Path) -> (Option<SavedInfo>, bool) {
    let Ok(meta) = std::fs::metadata(path) else { return (None, false) };
    let Some(stamp) = file_stamp(&meta) else { return (None, false) };
    if let Ok(cache) = META_CACHE.lock() {
        if let Some((cs, info)) = cache.get(path) {
            if *cs == stamp {
                return (info.clone(), false);
            }
        }
    }
    let Ok(file) = std::fs::File::open(path) else { return (None, false) };
    let reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let info = serde_json::from_reader::<_, SavedHeader>(reader).ok().and_then(|s| {
        if !s.messages {
            return None;
        }
        Some(SavedInfo { tasks: s.transcript, id: s.id, cwd: s.cwd, title: s.title, named: s.named, updated: s.updated, parent_session: s.parent_session, pinned: false })
    });
    if let Ok(mut cache) = META_CACHE.lock() {
        cache.insert(path.to_path_buf(), (stamp, info.clone()));
    }
    (info, true)
}

/// Every saved session, whichever folder it worked in, newest first: the user's conversations and
/// the saved runs of scheduled tasks alike. A list a person reads uses [`conversations`].
pub fn list_all() -> Vec<SavedInfo> {
    list_all_in(&dir())
}

pub fn list_all_in(d: &Path) -> Vec<SavedInfo> {
    sync_index_from_disk(d);
    let Ok(entries) = std::fs::read_dir(d) else { return Vec::new() };
    let paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().map(|x| x == "json").unwrap_or(false)
                && !p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'))
        })
        .collect();
    let pinned_set = load_pinned_in(d);
    let mut parsed_any = false;
    let mut out: Vec<SavedInfo> = Vec::with_capacity(paths.len());
    for p in &paths {
        let (info, parsed) = read_info(p);
        if parsed {
            parsed_any = true;
        }
        if let Some(mut i) = info {
            i.pinned = pinned_set.contains(&i.id);
            out.push(i);
        }
    }
    let mut pruned_cache = false;
    if let Ok(mut cache) = META_CACHE.lock() {
        if cache.len() > paths.len().saturating_add(64) {
            let live: std::collections::HashSet<&PathBuf> = paths.iter().collect();
            let before = cache.len();
            cache.retain(|k, _| k.parent() != Some(d) || live.contains(k));
            pruned_cache = cache.len() != before;
        }
    }
    if parsed_any || pruned_cache {
        persist_index(d);
    }
    out.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    out
}

/// Makes a conversation that was saved in the middle of a step whole again. Every tool call a
/// model made must have an answer after it, or the next request is refused; a call that never got
/// one (the session was closed while it ran) gets a note saying so.
pub fn mend(messages: &mut Vec<Msg>) {
    let mut i = 0;
    while i < messages.len() {
        let Msg::Assistant { tool_calls, .. } = &messages[i] else {
            i += 1;
            continue;
        };
        let calls: Vec<(String, String)> = tool_calls.iter().map(|c| (c.id.clone(), c.name.clone())).collect();
        let mut end = i + 1;
        while end < messages.len() && matches!(messages[end], Msg::Tool { .. }) {
            end += 1;
        }
        let answered: Vec<String> = messages[i + 1..end].iter().filter_map(|m| match m {
            Msg::Tool { tool_call_id, .. } => Some(tool_call_id.clone()),
            _ => None,
        }).collect();
        let mut at = end;
        for (id, name) in calls {
            if !answered.contains(&id) {
                messages.insert(at, Msg::Tool { tool_call_id: id, name, content: "Not run: the session was closed before this step finished. Check what is actually there before relying on it.".to_string() });
                at += 1;
            }
        }
        i = at;
    }
    // An answer with no call before it cannot be sent either.
    let mut open: Vec<String> = Vec::new();
    messages.retain(|m| match m {
        Msg::Assistant { tool_calls, .. } => {
            open = tool_calls.iter().map(|c| c.id.clone()).collect();
            true
        }
        Msg::Tool { tool_call_id, .. } => open.contains(tool_call_id),
        _ => {
            open.clear();
            true
        }
    });
}

/// Prunes at most once a minute, avoiding 300 stat syscalls on every mid-turn autosave.
fn maybe_prune_in(d: &Path) {
    let should = LAST_PRUNE
        .lock()
        .map(|mut last| {
            let due = last.map(|t| t.elapsed() >= std::time::Duration::from_secs(60)).unwrap_or(true);
            if due {
                *last = Some(Instant::now());
            }
            due
        })
        .unwrap_or(true);
    if should {
        prune_in(d);
    }
}

/// Deletes the oldest unpinned session files beyond the limit (pinned sessions are always preserved).
fn prune_in(d: &Path) {
    let Ok(entries) = std::fs::read_dir(d) else { return };
    let pinned = load_pinned_in(d);
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| {
            let p = e.path();
            if p.extension().map(|x| x == "json").unwrap_or(false) {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.starts_with('.') {
                    return false;
                }
                let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                !pinned.contains(stem)
            } else {
                false
            }
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= KEEP {
        return;
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in files.into_iter().skip(KEEP) {
        // A session's word-for-word record goes with it.
        let _ = std::fs::remove_file(path.with_extension("history.jsonl"));
        let _ = std::fs::remove_file(&path);
        if let Ok(mut cache) = META_CACHE.lock() {
            cache.remove(&path);
        }
    }
}

/// A folder short enough for a list: the whole path when it fits in `room` characters, else its last two parts.
pub fn short_folder(path: &str, room: usize) -> String {
    if path.chars().count() <= room {
        return path.to_string();
    }
    let sep = if path.contains('\\') { '\\' } else { '/' };
    let parts: Vec<&str> = path.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [.., parent, name] => format!("\u{2026}{sep}{parent}{sep}{name}"),
        _ => path.to_string(),
    }
}

/// "just now", "5 minutes ago", "3 days ago".
pub fn ago(then: u64) -> String {
    let secs = now().saturating_sub(then);
    let (n, unit) = match secs {
        0..=59 => return "just now".to_string(),
        60..=3599 => (secs / 60, "minute"),
        3600..=86_399 => (secs / 3600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

// ---- Cross-Session BM25 Episodic Search (`session_search`) & Usage Analytics (`stats`) ----

#[derive(Debug, Clone, Serialize)]
pub struct SessionSearchHit {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub updated: u64,
    pub score: f64,
    pub snippets: Vec<String>,
}

fn tokenize_bm25(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            if cur.len() >= 2 {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= 2 {
        out.push(cur);
    }
    out
}

/// Pure-Rust BM25 + exact-phrase + recency ranked full-text search across saved conversations.
/// Powers the `session_search` LLM tool and `/search <query>`, with automatic secret redaction.
pub fn search_bm25(query: &str, cwd_filter: Option<&Path>, limit: usize, max_age_days: Option<u64>) -> Vec<SessionSearchHit> {
    search_bm25_in(&dir(), query, cwd_filter, limit, max_age_days)
}

pub fn search_bm25_in(sessions_root: &Path, query: &str, cwd_filter: Option<&Path>, limit: usize, max_age_days: Option<u64>) -> Vec<SessionSearchHit> {
    let q_trimmed = query.trim();
    let q_terms = tokenize_bm25(q_trimmed);
    if q_terms.is_empty() {
        return Vec::new();
    }
    let q_low = q_trimmed.to_lowercase();
    let cutoff = max_age_days.map(|d| now().saturating_sub(d.saturating_mul(86_400)));
    let limit = limit.clamp(1, 25);

    #[derive(Deserialize)]
    struct LightDoc {
        id: String,
        cwd: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        updated: u64,
        #[serde(default)]
        messages: Vec<Msg>,
    }

    let Ok(rd) = std::fs::read_dir(sessions_root) else {
        return Vec::new();
    };
    let mut docs: Vec<(LightDoc, HashMap<String, usize>, usize, Vec<String>)> = Vec::new();
    let mut df: HashMap<String, usize> = HashMap::new();
    let mut total_docs = 0usize;
    let mut total_len = 0usize;

    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&p) else { continue };
        let Ok(doc) = serde_json::from_str::<LightDoc>(&raw) else { continue };
        if is_scheduled(&doc.id) {
            continue;
        }
        if let Some(c) = cutoff {
            if doc.updated < c {
                continue;
            }
        }
        if let Some(folder) = cwd_filter {
            if !same_folder(&doc.cwd, folder) {
                continue;
            }
        }

        let mut tf: HashMap<String, usize> = HashMap::new();
        let mut doc_len = 0usize;
        let mut texts: Vec<String> = Vec::new();
        // Title weighs 3x so matching session titles rank cleanly at the top.
        for tok in tokenize_bm25(&doc.title) {
            *tf.entry(tok).or_insert(0) += 3;
            doc_len += 3;
        }
        for msg in &doc.messages {
            let body = match msg {
                Msg::User { content } | Msg::Images { content, .. } => format!("User: {content}"),
                Msg::Assistant { content, .. } if !content.trim().is_empty() => format!("Assistant: {content}"),
                _ => continue,
            };
            for tok in tokenize_bm25(&body) {
                *tf.entry(tok).or_insert(0) += 1;
                doc_len += 1;
            }
            texts.push(body);
        }
        if doc_len == 0 {
            continue;
        }
        // Count ALL valid corpus documents for true BM25 IDF & avg_dl (even non-matching docs!).
        total_docs += 1;
        total_len += doc_len;
        if !q_terms.iter().any(|t| tf.contains_key(t)) {
            continue;
        }
        for term in &q_terms {
            if tf.contains_key(term) {
                *df.entry(term.clone()).or_insert(0) += 1;
            }
        }
        docs.push((doc, tf, doc_len, texts));
    }

    if docs.is_empty() {
        return Vec::new();
    }
    let n_docs = total_docs.max(docs.len()) as f64;
    let avg_dl = (total_len as f64 / n_docs).max(1.0);
    let k1 = 1.5;
    let b = 0.75;
    let now_ts = now();

    let mut scored: Vec<SessionSearchHit> = docs
        .into_iter()
        .map(|(doc, tf, dl, texts)| {
            let mut score = 0.0f64;
            for term in &q_terms {
                let f = *tf.get(term).unwrap_or(&0) as f64;
                if f <= 0.0 {
                    continue;
                }
                let doc_freq = *df.get(term).unwrap_or(&0) as f64;
                let idf = ((n_docs - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
                score += idf * ((f * (k1 + 1.0)) / (f + k1 * (1.0 - b + b * (dl as f64 / avg_dl))));
            }
            // Exact phrase boost (Unicode-aware)
            if q_low.len() >= 3 && (doc.title.to_lowercase().contains(&q_low) || texts.iter().any(|t| t.to_lowercase().contains(&q_low))) {
                score *= 1.45;
            }
            // Mild recency preference (up to +15% for sessions in the last 7 days)
            let age_days = now_ts.saturating_sub(doc.updated) as f64 / 86_400.0;
            score *= 1.0 + 0.15 / (1.0 + age_days / 7.0);

            let mut snippets = Vec::new();
            for t in &texts {
                if let Some(sn) = extract_snippet(t, &q_low).or_else(|| q_terms.iter().find_map(|qt| extract_snippet(t, qt))) {
                    let (redacted, _) = crate::secrets::redact(&sn);
                    if !snippets.contains(&redacted) {
                        snippets.push(redacted);
                        if snippets.len() >= 2 {
                            break;
                        }
                    }
                }
            }
            SessionSearchHit { id: doc.id, title: doc.title, cwd: doc.cwd, updated: doc.updated, score, snippets }
        })
        .collect();

    scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| b.updated.cmp(&a.updated)));
    scored.truncate(limit);
    scored
}

/// Reads a compact, secret-redacted excerpt from a specific past session by ID (for `session_search` drill-down).
#[allow(dead_code)]
pub fn read_session_excerpt(id: &str, max_chars: usize) -> Result<String, String> {
    read_session_excerpt_in(&dir(), id, max_chars)
}

/// Reads a compact, secret-redacted excerpt from `sessions_root/<id>.json` (safe on blocking pool threads).
pub fn read_session_excerpt_in(sessions_root: &Path, id: &str, max_chars: usize) -> Result<String, String> {
    if id.is_empty() || id.contains(['/', '\\', '.']) {
        return Err(format!("Invalid session id \"{id}\"."));
    }
    let path = sessions_root.join(format!("{id}.json"));
    let text = std::fs::read_to_string(&path).map_err(|e| format!("No saved session found with id \"{id}\": {e}"))?;
    let saved: Saved = serde_json::from_str(&text).map_err(|e| format!("Could not read session \"{id}\": {e}"))?;
    let mut out = format!("Session {} ({}, updated {})\nFolder: {}\nModel: {}\n\n", saved.id, saved.title, ago(saved.updated), saved.cwd, saved.model);
    for msg in &saved.messages {
        match msg {
            Msg::User { content } | Msg::Images { content, .. } => {
                out.push_str(&format!("User: {}\n\n", crate::tools::clip(content.trim(), 600)));
            }
            Msg::Assistant { content, .. } if !content.trim().is_empty() => {
                out.push_str(&format!("Assistant: {}\n\n", crate::tools::clip(content.trim(), 900)));
            }
            _ => {}
        }
        if out.len() >= max_chars {
            break;
        }
    }
    let (clean, _) = crate::secrets::redact(&crate::tools::clip(&out, max_chars));
    Ok(clean)
}

#[derive(Debug, Default, Serialize)]
pub struct UsageStats {
    pub sessions: usize,
    pub total_turns: usize,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub models: Vec<(String, usize, f64)>,
    pub projects: Vec<(String, usize)>,
}

/// Aggregates usage, token, cache hit rate, cost, and top models across saved sessions (`lscode stats` / `/stats`).
pub fn compute_stats(days: Option<u64>) -> UsageStats {
    compute_stats_in(&dir(), days)
}

pub fn compute_stats_in(sessions_root: &Path, days: Option<u64>) -> UsageStats {
    // Zero-allocation streaming turn counter: skips multi-MB base64 images & tool outputs cleanly.
    fn count_user_messages<'de, D>(de: D) -> Result<usize, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct MsgItem(bool);
        impl<'de> Deserialize<'de> for MsgItem {
            fn deserialize<D2: serde::Deserializer<'de>>(d2: D2) -> Result<Self, D2::Error> {
                struct MV;
                impl<'de> serde::de::Visitor<'de> for MV {
                    type Value = MsgItem;
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("a message")
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<MsgItem, A::Error> {
                        let mut is_user = false;
                        while let Some(k) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                            if k == "role" {
                                if let Ok(v) = map.next_value::<std::borrow::Cow<'de, str>>() {
                                    if v == "user" || v == "images" {
                                        is_user = true;
                                    }
                                }
                            } else {
                                let _ = map.next_value::<serde::de::IgnoredAny>()?;
                            }
                        }
                        Ok(MsgItem(is_user))
                    }
                }
                d2.deserialize_any(MV)
            }
        }
        struct SeqV;
        impl<'de> serde::de::Visitor<'de> for SeqV {
            type Value = usize;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a message list")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
                let mut n = 0usize;
                while let Some(MsgItem(u)) = seq.next_element()? {
                    if u {
                        n += 1;
                    }
                }
                Ok(n)
            }
        }
        de.deserialize_seq(SeqV)
    }

    #[derive(Deserialize)]
    struct StatDoc {
        id: String,
        #[serde(default)]
        cwd: String,
        #[serde(default)]
        updated: u64,
        #[serde(default)]
        model: String,
        #[serde(default)]
        totals: Totals,
        #[serde(default, deserialize_with = "count_user_messages")]
        messages: usize,
    }

    let cutoff = days.map(|d| now().saturating_sub(d.saturating_mul(86_400)));
    let Ok(rd) = std::fs::read_dir(sessions_root) else {
        return UsageStats::default();
    };
    let mut stats = UsageStats::default();
    let mut by_model: HashMap<String, (usize, f64)> = HashMap::new();
    let mut by_project: HashMap<String, (String, usize)> = HashMap::new();

    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(file) = std::fs::File::open(&p) else { continue };
        let reader = std::io::BufReader::with_capacity(64 * 1024, file);
        let Ok(doc) = serde_json::from_reader::<_, StatDoc>(reader) else { continue };
        if is_scheduled(&doc.id) {
            continue;
        }
        if let Some(c) = cutoff {
            if doc.updated < c {
                continue;
            }
        }
        stats.sessions += 1;
        stats.total_turns += doc.messages;
        stats.input_tokens += doc.totals.input_tokens;
        stats.cached_tokens += doc.totals.cached_tokens;
        stats.output_tokens += doc.totals.output_tokens;
        stats.cost_usd += doc.totals.value_usd;
        if !doc.model.trim().is_empty() {
            let e = by_model.entry(doc.model.clone()).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += doc.totals.value_usd;
        }
        if !doc.cwd.trim().is_empty() {
            let norm = doc.cwd.trim().trim_end_matches(['/', '\\']).replace('\\', "/");
            let key = if cfg!(windows) { norm.to_ascii_lowercase() } else { norm.clone() };
            let e = by_project.entry(key).or_insert_with(|| (doc.cwd.clone(), 0));
            e.1 += 1;
        }
    }

    stats.models = by_model.into_iter().map(|(m, (c, usd))| (m, c, usd)).collect();
    stats.models.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal)));
    stats.projects = by_project.into_values().collect();
    stats.projects.sort_by(|a, b| b.1.cmp(&a.1));
    stats
}

impl UsageStats {
    pub fn format_report(&self, days: Option<u64>) -> String {
        let span = match days {
            Some(d) => format!("last {d} day{}", if d == 1 { "" } else { "s" }),
            None => "all saved sessions".to_string(),
        };
        let cache_pct = if self.input_tokens > 0 {
            (self.cached_tokens as f64 / self.input_tokens as f64) * 100.0
        } else {
            0.0
        };
        let fmt_tok = |n: u64| -> String {
            if n >= 1_000_000 {
                format!("{:.2}M", n as f64 / 1_000_000.0)
            } else if n >= 1_000 {
                format!("{:.1}k", n as f64 / 1_000.0)
            } else {
                n.to_string()
            }
        };
        let mut out = format!(
            "LS Code Usage Analytics ({span})\n  Sessions: {}   ·   User turns: {}\n  Tokens:   {} input ({:.0}% cached)   ·   {} output\n  Cost:     ${:.4}",
            self.sessions,
            self.total_turns,
            fmt_tok(self.input_tokens),
            cache_pct,
            fmt_tok(self.output_tokens),
            self.cost_usd
        );
        if !self.models.is_empty() {
            out.push_str("\n\nTop models:");
            for (m, count, usd) in self.models.iter().take(8) {
                out.push_str(&format!("\n  - {m:<34} {count:>3} session{}   (${usd:.4})", if *count == 1 { " " } else { "s" }));
            }
        }
        if !self.projects.is_empty() {
            out.push_str("\n\nTop workspaces:");
            for (proj, count) in self.projects.iter().take(5) {
                out.push_str(&format!("\n  - {:<42} {count:>3} session{}", short_folder(proj, 40), if *count == 1 { "" } else { "s" }));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_match_however_they_are_written() {
        assert!(same_folder("/home/sam/proj/", Path::new("/home/sam/proj")));
        assert!(!same_folder("/home/sam/proj2", Path::new("/home/sam/proj")));
        if cfg!(windows) {
            assert!(same_folder("C:\\Work\\App", Path::new("c:/work/app")));
        }
    }

    #[test]
    fn a_long_folder_is_shown_by_its_last_two_parts() {
        assert_eq!(short_folder("E:\\Work\\app", 40), "E:\\Work\\app");
        assert_eq!(short_folder("C:\\Users\\sam\\AppData\\Local\\Temp\\projects\\global-sites\\part5", 40), "\u{2026}\\global-sites\\part5");
        assert_eq!(short_folder("/home/sam/work/clients/acme/websites/shop/frontend", 40), "\u{2026}/shop/frontend");
    }

    #[test]
    fn times_read_naturally() {
        assert_eq!(ago(now()), "just now");
        assert_eq!(ago(now() - 60), "1 minute ago");
        assert_eq!(ago(now() - 7200), "2 hours ago");
        assert_eq!(ago(now() - 3 * 86_400), "3 days ago");
    }

    #[test]
    fn a_conversation_saved_in_the_middle_of_a_step_is_made_whole() {
        use crate::api::ToolCall;
        let call = |id: &str| ToolCall { id: id.into(), name: "shell".into(), arguments: "{}".into() };
        let mut m = vec![
            Msg::User { content: "go".into() },
            Msg::Assistant { content: String::new(), tool_calls: vec![call("a"), call("b")], reasoning_details: Vec::new() },
            Msg::Tool { tool_call_id: "a".into(), name: "shell".into(), content: "ok".into() },
        ];
        mend(&mut m);
        assert_eq!(m.len(), 4, "the call that never ran gets an answer");
        assert!(matches!(&m[3], Msg::Tool { tool_call_id, content, .. } if tool_call_id == "b" && content.starts_with("Not run")));
        let whole = m.len();
        mend(&mut m);
        assert_eq!(m.len(), whole, "a whole conversation is left alone");
        // An answer whose call is gone is dropped.
        let mut m = vec![Msg::Tool { tool_call_id: "x".into(), name: "shell".into(), content: "ok".into() }, Msg::User { content: "hi".into() }];
        mend(&mut m);
        assert_eq!(m.len(), 1);
        assert!(matches!(&m[0], Msg::User { .. }));
    }

    #[test]
    fn a_scheduled_tasks_run_is_told_from_a_conversation() {
        let slot = scheduled_slot("ac715512");
        assert!(is_scheduled(&slot) && file(&slot).ends_with("s_sched_ac715512.json"));
        assert!(!is_scheduled("s_0123456789abcdef0123456789abcdef") && !is_scheduled(""));
    }

    #[test]
    fn ids_cannot_escape_the_folder() {
        assert!(file("../../etc/passwd").ends_with("etcpasswd.json"));
    }

    #[test]
    fn extract_snippet_handles_ascii_and_unicode_case_expansion() {
        let s = extract_snippet("Hello world, checking Performance optimizations in LSCode!", "performance").unwrap();
        assert!(s.contains("Performance"));
        // Turkish capital dotted I ('\u{0130}', 2 bytes) lowercases to "i\u{0307}" (3 bytes),
        // which used to panic or return empty when slicing original text by lowercased byte offsets.
        let uni = "\u{0130}\u{0130}\u{0130} searching target needle here";
        let hit = extract_snippet(uni, "needle").unwrap();
        assert!(hit.contains("needle"));
        assert!(extract_snippet("nothing matches", "xyz").is_none());
    }

    #[test]
    fn bm25_session_search_ranks_relevant_sessions_and_computes_stats() {
        let root = std::env::temp_dir().join(format!("lscode-bm25-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let make = |id: &str, title: &str, user_msg: &str, model: &str, inp: u64, out: u64, cost: f64| {
            let s = Saved {
                id: id.into(),
                cwd: root.display().to_string(),
                title: title.into(),
                named: false,
                updated: now(),
                model: model.into(),
                messages: vec![Msg::User { content: user_msg.into() }, Msg::Assistant { content: "Done.".into(), tool_calls: Vec::new(), reasoning_details: Vec::new() }],
                transcript: Vec::new(),
                totals: Totals { input_tokens: inp, output_tokens: out, cached_tokens: inp / 2, value_usd: cost, ..Totals::default() },
                goal: None,
                settings: None,
                summary: None,
                ledger: Default::default(),
                timers: Default::default(),
                external_sessions: HashMap::new(),
                parent_session: None,
            };
            std::fs::write(root.join(format!("{id}.json")), serde_json::to_string(&s).unwrap()).unwrap();
        };
        make("s_1", "Fix PostgreSQL migration lock", "Investigate deadlock in postgres migration script", "sub:codex/gpt-6.3-astra", 10_000, 500, 0.0);
        make("s_2", "CSS navbar alignment", "Center the navbar button on mobile", "sub:agy/gemini-4-neon", 4_000, 300, 0.02);

        let hits = search_bm25_in(&root, "postgres migration deadlock", None, 5, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "s_1");
        assert!(!hits[0].snippets.is_empty());

        let st = compute_stats_in(&root, None);
        assert_eq!(st.sessions, 2);
        assert_eq!(st.total_turns, 2);
        assert_eq!(st.input_tokens, 14_000);
        assert_eq!(st.output_tokens, 800);
        assert!(st.format_report(None).contains("50% cached"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wave4_session_pinning_preserves_updated_and_exempts_from_pruning() {
        let root = std::env::temp_dir().join(format!("lscode-pin-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let total = KEEP + 6;
        for i in 0..total {
            let id = format!("s_{i:04}");
            let s = Saved {
                id: id.clone(),
                cwd: root.display().to_string(),
                title: format!("Session {i}"),
                named: false,
                updated: 1_700_000_000 + (i as u64),
                model: "m".into(),
                messages: vec![Msg::User { content: "hi".into() }],
                transcript: vec![Event::UserMessage("hi".into())],
                totals: Totals::default(),
                goal: None,
                settings: None,
                summary: None,
                ledger: Default::default(),
                timers: Default::default(),
                external_sessions: HashMap::new(),
                parent_session: None,
            };
            std::fs::write(root.join(format!("{id}.json")), serde_json::to_string(&s).unwrap()).unwrap();
        }
        // Pin the very first session (`s_0000`) and verify its JSON mtime & `updated` are untouched.
        let p0 = root.join("s_0000.json");
        let mtime_before = std::fs::metadata(&p0).unwrap().modified().unwrap();
        assert_eq!(set_pinned_in(&root, "s_0000", true).unwrap(), true);
        let mtime_after = std::fs::metadata(&p0).unwrap().modified().unwrap();
        assert_eq!(mtime_before, mtime_after, "pinning must not mutate session JSON file mtime");

        // Verify list_all_in marks s_0000 as pinned and leaves s_0001 unpinned.
        let before = list_all_in(&root);
        let info0 = before.iter().find(|s| s.id == "s_0000").unwrap();
        assert!(info0.pinned && info0.updated == 1_700_000_000);
        assert!(!before.iter().find(|s| s.id == "s_0001").unwrap().pinned);

        // Run prune_in: s_0000 MUST survive even when older than KEEP unpinned files.
        prune_in(&root);
        assert!(p0.is_file(), "pinned session must be exempt from pruning");
        let remaining_unpinned = list_all_in(&root).into_iter().filter(|s| !s.pinned).count();
        assert_eq!(remaining_unpinned, KEEP, "unpinned count should be pruned to KEEP");

        // Unpin works cleanly too.
        assert_eq!(set_pinned_in(&root, "s_0000", false).unwrap(), false);
        assert!(!is_pinned_in(&root, "s_0000"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
