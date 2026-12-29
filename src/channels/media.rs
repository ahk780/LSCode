//! Shared channel media utilities:
//! - Pure-Rust RFC 7578 `multipart/form-data` builder (zero extra crates).
//! - Safe inbound attachment storage under `~/.lscode/channels-media/` with size caps & 24h cleanup.
//! - Automatic voice-note speech-to-text (Groq Whisper, OpenAI Whisper, or local `whisper` CLI).
//! - Clean Markdown-to-Telegram-HTML and Markdown-to-WhatsApp formatters.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::proc::Quiet;
use crate::settings::{Settings, home_dir};

/// Maximum single attachment size accepted inbound or sent outbound (15 MB).
pub const MAX_MEDIA_BYTES: usize = 15 * 1024 * 1024;
const CLEANUP_AGE: Duration = Duration::from_secs(24 * 3600);

#[derive(Debug, Clone)]
pub struct InboundAttachment {
    /// `"image"`, `"audio"`, `"video"`, or `"document"`.
    pub kind: String,
    pub path: PathBuf,
    pub filename: String,
    pub mime: String,
    pub size: u64,
}

/// Directory storing inbound channel media files (images, voice notes, documents).
pub fn media_dir() -> PathBuf {
    home_dir().join("channels-media")
}

/// Removes downloaded media older than 24 hours so `~/.lscode/channels-media/` never grows unbounded.
pub fn prune_old_media() {
    let dir = media_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let expired = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > CLEANUP_AGE);
        if expired {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Returns `(file_count, total_bytes)` currently cached in `~/.lscode/channels-media/`.
pub fn media_cache_stats() -> (usize, u64) {
    let mut count = 0usize;
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(media_dir()) {
        for e in rd.flatten() {
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    count += 1;
                    total += m.len();
                }
            }
        }
    }
    (count, total)
}

/// Deletes all cached inbound media files in `~/.lscode/channels-media/` and returns how many were removed.
pub fn clear_all_media() -> usize {
    let mut removed = 0usize;
    if let Ok(rd) = std::fs::read_dir(media_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && std::fs::remove_file(&p).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// Sanitizes an arbitrary remote filename into a safe single-segment ASCII/Unicode leaf name.
pub fn safe_filename(raw: &str, fallback_ext: &str) -> String {
    let leaf = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    let mut cleaned: String = leaf
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    while cleaned.starts_with('.') {
        cleaned.remove(0);
    }
    cleaned = cleaned.replace("..", "_");
    if cleaned.len() > 80 {
        // Preserve extension if possible
        let ext = Path::new(&cleaned)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let stem_len = 80usize.saturating_sub(ext.len());
        cleaned = format!("{}{}", &cleaned[..stem_len.min(cleaned.len())], ext);
    }
    if cleaned.is_empty() || cleaned == "_" {
        let ext = fallback_ext.trim_start_matches('.');
        if ext.is_empty() {
            "attachment.bin".to_string()
        } else {
            format!("attachment.{ext}")
        }
    } else if Path::new(&cleaned).extension().is_none() && !fallback_ext.trim_start_matches('.').is_empty() {
        format!("{cleaned}.{}", fallback_ext.trim_start_matches('.'))
    } else {
        cleaned
    }
}

/// Maps a MIME type to a clean lowercase extension.
pub fn ext_for_mime(mime: &str) -> &'static str {
    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match base.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/m4a" | "audio/aac" => "m4a",
        "audio/wav" | "audio/x-wav" => "wav",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        "text/markdown" => "md",
        "application/json" => "json",
        "text/csv" => "csv",
        "application/zip" => "zip",
        _ => "bin",
    }
}

/// Guesses MIME type from a local file path's extension.
pub fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

/// Classifies a local file path into `"image"`, `"audio"`, `"video"`, or `"document"`.
pub fn classify_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => "image",
        "ogg" | "oga" | "opus" | "mp3" | "m4a" | "wav" | "aac" => "audio",
        "mp4" | "webm" | "mov" => "video",
        _ => "document",
    }
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    }
}

/// Saves inbound attachment bytes under `~/.lscode/channels-media/` with a unique prefix.
pub fn save_inbound(channel: &str, orig_name: &str, mime: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    if bytes.is_empty() {
        return Err("Attachment is empty.".to_string());
    }
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(format!(
            "Attachment is too large ({}, max {}).",
            format_size(bytes.len() as u64),
            format_size(MAX_MEDIA_BYTES as u64)
        ));
    }
    let dir = media_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create media folder: {e}"))?;
    prune_old_media();
    let ext = ext_for_mime(mime);
    let clean = safe_filename(orig_name, ext);
    let uid = &uuid::Uuid::new_v4().simple().to_string()[..10];
    let ch = channel
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(10)
        .collect::<String>();
    let dest = dir.join(format!("{ch}_{uid}_{clean}"));
    std::fs::write(&dest, bytes).map_err(|e| format!("Could not save attachment: {e}"))?;
    Ok(dest)
}

/// Builds the user prompt sent to LS Code's engine when a message includes inbound photos, voice notes, or files.
///
/// Image paths are wrapped in quotes (`"<abs_path>"`) so `images::mentioned()` automatically detects
/// and attaches them as vision inputs for multimodal models.
pub fn compose_prompt_with_attachments(
    caption: &str,
    attachments: &[InboundAttachment],
    transcript: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let cap = caption.trim();
    if let Some(tr) = transcript.map(str::trim).filter(|s| !s.is_empty()) {
        if cap.is_empty() {
            parts.push(format!("[Voice note transcript]: {tr}"));
        } else {
            parts.push(format!("{cap}\n\n[Voice note transcript]: {tr}"));
        }
    } else if !cap.is_empty() {
        parts.push(cap.to_string());
    }

    for att in attachments {
        let p = att.path.display().to_string();
        match att.kind.as_str() {
            "image" => {
                if parts.is_empty() {
                    parts.push(format!("Please look at this image I sent from chat: \"{p}\""));
                } else {
                    parts.push(format!("[Attached image: \"{p}\"]"));
                }
            }
            "audio" => {
                if transcript.is_none() {
                    parts.push(format!(
                        "[Voice note / audio attached ({}, {}): \"{p}\". Note: automatic voice transcription was unavailable; check Settings → Voice (LessStrict Voice or Gemini API key) or Groq/OpenAI/local whisper, or ask the user to send text.]",
                        att.filename,
                        format_size(att.size)
                    ));
                } else {
                    parts.push(format!(
                        "[Voice note audio saved at: \"{p}\". Reply naturally in the user's language — your answer will be delivered as a spoken voice note. Keep spoken replies conversational and clear (avoid unneeded Markdown formatting unless sharing code/links). If you want to also send images, videos, PDFs, multiple messages, or extra voice notes, you can include local file paths or call `channel_send`.]"
                    ));
                }
            }
            "video" => {
                parts.push(format!(
                    "[Attached video \"{}\" ({}, {}): \"{p}\"]",
                    att.filename,
                    att.mime,
                    format_size(att.size)
                ));
            }
            _ => {
                parts.push(format!(
                    "[Attached file \"{}\" ({}, {}): \"{p}\". You can read or inspect this file directly.]",
                    att.filename,
                    att.mime,
                    format_size(att.size)
                ));
            }
        }
    }

    parts.join("\n\n")
}

/// Prepends quoted-reply context (when the user swipe-replies to an earlier message in chat)
/// so the AI sees what they are referring to. Leaves slash commands (`/model`, `/stop`, etc.)
/// untouched so command routing still triggers cleanly.
pub fn prepend_quoted_reply(prompt: &str, sender: Option<&str>, quoted: &str) -> String {
    let q = quoted.trim();
    if q.is_empty() || prompt.trim_start().starts_with('/') {
        return prompt.to_string();
    }
    let clipped = crate::tools::clip(&q.replace('\n', " "), 500);
    let who = sender.map(str::trim).filter(|s| !s.is_empty());
    let prefix = match who {
        Some(name) => format!("[Replying to {name}: \"{clipped}\"]"),
        None => format!("[Replying to message: \"{clipped}\"]"),
    };
    if prompt.trim().is_empty() {
        prefix
    } else {
        format!("{prefix}\n\n{prompt}")
    }
}

// ---------- Pure-Rust RFC 7578 multipart/form-data builder ----------

pub struct MultipartBody {
    boundary: String,
    buf: Vec<u8>,
}

impl MultipartBody {
    pub fn new() -> Self {
        let boundary = format!("----lscode-mp-{}", uuid::Uuid::new_v4().simple());
        Self { boundary, buf: Vec::with_capacity(4096) }
    }

    pub fn add_text(&mut self, name: &str, value: &str) {
        let safe_name = name.replace(['"', '\r', '\n'], "");
        self.buf.extend_from_slice(b"--");
        self.buf.extend_from_slice(self.boundary.as_bytes());
        self.buf.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        self.buf.extend_from_slice(safe_name.as_bytes());
        self.buf.extend_from_slice(b"\"\r\n\r\n");
        self.buf.extend_from_slice(value.as_bytes());
        self.buf.extend_from_slice(b"\r\n");
    }

    pub fn add_file(&mut self, field: &str, filename: &str, content_type: &str, bytes: &[u8]) {
        let safe_field = field.replace(['"', '\r', '\n'], "");
        let safe_file = filename.replace(['"', '\r', '\n', '\\', '/'], "_");
        let safe_ct = content_type.replace(['\r', '\n'], "");
        self.buf.extend_from_slice(b"--");
        self.buf.extend_from_slice(self.boundary.as_bytes());
        self.buf.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        self.buf.extend_from_slice(safe_field.as_bytes());
        self.buf.extend_from_slice(b"\"; filename=\"");
        self.buf.extend_from_slice(safe_file.as_bytes());
        self.buf.extend_from_slice(b"\"\r\nContent-Type: ");
        self.buf.extend_from_slice(safe_ct.as_bytes());
        self.buf.extend_from_slice(b"\r\n\r\n");
        self.buf.extend_from_slice(bytes);
        self.buf.extend_from_slice(b"\r\n");
    }

    pub fn finish(mut self) -> (String, Vec<u8>) {
        self.buf.extend_from_slice(b"--");
        self.buf.extend_from_slice(self.boundary.as_bytes());
        self.buf.extend_from_slice(b"--\r\n");
        (format!("multipart/form-data; boundary={}", self.boundary), self.buf)
    }
}

// ---------- Voice Note Speech-to-Text (Groq -> OpenAI -> Local Whisper) ----------

static LOCAL_WHISPER_OK: OnceLock<bool> = OnceLock::new();

fn has_local_whisper() -> bool {
    *LOCAL_WHISPER_OK.get_or_init(|| {
        std::process::Command::new("whisper")
            .arg("--help")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .quiet()
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Fast, poll-safe report of which voice-note transcription backend is currently available.
/// Returns `(backend_id, human_label)` where `backend_id` is `"gemini"`, `"groq"`, `"openai"`, `"whisper"`, or `"none"`.
pub fn stt_backend_status() -> (&'static str, &'static str) {
    if crate::voice::tts::gemini_voice_available() {
        return ("gemini", "Gemini Audio (Urdu + Multilingual)");
    }
    if crate::providers::has_configured_preset("groq")
        || std::env::var("GROQ_API_KEY").ok().is_some_and(|s| !s.trim().is_empty())
    {
        return ("groq", "Groq Whisper");
    }
    if crate::providers::has_configured_preset("openai")
        || std::env::var("OPENAI_API_KEY").ok().is_some_and(|s| !s.trim().is_empty())
    {
        return ("openai", "OpenAI Whisper");
    }
    if has_local_whisper() {
        return ("whisper", "Local Whisper");
    }
    ("none", "Not configured")
}

/// Best-effort automatic transcription for inbound voice notes & audio clips.
/// Returns `(Some(transcript), None)` on success, or `(None, Some(reason))` if every STT backend failed.
pub async fn transcribe_audio_detailed(path: &Path) -> (Option<String>, Option<String>) {
    let bytes = match tokio::fs::read(path).await {
        Ok(b) => b,
        Err(e) => return (None, Some(format!("Could not read audio file: {e}"))),
    };
    if bytes.is_empty() || bytes.len() > MAX_MEDIA_BYTES {
        return (None, Some("Audio file is empty or exceeds size limit.".to_string()));
    }
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("voice.ogg")
        .to_string();
    let mime = guess_mime(path);

    // 0. Prefer Gemini Audio (best Urdu, Roman Urdu, Hinglish & mixed technical accuracy) via BYOK or LessStrict Voice.
    let last_err = match crate::voice::tts::transcribe_audio_gemini_result(&bytes, mime, None).await {
        Ok(text) => return (Some(text), None),
        Err(e) => Some(format!("Gemini Audio: {e}")),
    };

    // 1. Next try Groq Whisper (ultra-fast whisper-large-v3-turbo) if Groq provider key or GROQ_API_KEY is present.
    let groq_key = tokio::task::spawn_blocking(|| {
        crate::providers::saved_key_for_preset("groq")
            .or_else(|| std::env::var("GROQ_API_KEY").ok().filter(|s| !s.trim().is_empty()))
    })
    .await
    .ok()
    .flatten();
    if let Some(key) = groq_key {
        if let Some(text) = whisper_api_transcribe(
            "https://api.groq.com/openai/v1/audio/transcriptions",
            "whisper-large-v3-turbo",
            &key,
            &filename,
            mime,
            &bytes,
        )
        .await
        {
            return (Some(text), None);
        }
    }

    // 2. Next try OpenAI Whisper (whisper-1) if OpenAI provider key or OPENAI_API_KEY is present.
    let openai_key = tokio::task::spawn_blocking(|| {
        crate::providers::saved_key_for_preset("openai")
            .or_else(|| std::env::var("OPENAI_API_KEY").ok().filter(|s| !s.trim().is_empty()))
    })
    .await
    .ok()
    .flatten();
    if let Some(key) = openai_key {
        if let Some(text) = whisper_api_transcribe(
            "https://api.openai.com/v1/audio/transcriptions",
            "whisper-1",
            &key,
            &filename,
            mime,
            &bytes,
        )
        .await
        {
            return (Some(text), None);
        }
    }

    // 3. Fallback: local `whisper` CLI on PATH (offline STT).
    if let Some(text) = local_whisper_transcribe(path).await {
        return (Some(text), None);
    }

    (None, last_err.or_else(|| Some("No speech-to-text backend succeeded.".to_string())))
}

/// Best-effort automatic transcription for inbound voice notes & audio clips.
/// Returns `None` if no STT backend is configured or transcription fails.
pub async fn transcribe_audio(path: &Path) -> Option<String> {
    transcribe_audio_detailed(path).await.0
}

// ---------- Per-Peer Voice Note Reply Tracker (WhatsApp & Telegram) ----------

static PEER_VOICE_MARKS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Records that `peer` on `channel` just sent an inbound voice note so the matching reply
/// can be delivered back as a spoken voice note when `channel_voice_replies == "match_voice"`.
pub fn mark_peer_sent_voice(channel: &str, peer: &str) {
    let key = format!("{channel}:{}", peer.trim());
    let mut map = PEER_VOICE_MARKS.lock().unwrap();
    map.insert(key, std::time::Instant::now());
    if map.len() > 200 {
        let cutoff = Duration::from_secs(30 * 60);
        map.retain(|_, ts| ts.elapsed() < cutoff);
    }
}

/// Clears a pending voice-reply mark for `(channel, peer)` (used when the AI already sent an
/// explicit spoken voice note via `channel_send` during this turn to prevent duplicate voice notes).
pub fn clear_voice_reply_trigger(channel: &str, peer: &str) {
    let key = format!("{channel}:{}", peer.trim());
    let mut map = PEER_VOICE_MARKS.lock().unwrap();
    map.remove(&key);
    // Also remove bare-digit or `@s.whatsapp.net` normalized forms so phone vs JID always matches.
    let bare = peer.trim().split('@').next().unwrap_or("").trim();
    if !bare.is_empty() {
        map.remove(&format!("{channel}:{bare}"));
        map.remove(&format!("{channel}:{bare}@s.whatsapp.net"));
    }
}

/// Returns `true` when the user's typed message explicitly asks for a voice-note reply
/// (English or Urdu/Roman-Urdu), even if they sent text instead of audio.
pub fn prompt_explicitly_requests_voice(text: &str) -> bool {
    let lower = text.to_lowercase();
    let triggers = [
        "reply in voice",
        "respond in voice",
        "answer in voice",
        "send a voice note",
        "send me a voice note",
        "send voice note",
        "voice reply",
        "audio reply",
        "with a voice note",
        "in a voice note",
        "voice mein batao",
        "voice me batao",
        "voice note bhejo",
        "awaz mein",
        "awaz me",
        "آواز میں",
        "وائس نوٹ",
        "وائس میں",
    ];
    triggers.iter().any(|t| lower.contains(t))
}

/// Returns `true` when an answer sent as a spoken voice note should ALSO include a readable text
/// companion (e.g., it contains code blocks, clickable URLs, or exceeds 1200 characters).
/// Pure conversational replies return `false` so WhatsApp/Telegram feel like a natural voice chat!
pub fn answer_needs_text_companion(text: &str) -> bool {
    let t = text.trim();
    if t.contains("```") || t.contains("http://") || t.contains("https://") {
        return true;
    }
    t.chars().count() > 1200
}

/// Splits an AI reply into multiple sequential chat messages when separated by `---msg---` or `<<<NEXT>>>`.
pub fn split_reply_bubbles(text: &str) -> Vec<String> {
    let mut bubbles: Vec<String> = Vec::new();
    let mut cur = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "---msg---" || trimmed == "<<<NEXT>>>" {
            let chunk = cur.join("\n").trim().to_string();
            if !chunk.is_empty() {
                bubbles.push(chunk);
            }
            cur.clear();
        } else {
            cur.push(line);
        }
    }
    let last = cur.join("\n").trim().to_string();
    if !last.is_empty() {
        bubbles.push(last);
    }
    if bubbles.is_empty() && !text.trim().is_empty() {
        bubbles.push(text.trim().to_string());
    }
    bubbles
}

fn is_deliverable_media_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "mp4" | "mov" | "webm" | "pdf" | "mp3" | "ogg" | "wav" | "m4a"
    )
}

/// Returns true if a file looks like a secret/credential file that must NEVER be auto-sent off-machine.
pub fn is_sensitive_outbound_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    name.starts_with(".env")
        || name.contains("secret")
        || name.contains("credential")
        || name.contains("private_key")
        || name.contains("privatekey")
        || name.contains("id_rsa")
        || name.contains("id_ed25519")
        || matches!(ext.as_str(), "pem" | "key" | "p12" | "pfx" | "kdbx" | "keystore")
}

fn decode_file_uri(raw: &str) -> String {
    let s = raw.trim();
    let stripped = s
        .strip_prefix("file:///")
        .or_else(|| s.strip_prefix("file://"))
        .unwrap_or(s);
    // Percent-decode spaces & common characters safely.
    let mut bytes = Vec::with_capacity(stripped.len());
    let b = stripped.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    bytes.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        bytes.push(b[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&bytes).to_string();
    // On Unix keep leading `/`; on Windows `E:/...` is already rooted.
    #[cfg(not(windows))]
    if s.starts_with("file:///") && !decoded.starts_with('/') {
        return format!("/{decoded}");
    }
    decoded
}

/// Safely extracts existing local media files (images, videos, PDFs, audio) mentioned in an AI reply
/// (via `[name](file:///...)`, `[name](path)`, or backticks/quotes) so WhatsApp & Telegram automatically
/// send them as native rich media attachments instead of raw local paths!
///
/// Only accepts files inside `allowed_roots`, <= `MAX_MEDIA_BYTES`, non-sensitive, and never echoes
/// back inbound `channels-media/` attachments received from the user.
pub fn extract_reply_media_files(answer: &str, allowed_roots: &[PathBuf]) -> Vec<PathBuf> {
    let canon_roots: Vec<PathBuf> = allowed_roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    if canon_roots.is_empty() {
        return Vec::new();
    }
    let inbound_dir = std::fs::canonicalize(media_dir()).ok();
    let mut candidates: Vec<String> = Vec::new();

    // 1. Markdown links: `[label](target)`
    let mut rest = answer;
    while let Some(idx) = rest.find("](") {
        let after = &rest[idx + 2..];
        if let Some(end) = after.find(')') {
            let target = after[..end].trim();
            if !target.is_empty() && !target.starts_with("http://") && !target.starts_with("https://") {
                candidates.push(decode_file_uri(target));
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }

    // 2. Quoted or backticked paths (`E:\foo\bar.png`, "/tmp/img.png", "file:///E:/a.pdf")
    for delim in ['`', '"'] {
        let mut iter = answer.split(delim);
        let _ = iter.next();
        while let Some(seg) = iter.next() {
            let s = seg.trim();
            if !s.is_empty()
                && s.len() < 400
                && !s.contains('\n')
                && !s.starts_with("http://")
                && !s.starts_with("https://")
                && (s.contains('/') || s.contains('\\'))
            {
                candidates.push(decode_file_uri(s));
            }
            let _ = iter.next();
        }
    }

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in candidates {
        let trimmed = raw.trim().trim_matches(|c| matches!(c, '\'' | '"' | '<' | '>'));
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        let resolved = if p.is_absolute() {
            p
        } else if let Some(first_root) = allowed_roots.first() {
            first_root.join(&p)
        } else {
            continue;
        };
        if !is_deliverable_media_ext(&resolved) || is_sensitive_outbound_file(&resolved) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&resolved) else { continue };
        if !meta.is_file() || meta.len() == 0 || meta.len() as usize > MAX_MEDIA_BYTES {
            continue;
        }
        let Ok(canon) = std::fs::canonicalize(&resolved) else { continue };
        // Never echo back inbound user attachments saved under `~/.lscode/channels-media/`.
        if inbound_dir.as_ref().is_some_and(|idir| canon.starts_with(idir)) {
            continue;
        }
        if !canon_roots.iter().any(|root| canon.starts_with(root)) {
            continue;
        }
        if seen.insert(canon.clone()) {
            out.push(canon);
            if out.len() >= 8 {
                break;
            }
        }
    }
    out
}

/// Replaces raw `file:///...` links in reply text with clean filenames once those files are delivered
/// as native WhatsApp/Telegram attachments.
pub fn strip_sent_media_links(text: &str, sent_paths: &[PathBuf]) -> String {
    if sent_paths.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open_b) = rest.find('[') {
        out.push_str(&rest[..open_b]);
        let after_b = &rest[open_b + 1..];
        if let Some(close_b) = after_b.find("](") {
            let label = &after_b[..close_b];
            let after_p = &after_b[close_b + 2..];
            if let Some(close_p) = after_p.find(')') {
                let target = after_p[..close_p].trim();
                let decoded = PathBuf::from(decode_file_uri(target));
                let matched = std::fs::canonicalize(&decoded)
                    .ok()
                    .is_some_and(|c| sent_paths.contains(&c));
                if matched {
                    out.push_str(label.trim());
                    rest = &after_p[close_p + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_b;
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Returns `true` when the outbound channel reply for `(channel, peer)` should also be sent as a
/// spoken Gemini TTS voice note (honoring `VoiceConfig.channel_voice_replies`: `"off" | "match_voice" | "always"`).
pub fn consume_voice_reply_trigger(channel: &str, peer: &str) -> bool {
    let cfg = crate::voice::VoiceConfig::load();
    if !cfg.enabled || !crate::voice::tts::gemini_voice_available() {
        return false;
    }
    match cfg.channel_voice_replies.as_str() {
        "off" => false,
        "always" => true,
        _ => {
            let key = format!("{channel}:{}", peer.trim());
            let mut map = PEER_VOICE_MARKS.lock().unwrap();
            map.remove(&key).is_some_and(|ts| ts.elapsed() < Duration::from_secs(30 * 60))
        }
    }
}

async fn whisper_api_transcribe(
    url: &str,
    model: &str,
    api_key: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> Option<String> {
    let http = crate::settings::http_client_cached(Settings::load().proxy_mode, 30, None, Some(45)).ok()?;
    let mut mp = MultipartBody::new();
    mp.add_text("model", model);
    mp.add_text("response_format", "json");
    mp.add_file("file", filename, mime, bytes);
    let (content_type, body) = mp.finish();

    let res = http
        .post(url)
        .bearer_auth(api_key.trim())
        .header("Content-Type", content_type)
        .body(body)
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let v: Value = res.json().await.ok()?;
    v.get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn local_whisper_transcribe(path: &Path) -> Option<String> {
    let out_dir = media_dir().join("stt");
    let _ = std::fs::create_dir_all(&out_dir);
    let mut cmd = tokio::process::Command::new("whisper");
    cmd.arg(path)
        .args(["--model", "base", "--output_format", "txt", "--output_dir"])
        .arg(&out_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .quiet();
    let status = tokio::time::timeout(Duration::from_secs(45), cmd.status())
        .await
        .ok()?
        .ok()?;
    if !status.success() {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let txt_path = out_dir.join(format!("{stem}.txt"));
    let text = tokio::fs::read_to_string(&txt_path).await.ok()?;
    let _ = tokio::fs::remove_file(&txt_path).await;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

// ---------- Rich Mobile Formatters (Telegram HTML & WhatsApp Markdown) ----------

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// Converts common Markdown (fenced code blocks, inline code, `**bold**`, headings)
/// into safe, balanced Telegram HTML suitable for `parse_mode: "HTML"`.
pub fn markdown_to_tg_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    let mut fence = crate::markdown_fence::FenceTracker::default();
    let mut code_buf = String::new();
    let lines: Vec<&str> = text.split('\n').collect();

    for (idx, line) in lines.iter().enumerate() {
        match fence.feed_line(line, Some(&lines[idx + 1..])) {
            crate::markdown_fence::FenceStep::Opened(_) => {
                code_buf.clear();
                continue;
            }
            crate::markdown_fence::FenceStep::Closed(_) => {
                out.push_str("<pre><code>");
                out.push_str(&escape_html(code_buf.trim_end_matches('\n')));
                out.push_str("</code></pre>");
                code_buf.clear();
                if idx + 1 < lines.len() {
                    out.push('\n');
                }
                continue;
            }
            crate::markdown_fence::FenceStep::CodeLine => {
                code_buf.push_str(line);
                code_buf.push('\n');
                continue;
            }
            crate::markdown_fence::FenceStep::Outside => {}
        }

        let trimmed = line.trim_start();
        // Convert Markdown headings (`# Heading`) into clean bold lines.
        if let Some(rest) = strip_heading(trimmed) {
            out.push_str("<b>");
            out.push_str(&inline_md_to_html(rest));
            out.push_str("</b>");
        } else {
            out.push_str(&inline_md_to_html(line));
        }
        if idx + 1 < lines.len() {
            out.push('\n');
        }
    }
    if fence.is_open() {
        // Unclosed fence — still emit valid balanced HTML so Telegram never rejects the payload!
        out.push_str("<pre><code>");
        out.push_str(&escape_html(code_buf.trim_end_matches('\n')));
        out.push_str("</code></pre>");
    }
    out
}

fn strip_heading(line: &str) -> Option<&str> {
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some(line[hashes + 1..].trim())
    } else {
        None
    }
}

fn inline_md_to_html(line: &str) -> String {
    // Split on inline backtick spans (including multi-backtick spans) first so code spans are never transformed as bold/italic.
    let mut out = String::with_capacity(line.len() + 16);
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let before = &rest[..start];
        out.push_str(&bold_to_html(before));
        let tail = &rest[start..];
        let run = tail.bytes().take_while(|&b| b == b'`').count();
        let after = &tail[run..];
        // Find matching closing run of exact length `run`.
        let mut search = 0usize;
        let mut found = None;
        while let Some(rel) = after[search..].find('`') {
            let pos = search + rel;
            let close_run = after[pos..].bytes().take_while(|&b| b == b'`').count();
            if close_run == run {
                found = Some(pos);
                break;
            }
            search = pos + close_run;
        }
        if let Some(end) = found {
            let mut inner = &after[..end];
            if inner.len() >= 2 && inner.starts_with(' ') && inner.ends_with(' ') && inner.bytes().any(|b| b != b' ') {
                inner = &inner[1..inner.len() - 1];
            }
            out.push_str("<code>");
            out.push_str(&escape_html(inner));
            out.push_str("</code>");
            rest = &after[end + run..];
        } else {
            out.push_str(&tail[..run]);
            rest = after;
        }
    }
    out.push_str(&bold_to_html(rest));
    out
}

fn bold_to_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    let mut rest = s;
    while let Some(start) = rest.find("**") {
        out.push_str(&escape_html(&rest[..start]));
        let after = &rest[start + 2..];
        if let Some(end) = after.find("**") {
            let inner = &after[..end];
            if !inner.is_empty() {
                out.push_str("<b>");
                out.push_str(&escape_html(inner));
                out.push_str("</b>");
                rest = &after[end + 2..];
                continue;
            }
        }
        out.push_str("**");
        rest = after;
    }
    out.push_str(&escape_html(rest));
    out
}

/// Adapts standard Markdown (`**bold**`, `### Heading`) into native WhatsApp formatting
/// (`*bold*`, preserving fenced code blocks and inline `` `code` `` verbatim).
pub fn markdown_to_whatsapp(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence = crate::markdown_fence::FenceTracker::default();
    let lines: Vec<&str> = text.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        match fence.feed_line(line, Some(&lines[idx + 1..])) {
            crate::markdown_fence::FenceStep::Opened(_) | crate::markdown_fence::FenceStep::Closed(_) => {
                out.push_str("```");
                if idx + 1 < lines.len() {
                    out.push('\n');
                }
                continue;
            }
            crate::markdown_fence::FenceStep::CodeLine => {
                out.push_str(line);
                if idx + 1 < lines.len() {
                    out.push('\n');
                }
                continue;
            }
            crate::markdown_fence::FenceStep::Outside => {}
        }
        let trimmed = line.trim_start();
        if let Some(rest) = strip_heading(trimmed) {
            out.push('*');
            out.push_str(&rest.replace("**", ""));
            out.push('*');
        } else {
            // Replace **bold** outside inline backticks with WhatsApp *bold*.
            let mut rest = *line;
            while let Some(start) = rest.find('`') {
                out.push_str(&rest[..start].replace("**", "*"));
                let after = &rest[start + 1..];
                if let Some(end) = after.find('`') {
                    out.push('`');
                    out.push_str(&after[..end]);
                    out.push('`');
                    rest = &after[end + 1..];
                } else {
                    out.push('`');
                    rest = after;
                }
            }
            out.push_str(&rest.replace("**", "*"));
        }
        if idx + 1 < lines.len() {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_body_builds_valid_rfc7578_payload() {
        let mut mp = MultipartBody::new();
        mp.add_text("chat_id", "12345");
        mp.add_text("caption", "Screenshot");
        mp.add_file("photo", "shot.png", "image/png", b"\x89PNG");
        let (ct, body) = mp.finish();
        assert!(ct.starts_with("multipart/form-data; boundary=----lscode-mp-"));
        let s = String::from_utf8_lossy(&body);
        assert!(s.contains("name=\"chat_id\"\r\n\r\n12345\r\n"));
        assert!(s.contains("name=\"photo\"; filename=\"shot.png\"\r\nContent-Type: image/png\r\n\r\n"));
        assert!(s.ends_with("--\r\n"));
    }

    #[test]
    fn safe_filename_strips_traversal_and_adds_extension() {
        assert_eq!(safe_filename("../../etc/passwd", "txt"), "passwd.txt");
        assert_eq!(safe_filename("my report (final).pdf", "bin"), "my_report__final_.pdf");
        assert_eq!(safe_filename("", "jpg"), "attachment.jpg");
    }

    #[test]
    fn prompt_composition_quotes_images_for_vision_detection_and_includes_transcript() {
        let img = InboundAttachment {
            kind: "image".into(),
            path: PathBuf::from(r"C:\tmp\screen.png"),
            filename: "screen.png".into(),
            mime: "image/png".into(),
            size: 1024,
        };
        let p = compose_prompt_with_attachments("Fix this layout bug", &[img], None);
        assert!(p.contains("Fix this layout bug") && p.contains("\"C:\\tmp\\screen.png\""), "{p}");

        let voice = InboundAttachment {
            kind: "audio".into(),
            path: PathBuf::from(r"C:\tmp\voice.ogg"),
            filename: "voice.ogg".into(),
            mime: "audio/ogg".into(),
            size: 4096,
        };
        let p2 = compose_prompt_with_attachments("", &[voice], Some("Run cargo test and deploy"));
        assert!(p2.contains("[Voice note transcript]: Run cargo test and deploy"), "{p2}");
    }

    #[test]
    fn telegram_html_and_whatsapp_markdown_preserve_code_and_escape_html() {
        let md = "## Summary\nFixed **bug** in `a < b && c > d`:\n```rust\nlet x = a < b;\n```";
        let html = markdown_to_tg_html(md);
        assert!(html.contains("<b>Summary</b>"), "{html}");
        assert!(html.contains("<b>bug</b>"), "{html}");
        assert!(html.contains("<code>a &lt; b &amp;&amp; c &gt; d</code>"), "{html}");
        assert!(html.contains("<pre><code>let x = a &lt; b;</code></pre>"), "{html}");

        let wa = markdown_to_whatsapp(md);
        assert!(wa.contains("*Summary*") && wa.contains("*bug*") && wa.contains("`a < b && c > d`"), "{wa}");
        assert!(wa.contains("```\nlet x = a < b;\n```"), "{wa}");

        // 4-backtick & nested markdown fences + multi-backtick inline spans must never break mid-block.
        let nested = "````markdown\n# Post\n```bash\necho **raw**\n```\n````\nUse ``a ` b`` and **done**.";
        let tg2 = markdown_to_tg_html(nested);
        assert_eq!(tg2.matches("<pre><code>").count(), 1, "{tg2}");
        assert!(tg2.contains("echo **raw**") && tg2.contains("<code>a ` b</code>") && tg2.contains("<b>done</b>"), "{tg2}");
        let wa2 = markdown_to_whatsapp(nested);
        assert!(wa2.contains("echo **raw**") && wa2.contains("*done*"), "{wa2}");
    }

    #[test]
    fn quoted_reply_prepends_context_without_breaking_slash_commands() {
        let p = prepend_quoted_reply("Fix that line", Some("Alice"), "TypeError at app.js:42\non click");
        assert_eq!(p, "[Replying to Alice: \"TypeError at app.js:42 on click\"]\n\nFix that line");

        let p_anon = prepend_quoted_reply("Why?", None, "Build failed");
        assert_eq!(p_anon, "[Replying to message: \"Build failed\"]\n\nWhy?");

        // Slash commands MUST stay untouched so PeerBridge routes them as commands.
        assert_eq!(prepend_quoted_reply("/stop", Some("LS Code"), "Running task..."), "/stop");
        assert_eq!(prepend_quoted_reply("Hello", Some("Bob"), "   "), "Hello");
    }

    #[test]
    fn multimodal_reply_helpers_split_bubbles_detect_voice_requests_and_extract_safe_media() {
        assert_eq!(
            split_reply_bubbles("First update\n---msg---\nSecond update\n<<<NEXT>>>\nThird"),
            vec!["First update", "Second update", "Third"]
        );
        assert!(prompt_explicitly_requests_voice("Please reply in voice about the build"));
        assert!(prompt_explicitly_requests_voice("مجھے آواز میں بتاؤ"));
        assert!(!prompt_explicitly_requests_voice("Fix the CSS button alignment"));

        assert!(!answer_needs_text_companion("جی بالکل، میں آپ کے لیے کوڈنگ، ڈیزائن اور ڈیپلائمنٹ سب کر سکتا ہوں۔"));
        assert!(answer_needs_text_companion("Here is the code:\n```rs\nfn main() {}\n```"));
        assert!(answer_needs_text_companion("Visit https://lessstrict.com for details."));

        let tmp = std::env::temp_dir().join(format!("lscode-media-extract-{}", std::process::id()));
        let outside = std::env::temp_dir().join(format!("lscode-media-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let img = tmp.join("poster.png");
        let pdf = tmp.join("deck.pdf");
        let env_secret = tmp.join(".env");
        let external_img = outside.join("secret.png");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\n1234").unwrap();
        std::fs::write(&pdf, b"%PDF-1.7 test").unwrap();
        std::fs::write(&env_secret, b"SECRET=1").unwrap();
        std::fs::write(&external_img, b"\x89PNG\r\n\x1a\n5678").unwrap();

        let img_url = img.display().to_string().replace('\\', "/");
        let answer = format!(
            "Here is [poster.png](file:///{img_url}) and `{}` plus `{}` and `{}`",
            pdf.display(),
            env_secret.display(),
            external_img.display()
        );
        let found = extract_reply_media_files(&answer, &[tmp.clone()]);
        assert_eq!(found.len(), 2, "should extract only allowed workspace media files, got {found:?}");
        let cleaned = strip_sent_media_links(&answer, &found);
        assert!(cleaned.contains("poster.png") && !cleaned.contains("file:///"), "{cleaned}");

        assert!(is_sensitive_outbound_file(Path::new("/proj/.env.local")));
        assert!(is_sensitive_outbound_file(Path::new("/proj/id_rsa")));
        assert!(!is_sensitive_outbound_file(Path::new("/proj/banner.png")));

        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
