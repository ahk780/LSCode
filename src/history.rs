//! Saved sessions, so a conversation can be picked up again later (`/resume`, `lscode --continue`).
//!
//! After every task the engine writes the session to `~/.lscode/sessions/<id>.json`: the
//! conversation the model sees, and the transcript the screen shows. Sessions are listed per folder,
//! newest first. Old ones are pruned so the folder does not grow without end.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agent::{Event, Totals};
use crate::api::Msg;
use crate::settings::home_dir;

/// Saved sessions kept in total, across all folders (fast persistent `.fts.idx` scales easily past 2,000).
const KEEP: usize = 2_000;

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

/// Runs `f` over `items` on a few threads and gives the results back in order. For going through
/// saved conversations that are not known yet, each of which can be 25 MB of JSON: more threads
/// than this would hold more of them in memory at once than it is worth.
fn side_by_side<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    const THREADS: usize = 4;
    if items.is_empty() {
        return Vec::new();
    }
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(THREADS).min(items.len());
    if threads < 2 {
        return items.iter().map(f).collect();
    }
    let at = std::sync::atomic::AtomicUsize::new(0);
    let done: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = at.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let r = f(item);
                    done.lock().unwrap().push((i, r));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

fn file_stamp(meta: &std::fs::Metadata) -> Option<FileStamp> {
    let mtime = meta.modified().ok()?;
    let dur = mtime.duration_since(UNIX_EPOCH).unwrap_or_default();
    Some((dur.as_secs(), dur.subsec_nanos(), meta.len()))
}

/// On Windows the directory listing already includes these fields. As when opening a file,
/// a link needs the target's stamp, not the stamp of the link itself.
fn entry_stamp(entry: &std::fs::DirEntry) -> Option<FileStamp> {
    let meta = entry.metadata().ok()?;
    if meta.is_symlink() {
        file_stamp(&std::fs::metadata(entry.path()).ok()?)
    } else {
        file_stamp(&meta)
    }
}

/// A save can replace a file after the directory listing. Always cache the stamp of the file
/// actually opened, never a new stamp on old data (or vice versa).
fn read_stamped(path: &Path) -> Option<(FileStamp, Vec<u8>)> {
    let mut file = std::fs::File::open(path).ok()?;
    let stamp = file_stamp(&file.metadata().ok()?)?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes).ok()?;
    Some((stamp, bytes))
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
    /// Optional, inert team draft. Decode it separately so an incompatible draft can never block opening a chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collab_checkpoint: Option<serde_json::Value>,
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
    // Another writer can replace `path` immediately after the rename. Only the closed temp
    // file is guaranteed to contain our version of the conversation.
    let saved_stamp = std::fs::metadata(&tmp).ok().and_then(|m| file_stamp(&m));
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("could not write {}: {e}", path.display())
    })?;
    // Keep the metadata cache + persistent index fresh immediately so other processes (like lscode app)
    // pick up the new mtime/size/title without re-parsing this multi-MB session JSON.
    if let Some(stamp) = saved_stamp {
        let info = (!s.messages.is_empty()).then(|| SavedInfo {
            tasks: s.transcript.iter().filter(|e| matches!(e, Event::UserMessage(_))).count(),
            id: s.id.clone(),
            cwd: s.cwd.clone(),
            title: s.title.clone(),
            named: s.named,
            updated: s.updated,
            parent_session: s.parent_session.clone(),
            pinned: false,
        });
        sync_index_from_disk(d);
        if let Ok(mut cache) = META_CACHE.lock() {
            cache.insert(path.clone(), (stamp, info));
        }
        persist_index(d);
    }
    let pruned = maybe_prune_in(d);
    // A search always revalidates the entries itself, even between background updates.
    if pruned || (!is_scheduled(&s.id) && !s.messages.is_empty() && fts_update_is_due(&path)) {
        refresh_fts_soon(d);
    }
    Ok(())
}

/// The most one session's word-for-word record may grow to.
const MAX_ARCHIVE_BYTES: u64 = 40 * 1024 * 1024;

pub(crate) fn journal_file(id: &str) -> PathBuf {
    file(id).with_extension("rewind")
}

fn archive_file(id: &str) -> PathBuf {
    file(id).with_extension("history.jsonl")
}

/// Adds messages that are about to be summarized away to the session's word-for-word record: one
/// message per line. The model is told where it is, so an exact earlier detail can be looked up.
pub fn archive(id: &str, messages: &[Msg]) -> Result<(PathBuf, String), String> {
    let path = archive_file(id);
    let note = archive_range(&path, messages, MAX_ARCHIVE_BYTES)?;
    Ok((path, note))
}

fn archive_range(path: &Path, messages: &[Msg], limit: u64) -> Result<String, String> {
    use std::io::Write;
    let write = |file: &mut std::fs::File| -> std::io::Result<(u64, u64, usize)> {
        let start = std::io::Seek::seek(file, std::io::SeekFrom::End(0))?;
        let (mut end, mut count) = (start, 0);
        for m in messages {
            // Pictures are large and useless as text; a note stands in for each.
            let line = match m {
                Msg::Images { content, images } => serde_json::to_string(&Msg::User {
                    content: format!("{content} ({} picture{} left out of this record)", images.len(), if images.len() == 1 { "" } else { "s" }),
                }),
                other => serde_json::to_string(other),
            };
            let mut line = line?;
            line.push('\n');
            if end.saturating_add(line.len() as u64) > limit {
                break;
            }
            if let Err(e) = file.write_all(line.as_bytes()) {
                let _ = file.set_len(end);
                return Err(e);
            }
            end += line.len() as u64;
            count += 1;
        }
        file.sync_data()?;
        Ok((start, end, count))
    };
    let save = || -> std::io::Result<(u64, u64, usize)> {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(path)?;
        file.try_lock().map_err(std::io::Error::other)?;
        let saved = write(&mut file);
        // Given back here, not left to the closing of the file: a program that is being started at this
        // moment holds a copy of every open file until it begins, and the lock would stay with that copy.
        let _ = file.unlock();
        saved
    };
    let n = messages.len();
    let (start, end, count) = save().map_err(|e| format!("Archive error ({e}). Messages [0,{n}) not confirmed saved."))?;
    let mut note = format!("Archive saved messages [0,{count}) of {n} from this compaction, bytes [{start},{end}).");
    if count < n {
        note.push_str(&format!(" Missing [{count},{n}) due to size limit."));
    }
    let manifest = path.with_extension("coverage");
    let mut ranges: Vec<serde_json::Value> = std::fs::read(&manifest).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let decisions: Vec<_> = messages
        .iter()
        .rev()
        .filter_map(|m| match m {
            Msg::User { content } if !content.starts_with('[') => Some(crate::tools::clip(&crate::secrets::redact(content).0, 240)),
            _ => None,
        })
        .take(3)
        .collect();
    ranges.push(serde_json::json!({"bytes":[start,end],"saved":count,"total":n,"user_decisions":decisions}));
    ranges.drain(..ranges.len().saturating_sub(32));
    if crate::mcp_auth::write_private(&manifest, &serde_json::to_string(&ranges).unwrap()).is_err() {
        note.push_str(" Coverage manifest unavailable.");
    }
    Ok(note)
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
#[allow(dead_code)]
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
        remove_companions(&path);
        let d = dir();
        if let Ok(mut cache) = META_CACHE.lock() {
            cache.remove(&path);
        }
        if is_pinned_in(&d, id) {
            let _ = set_pinned_in(&d, id, false);
        }
        persist_index(&d);
        let index = search_index(&d);
        let mut index = index.lock().unwrap_or_else(|e| e.into_inner());
        index.sync_from_disk(&d);
        index.skipped.remove(&path);
        if index.entries.remove(&path).is_some() {
            index.snapshot = None;
            index.persist(&d);
        }
    }
    res
}

fn remove_companions(path: &Path) {
    for ext in ["history.jsonl", "history.coverage", "rewind"] {
        let _ = std::fs::remove_file(path.with_extension(ext));
    }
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
    read_header(path)
}

fn read_header(path: &Path) -> (Option<SavedInfo>, bool) {
    let Some((stamp, bytes)) = read_stamped(path) else { return (None, false) };
    let info = serde_json::from_slice::<SavedHeader>(&bytes).ok().and_then(|s| {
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
    let paths: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension()? != "json" || p.file_name()?.to_str().is_some_and(|n| n.starts_with('.')) {
                return None;
            }
            Some((p, entry_stamp(&e)?))
        })
        .collect();
    let pinned_set = load_pinned_in(d);
    let mut out: Vec<SavedInfo> = Vec::with_capacity(paths.len());
    let mut missing = Vec::new();
    let mut dirty = false;
    {
        // The common case (no files changed) needs neither worker threads nor a lock per row.
        let mut cache = META_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        for (p, stamp) in &paths {
            match cache.get(p) {
                Some((seen, info)) if seen == stamp => out.extend(info.clone()),
                _ => missing.push(p),
            }
        }
        if cache.len() > paths.len().saturating_add(64) {
            let live: HashSet<_> = paths.iter().map(|(p, _)| p).collect();
            let before = cache.len();
            cache.retain(|k, _| k.parent() != Some(d) || live.contains(k));
            dirty = cache.len() != before;
        }
    }
    for (info, parsed) in side_by_side(&missing, |p| read_header(p)) {
        dirty |= parsed;
        out.extend(info);
    }
    if dirty {
        persist_index(d);
    }
    for i in &mut out {
        i.pinned = pinned_set.contains(&i.id);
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

/// Prunes at most once a minute. Refresh the search index once for the whole save, not once
/// per file removed.
fn maybe_prune_in(d: &Path) -> bool {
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
    should && prune_in(d)
}

/// Deletes the oldest unpinned session files beyond the limit (pinned sessions are always preserved).
fn prune_in(d: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(d) else { return false };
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
        return false;
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    let mut removed = false;
    for (_, path) in files.into_iter().skip(KEEP) {
        if std::fs::remove_file(&path).is_err() {
            continue;
        }
        // A session's word-for-word record goes with it.
        remove_companions(&path);
        if let Ok(mut cache) = META_CACHE.lock() {
            cache.remove(&path);
        }
        removed = true;
    }
    removed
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

// ---- Persistent Incremental BM25+/BM25F Cross-Session Search (`session_search`, `/search`, `lscode search`) & Analytics ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSearchHit {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub updated: u64,
    pub score: f64,
    pub snippets: Vec<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub matched_files: Vec<String>,
    #[serde(default)]
    pub matched_terms: Vec<String>,
}

/// Structured query supporting free-text, `"exact phrases"`, `-negations`, and inline filters
/// (`file:`, `role:`, `project:`, `model:`, `days:`, `after:`, `before:`).
#[derive(Debug, Clone, Default)]
pub struct SessionSearchQuery {
    pub raw: String,
    pub terms: Vec<String>,
    pub phrases: Vec<String>,
    pub exclude: Vec<String>,
    pub cwd_filter: Option<PathBuf>,
    pub project_filter: Option<String>,
    pub file_filter: Option<String>,
    pub role_filter: Option<String>,
    pub model_filter: Option<String>,
    pub after_epoch: Option<u64>,
    pub before_epoch: Option<u64>,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FtsSnippet {
    role: String,
    turn: usize,
    text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FtsEntry {
    mtime_secs: u64,
    mtime_nanos: u32,
    len: u64,
    #[serde(default)]
    arch_mtime_secs: u64,
    #[serde(default)]
    arch_mtime_nanos: u32,
    #[serde(default)]
    arch_len: u64,
    id: String,
    cwd: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    updated: u64,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    tf_title: HashMap<String, u32>,
    #[serde(default)]
    tf_user: HashMap<String, u32>,
    #[serde(default)]
    tf_assistant: HashMap<String, u32>,
    #[serde(default)]
    tf_files: HashMap<String, u32>,
    #[serde(default)]
    tf_tools: HashMap<String, u32>,
    #[serde(default)]
    doc_len: u32,
    #[serde(default)]
    snippets: Vec<FtsSnippet>,
}

#[derive(Deserialize)]
struct FtsDiskIndex {
    version: u32,
    entries: HashMap<String, FtsEntry>,
}

/// [`FtsDiskIndex`] as it is written, from the entries where they are.
#[derive(Serialize)]
struct FtsDiskIndexRef<'a> {
    version: u32,
    entries: HashMap<&'a str, &'a FtsEntry>,
}

const FTS_INDEX_VERSION: u32 = 3;

/// Immutable in-memory inverted index snapshot built lazily from `SearchIndex.entries`
/// so live keystroke searches run in O(log V + matching_docs) instead of O(N * vocab).
struct SearchSnapshot {
    entries: Vec<Arc<FtsEntry>>,
    titles_compact: Vec<String>,
    sorted_terms: Vec<String>,
    postings: Vec<Vec<usize>>,
    total_len: u64,
}

impl SearchSnapshot {
    fn build(entries: Vec<Arc<FtsEntry>>) -> Self {
        let mut titles_compact = Vec::with_capacity(entries.len());
        let mut total_len = 0u64;
        let mut map: HashMap<String, Vec<usize>> = HashMap::new();
        for (doc_idx, e) in entries.iter().enumerate() {
            titles_compact.push(compact_alnum(&e.title));
            total_len += e.doc_len as u64;
            let mut doc_terms: HashSet<&str> = HashSet::new();
            for field in [&e.tf_title, &e.tf_user, &e.tf_assistant, &e.tf_files, &e.tf_tools] {
                for k in field.keys() {
                    doc_terms.insert(k.as_str());
                }
            }
            for term in doc_terms {
                map.entry(term.to_string()).or_default().push(doc_idx);
            }
        }
        let mut pairs: Vec<(String, Vec<usize>)> = map.into_iter().collect();
        pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut sorted_terms = Vec::with_capacity(pairs.len());
        let mut postings = Vec::with_capacity(pairs.len());
        for (t, p) in pairs {
            sorted_terms.push(t);
            postings.push(p);
        }
        Self { entries, titles_compact, sorted_terms, postings, total_len }
    }

    fn collect_term_docs(&self, term: &str, out: &mut HashSet<usize>) {
        let start = self.sorted_terms.partition_point(|k| k.as_str() < term);
        if start < self.sorted_terms.len() && self.sorted_terms[start] == term {
            for &doc_idx in &self.postings[start] {
                out.insert(doc_idx);
            }
        }
        if term.chars().count() >= 3 {
            let mut i = start;
            let mut scanned = 0usize;
            while i < self.sorted_terms.len() && self.sorted_terms[i].starts_with(term) && scanned < 256 {
                for &doc_idx in &self.postings[i] {
                    out.insert(doc_idx);
                }
                i += 1;
                scanned += 1;
            }
        }
    }
}

/// Only one refresh per folder, including when a foreground search meets a background save.
/// Ranking uses a snapshot of Arcs and doesn't hold up the next refresh.
#[derive(Default)]
struct SearchIndex {
    stamp: Option<FileStamp>,
    dirty: bool,
    entries: HashMap<PathBuf, Arc<FtsEntry>>,
    snapshot: Option<Arc<SearchSnapshot>>,
    // Scheduled runs and malformed files aren't part of the persistent search index. Remember
    // checking them until the file changes. An I/O failure, on the other hand, must be retried.
    skipped: HashMap<PathBuf, FileStamp>,
}

fn search_index(d: &Path) -> Arc<Mutex<SearchIndex>> {
    static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<SearchIndex>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut folders = FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    folders.entry(d.to_path_buf()).or_default().clone()
}

fn fts_index_path(d: &Path) -> PathBuf {
    d.join(".fts.idx")
}

fn light_stem_word(word: &str) -> String {
    let w = word.to_ascii_lowercase();
    if w.len() <= 3 {
        return w;
    }
    for (suf, min_stem, repl) in [
        ("ations", 3, "at"),
        ("ation", 3, "at"),
        ("ments", 3, ""),
        ("ment", 3, ""),
        ("ities", 3, ""),
        ("ingly", 3, ""),
        ("edly", 3, ""),
        ("ing", 3, ""),
        ("ies", 3, "y"),
        ("ied", 3, "y"),
        ("ers", 3, ""),
        ("est", 3, ""),
        ("ion", 3, ""),
        ("ed", 3, ""),
        ("es", 3, ""),
        ("ly", 3, ""),
        ("s", 3, ""),
    ] {
        if let Some(stem) = w.strip_suffix(suf) {
            if stem.len() >= min_stem && !stem.ends_with('s') {
                return format!("{stem}{repl}");
            }
        }
    }
    w
}

fn is_fts_stopword(w: &str) -> bool {
    matches!(
        w,
        "the" | "and" | "for" | "with" | "that" | "this" | "from" | "are" | "was" | "were"
            | "have" | "has" | "had" | "not" | "but" | "you" | "your" | "our" | "into" | "onto"
            | "about" | "just" | "very" | "also" | "can" | "will" | "would" | "could" | "should"
            | "been" | "being" | "what" | "when" | "where" | "which" | "there" | "their" | "then"
            | "than" | "them" | "they" | "some" | "more" | "only" | "each" | "does" | "did"
    )
}

/// Splits identifiers on camelCase, snake_case, kebab-case, and path delimiters, drops stop-words,
/// and applies lightweight English stemming so `run_migration` matches `migrate` / `migrations`.
pub fn tokenize_bm25(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chunk = String::new();
    let flush = |chunk: &mut String, out: &mut Vec<String>| {
        if chunk.is_empty() {
            return;
        }
        // Split camelCase transitions inside alphanumeric chunks (`getUserById` -> `get`, `User`, `By`, `Id`).
        let chars: Vec<char> = chunk.chars().collect();
        let mut start = 0usize;
        let mut subparts: Vec<String> = Vec::new();
        for i in 1..chars.len() {
            let prev = chars[i - 1];
            let cur = chars[i];
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
            let boundary = (prev.is_lowercase() && cur.is_uppercase())
                || (prev.is_uppercase() && cur.is_uppercase() && next_lower)
                || (prev.is_ascii_alphabetic() && cur.is_ascii_digit())
                || (prev.is_ascii_digit() && cur.is_ascii_alphabetic());
            if boundary {
                let piece: String = chars[start..i].iter().collect();
                if piece.len() >= 2 {
                    subparts.push(piece.to_lowercase());
                }
                start = i;
            }
        }
        let tail: String = chars[start..].iter().collect();
        if tail.len() >= 2 {
            subparts.push(tail.to_lowercase());
        }
        let whole = chunk.to_lowercase();
        if whole.len() >= 2 && !is_fts_stopword(&whole) {
            let stemmed = light_stem_word(&whole);
            if stemmed.len() >= 2 {
                out.push(stemmed);
            }
        }
        if subparts.len() > 1 {
            for sp in subparts {
                if sp.len() >= 2 && !is_fts_stopword(&sp) {
                    let st = light_stem_word(&sp);
                    if st.len() >= 2 && out.last().map(String::as_str) != Some(st.as_str()) {
                        out.push(st);
                    }
                }
            }
        }
        chunk.clear();
    };
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            chunk.push(ch);
        } else {
            flush(&mut chunk, &mut out);
        }
    }
    flush(&mut chunk, &mut out);
    out
}

fn parse_ymd_epoch(s: &str, end_of_day: bool) -> Option<u64> {
    let parts: Vec<&str> = s.trim().split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y: i32 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let d: u32 = parts[2].parse().ok()?;
    let nd = chrono::NaiveDate::from_ymd_opt(y, m, d)?;
    let dt = if end_of_day { nd.and_hms_opt(23, 59, 59)? } else { nd.and_hms_opt(0, 0, 0)? };
    let ts = dt.and_utc().timestamp();
    if ts >= 0 { Some(ts as u64) } else { None }
}

/// Parses inline qualifiers (`file:`, `role:`, `project:`, `model:`, `days:`, `after:`, `before:`),
/// `"quoted phrases"`, and `-excluded` terms out of a user search query.
pub fn parse_session_query(raw: &str, cwd_filter: Option<&Path>, limit: usize, max_age_days: Option<u64>) -> SessionSearchQuery {
    let mut q = SessionSearchQuery {
        raw: raw.trim().to_string(),
        cwd_filter: cwd_filter.map(Path::to_path_buf),
        limit: limit.clamp(1, 50),
        ..SessionSearchQuery::default()
    };
    if let Some(d) = max_age_days {
        q.after_epoch = Some(now().saturating_sub(d.saturating_mul(86_400)));
    }
    let mut chars = raw.trim().chars().peekable();
    let mut free_parts: Vec<String> = Vec::new();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let mut phrase = String::new();
            while let Some(c) = chars.next() {
                if c == '"' {
                    break;
                }
                phrase.push(c);
            }
            let p = phrase.trim().to_lowercase();
            if p.len() >= 2 {
                q.phrases.push(p.clone());
                free_parts.push(p);
            }
            continue;
        }
        let mut tok = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            tok.push(c);
            chars.next();
        }
        if let Some(neg) = tok.strip_prefix('-') {
            if neg.len() >= 2 {
                q.exclude.extend(tokenize_bm25(neg));
                continue;
            }
        }
        if let Some((k, v)) = tok.split_once(':') {
            let val = v.trim_matches('"').trim();
            if !val.is_empty() {
                match k.to_ascii_lowercase().as_str() {
                    "file" | "path" => { q.file_filter = Some(val.to_ascii_lowercase()); continue; }
                    "role" => { q.role_filter = Some(val.to_ascii_lowercase()); continue; }
                    "project" | "cwd" | "dir" => { q.project_filter = Some(val.to_ascii_lowercase()); continue; }
                    "model" => { q.model_filter = Some(val.to_ascii_lowercase()); continue; }
                    "days" => {
                        if let Ok(d) = val.parse::<u64>() {
                            q.after_epoch = Some(now().saturating_sub(d.saturating_mul(86_400)));
                            continue;
                        }
                    }
                    "after" | "since" => {
                        if let Some(ts) = parse_ymd_epoch(val, false) {
                            q.after_epoch = Some(ts);
                            continue;
                        }
                    }
                    "before" | "until" => {
                        if let Some(ts) = parse_ymd_epoch(val, true) {
                            q.before_epoch = Some(ts);
                            continue;
                        }
                    }
                    _ => {}
                }
            }
        }
        free_parts.push(tok);
    }
    let free_joined = free_parts.join(" ");
    let mut seen = HashSet::new();
    for t in tokenize_bm25(&free_joined) {
        if seen.insert(t.clone()) {
            q.terms.push(t);
        }
    }
    // If user typed a multi-word free query with no explicit quotes, keep a soft phrase boost candidate.
    if q.phrases.is_empty() && free_parts.len() >= 2 {
        let p = free_joined.trim().to_lowercase();
        if p.len() >= 4 {
            q.phrases.push(p);
        }
    }
    q
}

fn push_tf(map: &mut HashMap<String, u32>, text: &str) -> u32 {
    let mut added = 0u32;
    for tok in tokenize_bm25(text) {
        *map.entry(tok).or_insert(0) += 1;
        added += 1;
    }
    added
}

/// Evicts the lowest-frequency terms when a field map exceeds `cap`, so important late-session
/// terms are never blinded by early filler words hitting a first-come cap.
fn trim_tf_to_cap(map: &mut HashMap<String, u32>, cap: usize) {
    if map.len() <= cap {
        return;
    }
    let mut entries: Vec<(String, u32)> = map.drain().collect();
    entries.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.len().cmp(&a.0.len())).then_with(|| a.0.cmp(&b.0)));
    entries.truncate(cap);
    for (k, v) in entries {
        map.insert(k, v);
    }
}

fn extract_tool_call_files_and_text(calls: &[crate::api::ToolCall], files: &mut Vec<String>, file_seen: &mut HashSet<String>) -> String {
    let mut out = String::new();
    for c in calls {
        out.push_str(&c.name);
        out.push(' ');
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&c.arguments) {
            for key in ["path", "file", "file_path", "target"] {
                if let Some(p) = v.get(key).and_then(|x| x.as_str()) {
                    let clean = p.trim().to_string();
                    if !clean.is_empty() && file_seen.insert(clean.to_ascii_lowercase()) && files.len() < 80 {
                        files.push(clean.clone());
                    }
                    out.push_str(&clean);
                    out.push(' ');
                }
            }
            for key in ["command", "pattern", "query", "url"] {
                if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                    out.push_str(&crate::tools::clip(s, 240));
                    out.push(' ');
                }
            }
            if c.name == "apply_patch" {
                if let Some(patch) = v.get("patch").and_then(|x| x.as_str()) {
                    for line in patch.lines() {
                        for pref in ["*** Add File:", "*** Update File:", "*** Delete File:", "*** Move to:"] {
                            if let Some(rest) = line.strip_prefix(pref) {
                                let clean = rest.trim().to_string();
                                if !clean.is_empty() && file_seen.insert(clean.to_ascii_lowercase()) && files.len() < 80 {
                                    files.push(clean.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn build_fts_entry(
    stamp: FileStamp,
    arch_stamp: Option<FileStamp>,
    id: &str,
    cwd: &str,
    title: &str,
    model: &str,
    updated: u64,
    summary: Option<&str>,
    ledger_files: &[crate::compact::FileNote],
    ledger_commands: &std::collections::VecDeque<crate::compact::CommandNote>,
    messages: &[Msg],
    archived_messages: &[Msg],
) -> FtsEntry {
    let mut tf_title = HashMap::new();
    let mut tf_user = HashMap::new();
    let mut tf_assistant = HashMap::new();
    let mut tf_files = HashMap::new();
    let mut tf_tools = HashMap::new();
    let mut files: Vec<String> = Vec::new();
    let mut file_seen: HashSet<String> = HashSet::new();
    let mut snippets: Vec<FtsSnippet> = Vec::new();
    let mut first_snippets: Vec<FtsSnippet> = Vec::new();
    let mut tail_snippets: std::collections::VecDeque<FtsSnippet> = std::collections::VecDeque::with_capacity(17);
    let mut error_snippets: Vec<FtsSnippet> = Vec::new();
    let mut doc_len = 0u32;

    doc_len += push_tf(&mut tf_title, title);
    for fn_note in ledger_files {
        let clean = fn_note.path.trim().to_string();
        if !clean.is_empty() && file_seen.insert(clean.to_ascii_lowercase()) && files.len() < 80 {
            files.push(clean.clone());
        }
        doc_len += push_tf(&mut tf_files, &clean);
    }
    for cn in ledger_commands {
        doc_len += push_tf(&mut tf_tools, &cn.command);
    }
    if let Some(sum) = summary.filter(|s| !s.trim().is_empty()) {
        doc_len += push_tf(&mut tf_assistant, sum);
        let (red, _) = crate::secrets::redact(&crate::tools::clip(sum.trim(), 500));
        snippets.push(FtsSnippet { role: "summary".into(), turn: 0, text: red });
    }

    let is_error_like = |s: &str| {
        let low = s.to_ascii_lowercase();
        low.contains("error") || low.contains("fail") || low.contains("panic") || low.contains("exception") || low.contains("traceback")
    };

    let mut turn_idx = 0usize;
    let all_msgs = archived_messages.iter().chain(messages.iter());
    for msg in all_msgs {
        turn_idx += 1;
        match msg {
            Msg::User { content } | Msg::Images { content, .. } => {
                let c = content.trim();
                if c.is_empty() {
                    continue;
                }
                doc_len += push_tf(&mut tf_user, c);
                let (red, _) = crate::secrets::redact(&crate::tools::clip(c, 360));
                let sn = FtsSnippet { role: "user".into(), turn: turn_idx, text: format!("User: {red}") };
                if first_snippets.len() < 4 {
                    first_snippets.push(sn.clone());
                }
                if tail_snippets.len() >= 16 {
                    tail_snippets.pop_front();
                }
                tail_snippets.push_back(sn);
            }
            Msg::Assistant { content, tool_calls, .. } => {
                let c = content.trim();
                if !c.is_empty() {
                    doc_len += push_tf(&mut tf_assistant, c);
                    let (red, _) = crate::secrets::redact(&crate::tools::clip(c, 360));
                    let sn = FtsSnippet { role: "assistant".into(), turn: turn_idx, text: format!("Assistant: {red}") };
                    if first_snippets.len() < 4 {
                        first_snippets.push(sn.clone());
                    }
                    if tail_snippets.len() >= 16 {
                        tail_snippets.pop_front();
                    }
                    tail_snippets.push_back(sn);
                }
                if !tool_calls.is_empty() {
                    let tc_text = extract_tool_call_files_and_text(tool_calls, &mut files, &mut file_seen);
                    doc_len += push_tf(&mut tf_tools, &tc_text);
                }
            }
            Msg::Tool { name, content, .. } => {
                // Tail-heavy clipping preserves compiler errors, stack traces, and test failures at the end of tool output.
                let clipped = crate::tools::clip_tail_heavy(content.trim(), 600);
                if !clipped.is_empty() {
                    doc_len += push_tf(&mut tf_tools, &format!("{name} {clipped}"));
                    if error_snippets.len() < 8 && is_error_like(&clipped) {
                        let (red, _) = crate::secrets::redact(&crate::tools::clip_tail_heavy(&clipped, 260));
                        error_snippets.push(FtsSnippet { role: "tool".into(), turn: turn_idx, text: format!("Tool({name}): {red}") });
                    }
                }
            }
        }
    }
    for fp in &files {
        doc_len += push_tf(&mut tf_files, fp);
    }

    // Merge balanced full-session snippets (summary + first 4 + up to 8 error/decision turns + last 16) deduped by turn.
    let mut seen_turns: HashSet<usize> = snippets.iter().map(|s| s.turn).collect();
    for sn in first_snippets.into_iter().chain(error_snippets).chain(tail_snippets) {
        if seen_turns.insert(sn.turn) {
            snippets.push(sn);
        }
    }
    snippets.sort_by_key(|s| s.turn);
    snippets.truncate(28);

    trim_tf_to_cap(&mut tf_title, 128);
    trim_tf_to_cap(&mut tf_user, 1024);
    trim_tf_to_cap(&mut tf_assistant, 1536);
    trim_tf_to_cap(&mut tf_files, 256);
    trim_tf_to_cap(&mut tf_tools, 768);

    let (am_s, am_n, a_len) = arch_stamp.unwrap_or((0, 0, 0));
    FtsEntry {
        mtime_secs: stamp.0,
        mtime_nanos: stamp.1,
        len: stamp.2,
        arch_mtime_secs: am_s,
        arch_mtime_nanos: am_n,
        arch_len: a_len,
        id: id.to_string(),
        cwd: cwd.to_string(),
        title: title.to_string(),
        model: model.to_string(),
        updated,
        files,
        tf_title,
        tf_user,
        tf_assistant,
        tf_files,
        tf_tools,
        doc_len: doc_len.max(1),
        snippets,
    }
}

fn load_archived_messages(session_json: &Path) -> Vec<Msg> {
    read_archive(session_json).1
}

fn read_archive(session_json: &Path) -> (Option<FileStamp>, Vec<Msg>) {
    // Bounded head+tail archive read: captures up to the first 100 lines (initial context/goals)
    // AND, when the record is longer, tail-reads up to the last 2 MB / 300 lines so recently
    // compacted turns in multi-MB sessions remain searchable without loading 40 MB into RAM.
    let Ok(mut file) = std::fs::File::open(session_json.with_extension("history.jsonl")) else {
        return (None, Vec::new());
    };
    use std::io::{BufRead, Seek, SeekFrom};
    let meta = file.metadata().ok();
    let stamp = meta.as_ref().and_then(file_stamp);
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, &mut file);
    let mut head = Vec::new();
    let mut line = Vec::with_capacity(4096);
    let mut head_lines = 0usize;
    let mut eof = false;
    while head_lines < 100 {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => {
                eof = true;
                break;
            }
            Ok(_) => {
                head_lines += 1;
                if let Ok(msg) = serde_json::from_slice::<Msg>(&line) {
                    head.push(msg);
                }
            }
            Err(_) => return (None, head),
        }
    }
    if eof {
        return (stamp, head);
    }
    let after_head_pos = reader.stream_position().unwrap_or(0);
    drop(reader);
    const MAX_TAIL_BYTES: u64 = 2 * 1024 * 1024;
    let tail_start = len.saturating_sub(MAX_TAIL_BYTES).max(after_head_pos);
    let seeked_mid = tail_start > after_head_pos;
    if file.seek(SeekFrom::Start(tail_start)).is_err() {
        return (stamp, head);
    }
    let mut tail_reader = std::io::BufReader::with_capacity(64 * 1024, &mut file);
    if seeked_mid {
        line.clear();
        if tail_reader.read_until(b'\n', &mut line).is_err() {
            return (None, head);
        }
    }
    let mut tail_ring: std::collections::VecDeque<Msg> = std::collections::VecDeque::with_capacity(301);
    loop {
        line.clear();
        match tail_reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {
                if let Ok(msg) = serde_json::from_slice::<Msg>(&line) {
                    if tail_ring.len() >= 300 {
                        tail_ring.pop_front();
                    }
                    tail_ring.push_back(msg);
                }
            }
            Err(_) => return (None, head),
        }
    }
    head.extend(tail_ring);
    (stamp, head)
}

impl SearchIndex {
    fn sync_from_disk(&mut self, d: &Path) {
        let idx = fts_index_path(d);
        let disk_stamp = std::fs::metadata(&idx).ok().and_then(|m| file_stamp(&m));
        if disk_stamp == self.stamp {
            return;
        }
        // If the cache was deleted or damaged, rebuild it from the revalidated entries.
        self.dirty = true;
        let Some((stamp, bytes)) = read_stamped(&idx) else { return };
        let Ok(index) = serde_json::from_slice::<FtsDiskIndex>(&bytes) else { return };
        if index.version != FTS_INDEX_VERSION {
            return;
        }
        self.stamp = Some(stamp);
        self.dirty = false;
        self.entries = index.entries.into_iter().map(|(name, entry)| (d.join(name), Arc::new(entry))).collect();
        self.snapshot = None;
    }

    fn persist(&mut self, d: &Path) {
        use std::io::Write;
        self.dirty = true; // A failed write should be retried, not treated as a fresh index.
        let entries = self.entries.iter().filter_map(|(p, e)| Some((p.file_name()?.to_str()?, e.as_ref()))).collect();
        let disk = FtsDiskIndexRef { version: FTS_INDEX_VERSION, entries };
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = d.join(format!(".fts.{}.{}.tmp", std::process::id(), seq));
        // Stream to the temporary file rather than allocating another copy of the entire index.
        let mut options = std::fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let Ok(file) = options.open(&tmp) else { return };
        let written = (|| -> std::io::Result<_> {
            let mut w = std::io::BufWriter::with_capacity(64 * 1024, file);
            serde_json::to_writer(&mut w, &disk).map_err(std::io::Error::other)?;
            w.flush()?;
            drop(w);
            let stamp = file_stamp(&std::fs::metadata(&tmp)?);
            std::fs::rename(&tmp, fts_index_path(d))?;
            Ok(stamp)
        })();
        match written {
            Ok(stamp) => {
                self.stamp = stamp;
                self.dirty = false;
            }
            Err(_) => {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

/// Whether the search index entry of this conversation should be renewed on this save.
fn fts_update_is_due(path: &Path) -> bool {
    const EVERY: std::time::Duration = std::time::Duration::from_secs(120);
    static LAST: LazyLock<Mutex<HashMap<PathBuf, std::time::Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let Ok(mut last) = LAST.lock() else { return true };
    let now = std::time::Instant::now();
    if last.get(path).is_some_and(|at| now.duration_since(*at) < EVERY) {
        return false;
    }
    if last.len() > 512 {
        last.retain(|_, at| now.duration_since(*at) < EVERY);
    }
    last.insert(path.to_path_buf(), now);
    true
}

/// Brings the search index up to date with what was just saved, on a thread of its own. Going
/// through a long conversation takes a good part of a tenth of a second, and it is the session
/// itself that saves, at the start of a turn: the user's message waited that long to be sent.
fn refresh_fts_soon(d: &Path) {
    // One worker per folder. A save while it is reading requests one more pass, not another
    // tree of workers reading the same conversations and racing to replace the same index.
    static RUNNING: LazyLock<Mutex<HashMap<PathBuf, bool>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(again) = running.get_mut(d) {
        *again = true;
        return;
    }
    let root = d.to_path_buf();
    running.insert(root.clone(), false);
    let start = std::thread::Builder::new().name("search-index".into()).spawn(move || loop {
        drop(load_or_refresh_fts_snapshot(&root, || false));
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if running.get_mut(&root).is_some_and(std::mem::take) {
            continue;
        }
        running.remove(&root);
        break;
    });
    if start.is_err() {
        running.remove(d); // A search still checks the files itself.
    }
}

/// Incrementally synchronizes `~/.lscode/sessions/.fts.idx` against files on disk, parsing only
/// newly added or modified session files, and returns a cached in-memory inverted-index snapshot.
fn load_or_refresh_fts_snapshot(sessions_root: &Path, cancelled: impl Fn() -> bool) -> Option<Arc<SearchSnapshot>> {
    let index = search_index(sessions_root);
    let mut index = index.lock().unwrap_or_else(|e| e.into_inner());
    if cancelled() {
        return None; // A newer search arrived while we waited for another refresh.
    }
    index.sync_from_disk(sessions_root);
    let Ok(rd) = std::fs::read_dir(sessions_root) else {
        return None;
    };
    // Both the session and its optional pre-compaction archive are in this listing. Do not
    // open a path that usually doesn't exist for every conversation on every keystroke.
    let mut disk_files = HashMap::new();
    let mut archives = HashMap::new();
    for entry in rd.flatten() {
        let p = entry.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if p.extension().is_some_and(|ext| ext == "json") {
            if let Some(stamp) = entry_stamp(&entry) {
                disk_files.insert(p, stamp);
            }
        } else if name.ends_with(".history.jsonl") && let Some(stamp) = entry_stamp(&entry) {
            archives.insert(p.with_extension("").with_extension("json"), stamp);
        }
    }

    // Drop stale matches *before* rebuilding: an invalid or unreadable replacement must not
    // keep returning the contents of the old file.
    let before = index.entries.len();
    index.entries.retain(|p, e| {
        disk_files.get(p) == Some(&(e.mtime_secs, e.mtime_nanos, e.len))
            && archives.get(p).copied().unwrap_or_default() == (e.arch_mtime_secs, e.arch_mtime_nanos, e.arch_len)
    });
    if before != index.entries.len() {
        index.dirty = true;
        index.snapshot = None;
    }
    index.skipped.retain(|p, stamp| disk_files.get(p) == Some(stamp));
    let mut to_index = Vec::new();
    for p in disk_files.into_keys() {
        if !index.entries.contains_key(&p) && !index.skipped.contains_key(&p) {
            let has_archive = archives.contains_key(&p);
            to_index.push((p, has_archive));
        }
    }

    #[derive(Deserialize)]
    struct IndexDoc {
        id: String,
        cwd: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        model: String,
        #[serde(default)]
        updated: u64,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        ledger: crate::compact::Ledger,
        #[serde(default)]
        messages: Vec<Msg>,
    }

    let built = side_by_side(&to_index, |(p, has_archive)| {
        let (stamp, raw) = read_stamped(p)?;
        let doc = serde_json::from_slice::<IndexDoc>(&raw).ok().filter(|doc| !is_scheduled(&doc.id));
        drop(raw);
        let entry = doc.map(|doc| {
            let (arch_stamp, archived) = if *has_archive { read_archive(p) } else { (None, Vec::new()) };
            Arc::new(build_fts_entry(
                stamp,
                arch_stamp,
                &doc.id,
                &doc.cwd,
                &doc.title,
                &doc.model,
                doc.updated,
                doc.summary.as_deref(),
                &doc.ledger.files,
                &doc.ledger.commands,
                &doc.messages,
                &archived,
            ))
        });
        Some((stamp, entry))
    });
    for ((p, _), result) in to_index.into_iter().zip(built) {
        let Some((stamp, entry)) = result else { continue };
        if let Some(entry) = entry {
            index.entries.insert(p, entry);
            index.dirty = true;
            index.snapshot = None;
        } else {
            index.skipped.insert(p, stamp);
        }
    }
    if index.dirty {
        index.persist(sessions_root);
    }
    if index.entries.is_empty() {
        return None;
    }
    if index.snapshot.is_none() {
        let built = Arc::new(SearchSnapshot::build(index.entries.values().cloned().collect()));
        index.snapshot = Some(built);
    }
    index.snapshot.clone()
}

fn entry_weighted_tf(entry: &FtsEntry, term: &str, role_filter: Option<&str>) -> f64 {
    match role_filter {
        Some("user") => *entry.tf_user.get(term).unwrap_or(&0) as f64 * 2.5 + *entry.tf_title.get(term).unwrap_or(&0) as f64 * 1.5,
        Some("assistant") | Some("summary") => *entry.tf_assistant.get(term).unwrap_or(&0) as f64 * 2.0,
        Some("tool") | Some("tools") => *entry.tf_tools.get(term).unwrap_or(&0) as f64 * 2.0 + *entry.tf_files.get(term).unwrap_or(&0) as f64 * 2.0,
        _ => {
            *entry.tf_title.get(term).unwrap_or(&0) as f64 * 3.5
                + *entry.tf_files.get(term).unwrap_or(&0) as f64 * 2.8
                + *entry.tf_user.get(term).unwrap_or(&0) as f64 * 2.2
                + *entry.tf_assistant.get(term).unwrap_or(&0) as f64 * 1.4
                + *entry.tf_tools.get(term).unwrap_or(&0) as f64 * 1.2
        }
    }
}

fn entry_has_any_term(entry: &FtsEntry, term: &str) -> bool {
    entry.tf_title.contains_key(term)
        || entry.tf_user.contains_key(term)
        || entry.tf_assistant.contains_key(term)
        || entry.tf_files.contains_key(term)
        || entry.tf_tools.contains_key(term)
}

/// Weight of a term that only begins a word of the conversation (`slug` in `slugify`), so that
/// conversations holding the whole word still come first.
const PREFIX_MATCH_WEIGHT: f64 = 0.6;

/// `entry_weighted_tf`, except that a term of 3 or more characters that is not a whole word of the
/// conversation also matches the words that begin with it: searching "slug" finds "slugify".
fn entry_term_tf(entry: &FtsEntry, term: &str, role_filter: Option<&str>) -> f64 {
    let exact = entry_weighted_tf(entry, term, role_filter);
    if exact > 0.0 || term.chars().count() < 3 {
        return exact;
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut sum = 0.0;
    for map in [&entry.tf_title, &entry.tf_user, &entry.tf_assistant, &entry.tf_files, &entry.tf_tools] {
        for k in map.keys() {
            // Each word once: `entry_weighted_tf` already adds up every field it appears in.
            if k.len() > term.len() && k.starts_with(term) && seen.insert(k.as_str()) {
                sum += entry_weighted_tf(entry, k, role_filter);
            }
        }
    }
    sum * PREFIX_MATCH_WEIGHT
}

/// Pure-Rust persistent BM25+ / BM25F + phrase + qualifier full-text search across saved conversations.
/// Powers `session_search`, `/search`, `lscode search`, Desktop sidebar/modal search, and `/v1/sessions/search`.
pub fn search_bm25(query: &str, cwd_filter: Option<&Path>, limit: usize, max_age_days: Option<u64>) -> Vec<SessionSearchHit> {
    search_bm25_in(&dir(), query, cwd_filter, limit, max_age_days)
}

pub fn search_bm25_in(sessions_root: &Path, query: &str, cwd_filter: Option<&Path>, limit: usize, max_age_days: Option<u64>) -> Vec<SessionSearchHit> {
    let parsed = parse_session_query(query, cwd_filter, limit, max_age_days);
    search_sessions_advanced(sessions_root, &parsed)
}

pub fn search_sessions_advanced(sessions_root: &Path, q: &SessionSearchQuery) -> Vec<SessionSearchHit> {
    search_until_cancelled(sessions_root, q, || false)
}

/// The refresh is shared by all searches. Once started, finish it for the next query, but
/// don't rescan the directory or keep scoring thousands of documents for an obsolete one.
pub(crate) fn search_until_cancelled(sessions_root: &Path, q: &SessionSearchQuery, cancelled: impl Fn() -> bool) -> Vec<SessionSearchHit> {
    let has_filters = q.file_filter.is_some()
        || q.project_filter.is_some()
        || q.model_filter.is_some()
        || q.after_epoch.is_some()
        || q.before_epoch.is_some();
    if q.limit == 0 || (q.terms.is_empty() && q.phrases.is_empty() && !has_filters) {
        return Vec::new();
    }
    let Some(snap) = load_or_refresh_fts_snapshot(sessions_root, &cancelled) else {
        return Vec::new();
    };
    if snap.entries.is_empty() {
        return Vec::new();
    }

    let compact_q = compact_alnum(&q.raw);
    let mut candidates = Vec::new();
    let mut df = vec![0usize; q.terms.len()];
    let mut total_docs = 0usize;
    let mut total_len = 0u64;

    let passes_filters = |e: &FtsEntry| -> bool {
        !(q.after_epoch.is_some_and(|after| e.updated < after)
            || q.before_epoch.is_some_and(|before| e.updated > before)
            || q.cwd_filter.as_ref().is_some_and(|folder| !same_folder(&e.cwd, folder))
            || q.project_filter.as_ref().is_some_and(|proj| !e.cwd.to_ascii_lowercase().contains(proj))
            || q.model_filter.as_ref().is_some_and(|model| !e.model.to_ascii_lowercase().contains(model))
            || q.file_filter.as_ref().is_some_and(|file| !e.files.iter().any(|f| f.to_ascii_lowercase().contains(file)))
            || q.exclude.iter().any(|ex| entry_has_any_term(e, ex)))
    };

    if !q.terms.is_empty() {
        // Use the prebuilt sorted-term inverted index so keystrokes only touch matching sessions.
        let mut matched_ids: HashSet<usize> = HashSet::new();
        for term in &q.terms {
            snap.collect_term_docs(term, &mut matched_ids);
        }
        if compact_q.len() >= 4 {
            for (idx, tc) in snap.titles_compact.iter().enumerate() {
                if tc.contains(&compact_q) {
                    matched_ids.insert(idx);
                }
            }
        }
        total_docs = snap.entries.len();
        total_len = snap.total_len;
        for doc_idx in matched_ids {
            if cancelled() {
                return Vec::new();
            }
            let e = &snap.entries[doc_idx];
            if !passes_filters(e) {
                continue;
            }
            let tfs: Vec<f64> = q.terms.iter().map(|t| entry_term_tf(e, t, q.role_filter.as_deref())).collect();
            let compact_title_hit = compact_q.len() >= 4 && snap.titles_compact[doc_idx].contains(&compact_q);
            if !tfs.iter().any(|f| *f > 0.0) && !compact_title_hit {
                continue;
            }
            for (count, f) in df.iter_mut().zip(&tfs) {
                if *f > 0.0 {
                    *count += 1;
                }
            }
            candidates.push((e.as_ref(), tfs, compact_title_hit));
        }
    } else {
        for (doc_idx, e) in snap.entries.iter().enumerate() {
            if cancelled() {
                return Vec::new();
            }
            if !passes_filters(e) {
                continue;
            }
            total_docs += 1;
            total_len += e.doc_len as u64;
            let compact_title_hit = compact_q.len() >= 4 && snap.titles_compact[doc_idx].contains(&compact_q);
            candidates.push((e.as_ref(), Vec::new(), compact_title_hit));
        }
    }

    if candidates.is_empty() {
        return Vec::new();
    }

    let n_docs = total_docs.max(candidates.len()) as f64;
    let idfs: Vec<_> = df.into_iter().map(|count| {
        let freq = count as f64;
        ((n_docs - freq + 0.5) / (freq + 0.5) + 1.0).ln()
    }).collect();
    let avg_dl = (total_len as f64 / n_docs).max(1.0);
    let k1 = 1.5;
    let b = 0.75;
    let delta = 0.5; // BM25+ lower-bound prevents unfair long-session penalty.
    let now_ts = now();
    let raw_words: Vec<String> = q
        .raw
        .split_whitespace()
        .filter(|w| !w.contains(':') && !w.starts_with('-'))
        .map(|w| w.trim_matches('"').to_lowercase())
        .filter(|w| w.len() >= 2)
        .collect();

    // Rank every candidate, but only copy strings and extract file matches and excerpts for
    // those actually returned. A common word can occur in nearly every saved conversation.
    type Ranked<'a> = (&'a FtsEntry, f64, Vec<f64>);
    let mut ranked = Vec::with_capacity(candidates.len());
    for (e, tfs, compact_title_hit) in candidates {
        if cancelled() {
            return Vec::new();
        }
        let mut score = if q.terms.is_empty() { 1.0 } else { 0.0 };
        let mut matches = 0;
        for (&idf, &f) in idfs.iter().zip(&tfs) {
            if f > 0.0 {
                matches += 1;
                score += idf * (((f * (k1 + 1.0)) / (f + k1 * (1.0 - b + b * (e.doc_len as f64 / avg_dl)))) + delta);
            }
        }
        // Multi-term coverage boost so sessions matching ALL query terms beat single-term spam.
        if q.terms.len() > 1 && matches == q.terms.len() {
            score *= 1.35;
        }
        // Exact phrase boost (also catches spacing/casing variants like "less strict" vs "LessStrict").
        let contains_phrase = |s: &str| {
            let lower = s.to_lowercase();
            q.phrases.iter().any(|ph| lower.contains(ph))
        };
        if compact_title_hit || (!q.phrases.is_empty() && (contains_phrase(&e.title) || e.snippets.iter().any(|s| contains_phrase(&s.text)))) {
            score = (score + if compact_title_hit { 6.0 } else { 0.0 }) * 1.45;
        }
        // Mild recency boost (up to +15% within 7 days)
        let age_days = now_ts.saturating_sub(e.updated) as f64 / 86_400.0;
        score *= 1.0 + 0.15 / (1.0 + age_days / 7.0);
        ranked.push((e, (score * 1000.0).round() / 1000.0, tfs));
    }
    let order = |(a, sa, _): &Ranked<'_>, (b, sb, _): &Ranked<'_>| {
        sb.total_cmp(sa).then_with(|| b.updated.cmp(&a.updated)).then_with(|| a.id.cmp(&b.id))
    };
    if ranked.len() > q.limit {
        ranked.select_nth_unstable_by(q.limit, order);
        ranked.truncate(q.limit);
    }
    ranked.sort_unstable_by(order);

    ranked
        .into_iter()
        .map(|(e, score, tfs)| {
            let matched_terms = q.terms.iter().zip(tfs).filter(|(_, tf)| *tf > 0.0).map(|(t, _)| t.clone()).collect();
            let matched_files: Vec<String> = e
                .files
                .iter()
                .filter(|f| {
                    let fl = f.to_ascii_lowercase();
                    q.file_filter.as_ref().is_some_and(|fq| fl.contains(fq))
                        || raw_words.iter().any(|w| fl.contains(w))
                        || q.terms.iter().any(|t| fl.contains(t))
                })
                .take(5)
                .cloned()
                .collect();

            let mut snippets = Vec::new();
            for sn in &e.snippets {
                if q.role_filter.as_ref().is_some_and(|rf| !sn.role.eq_ignore_ascii_case(rf)) {
                    continue;
                }
                let hit = q
                    .phrases
                    .iter()
                    .find_map(|ph| extract_snippet(&sn.text, ph))
                    .or_else(|| raw_words.iter().find_map(|w| extract_snippet(&sn.text, w)))
                    .or_else(|| q.terms.iter().find_map(|t| extract_snippet(&sn.text, t)));
                if let Some(excerpt) = hit && !snippets.contains(&excerpt) {
                    snippets.push(excerpt);
                    if snippets.len() >= 2 {
                        break;
                    }
                }
            }
            if snippets.is_empty() && !matched_files.is_empty() {
                snippets.push(format!("Files: {}", matched_files.join(", ")));
            }
            if snippets.is_empty() && let Some(first) = e.snippets.first() {
                snippets.push(crate::tools::clip(&first.text, 180));
            }
            SessionSearchHit {
                id: e.id.clone(),
                title: e.title.clone(),
                cwd: e.cwd.clone(),
                updated: e.updated,
                score,
                snippets,
                model: e.model.clone(),
                matched_files,
                matched_terms,
            }
        })
        .collect()
}

/// Reads a compact, secret-redacted excerpt from a specific past session by ID (for `session_search` drill-down).
#[allow(dead_code)]
pub fn read_session_excerpt(id: &str, max_chars: usize) -> Result<String, String> {
    read_session_excerpt_around_in(&dir(), id, None, max_chars)
}

/// Reads a compact, secret-redacted excerpt centered around `around_query` (including pre-compaction
/// `.history.jsonl` archived turns, compaction summary, and ledger files).
pub fn read_session_excerpt_around(id: &str, around_query: Option<&str>, max_chars: usize) -> Result<String, String> {
    read_session_excerpt_around_in(&dir(), id, around_query, max_chars)
}

/// Reads a compact, secret-redacted excerpt from `sessions_root/<id>.json` (safe on blocking pool threads).
#[allow(dead_code)]
pub fn read_session_excerpt_in(sessions_root: &Path, id: &str, max_chars: usize) -> Result<String, String> {
    read_session_excerpt_around_in(sessions_root, id, None, max_chars)
}

pub fn read_session_excerpt_around_in(sessions_root: &Path, id: &str, around_query: Option<&str>, max_chars: usize) -> Result<String, String> {
    if id.is_empty() || id.contains(['/', '\\', '.']) {
        return Err(format!("Invalid session id \"{id}\"."));
    }
    // Lightweight projection skipping `transcript`, `totals`, `settings`, and `collab_checkpoint`
    // so multi-MB sessions open in milliseconds with minimal RAM.
    #[derive(Deserialize)]
    struct ExcerptDoc {
        id: String,
        cwd: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        updated: u64,
        #[serde(default)]
        model: String,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        ledger: crate::compact::Ledger,
        #[serde(default)]
        messages: Vec<Msg>,
    }
    let path = sessions_root.join(format!("{id}.json"));
    let bytes = std::fs::read(&path).map_err(|e| format!("No saved session found with id \"{id}\": {e}"))?;
    let saved: ExcerptDoc = serde_json::from_slice(&bytes).map_err(|e| format!("Could not read session \"{id}\": {e}"))?;
    let archived = load_archived_messages(&path);

    let mut out = format!("Session {} ({}, updated {})\nFolder: {}\nModel: {}\n", saved.id, saved.title, ago(saved.updated), saved.cwd, saved.model);
    if !saved.ledger.files.is_empty() {
        let flist: Vec<&str> = saved.ledger.files.iter().take(12).map(|f| f.path.as_str()).collect();
        out.push_str(&format!("Files: {}\n", flist.join(", ")));
    }
    if let Some(ref sum) = saved.summary {
        if !sum.trim().is_empty() {
            out.push_str(&format!("\nSummary:\n{}\n", crate::tools::clip(sum.trim(), 700)));
        }
    }
    out.push('\n');

    let mut turns: Vec<String> = Vec::new();
    for msg in archived.iter().chain(saved.messages.iter()) {
        match msg {
            Msg::User { content } | Msg::Images { content, .. } if !content.trim().is_empty() => {
                turns.push(format!("User: {}", crate::tools::clip(content.trim(), 600)));
            }
            Msg::Assistant { content, .. } if !content.trim().is_empty() => {
                turns.push(format!("Assistant: {}", crate::tools::clip(content.trim(), 900)));
            }
            Msg::Tool { name, content, .. } => {
                let low = content.to_ascii_lowercase();
                if low.contains("error") || low.contains("fail") || low.contains("panic") || low.contains("exception") || low.contains("traceback") {
                    turns.push(format!("Tool({name}): {}", crate::tools::clip_tail_heavy(content.trim(), 320)));
                }
            }
            _ => {}
        }
    }

    let start_idx = if let Some(q) = around_query.map(str::trim).filter(|s| !s.is_empty()) {
        let q_terms = tokenize_bm25(q);
        let q_low = q.to_lowercase();
        let best = turns
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let tl = t.to_lowercase();
                let mut sc = if tl.contains(&q_low) { 10usize } else { 0 };
                let toks: HashSet<String> = tokenize_bm25(t).into_iter().collect();
                sc += q_terms.iter().filter(|qt| toks.contains(*qt)).count() * 2;
                (i, sc)
            })
            .max_by_key(|(_, sc)| *sc)
            .filter(|(_, sc)| *sc > 0)
            .map(|(i, _)| i.saturating_sub(1))
            .unwrap_or(0);
        if best > 0 {
            out.push_str(&format!("(... jumped to matching turn #{} of {} ...)\n\n", best + 1, turns.len()));
        }
        best
    } else {
        0
    };

    for t in turns.iter().skip(start_idx) {
        out.push_str(t);
        out.push_str("\n\n");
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

/// What one saved conversation adds to the statistics.
struct UsageRow {
    cwd: String,
    updated: u64,
    model: String,
    turns: usize,
    totals: Totals,
}

/// The rows worked out so far, each good for as long as its file is as it was. None for a file that
/// is no conversation of the user's (a scheduled run, or one that cannot be read).
static USAGE_ROWS: LazyLock<Mutex<HashMap<PathBuf, (FileStamp, Option<Arc<UsageRow>>)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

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

    let mut files: Vec<(PathBuf, FileStamp)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stamp) = entry_stamp(&entry) else { continue };
        // A file that was not written since then holds nothing from since then.
        if cutoff.is_none_or(|c| stamp.0 >= c) {
            files.push((p, stamp));
        }
    }
    let mut rows = vec![None; files.len()];
    let mut missing = Vec::new();
    {
        let mut cache = USAGE_ROWS.lock().unwrap_or_else(|e| e.into_inner());
        for (i, (p, stamp)) in files.iter().enumerate() {
            match cache.get(p) {
                Some((seen, row)) if seen == stamp => rows[i] = row.clone(),
                _ => missing.push((i, p)),
            }
        }
        if cutoff.is_none() && cache.len() > files.len() {
            let live: HashSet<_> = files.iter().map(|(p, _)| p).collect();
            cache.retain(|p, _| p.parent() != Some(sessions_root) || live.contains(p));
        }
    }
    let parsed = side_by_side(&missing, |(_, p)| {
        let (stamp, raw) = read_stamped(p)?;
        let doc = serde_json::from_slice::<StatDoc>(&raw).ok().filter(|d| !is_scheduled(&d.id));
        let row = doc.map(|d| Arc::new(UsageRow { cwd: d.cwd, updated: d.updated, model: d.model, turns: d.messages, totals: d.totals }));
        Some((stamp, row))
    });
    if !missing.is_empty() {
        let mut cache = USAGE_ROWS.lock().unwrap_or_else(|e| e.into_inner());
        for ((i, p), result) in missing.into_iter().zip(parsed) {
            if let Some((stamp, row)) = result {
                rows[i] = row.clone();
                cache.insert(p.clone(), (stamp, row));
            }
        }
    }

    for doc in rows.into_iter().flatten() {
        if cutoff.is_some_and(|c| doc.updated < c) {
            continue;
        }
        stats.sessions += 1;
        stats.total_turns += doc.turns;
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
    // Equal ones by name, so the list does not change places each time it is asked for.
    stats.models.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal)).then_with(|| a.0.cmp(&b.0)));
    stats.projects = by_project.into_values().collect();
    stats.projects.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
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

// ---- Unified Smart Fuzzy + Semantic Conversation Resolver (Voice, Channels, Agent, Desktop) ----

/// Live in-memory daemon session metadata fed into the unified conversation resolver so live and
/// saved/closed conversations are searched, deduplicated, and ranked together.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveSessionEntry {
    pub live_id: String,
    pub saved_id: String,
    pub title: String,
    pub cwd: String,
    pub model: String,
    pub status: String,
    pub busy: bool,
    pub waiting: bool,
    pub idle_secs: u64,
    pub last_tool: String,
    pub last_text: String,
    pub last_error: String,
}

/// A ranked candidate returned by [`find_conversations_in`] or [`resolve_conversation_in`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationCandidate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_id: Option<String>,
    pub title: String,
    pub named: bool,
    pub pinned: bool,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    pub updated: u64,
    pub tasks: usize,
    pub is_live: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_secs: Option<u64>,
    pub score: f64,
    pub match_reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// Resolution result for targeting a specific conversation by natural-language name, folder, topic, or ID.
#[derive(Debug, Clone)]
pub enum ResolveOutcome {
    /// High-confidence single match.
    Matched(ConversationCandidate),
    /// Multiple close candidates — caller should ask the user to clarify rather than guessing.
    Ambiguous { query: String, candidates: Vec<ConversationCandidate> },
    /// No conversation matched the query well enough — includes nearest recent/named suggestions.
    NotFound { query: String, suggestions: Vec<ConversationCandidate> },
}

/// Lowercase alphanumeric compact key (`"LessStrict Server Updates"` -> `"lessstrictserverupdates"`).
pub fn compact_alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Bounded optimal string alignment (Damerau-Levenshtein) distance with early bailout above `max_dist`.
/// Handles voice STT slips, missing/doubled letters, and transpositions (`lestrict` <-> `lessstrict`).
fn bounded_edit_distance(a: &str, b: &str, max_dist: usize) -> Option<usize> {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let m = ac.len();
    let n = bc.len();
    if m.abs_diff(n) > max_dist {
        return None;
    }
    if m == 0 {
        return (n <= max_dist).then_some(n);
    }
    if n == 0 {
        return (m <= max_dist).then_some(m);
    }
    let mut prev2 = vec![0usize; n + 1];
    let mut prev1: Vec<usize> = (0..=n).collect();
    let mut cur = vec![0usize; n + 1];

    for i in 1..=m {
        cur[0] = i;
        let mut row_min = cur[0];
        for j in 1..=n {
            let cost = usize::from(ac[i - 1] != bc[j - 1]);
            let mut best = (prev1[j] + 1).min(cur[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && ac[i - 1] == bc[j - 2] && ac[i - 2] == bc[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            cur[j] = best;
            if best < row_min {
                row_min = best;
            }
        }
        if row_min > max_dist {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut cur);
    }
    (prev1[n] <= max_dist).then_some(prev1[n])
}

/// Conversational wrapper words stripped when matching spoken/natural-language conversation requests
/// (including common English & Roman-Urdu wrappers like `"the ... conversation"` or `"... wali chat"`).
fn is_conv_filler(w: &str) -> bool {
    matches!(
        w,
        "the" | "a" | "an" | "my" | "our" | "this" | "that" | "those" | "these"
            | "chat" | "chats" | "conversation" | "conversations" | "convo" | "session" | "sessions"
            | "thread" | "tab" | "window" | "called" | "named" | "titled" | "name" | "title"
            | "about" | "for" | "of" | "in" | "on" | "to" | "into" | "with" | "from" | "at"
            | "me" | "please" | "pls" | "open" | "send" | "message" | "tell" | "ask" | "check"
            | "one" | "saved" | "old" | "closed" | "live" | "active" | "recent"
            | "wali" | "wala" | "wale" | "mein" | "ko" | "ki" | "ka" | "ke" | "jis" | "us" | "woh" | "wo"
    )
}

/// Splits text into lowercase words (preserving whole words + camelCase sub-parts) without dropping
/// short meaningful words like `ai`, `db`, `ui`, `ls`, `v2`, `1`, `2`.
fn split_conv_words(text: &str) -> Vec<String> {
    let mut raw = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, raw: &mut Vec<String>| {
        if buf.is_empty() {
            return;
        }
        let whole = buf.to_lowercase();
        if !whole.is_empty() {
            raw.push(whole.clone());
        }
        let chars: Vec<char> = buf.chars().collect();
        let mut start = 0usize;
        let mut parts = Vec::new();
        for i in 1..chars.len() {
            let prev = chars[i - 1];
            let cur = chars[i];
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
            let boundary = (prev.is_lowercase() && cur.is_uppercase())
                || (prev.is_uppercase() && cur.is_uppercase() && next_lower)
                || (prev.is_ascii_alphabetic() && cur.is_ascii_digit())
                || (prev.is_ascii_digit() && cur.is_ascii_alphabetic());
            if boundary {
                parts.push(chars[start..i].iter().collect::<String>().to_lowercase());
                start = i;
            }
        }
        if start > 0 {
            parts.push(chars[start..].iter().collect::<String>().to_lowercase());
            for p in parts {
                if !p.is_empty() && p != whole {
                    raw.push(p);
                }
            }
        }
        buf.clear();
    };
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            buf.push(ch);
        } else {
            flush(&mut buf, &mut raw);
        }
    }
    flush(&mut buf, &mut raw);
    raw
}

/// Extracts surface query words in order (without camelCase duplication) and strips conversational filler
/// words while keeping the original words if everything would otherwise be stripped.
fn extract_query_terms(query: &str) -> (Vec<String>, String) {
    let mut words = Vec::new();
    let mut buf = String::new();
    for ch in query.chars() {
        if ch.is_alphanumeric() {
            buf.push(ch);
        } else if !buf.is_empty() {
            words.push(buf.to_lowercase());
            buf.clear();
        }
    }
    if !buf.is_empty() {
        words.push(buf.to_lowercase());
    }
    let filtered: Vec<String> = words.iter().filter(|w| !is_conv_filler(w)).cloned().collect();
    let chosen = if filtered.is_empty() { words } else { filtered };
    let compact = chosen.concat();
    (chosen, compact)
}

/// Best match weight in `[0.0, 1.0]` for a single query token against a pool of target tokens.
fn best_token_match_weight(q: &str, q_stem: &str, pool: &[(String, String)]) -> f64 {
    let mut best = 0.0f64;
    let q_chars = q.chars().count();
    for (t, t_stem) in pool {
        if q == t {
            return 1.0;
        }
        if q_stem == t_stem && q_stem.chars().count() >= 2 {
            best = best.max(0.95);
            continue;
        }
        let t_chars = t.chars().count();
        if q_chars >= 3 && t_chars >= 3 {
            if t.starts_with(q) || q.starts_with(t) {
                let ratio = (q_chars.min(t_chars) as f64) / (q_chars.max(t_chars) as f64);
                if ratio >= 0.5 {
                    best = best.max(0.76 + 0.14 * ratio);
                    continue;
                }
            }
            if t_stem.starts_with(q_stem) || q_stem.starts_with(t_stem) {
                let sc_q = q_stem.chars().count();
                let sc_t = t_stem.chars().count();
                if sc_q >= 3 && sc_t >= 3 {
                    let ratio = (sc_q.min(sc_t) as f64) / (sc_q.max(sc_t) as f64);
                    if ratio >= 0.55 {
                        best = best.max(0.74 + 0.14 * ratio);
                        continue;
                    }
                }
            }
        }
        let max_len = q_chars.max(t_chars);
        let min_len = q_chars.min(t_chars);
        let max_dist = if min_len >= 7 {
            2
        } else if min_len >= 4 {
            1
        } else {
            0
        };
        if max_dist > 0 {
            if let Some(d) = bounded_edit_distance(q, t, max_dist) {
                let sim = 1.0 - (d as f64 / max_len.max(1) as f64);
                if sim >= 0.65 {
                    best = best.max(0.66 + 0.18 * sim);
                }
            } else if let Some(d) = bounded_edit_distance(q_stem, t_stem, max_dist) {
                let sim = 1.0 - (d as f64 / q_stem.chars().count().max(t_stem.chars().count()).max(1) as f64);
                if sim >= 0.65 {
                    best = best.max(0.64 + 0.16 * sim);
                }
            }
        }
    }
    best
}

fn score_candidate_metadata(
    raw_query: &str,
    q_terms: &[String],
    q_compact_raw: &str,
    q_compact_stripped: &str,
    cand: &ConversationCandidate,
    now_ts: u64,
) -> (f64, String) {
    let raw_trim = raw_query.trim();
    let rl = raw_trim.to_ascii_lowercase();

    // 1. Exact ID or ID prefix match
    if cand.live_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(raw_trim))
        || cand.saved_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(raw_trim))
    {
        return (1000.0, "exact_id".to_string());
    }
    if rl.len() >= 4
        && (cand.live_id.as_deref().is_some_and(|id| id.to_ascii_lowercase().starts_with(&rl))
            || cand.saved_id.as_deref().is_some_and(|id| id.to_ascii_lowercase().starts_with(&rl)))
    {
        return (910.0, "id_prefix".to_string());
    }

    let named_bonus = if cand.named { 55.0 } else { 0.0 };
    let pinned_bonus = if cand.pinned { 12.0 } else { 0.0 };
    let live_bonus = if cand.is_live { 18.0 } else { 0.0 };
    let age_days = now_ts.saturating_sub(cand.updated) as f64 / 86_400.0;
    let recency_bonus = 15.0 / (1.0 + age_days / 5.0);

    let title_compact = compact_alnum(&cand.title);
    let title_low = cand.title.trim().to_lowercase();

    // 2. Exact title / exact compact title match ("less strict server updates" == "LessStrict Server Updates")
    if !title_compact.is_empty() {
        if title_low == rl || (!q_compact_raw.is_empty() && title_compact == q_compact_raw) {
            return (865.0 + named_bonus + pinned_bonus + live_bonus + recency_bonus, "exact_title".to_string());
        }
        if !q_compact_stripped.is_empty() && title_compact == q_compact_stripped {
            return (850.0 + named_bonus + pinned_bonus + live_bonus + recency_bonus, "exact_title".to_string());
        }
    }

    let mut best_score = 0.0f64;
    let mut best_reason = String::new();

    // 3. Compact phrase containment (handles singular/plural like "less strict server update" vs "LessStrict Server Updates")
    if !title_compact.is_empty() && q_compact_stripped.len() >= 4 {
        if title_compact.contains(q_compact_stripped) || q_compact_stripped.contains(&title_compact) {
            let min_l = title_compact.len().min(q_compact_stripped.len()) as f64;
            let max_l = title_compact.len().max(q_compact_stripped.len()) as f64;
            let ratio = min_l / max_l.max(1.0);
            let base = if ratio >= 0.90 { 825.0 } else { 660.0 + ratio * 130.0 };
            let s = base + named_bonus + pinned_bonus + live_bonus + recency_bonus;
            if s > best_score {
                best_score = s;
                best_reason = if ratio >= 0.90 { "exact_title".to_string() } else { "title_phrase".to_string() };
            }
        }
    }

    // 4. Token-level smart fuzzy + camelCase + adjacent compound matching across Title, Folder, Model
    if !q_terms.is_empty() {
        let title_words = split_conv_words(&cand.title);
        let title_pool: Vec<(String, String)> = title_words
            .iter()
            .map(|w| (w.clone(), light_stem_word(w)))
            .collect();
        let leaf = Path::new(&cand.cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let folder_leaf_pool: Vec<(String, String)> = split_conv_words(leaf)
            .into_iter()
            .map(|w| {
                let st = light_stem_word(&w);
                (w, st)
            })
            .collect();
        let folder_full_pool: Vec<(String, String)> = split_conv_words(&cand.cwd)
            .into_iter()
            .map(|w| {
                let st = light_stem_word(&w);
                (w, st)
            })
            .collect();
        let model_pool: Vec<(String, String)> = split_conv_words(&cand.model)
            .into_iter()
            .map(|w| {
                let st = light_stem_word(&w);
                (w, st)
            })
            .collect();

        // Check adjacent joined pairs in query (["less", "strict"] -> "lessstrict", ["ls", "strict"] -> "lsstrict").
        let mut pair_title_boost = vec![0.0f64; q_terms.len()];
        let mut pair_folder_boost = vec![0.0f64; q_terms.len()];
        for i in 0..q_terms.len().saturating_sub(1) {
            let joined = format!("{}{}", q_terms[i], q_terms[i + 1]);
            let j_stem = light_stem_word(&joined);
            let tw = best_token_match_weight(&joined, &j_stem, &title_pool);
            if tw > 0.0 {
                pair_title_boost[i] = pair_title_boost[i].max(tw);
                pair_title_boost[i + 1] = pair_title_boost[i + 1].max(tw);
            }
            let fw = best_token_match_weight(&joined, &j_stem, &folder_leaf_pool);
            if fw > 0.0 {
                pair_folder_boost[i] = pair_folder_boost[i].max(fw);
                pair_folder_boost[i + 1] = pair_folder_boost[i + 1].max(fw);
            }
        }

        let mut title_sum = 0.0f64;
        let mut title_hits = 0usize;
        let mut combined_sum = 0.0f64;
        let mut combined_hits = 0usize;
        let mut folder_hits = 0usize;
        let mut model_hits = 0usize;

        for (i, qt) in q_terms.iter().enumerate() {
            let q_stem = light_stem_word(qt);
            let tw = best_token_match_weight(qt, &q_stem, &title_pool).max(pair_title_boost[i]);
            if tw > 0.0 {
                title_sum += tw;
                title_hits += 1;
            }
            let flw = best_token_match_weight(qt, &q_stem, &folder_leaf_pool).max(pair_folder_boost[i]);
            let fpw = if flw > 0.0 { flw } else { best_token_match_weight(qt, &q_stem, &folder_full_pool) * 0.65 };
            let mw = best_token_match_weight(qt, &q_stem, &model_pool);

            let best_field = tw.max(flw * 0.86).max(fpw * 0.72).max(mw * 0.78);
            if best_field > 0.0 {
                combined_sum += best_field;
                combined_hits += 1;
                if tw == 0.0 && flw > 0.0 {
                    folder_hits += 1;
                }
                if tw == 0.0 && mw > 0.0 {
                    model_hits += 1;
                }
            }
        }

        let q_len = q_terms.len() as f64;
        let title_cov = title_sum / q_len;
        let combined_cov = combined_sum / q_len;
        let title_surface_words = cand.title.split_whitespace().count().max(1) as f64;
        let precision = (title_hits as f64 / title_surface_words).min(1.0);

        if title_hits > 0 && title_cov >= 0.45 {
            let full_bonus = if title_hits == q_terms.len() { 65.0 } else { 0.0 };
            let s = 310.0 + title_cov * 300.0 + precision * 75.0 + full_bonus + named_bonus + pinned_bonus + live_bonus + recency_bonus;
            if s > best_score {
                best_score = s;
                best_reason = if title_hits == q_terms.len() && title_cov >= 0.90 {
                    "title_tokens".to_string()
                } else {
                    "fuzzy_title".to_string()
                };
            }
        }

        if combined_hits > 0 && combined_cov >= 0.45 {
            let full_bonus = if combined_hits == q_terms.len() { 45.0 } else { 0.0 };
            let s = 260.0 + combined_cov * 290.0 + precision * 45.0 + full_bonus + named_bonus * 0.7 + pinned_bonus + live_bonus + recency_bonus;
            if s > best_score {
                best_score = s;
                best_reason = if model_hits > 0 && title_hits == 0 {
                    "model".to_string()
                } else if folder_hits > 0 && title_hits == 0 {
                    "folder".to_string()
                } else {
                    "title_and_folder".to_string()
                };
            }
        }
    }

    // 5. Whole-title compact edit-distance fallback for typos on concise names
    if best_score < 520.0 && !title_compact.is_empty() && q_compact_stripped.len() >= 5 {
        let max_d = if q_compact_stripped.len() >= 10 { 2 } else { 1 };
        if let Some(d) = bounded_edit_distance(q_compact_stripped, &title_compact, max_d) {
            let sim = 1.0 - (d as f64 / title_compact.len().max(q_compact_stripped.len()) as f64);
            let s = 680.0 + sim * 140.0 + named_bonus + pinned_bonus + live_bonus + recency_bonus;
            if s > best_score {
                best_score = s;
                best_reason = "fuzzy_title".to_string();
            }
        }
    }

    (best_score, best_reason)
}

/// Builds a unified, deduplicated list of all live daemon sessions + saved conversations in `sessions_root`.
pub fn collect_conversations_in(
    sessions_root: &Path,
    live: &[LiveSessionEntry],
    exclude_saved_id: Option<&str>,
) -> Vec<ConversationCandidate> {
    let saved_all: Vec<SavedInfo> = list_all_in(sessions_root)
        .into_iter()
        .filter(|s| !is_scheduled(&s.id))
        .collect();
    let mut saved_by_id: HashMap<String, SavedInfo> = saved_all
        .iter()
        .cloned()
        .map(|s| (s.id.clone(), s))
        .collect();
    let now_ts = now();
    let mut out = Vec::with_capacity(live.len() + saved_all.len());
    let mut seen_saved: HashSet<String> = HashSet::new();

    for l in live {
        if let Some(ex) = exclude_saved_id.filter(|s| !s.is_empty()) {
            if l.saved_id == ex || l.live_id == ex {
                continue;
            }
        }
        let saved_meta = (!l.saved_id.is_empty()).then(|| saved_by_id.remove(&l.saved_id)).flatten();
        if !l.saved_id.is_empty() {
            seen_saved.insert(l.saved_id.clone());
        }
        let title = if !l.title.trim().is_empty() {
            l.title.clone()
        } else if let Some(ref sm) = saved_meta {
            sm.title.clone()
        } else {
            "New conversation".to_string()
        };
        let snippet = if !l.last_text.is_empty() {
            Some(l.last_text.clone())
        } else if !l.last_tool.is_empty() {
            Some(format!("Last tool: {}", l.last_tool))
        } else {
            None
        };
        out.push(ConversationCandidate {
            live_id: Some(l.live_id.clone()),
            saved_id: (!l.saved_id.is_empty()).then(|| l.saved_id.clone()),
            title,
            named: saved_meta.as_ref().is_some_and(|m| m.named),
            pinned: saved_meta.as_ref().is_some_and(|m| m.pinned),
            cwd: l.cwd.clone(),
            model: l.model.clone(),
            updated: now_ts.saturating_sub(l.idle_secs),
            tasks: saved_meta.as_ref().map(|m| m.tasks).unwrap_or(0),
            is_live: true,
            status: if l.status.is_empty() { "idle".to_string() } else { l.status.clone() },
            idle_secs: Some(l.idle_secs),
            score: 0.0,
            match_reason: String::new(),
            snippet,
        });
    }

    for s in saved_all {
        if seen_saved.contains(&s.id) {
            continue;
        }
        if let Some(ex) = exclude_saved_id.filter(|e| !e.is_empty()) {
            if s.id == ex {
                continue;
            }
        }
        out.push(ConversationCandidate {
            live_id: None,
            saved_id: Some(s.id),
            title: s.title,
            named: s.named,
            pinned: s.pinned,
            cwd: s.cwd,
            model: String::new(),
            updated: s.updated,
            tasks: s.tasks,
            is_live: false,
            status: "saved".to_string(),
            idle_secs: None,
            score: 0.0,
            match_reason: String::new(),
            snippet: None,
        });
    }
    out
}

/// Finds and ranks conversations across live daemon sessions, saved metadata (`.index.idx`),
/// and full-text BM25+ content (`.fts.idx`) for any natural-language name, title, folder, model, or topic.
pub fn find_conversations_in(
    sessions_root: &Path,
    live: &[LiveSessionEntry],
    query: &str,
    limit: usize,
    exclude_saved_id: Option<&str>,
    use_fts: bool,
) -> Vec<ConversationCandidate> {
    let q_trim = query.trim();
    let mut all = collect_conversations_in(sessions_root, live, exclude_saved_id);
    if q_trim.is_empty() {
        all.sort_by(|a, b| {
            b.is_live
                .cmp(&a.is_live)
                .then_with(|| b.pinned.cmp(&a.pinned))
                .then_with(|| b.named.cmp(&a.named))
                .then_with(|| b.updated.cmp(&a.updated))
        });
        all.truncate(limit.max(1));
        return all;
    }

    let (q_terms, q_compact_stripped) = extract_query_terms(q_trim);
    let q_compact_raw = compact_alnum(q_trim);
    let now_ts = now();

    for c in &mut all {
        let (sc, reason) = score_candidate_metadata(q_trim, &q_terms, &q_compact_raw, &q_compact_stripped, c, now_ts);
        c.score = sc;
        c.match_reason = reason;
    }

    let top_meta_score = all.iter().map(|c| c.score).fold(0.0f64, f64::max);

    if use_fts && top_meta_score < 840.0 {
        let fts_query = if q_terms.is_empty() { q_trim.to_string() } else { q_terms.join(" ") };
        let parsed = parse_session_query(&fts_query, None, 12, None);
        let hits = search_sessions_advanced(sessions_root, &parsed);
        if !hits.is_empty() {
            let max_fts = hits.iter().map(|h| h.score).fold(1.0f64, f64::max);
            let mut by_saved: HashMap<String, usize> = HashMap::new();
            for (idx, c) in all.iter().enumerate() {
                if let Some(ref sid) = c.saved_id {
                    by_saved.insert(sid.clone(), idx);
                }
            }
            for h in hits {
                if let Some(&idx) = by_saved.get(&h.id) {
                    let norm_fts = (h.score / max_fts).clamp(0.0, 1.0);
                    let fts_score = 320.0 + norm_fts * 210.0 + if all[idx].named { 25.0 } else { 0.0 };
                    if all[idx].score > 0.0 {
                        all[idx].score += (norm_fts * 60.0).min(60.0);
                    } else {
                        all[idx].score = fts_score;
                        all[idx].match_reason = "content_fts".to_string();
                    }
                    if all[idx].model.is_empty() && !h.model.is_empty() {
                        all[idx].model = h.model;
                    }
                    if all[idx].snippet.is_none() {
                        all[idx].snippet = h.snippets.into_iter().next();
                    }
                }
            }
        }
    }

    let mut matched: Vec<ConversationCandidate> = all
        .into_iter()
        .filter(|c| c.score >= 220.0)
        .map(|mut c| {
            c.score = (c.score * 10.0).round() / 10.0;
            c
        })
        .collect();

    matched.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.is_live.cmp(&a.is_live))
            .then_with(|| b.named.cmp(&a.named))
            .then_with(|| b.updated.cmp(&a.updated))
    });
    matched.truncate(limit.max(1));
    matched
}

/// Resolves a natural-language conversation target (name, partial title, spoken STT variant, folder,
/// model, topic, or ID) into a single high-confidence match, an explicit ambiguity list, or NotFound
/// with helpful suggestions. Never silently guesses an unrelated conversation!
pub fn resolve_conversation_in(
    sessions_root: &Path,
    live: &[LiveSessionEntry],
    query: &str,
    exclude_saved_id: Option<&str>,
    use_fts: bool,
) -> ResolveOutcome {
    let q_trim = query.trim();
    let ranked = find_conversations_in(sessions_root, live, q_trim, 8, exclude_saved_id, use_fts);

    let build_suggestions = || -> Vec<ConversationCandidate> {
        let mut all = collect_conversations_in(sessions_root, live, exclude_saved_id);
        all.sort_by(|a, b| {
            b.is_live
                .cmp(&a.is_live)
                .then_with(|| b.named.cmp(&a.named))
                .then_with(|| b.pinned.cmp(&a.pinned))
                .then_with(|| b.updated.cmp(&a.updated))
        });
        all.truncate(8);
        all
    };

    let Some(top) = ranked.first().cloned() else {
        return ResolveOutcome::NotFound {
            query: q_trim.to_string(),
            suggestions: build_suggestions(),
        };
    };

    if top.score < 360.0 {
        let mut suggestions = ranked;
        if suggestions.len() < 5 {
            for s in build_suggestions() {
                if !suggestions.iter().any(|x| x.saved_id == s.saved_id && x.live_id == s.live_id) {
                    suggestions.push(s);
                    if suggestions.len() >= 8 {
                        break;
                    }
                }
            }
        }
        return ResolveOutcome::NotFound {
            query: q_trim.to_string(),
            suggestions,
        };
    }

    let is_exact = matches!(top.match_reason.as_str(), "exact_id" | "id_prefix" | "exact_title");
    if let Some(second) = ranked.get(1) {
        let gap = top.score - second.score;
        let ratio = second.score / top.score.max(1.0);
        let ambiguous = if is_exact {
            second.match_reason == top.match_reason && gap < 20.0
        } else {
            second.score >= 360.0 && gap < 55.0 && ratio > 0.86
        };
        if ambiguous {
            let close: Vec<ConversationCandidate> = ranked
                .into_iter()
                .filter(|c| c.score >= (top.score * 0.80).max(340.0))
                .take(5)
                .collect();
            return ResolveOutcome::Ambiguous {
                query: q_trim.to_string(),
                candidates: close,
            };
        }
    }

    ResolveOutcome::Matched(top)
}

pub fn find_conversations(
    live: &[LiveSessionEntry],
    query: &str,
    limit: usize,
    exclude_saved_id: Option<&str>,
    use_fts: bool,
) -> Vec<ConversationCandidate> {
    find_conversations_in(&dir(), live, query, limit, exclude_saved_id, use_fts)
}

pub fn resolve_conversation(
    live: &[LiveSessionEntry],
    query: &str,
    exclude_saved_id: Option<&str>,
    use_fts: bool,
) -> ResolveOutcome {
    resolve_conversation_in(&dir(), live, query, exclude_saved_id, use_fts)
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
    fn work_done_side_by_side_comes_back_in_order() {
        assert!(side_by_side(&[] as &[u8], |n| *n).is_empty());
        assert_eq!(side_by_side(&[7], |n| n + 1), [8]);
        let items: Vec<u64> = (0..300).collect();
        // The first ones take the longest, so the later ones are done before them.
        let done = side_by_side(&items, |n| {
            if *n < 4 {
                std::thread::sleep(std::time::Duration::from_millis(30 - n * 5));
            }
            n * 2
        });
        assert_eq!(done, items.iter().map(|n| n * 2).collect::<Vec<_>>());
    }

    /// A saved conversation with nothing in it but what a test gives it.
    fn saved(id: &str, model: &str, updated: u64, turns: &[&str]) -> Saved {
        serde_json::from_value(serde_json::json!({
            "id": id, "cwd": "/home/sam/shop", "title": id, "updated": updated, "model": model,
            "messages": turns.iter().map(|t| serde_json::json!({ "role": "user", "content": t })).collect::<Vec<_>>(),
            "transcript": [], "totals": Totals { input_tokens: 100, output_tokens: 10, ..Totals::default() }
        }))
        .unwrap()
    }

    #[test]
    fn statistics_follow_the_files_and_keep_their_order() {
        let root = std::env::temp_dir().join(format!("lscode-stats-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let day = 86_400;
        let put = |s: &Saved, age: u64| {
            let path = root.join(format!("{}.json", s.id));
            std::fs::write(&path, serde_json::to_string(s).unwrap()).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() - std::time::Duration::from_secs(age)).unwrap();
        };
        put(&saved("s_new", "b-model", now(), &["one"]), 0);
        put(&saved("s_old", "a-model", now() - 30 * day, &["one", "two"]), 30 * day);
        // Written again today (renamed, pinned), but not used since.
        put(&saved("s_touched", "c-model", now() - 20 * day, &["one"]), 0);
        put(&saved(&scheduled_slot("ac715512"), "d-model", now(), &["one"]), 0);
        std::fs::write(root.join("s_broken.json"), "{ not a conversation").unwrap();
        std::fs::write(root.join("notes.txt"), "not one either").unwrap();

        for _ in 0..3 {
            let all = compute_stats_in(&root, None);
            assert_eq!((all.sessions, all.total_turns, all.input_tokens), (3, 4, 300));
            assert_eq!(all.models.iter().map(|m| m.0.as_str()).collect::<Vec<_>>(), ["a-model", "b-model", "c-model"]);
            let week = compute_stats_in(&root, Some(7));
            assert_eq!((week.sessions, week.total_turns), (1, 1));
        }
        // One that goes on is counted as it is now, not as it was when it was last looked at.
        put(&saved("s_new", "b-model", now(), &["one", "two", "three"]), 0);
        std::fs::remove_file(root.join("s_old.json")).unwrap();
        let all = compute_stats_in(&root, None);
        assert_eq!((all.sessions, all.total_turns), (2, 4));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_conversation_that_is_being_saved_is_never_missing_from_the_list() {
        let root = std::env::temp_dir().join(format!("lscode-list-busy-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let long = "a word or two ".repeat(4000);
        save_in(&root, &saved("s_busy", "m", now(), &[&long])).unwrap();
        save_in(&root, &saved("s_quiet", "m", now(), &["one"])).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        let (mut looked, mut missing) = (0, 0);
        std::thread::scope(|s| {
            // As the background service saves it: another program, whose saves this one only sees on the disk.
            s.spawn(|| {
                for n in 0..400 {
                    let text = serde_json::to_string(&saved("s_busy", "m", now(), &[&long, &format!("message {n}")])).unwrap();
                    let tmp = root.join(format!("s_busy.json.{n}.tmp"));
                    std::fs::write(&tmp, text).unwrap();
                    let _ = std::fs::rename(&tmp, root.join("s_busy.json"));
                }
                done.store(true, Ordering::Relaxed);
            });
            while !done.load(Ordering::Relaxed) {
                looked += 1;
                let listed = list_all_in(&root);
                if !["s_busy", "s_quiet"].iter().all(|id| listed.iter().any(|l| l.id == *id)) {
                    missing += 1;
                }
            }
        });
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(missing, 0, "of {looked} looks at the list");
    }

    #[test]
    fn a_search_finds_what_was_saved_a_moment_ago() {
        let root = std::env::temp_dir().join(format!("lscode-search-now-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        // The index is brought up to date on a thread of its own; a search does not depend on when that is done.
        for (n, word) in ["walrus", "marmalade", "gondola"].iter().enumerate() {
            let told: Vec<&str> = ["walrus", "marmalade", "gondola"][..=n].to_vec();
            save_in(&root, &saved("s_growing", "m", now(), &told)).unwrap();
            let hits = search_bm25_in(&root, word, None, 5, None);
            assert_eq!(hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["s_growing"], "{word}");
        }
        // Both ways at once leave an index that can be read, with everything in it.
        for n in 0..6 {
            save_in(&root, &saved(&format!("s_{n}"), "m", now(), &["zeppelin"])).unwrap();
        }
        assert_eq!(search_bm25_in(&root, "zeppelin", None, 20, None).len(), 6);
        let until = Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let index = std::fs::read(fts_index_path(&root)).ok().and_then(|raw| serde_json::from_slice::<FtsDiskIndex>(&raw).ok());
            if index.is_some_and(|i| i.version == FTS_INDEX_VERSION && i.entries.len() == 7) {
                break;
            }
            assert!(Instant::now() < until, "the index was never written whole");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn search_revalidates_the_session_and_its_archive_and_repairs_a_broken_index() {
        let root = std::env::temp_dir().join(format!("lscode-revalidate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("s_1.json");
        let archive = path.with_extension("history.jsonl");
        let put = |id, word| std::fs::write(&path, serde_json::to_vec(&saved(id, "m", 1, &[word])).unwrap()).unwrap();
        let hits = |word| search_bm25_in(&root, word, None, 5, None).len();
        let disk = || serde_json::from_slice::<FtsDiskIndex>(&std::fs::read(fts_index_path(&root)).unwrap()).unwrap();
        assert_eq!(hits("walrus"), 0);
        put("s_1", "walrus");
        assert_eq!(hits("walrus"), 1);
        assert_eq!(hits("gazelle"), 0);
        std::fs::write(&archive, b"not JSON\n{\"role\":\"user\",\"content\":\"gazelle\"}\n").unwrap();
        assert_eq!(hits("gazelle"), 1);
        std::fs::write(&archive, br#"{"role":"assistant","content":"rhinoceros"}"#).unwrap();
        assert_eq!(hits("gazelle"), 0);
        assert_eq!(hits("rhinoceros"), 1);
        std::fs::remove_file(&archive).unwrap();
        assert_eq!(hits("rhinoceros"), 0);

        // A broken or scheduled replacement must not keep the old entry alive. Skipping
        // unreadable JSON is only valid until the file changes again.
        std::fs::write(&path, b"{").unwrap();
        assert_eq!(hits("walrus"), 0);
        assert!(disk().entries.is_empty());
        assert!(list_all_in(&root).is_empty());
        assert_eq!(compute_stats_in(&root, None).sessions, 0);
        put("s_sched_1", "walrus");
        assert_eq!(hits("walrus"), 0);
        put("s_1", "elephant");
        assert_eq!(hits("elephant"), 1);
        assert_eq!(list_all_in(&root).len(), 1);
        assert_eq!(compute_stats_in(&root, None).sessions, 1);
        std::fs::write(fts_index_path(&root), b"invalid").unwrap();
        assert_eq!(hits("elephant"), 1);
        assert_eq!(disk().entries.len(), 1);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(hits("elephant"), 0);
        assert!(disk().entries.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_short_page_of_results_is_the_start_of_the_full_ranking() {
        let root = std::env::temp_dir().join(format!("lscode-top-search-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        for n in 0..40 {
            let id = format!("s_{n:02}");
            let text = "Review café changes. ".repeat(n % 4 + 1);
            let doc = saved(&id, "m", 100 + (n % 3) as u64, &[&text]);
            std::fs::write(file_in(&root, &id), serde_json::to_vec(&doc).unwrap()).unwrap();
        }
        let mut q = parse_session_query("\"café changes\" role:user", None, 50, None);
        assert!(search_until_cancelled(&root, &q, || true).is_empty());
        assert!(!fts_index_path(&root).exists(), "an obsolete search should not start indexing");
        let all = search_sessions_advanced(&root, &q);
        assert_eq!(all.len(), 40);
        assert!(all.iter().all(|h| h.matched_terms == q.terms && !h.snippets.is_empty()));
        let stamp = std::fs::metadata(fts_index_path(&root)).unwrap().modified().unwrap();
        for n in [0, 1, 5, 20, 39, 40, 41] {
            q.limit = n;
            let page = search_sessions_advanced(&root, &q);
            assert_eq!(serde_json::to_value(page).unwrap(), serde_json::to_value(&all[..n.min(all.len())]).unwrap());
        }
        let calls = std::cell::Cell::new(0);
        assert!(search_until_cancelled(&root, &q, || {
            calls.set(calls.get() + 1);
            calls.get() == 5
        }).is_empty());
        assert_eq!(calls.get(), 5, "stopped while scoring");
        assert_eq!(stamp, std::fs::metadata(fts_index_path(&root)).unwrap().modified().unwrap(), "no rewrite of a fresh index");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Starting a program copies every open file into the new process for a moment, and a lock with it.
    #[cfg(unix)]
    #[test]
    fn a_record_can_be_added_to_while_programs_are_being_started() {
        let root = std::env::temp_dir().join(format!("lscode-record-lock-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("s_1.history.jsonl");
        let done = std::sync::atomic::AtomicBool::new(false);
        let refused = std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        // A function to run before the program begins makes this a fork, as the shell tool's is.
                        use std::os::unix::process::CommandExt;
                        let mut c = std::process::Command::new("true");
                        unsafe { c.pre_exec(|| Ok(())) };
                        let _ = c.status();
                    }
                });
            }
            let refused: Vec<String> = (0..150).filter_map(|n| archive_range(&path, &[Msg::User { content: format!("message {n}") }], MAX_ARCHIVE_BYTES).err()).collect();
            done.store(true, Ordering::Relaxed);
            refused
        });
        let _ = std::fs::remove_dir_all(&root);
        assert!(refused.is_empty(), "{} of 150 were refused, such as: {}", refused.len(), refused[0]);
    }

    #[test]
    fn only_the_first_lines_of_a_long_record_are_read() {
        let root = std::env::temp_dir().join(format!("lscode-record-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("s_1.json");
        assert!(load_archived_messages(&path).is_empty(), "there is none");
        let line = |n: usize| serde_json::to_string(&Msg::User { content: format!("message {n}") }).unwrap();
        let mut lines: Vec<String> = (0..1000).map(line).collect();
        lines[5] = "not a message".into();
        std::fs::write(path.with_extension("history.jsonl"), lines.join("\n")).unwrap();
        let read = load_archived_messages(&path);
        // Bounded head (first 100 lines, 1 malformed -> 99) + tail (last 300 lines -> 300) = 399 messages,
        // preserving both early session context and latest compacted turns.
        assert_eq!(read.len(), 399);
        assert!(matches!(&read[0], Msg::User { content } if content == "message 0"));
        assert!(matches!(&read[398], Msg::User { content } if content == "message 999"));
        let _ = std::fs::remove_dir_all(&root);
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
                collab_checkpoint: None,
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
    fn the_start_of_a_word_finds_the_whole_word_but_whole_words_come_first() {
        let root = std::env::temp_dir().join(format!("lscode-prefix-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let make = |id: &str, title: &str, user_msg: &str| {
            let s = Saved {
                id: id.into(),
                cwd: root.display().to_string(),
                title: title.into(),
                named: false,
                updated: now(),
                model: "m".into(),
                messages: vec![Msg::User { content: user_msg.into() }, Msg::Assistant { content: "Done.".into(), tool_calls: Vec::new(), reasoning_details: Vec::new() }],
                transcript: Vec::new(),
                totals: Totals::default(),
                goal: None,
                collab_checkpoint: None,
                settings: None,
                summary: None,
                ledger: Default::default(),
                timers: Default::default(),
                external_sessions: HashMap::new(),
                parent_session: None,
            };
            std::fs::write(root.join(format!("{id}.json")), serde_json::to_string(&s).unwrap()).unwrap();
        };
        make("s_slugify", "Add a slugify function to utils", "Write slugify(text) that lowercases and joins words with dashes");
        make("s_slug", "Fix the slug of blog posts", "The URL slug is wrong");
        make("s_css", "CSS navbar alignment", "Center the navbar button");

        // UI-1: "slug" used to find only the conversation with the whole word.
        let ids: Vec<String> = search_bm25_in(&root, "slug", None, 10, None).into_iter().map(|h| h.id).collect();
        assert_eq!(ids, ["s_slug", "s_slugify"], "the start of a word matches, the whole word first");
        // The whole word is found as before, and two letters are too few to stand for a word.
        assert_eq!(search_bm25_in(&root, "slugify", None, 10, None)[0].id, "s_slugify");
        assert!(search_bm25_in(&root, "sl", None, 10, None).is_empty());
        // Leaving a word out stays exact: "-slug" does not drop the slugify conversation.
        let ids: Vec<String> = search_bm25_in(&root, "words -slug", None, 10, None).into_iter().map(|h| h.id).collect();
        assert_eq!(ids, ["s_slugify"]);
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
                collab_checkpoint: None,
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

    #[test]
    fn wave6_persistent_fts_index_filters_stemming_archive_and_match_excerpt() {
        let root = std::env::temp_dir().join(format!("lscode-fts-w6-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let make = |id: &str, title: &str, file: &str, user_msg: &str, asst_msg: &str, updated: u64| {
            let mut ledger = crate::compact::Ledger::default();
            ledger.files.push(crate::compact::FileNote { path: file.into(), created: false, times: 1 });
            Saved {
                id: id.into(),
                cwd: "/work/billing-api".into(),
                title: title.into(),
                named: true,
                updated,
                model: "claude-sonnet".into(),
                messages: vec![
                    Msg::User { content: user_msg.into() },
                    Msg::Assistant { content: asst_msg.into(), tool_calls: Vec::new(), reasoning_details: Vec::new() },
                ],
                transcript: Vec::new(),
                totals: Totals::default(),
                goal: None,
                collab_checkpoint: None,
                settings: None,
                summary: None,
                ledger,
                timers: Default::default(),
                external_sessions: HashMap::new(),
                parent_session: None,
            }
        };

        let s1 = make(
            "s_auth_01",
            "OAuth token refresh race",
            "src/authMiddleware.ts",
            "Fix tokenRefreshRace in authMiddleware when authenticating parallel requests",
            "Implemented mutex guard around refreshToken and verified with integration tests.",
            1_800_000_200,
        );
        let s2 = make(
            "s_pay_02",
            "Stripe webhook retry",
            "src/stripe_webhook.rs",
            "Handle duplicate stripe invoice webhooks cleanly",
            "Added persistent delivery ring buffer and constant-time HMAC check.",
            1_800_000_100,
        );
        save_in(&root, &s1).unwrap();
        save_in(&root, &s2).unwrap();
        // Also write archived pre-compaction turns in `.history.jsonl` for s1.
        let arch_line = serde_json::to_string(&Msg::User { content: "Earlier compacted note about QuantumFlamingo42 secret bug".into() }).unwrap();
        std::fs::write(root.join("s_auth_01.history.jsonl"), format!("{arch_line}\n")).unwrap();

        // 1. Persistent `.fts.idx` is created on disk and supports camelCase splitting + stemming + archive lookup.
        let q1 = parse_session_query("authenticating middleware", None, 10, None);
        let h1 = search_sessions_advanced(&root, &q1);
        assert_eq!(h1.len(), 1);
        assert_eq!(h1[0].id, "s_auth_01");
        assert!(root.join(".fts.idx").is_file(), "persistent FTS index must be written to disk");

        // 2. Archived `.history.jsonl` terms are searchable!
        let q_arch = parse_session_query("QuantumFlamingo42", None, 10, None);
        let h_arch = search_sessions_advanced(&root, &q_arch);
        assert_eq!(h_arch.len(), 1);
        assert_eq!(h_arch[0].id, "s_auth_01");

        // 3. Phrase, -exclude, file:, and role: filters work accurately.
        let q_file = parse_session_query("\"delivery ring\" file:stripe_webhook role:assistant -oauth", None, 10, None);
        let h_file = search_sessions_advanced(&root, &q_file);
        assert_eq!(h_file.len(), 1);
        assert_eq!(h_file[0].id, "s_pay_02");

        let q_excl = parse_session_query("webhook -stripe", None, 10, None);
        assert!(search_sessions_advanced(&root, &q_excl).is_empty(), "-exclude must drop matching docs");

        // 4. Match-anchored excerpt centers around query term.
        let excerpt = read_session_excerpt_around_in(&root, "s_auth_01", Some("mutex"), 4000).unwrap();
        assert!(excerpt.contains("mutex guard"), "{excerpt}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn smart_conversation_resolver_handles_fuzzy_stt_urdu_ambiguity_and_fts() {
        let root = std::env::temp_dir().join(format!("lscode-resolver-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();

        let make = |id: &str, title: &str, named: bool, cwd: &str, user_msg: &str, asst_msg: &str, updated: u64| Saved {
            id: id.into(),
            cwd: cwd.into(),
            title: title.into(),
            named,
            updated,
            model: "claude-opus-5-5".into(),
            messages: vec![
                Msg::User { content: user_msg.into() },
                Msg::Assistant { content: asst_msg.into(), reasoning_details: Vec::new(), tool_calls: Vec::new() },
            ],
            transcript: vec![Event::UserMessage(user_msg.into())],
            totals: Totals::default(),
            goal: None,
            collab_checkpoint: None,
            settings: None,
            summary: None,
            ledger: crate::compact::Ledger::default(),
            timers: crate::wake::Timers::default(),
            external_sessions: HashMap::new(),
            parent_session: None,
        };

        save_in(
            &root,
            &make(
                "s_ls_srv",
                "LessStrict Server Updates",
                true,
                "E:\\Programming\\lessstrict.com",
                "Deploy the latest Next.js build and restart pm2 on MainOss",
                "Updated lessstrict.com server and verified nginx health check.",
                1_900_000_300,
            ),
        )
        .unwrap();
        save_in(
            &root,
            &make(
                "s_bf_srv",
                "BitFollow Server Updates",
                true,
                "E:\\Programming\\bitfollow.ai",
                "Update BitFollow worker and restart docker containers",
                "BitFollow containers restarted cleanly.",
                1_900_000_200,
            ),
        )
        .unwrap();
        save_in(
            &root,
            &make(
                "s_dn_srv",
                "Dnox Server Updates",
                true,
                "E:\\Programming\\dnox.io",
                "Check vision.dnox.io reverse proxy TLS certificate",
                "Renewed TLS cert and reloaded caddy for vision.dnox.io.",
                1_900_000_100,
            ),
        )
        .unwrap();

        // 1. Exact case-insensitive & spacing variants ("less strict server updates" -> "LessStrict Server Updates")
        for q in [
            "LessStrict server updates",
            "less strict server updates",
            "less strict server update",
            "the LessStrict server updates conversation",
            "LessStrict server updates wali chat",
            "server update for less strict",
            "lestrict server updates",
            "LS strict server updates",
        ] {
            match resolve_conversation_in(&root, &[], q, None, true) {
                ResolveOutcome::Matched(c) => {
                    assert_eq!(c.saved_id.as_deref(), Some("s_ls_srv"), "query `{q}` matched wrong convo: {:?}", c);
                }
                other => panic!("expected Matched for query `{q}`, got {:?}", other),
            }
        }

        // 2. Typo / split-word match for BitFollow & Dnox
        match resolve_conversation_in(&root, &[], "bit follow server", None, true) {
            ResolveOutcome::Matched(c) => assert_eq!(c.saved_id.as_deref(), Some("s_bf_srv")),
            other => panic!("expected BitFollow match, got {:?}", other),
        }
        match resolve_conversation_in(&root, &[], "dinox server updates", None, true) {
            ResolveOutcome::Matched(c) => assert_eq!(c.saved_id.as_deref(), Some("s_dn_srv")),
            other => panic!("expected Dnox match, got {:?}", other),
        }

        // 3. Genuine ambiguity ("server updates") MUST return Ambiguous with all 3 — never blindly guess!
        match resolve_conversation_in(&root, &[], "server updates", None, true) {
            ResolveOutcome::Ambiguous { candidates, .. } => {
                assert!(candidates.len() >= 3, "expected 3 ambiguous server update chats, got {:?}", candidates);
            }
            other => panic!("expected Ambiguous for `server updates`, got {:?}", other),
        }

        // 4. Unrelated query MUST return NotFound with suggestions — never silently pick a random chat!
        match resolve_conversation_in(&root, &[], "quantum banana spaceship", None, true) {
            ResolveOutcome::NotFound { suggestions, .. } => {
                assert!(!suggestions.is_empty(), "NotFound should include helpful suggestions");
            }
            other => panic!("expected NotFound, got {:?}", other),
        }

        // 5. Deep FTS content fallback finds conversation by topic discussed inside even when not in title!
        match resolve_conversation_in(&root, &[], "caddy TLS certificate vision", None, true) {
            ResolveOutcome::Matched(c) => {
                assert_eq!(c.saved_id.as_deref(), Some("s_dn_srv"));
                assert_eq!(c.match_reason, "content_fts");
                assert!(c.snippet.is_some());
            }
            other => panic!("expected FTS content match for Dnox, got {:?}", other),
        }

        // 6. Live + Saved deduplication and self-exclusion (`exclude_saved_id`)
        let live = vec![LiveSessionEntry {
            live_id: "live1234".into(),
            saved_id: "s_ls_srv".into(),
            title: "LessStrict Server Updates".into(),
            cwd: "E:\\Programming\\lessstrict.com".into(),
            model: "claude-opus-5-5".into(),
            status: "working".into(),
            busy: true,
            waiting: false,
            idle_secs: 2,
            last_tool: "server_exec".into(),
            last_text: String::new(),
            last_error: String::new(),
        }];
        let all = collect_conversations_in(&root, &live, None);
        assert_eq!(all.len(), 3, "live session sharing saved_id must deduplicate with saved record");
        let ls_cand = all.iter().find(|c| c.saved_id.as_deref() == Some("s_ls_srv")).unwrap();
        assert!(ls_cand.is_live && ls_cand.named && ls_cand.live_id.as_deref() == Some("live1234"));

        let excluded = collect_conversations_in(&root, &live, Some("s_ls_srv"));
        assert_eq!(excluded.len(), 2, "exclude_saved_id must omit the caller's own session");

        // 7. Spacing-insensitive title search also works in `search_sessions_advanced` (`session_search`)
        let sq = parse_session_query("less strict server updates", None, 5, None);
        let sh = search_sessions_advanced(&root, &sq);
        assert_eq!(sh.first().map(|h| h.id.as_str()), Some("s_ls_srv"));

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn archive_boundaries_and_failed_save() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let p = root.join("test.history.jsonl");
    let msgs = [Msg::User { content: "sentinel 中".into() }];
    let len = serde_json::to_vec(&msgs[0]).unwrap().len() as u64 + 1;
    for available in [0, 1, len - 1, len, len + 1] {
        std::fs::create_dir_all(&root).unwrap();
        std::fs::File::create(&p).unwrap().set_len(MAX_ARCHIVE_BYTES-available).unwrap();
        let note=archive_range(&p,&msgs,MAX_ARCHIVE_BYTES).unwrap();
        assert_eq!(note.contains("Missing"),available<len);
        assert!(p.metadata().unwrap().len()<=MAX_ARCHIVE_BYTES);
        if available>=len {
            use std::io::{Seek,Read};
            let mut f=std::fs::File::open(&p).unwrap();
            f.seek(std::io::SeekFrom::End(-(len as i64))).unwrap();
            let mut tail = String::new();
            f.read_to_string(&mut tail).unwrap();
            assert!(tail.contains("sentinel 中"));
        }
    }
    std::fs::File::create(&p).unwrap().set_len(MAX_ARCHIVE_BYTES + 1).unwrap();
    assert!(archive_range(&p, &msgs, MAX_ARCHIVE_BYTES).unwrap().contains("Missing [0,1)"));
    assert!(archive_range(&root, &msgs, 100).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}
