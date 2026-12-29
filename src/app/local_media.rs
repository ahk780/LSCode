//! Safe local file inspection, media streaming, OS open, and folder reveal for files shared in chat.
//!
//! Files created or referenced by the AI (PDFs, videos, audio, images, documents, code) are
//! verified on disk via IPC (`stat_files`), assigned opaque per-process handles for streamable
//! media types, and served over the custom `lscode://` protocol at `/localfile?id=<handle>` with
//! full HTTP `Range` (`206 Partial Content`) support for smooth video/audio seeking and native
//! WebView2 PDF viewing.

use std::borrow::Cow;
use std::collections::hash_map::RandomState;
use std::collections::{HashMap, VecDeque};
use std::hash::BuildHasher;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};
use wry::http::Response;

/// Maximum bytes read per single HTTP `Range` response (4 MiB). Browsers/WebView2 automatically
/// issue follow-up range requests for larger videos and audio files while keeping RAM usage tiny.
const MAX_RANGE_CHUNK: u64 = 4 * 1024 * 1024;
/// Maximum file size served in a single non-range `200 OK` response (128 MiB — covers large PDFs).
const MAX_FULL_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum bytes read for inline text/code quick-preview modal.
const MAX_TEXT_PREVIEW_BYTES: usize = 160 * 1024;
/// Maximum number of active file handles kept in memory per window process.
const MAX_REGISTERED_HANDLES: usize = 2048;

struct MediaRegistry {
    salt: u64,
    by_id: HashMap<String, PathBuf>,
    by_path: HashMap<PathBuf, String>,
    order: VecDeque<String>,
}

impl MediaRegistry {
    fn new() -> Self {
        let salt = RandomState::new().hash_one(std::process::id());
        Self {
            salt,
            by_id: HashMap::new(),
            by_path: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn register(&mut self, canon: PathBuf) -> String {
        if let Some(existing) = self.by_path.get(&canon) {
            return existing.clone();
        }
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("f_{:08x}_{:x}", (self.salt as u32), seq);
        if self.order.len() >= MAX_REGISTERED_HANDLES {
            if let Some(old_id) = self.order.pop_front() {
                if let Some(old_path) = self.by_id.remove(&old_id) {
                    self.by_path.remove(&old_path);
                }
            }
        }
        self.by_id.insert(id.clone(), canon.clone());
        self.by_path.insert(canon, id.clone());
        self.order.push_back(id.clone());
        id
    }

    fn lookup(&self, id: &str) -> Option<PathBuf> {
        self.by_id.get(id).cloned()
    }
}

static MEDIA_REGISTRY: LazyLock<Mutex<MediaRegistry>> = LazyLock::new(|| Mutex::new(MediaRegistry::new()));

/// Strips Windows extended-length verbatim prefix (`\\?\` or `\\?\UNC\`) so paths display cleanly
/// and work reliably with `explorer.exe /select,` and OS default applications.
pub fn clean_display_path(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    p.to_path_buf()
}

/// Decodes `%XX` sequences in a `file://` URL path or query parameter into UTF-8 text.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (
            bytes[i],
            bytes
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok()),
        ) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_windows_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

fn is_reserved_windows_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    )
}

fn has_unsafe_path_target(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if raw.contains('\0') || raw.chars().any(|c| c.is_control()) {
        return true;
    }
    // Reject Windows device namespaces (`\\.\`, `\\?\GLOBALROOT`) and remote UNC shares (`\\host\share`).
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return true;
    }
    // Reject Unix virtual device/kernel filesystems.
    let lower_slash = raw.replace('\\', "/").to_ascii_lowercase();
    if lower_slash == "/dev" || lower_slash.starts_with("/dev/") || lower_slash.starts_with("/proc/") || lower_slash.starts_with("/sys/") {
        return true;
    }
    for comp in path.components() {
        if let Component::Normal(os) = comp {
            if is_reserved_windows_name(&os.to_string_lossy()) {
                return true;
            }
        }
    }
    false
}

/// Sensitive secret files are never returned via inline text preview.
fn is_sensitive_secret_path(path: &Path) -> bool {
    let lower_full = path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    for dir in ["/.ssh/", "/.aws/", "/.gnupg/", "/.kube/"] {
        if lower_full.contains(dir) {
            return true;
        }
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    if name == ".env" || name.starts_with(".env.") || name == ".netrc" || name == ".npmrc" || name == ".pypirc" || name == "id_rsa" || name == "id_ed25519" || name == "id_ecdsa" || name == "id_dsa" {
        return true;
    }
    matches!(
        path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(),
        Some("pem" | "key" | "p12" | "pfx" | "kdbx" | "jks")
    )
}

/// Parses a `file://` URI, absolute path, or project-relative path into a clean local `PathBuf`
/// plus an optional URL fragment (e.g. `page=3` for PDFs).
///
/// Rejects remote web schemes, remote UNC/SMB hosts, Windows device paths, and Unix `/dev/` paths.
pub fn parse_local_path(raw: &str, cwd: &Path) -> Option<(PathBuf, Option<String>)> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // Strip optional CommonMark `<...>` or matching quotes around a path.
    if (s.starts_with('<') && s.ends_with('>')) || (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
        s = s[1..s.len() - 1].trim();
    }
    if s.is_empty() || s.contains('\0') {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    for bad_scheme in ["http://", "https://", "mailto:", "javascript:", "data:", "blob:", "tel:", "ftp://"] {
        if lower.starts_with(bad_scheme) {
            return None;
        }
    }

    let mut fragment: Option<String> = None;
    let path_str = if lower.starts_with("file://") {
        let rest = &s[7..];
        let (before_frag, frag) = match rest.split_once('#') {
            Some((a, b)) => (a, Some(percent_decode(b))),
            None => (rest, None),
        };
        fragment = frag.filter(|f| !f.trim().is_empty());
        let before_query = before_frag.split_once('?').map(|(a, _)| a).unwrap_or(before_frag);
        let decoded = percent_decode(before_query);

        // `file:///E:/foo` -> `/E:/foo` -> `E:/foo`
        // `file://localhost/E:/foo` -> `/E:/foo` -> `E:/foo`
        // `file://E:/foo` -> `E:/foo`
        // `file:///Users/alice/foo` -> `/Users/alice/foo`
        // `file://remote-host/share/foo` -> rejected (no implicit SMB/UNC probing!)
        if let Some(after_host) = decoded.strip_prefix("localhost/").or_else(|| decoded.strip_prefix("LOCALHOST/")) {
            if is_windows_drive_prefix(after_host) {
                after_host.to_string()
            } else {
                format!("/{after_host}")
            }
        } else if let Some(after_slash) = decoded.strip_prefix('/') {
            if is_windows_drive_prefix(after_slash) {
                after_slash.to_string()
            } else {
                decoded
            }
        } else if is_windows_drive_prefix(&decoded) {
            decoded
        } else {
            // Non-empty authority other than localhost or Windows drive letter -> remote UNC host.
            return None;
        }
    } else {
        // Non-file:// path; allow optional `#page=N` / `#L10` fragment if file path doesn't literally contain it.
        let mut owned = s.to_string();
        if let Some((base, frag)) = owned.rsplit_once('#') {
            if !base.is_empty() && (frag.starts_with("page=") || frag.starts_with('L')) {
                fragment = Some(frag.to_string());
                owned = base.to_string();
            }
        }
        owned
    };

    if path_str.is_empty() {
        return None;
    }
    let lower_slash = path_str.replace('\\', "/").to_ascii_lowercase();
    if lower_slash == "/dev" || lower_slash.starts_with("/dev/") || lower_slash.starts_with("/proc/") || lower_slash.starts_with("/sys/") {
        return None;
    }

    // Normalize slashes cleanly on Windows while keeping Unix paths untouched.
    #[cfg(windows)]
    let candidate = {
        if path_str.starts_with(r"\\") || path_str.starts_with("//") {
            return None;
        }
        let normalized = path_str.replace('/', "\\");
        let p = PathBuf::from(&normalized);
        if p.is_absolute() || is_windows_drive_prefix(&path_str) {
            p
        } else {
            cwd.join(p)
        }
    };
    #[cfg(not(windows))]
    let candidate = {
        if path_str.starts_with(r"\\") || path_str.starts_with("//") {
            return None;
        }
        let p = PathBuf::from(&path_str);
        if p.is_absolute() { p } else { cwd.join(p) }
    };

    if has_unsafe_path_target(&candidate) {
        return None;
    }

    Some((candidate, fragment))
}

/// Maps a lowercase file extension to `(ui_kind, optional_streamable_mime)`.
///
/// Only safe inline media/document formats get a streamable MIME type on `/localfile`.
/// HTML/JS are deliberately NOT served with executable MIME types on our privileged origin.
pub fn classify_ext(ext: &str) -> (&'static str, Option<&'static str>) {
    match ext {
        "pdf" => ("pdf", Some("application/pdf")),

        "mp4" | "m4v" => ("video", Some("video/mp4")),
        "webm" => ("video", Some("video/webm")),
        "mov" => ("video", Some("video/quicktime")),
        "ogv" => ("video", Some("video/ogg")),
        "mkv" => ("video", Some("video/x-matroska")),

        "mp3" => ("audio", Some("audio/mpeg")),
        "wav" => ("audio", Some("audio/wav")),
        "ogg" | "oga" => ("audio", Some("audio/ogg")),
        "m4a" => ("audio", Some("audio/mp4")),
        "flac" => ("audio", Some("audio/flac")),
        "aac" => ("audio", Some("audio/aac")),
        "opus" => ("audio", Some("audio/opus")),
        "weba" => ("audio", Some("audio/webm")),

        "png" => ("image", Some("image/png")),
        "jpg" | "jpeg" => ("image", Some("image/jpeg")),
        "webp" => ("image", Some("image/webp")),
        "gif" => ("image", Some("image/gif")),
        "bmp" => ("image", Some("image/bmp")),
        "avif" => ("image", Some("image/avif")),
        "ico" => ("image", Some("image/x-icon")),
        "svg" => ("image", Some("image/svg+xml")),

        "html" | "htm" => ("html", None),
        "pptx" | "ppt" | "key" | "odp" => ("slides", None),
        "docx" | "doc" | "rtf" | "odt" => ("doc", None),
        "xlsx" | "xls" | "ods" => ("sheet", None),
        "csv" | "tsv" => ("data", None),
        "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "bz2" | "xz" | "msix" | "exe" | "msi" | "dmg" | "apk" => ("archive", None),
        "md" | "markdown" | "txt" | "json" | "jsonc" | "jsonl" | "yaml" | "yml" | "toml" | "xml" | "ini" | "conf"
        | "log" | "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "kt" | "c" | "cpp"
        | "h" | "hpp" | "cs" | "rb" | "php" | "swift" | "css" | "scss" | "sql" | "sh" | "bash" | "ps1" | "bat"
        | "graphql" | "gql" => ("text", None),

        _ => ("file", None),
    }
}

/// Checks a batch of local file paths mentioned in an assistant message, verifies existence and
/// metadata on disk, and registers opaque `/localfile?id=...` streaming handles for viewable media.
pub fn stat_files(cwd: &Path, raws: &[String]) -> Value {
    let cwd_canon = std::fs::canonicalize(cwd).map(|p| clean_display_path(&p)).ok();
    let mut items = Vec::with_capacity(raws.len().min(32));

    for raw in raws.iter().take(32) {
        let Some((candidate, fragment)) = parse_local_path(raw, cwd) else {
            items.push(json!({
                "raw": raw,
                "exists": false,
                "invalid": true,
            }));
            continue;
        };

        let ext = candidate
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let (kind, stream_mime) = classify_ext(&ext);

        let canon_res = std::fs::canonicalize(&candidate).ok().map(|p| clean_display_path(&p));
        let resolved = canon_res.as_deref().unwrap_or(&candidate);
        let name = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let dir = resolved
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let full_display = resolved.display().to_string();
        let rel = cwd_canon
            .as_ref()
            .and_then(|root| resolved.strip_prefix(root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"));

        match canon_res.as_ref().and_then(|p| std::fs::metadata(p).ok().map(|m| (p, m))) {
            Some((canon, meta)) if meta.is_file() && !has_unsafe_path_target(canon) => {
                let size = meta.len();
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);

                let media_url = if stream_mime.is_some() {
                    let id = MEDIA_REGISTRY.lock().unwrap().register(canon.clone());
                    let mut url = format!("localfile?id={id}&v={mtime}_{size}");
                    if kind == "pdf" {
                        if let Some(ref f) = fragment {
                            if f.starts_with("page=") && f[5..].chars().all(|c| c.is_ascii_digit()) {
                                url.push('#');
                                url.push_str(f);
                            }
                        }
                    }
                    Some(url)
                } else {
                    None
                };

                let text_previewable = matches!(kind, "text" | "data" | "html") && !is_sensitive_secret_path(canon);

                items.push(json!({
                    "raw": raw,
                    "exists": true,
                    "path": full_display,
                    "dir": dir,
                    "name": name,
                    "rel": rel,
                    "ext": ext,
                    "kind": kind,
                    "size": size,
                    "mtime": mtime,
                    "media_url": media_url,
                    "text_previewable": text_previewable,
                    "fragment": fragment,
                }));
            }
            _ => {
                items.push(json!({
                    "raw": raw,
                    "exists": false,
                    "path": full_display,
                    "dir": dir,
                    "name": name,
                    "rel": rel,
                    "ext": ext,
                    "kind": kind,
                    "size": 0,
                    "media_url": Value::Null,
                    "text_previewable": false,
                    "fragment": fragment,
                }));
            }
        }
    }

    json!({ "items": items })
}

/// Safe bounded text preview for any non-secret local text/code/CSV/HTML/Markdown file referenced in chat.
pub fn preview_text_file(cwd: &Path, raw: &str) -> Value {
    let Some((candidate, _)) = parse_local_path(raw, cwd) else {
        return json!({ "path": raw, "error": "Invalid file path." });
    };
    let Ok(canon_raw) = std::fs::canonicalize(&candidate) else {
        return json!({ "path": candidate.display().to_string(), "error": "File not found on disk." });
    };
    let canon = clean_display_path(&canon_raw);
    if has_unsafe_path_target(&canon) {
        return json!({ "path": raw, "error": "That path cannot be previewed." });
    }
    if is_sensitive_secret_path(&canon) {
        return json!({ "path": canon.display().to_string(), "error": "Secret and key files cannot be previewed inline." });
    }
    let meta = match std::fs::metadata(&canon) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return json!({ "path": canon.display().to_string(), "error": "That is a folder, not a file." }),
        Err(e) => return json!({ "path": canon.display().to_string(), "error": e.to_string() }),
    };
    let size = meta.len();
    let f = match std::fs::File::open(&canon) {
        Ok(f) => f,
        Err(e) => return json!({ "path": canon.display().to_string(), "error": e.to_string() }),
    };
    let mut buf = Vec::with_capacity((size as usize).min(MAX_TEXT_PREVIEW_BYTES).min(64 * 1024));
    if let Err(e) = f.take((MAX_TEXT_PREVIEW_BYTES as u64).saturating_add(1)).read_to_end(&mut buf) {
        return json!({ "path": canon.display().to_string(), "error": e.to_string() });
    }
    let truncated = buf.len() > MAX_TEXT_PREVIEW_BYTES;
    if truncated {
        buf.truncate(MAX_TEXT_PREVIEW_BYTES);
    }
    if buf.iter().take(4096).any(|&b| b == 0) {
        return json!({ "path": canon.display().to_string(), "binary": true, "size": size });
    }
    let content = String::from_utf8_lossy(&buf).into_owned();
    let lines = content.lines().count();
    let ext = canon.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = canon.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    json!({
        "path": canon.display().to_string(),
        "name": name,
        "ext": ext,
        "content": content,
        "lines": lines,
        "size": size,
        "truncated": truncated,
    })
}

/// Opens a verified local file in the user's default OS application.
pub fn open_local_file(cwd: &Path, raw: &str) -> Result<String, String> {
    let (candidate, _) = parse_local_path(raw, cwd).ok_or_else(|| "Invalid local file path.".to_string())?;
    let canon = std::fs::canonicalize(&candidate)
        .map(|p| clean_display_path(&p))
        .map_err(|_| format!("File not found: {}", candidate.display()))?;
    if has_unsafe_path_target(&canon) {
        return Err("Refused to open an unsafe path.".to_string());
    }
    open::that(&canon).map_err(|e| format!("Could not open {}: {e}", canon.display()))?;
    let name = canon.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    Ok(format!("Opened {name}"))
}

/// Highlights the exact local file in the OS file manager (`explorer.exe /select,"<path>"` on
/// Windows, `open -R` on macOS, or opens its containing folder on Linux). If the file itself no
/// longer exists, falls back to opening its parent folder if that folder exists.
pub fn reveal_local_file(cwd: &Path, raw: &str) -> Result<String, String> {
    let (candidate, _) = parse_local_path(raw, cwd).ok_or_else(|| "Invalid local file path.".to_string())?;
    if let Ok(canon_raw) = std::fs::canonicalize(&candidate) {
        let canon = clean_display_path(&canon_raw);
        if has_unsafe_path_target(&canon) {
            return Err("Refused to reveal an unsafe path.".to_string());
        }
        reveal_path_in_os(&canon)?;
        let name = canon.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        return Ok(format!("Revealed {name} in folder"));
    }
    // File missing: open its parent folder if it exists so the user can inspect the directory.
    if let Some(parent) = candidate.parent() {
        if let Ok(parent_canon_raw) = std::fs::canonicalize(parent) {
            let parent_canon = clean_display_path(&parent_canon_raw);
            if parent_canon.is_dir() && !has_unsafe_path_target(&parent_canon) {
                open::that(&parent_canon).map_err(|e| format!("Could not open folder {}: {e}", parent_canon.display()))?;
                return Ok(format!("File moved or removed — opened folder {}", parent_canon.display()));
            }
        }
    }
    Err(format!("Location not found: {}", candidate.display()))
}

#[cfg(windows)]
fn reveal_path_in_os(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let s = path.to_string_lossy();
    if s.contains('"') || s.contains('\0') || s.contains('\r') || s.contains('\n') {
        return Err("Invalid file path.".to_string());
    }
    // `explorer.exe` is a GUI binary (no console window flash) and expects `/select,"<path>"`.
    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.raw_arg(format!("/select,\"{s}\""));
    cmd.spawn().map_err(|e| format!("Could not open File Explorer: {e}"))?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn reveal_path_in_os(path: &Path) -> Result<(), String> {
    std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn()
        .map_err(|e| format!("Could not open Finder: {e}"))?;
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn reveal_path_in_os(path: &Path) -> Result<(), String> {
    let dir = path.parent().unwrap_or(path);
    open::that(dir).map_err(|e| format!("Could not open folder: {e}"))
}

/// Parses an RFC 7233 single byte range header (`bytes=start-end`, `bytes=start-`, `bytes=-suffix`),
/// clamping each served slice to at most `max_chunk` bytes.
pub fn parse_byte_range(header: &str, total: u64, max_chunk: u64) -> Result<(u64, u64), ()> {
    if total == 0 || max_chunk == 0 {
        return Err(());
    }
    let trimmed = header.trim();
    let lower = trimmed.to_ascii_lowercase();
    let spec = if lower.starts_with("bytes=") {
        trimmed[6..].split(',').next().unwrap_or("").trim()
    } else {
        return Err(());
    };
    let (start_s, end_s) = spec.split_once('-').ok_or(())?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();

    if start_s.is_empty() {
        // Suffix range: `bytes=-500`
        let suffix: u64 = end_s.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = total.saturating_sub(suffix);
        let end = (start.saturating_add(max_chunk - 1)).min(total - 1);
        return Ok((start, end));
    }

    let start: u64 = start_s.parse().map_err(|_| ())?;
    if start >= total {
        return Err(());
    }
    let end = if end_s.is_empty() {
        start.saturating_add(max_chunk - 1).min(total - 1)
    } else {
        let req_end: u64 = end_s.parse().map_err(|_| ())?;
        if req_end < start {
            return Err(());
        }
        req_end.min(total - 1).min(start.saturating_add(max_chunk - 1))
    };
    Ok((start, end))
}

fn sanitize_header_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' })
        .take(120)
        .collect();
    if cleaned.trim().is_empty() { "file".to_string() } else { cleaned }
}

/// Serves a registered local media/PDF/image file for the custom `lscode://` protocol at `/localfile`.
///
/// Only opaque handles minted by [`stat_files`] for safe viewable media types are accepted.
/// Supports `HEAD`, full `200 OK`, and RFC 7233 `206 Partial Content` byte-range streaming.
pub fn serve_local_file(query: &str, method: &str, range_header: Option<&str>) -> Response<Cow<'static, [u8]>> {
    let refuse = |code: u16| Response::builder().status(code).body(Cow::Borrowed(&b""[..])).unwrap();
    let Some(id) = query.split('&').find_map(|kv| kv.strip_prefix("id=")).filter(|s| !s.is_empty()) else {
        return refuse(400);
    };
    let Some(path) = MEDIA_REGISTRY.lock().unwrap().lookup(id) else {
        return refuse(404);
    };
    if has_unsafe_path_target(&path) {
        return refuse(403);
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let (_, Some(mime)) = classify_ext(&ext) else {
        return refuse(403);
    };
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(_) => return refuse(404),
    };
    let meta = match file.metadata() {
        Ok(m) if m.is_file() => m,
        _ => return refuse(404),
    };
    let total = meta.len();
    let fname = sanitize_header_filename(path.file_name().and_then(|n| n.to_str()).unwrap_or("file"));
    let disp = format!("inline; filename=\"{fname}\"");

    let mut base = Response::builder()
        .header("Content-Type", mime)
        .header("Accept-Ranges", "bytes")
        .header("Content-Disposition", disp)
        .header("Access-Control-Allow-Origin", "*")
        .header("Cross-Origin-Resource-Policy", "cross-origin")
        .header("Cache-Control", "private, max-age=300")
        .header("X-Content-Type-Options", "nosniff");
    if mime == "image/svg+xml" {
        base = base.header("Content-Security-Policy", "sandbox");
    }

    if method.eq_ignore_ascii_case("OPTIONS") {
        return Response::builder()
            .status(204)
            .header("Access-Control-Allow-Origin", "*")
            .header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")
            .header("Access-Control-Allow-Headers", "Range")
            .body(Cow::Borrowed(&b""[..]))
            .unwrap();
    }

    if method.eq_ignore_ascii_case("HEAD") {
        return base
            .status(200)
            .header("Content-Length", total.to_string())
            .body(Cow::Borrowed(&b""[..]))
            .unwrap();
    }

    if let Some(rh) = range_header {
        match parse_byte_range(rh, total, MAX_RANGE_CHUNK) {
            Ok((start, end)) => {
                let len = (end - start + 1) as usize;
                if file.seek(SeekFrom::Start(start)).is_err() {
                    return refuse(500);
                }
                let mut buf = vec![0u8; len];
                if file.read_exact(&mut buf).is_err() {
                    return refuse(500);
                }
                return base
                    .status(206)
                    .header("Content-Range", format!("bytes {start}-{end}/{total}"))
                    .header("Content-Length", len.to_string())
                    .body(Cow::Owned(buf))
                    .unwrap();
            }
            Err(()) => {
                return Response::builder()
                    .status(416)
                    .header("Content-Range", format!("bytes */{total}"))
                    .body(Cow::Borrowed(&b""[..]))
                    .unwrap();
            }
        }
    }

    if total > MAX_FULL_FILE_BYTES {
        return refuse(413);
    }
    let mut buf = Vec::with_capacity(total as usize);
    if file.read_to_end(&mut buf).is_err() {
        return refuse(500);
    }
    base.status(200)
        .header("Content-Length", buf.len().to_string())
        .body(Cow::Owned(buf))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_file_uris_windows_and_unix_paths_and_rejects_unsafe_targets() {
        let cwd = PathBuf::from(if cfg!(windows) { r"E:\Programming\bitfollow.ai" } else { "/tmp/bitfollow" });

        let (p, frag) = parse_local_path("file:///E:/Programming/bitfollow.ai/BitFollow-Official-Presentation.pdf", &cwd).unwrap();
        assert!(p.to_string_lossy().contains("BitFollow-Official-Presentation.pdf"));
        assert_eq!(frag, None);

        let (p2, frag2) = parse_local_path("file:///E:/My%20Docs/Deck%20%28Final%29.pdf#page=4", &cwd).unwrap();
        assert!(p2.to_string_lossy().contains("My Docs"));
        assert!(p2.to_string_lossy().contains("Deck (Final).pdf"));
        assert_eq!(frag2.as_deref(), Some("page=4"));

        let (p3, _) = parse_local_path("file://localhost/E:/Programming/demo.mp4", &cwd).unwrap();
        assert!(p3.to_string_lossy().contains("demo.mp4"));

        let (p4, _) = parse_local_path("file:///E%3A/Programming/audio.mp3", &cwd).unwrap();
        assert!(p4.to_string_lossy().contains("audio.mp3"));

        let (p5, _) = parse_local_path("output/clip.mp4", &cwd).unwrap();
        assert!(p5.starts_with(&cwd));

        // Reject web schemes, UNC hosts, Windows device paths, and Unix virtual device filesystems.
        for bad in [
            "https://example.com/a.pdf",
            "http://localhost/a.pdf",
            "javascript:alert(1)",
            "file://evil-smb-host/share/deck.pdf",
            r"\\evil-smb-host\share\deck.pdf",
            r"\\.\PhysicalDrive0",
            "/dev/zero",
            "/proc/self/environ",
            "CON",
            "NUL.txt",
        ] {
            assert!(parse_local_path(bad, &cwd).is_none(), "expected rejection for {bad}");
        }
    }

    #[test]
    fn byte_range_parser_handles_partial_open_suffix_and_invalid_ranges() {
        assert_eq!(parse_byte_range("bytes=0-99", 1000, 4096), Ok((0, 99)));
        assert_eq!(parse_byte_range("bytes=100-", 1000, 250), Ok((100, 349)));
        assert_eq!(parse_byte_range("bytes=900-", 1000, 250), Ok((900, 999)));
        assert_eq!(parse_byte_range("bytes=0-999999", 1000, 4096), Ok((0, 999)));
        assert_eq!(parse_byte_range("bytes=-100", 1000, 4096), Ok((900, 999)));
        assert_eq!(parse_byte_range("bytes=0-500, 600-700", 1000, 4096), Ok((0, 500)));

        assert_eq!(parse_byte_range("bytes=1000-1005", 1000, 4096), Err(()));
        assert_eq!(parse_byte_range("bytes=500-400", 1000, 4096), Err(()));
        assert_eq!(parse_byte_range("bytes=-0", 1000, 4096), Err(()));
        assert_eq!(parse_byte_range("items=0-5", 1000, 4096), Err(()));
        assert_eq!(parse_byte_range("bytes=0-1", 0, 4096), Err(()));
    }

    #[test]
    fn stat_and_serve_local_file_streams_pdf_video_audio_and_blocks_non_media() {
        let dir = std::env::temp_dir().join(format!("lscode-local-media-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let pdf = dir.join("BitFollow Presentation.pdf");
        let pdf_bytes = b"%PDF-1.7\n1 0 obj<<>>endobj\n%%EOF\n";
        std::fs::write(&pdf, pdf_bytes).unwrap();

        let mp4 = dir.join("promo.mp4");
        let mp4_bytes: Vec<u8> = (0u8..=255u8).collect();
        std::fs::write(&mp4, &mp4_bytes).unwrap();

        let env_file = dir.join(".env");
        std::fs::write(&env_file, b"SECRET=123").unwrap();

        let missing = dir.join("missing.pdf");

        let pdf_uri = format!(
            "file:///{}",
            pdf.display()
                .to_string()
                .replace('\\', "/")
                .trim_start_matches('/')
                .replace(' ', "%20")
        );
        let res = stat_files(
            &dir,
            &[
                format!("{pdf_uri}#page=2"),
                mp4.display().to_string(),
                env_file.display().to_string(),
                missing.display().to_string(),
            ],
        );
        let items = res["items"].as_array().unwrap();
        assert_eq!(items.len(), 4);

        // 1. PDF registered with fragment preserved and streamable handle.
        assert_eq!(items[0]["exists"], true);
        assert_eq!(items[0]["kind"], "pdf");
        assert_eq!(items[0]["name"], "BitFollow Presentation.pdf");
        let pdf_url = items[0]["media_url"].as_str().unwrap();
        assert!(pdf_url.starts_with("localfile?id=f_") && pdf_url.ends_with("#page=2"));

        let pdf_query = pdf_url.strip_prefix("localfile?").unwrap().split('#').next().unwrap();
        let full_resp = serve_local_file(pdf_query, "GET", None);
        assert_eq!(full_resp.status(), 200);
        assert_eq!(full_resp.headers()["Content-Type"], "application/pdf");
        assert_eq!(full_resp.headers()["Accept-Ranges"], "bytes");
        assert_eq!(full_resp.body().as_ref(), pdf_bytes);

        let head_resp = serve_local_file(pdf_query, "HEAD", None);
        assert_eq!(head_resp.status(), 200);
        assert_eq!(head_resp.headers()["Content-Length"], pdf_bytes.len().to_string());
        assert!(head_resp.body().is_empty());

        // 2. MP4 supports 206 Partial Content seeking and 416 on out-of-range.
        let mp4_url = items[1]["media_url"].as_str().unwrap();
        let mp4_query = mp4_url.strip_prefix("localfile?").unwrap();
        let range_resp = serve_local_file(mp4_query, "GET", Some("bytes=10-19"));
        assert_eq!(range_resp.status(), 206);
        assert_eq!(range_resp.headers()["Content-Type"], "video/mp4");
        assert_eq!(range_resp.headers()["Content-Range"], "bytes 10-19/256");
        assert_eq!(range_resp.headers()["Content-Length"], "10");
        assert_eq!(range_resp.body().as_ref(), &mp4_bytes[10..=19]);

        let oob_resp = serve_local_file(mp4_query, "GET", Some("bytes=999-1005"));
        assert_eq!(oob_resp.status(), 416);

        // 3. .env is never given a media handle and is blocked from inline text preview.
        assert!(items[2]["media_url"].is_null());
        assert_eq!(items[2]["text_previewable"], false);
        let env_prev = preview_text_file(&dir, &env_file.display().to_string());
        assert!(env_prev["error"].as_str().unwrap().contains("cannot be previewed"));

        // 4. Missing file reports exists=false cleanly without panicking.
        assert_eq!(items[3]["exists"], false);
        assert!(items[3]["media_url"].is_null());

        // Unknown handle returns 404.
        assert_eq!(serve_local_file("id=nonexistent", "GET", None).status(), 404);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
