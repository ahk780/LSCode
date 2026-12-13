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
                        "[Voice note / audio attached ({}, {}): \"{p}\". Note: no speech-to-text key or local whisper binary was found to auto-transcribe it; inspect or transcribe it if needed, or ask the user to connect OpenAI/Groq or send text.]",
                        att.filename,
                        format_size(att.size)
                    ));
                } else {
                    parts.push(format!("[Voice note audio saved at: \"{p}\"]"));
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
/// Returns `(backend_id, human_label)` where `backend_id` is `"groq"`, `"openai"`, `"whisper"`, or `"none"`.
pub fn stt_backend_status() -> (&'static str, &'static str) {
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
/// Returns `None` silently if no STT backend is configured or transcription fails.
pub async fn transcribe_audio(path: &Path) -> Option<String> {
    let bytes = tokio::fs::read(path).await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_MEDIA_BYTES {
        return None;
    }
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("voice.ogg")
        .to_string();
    let mime = guess_mime(path);

    // 1. Prefer Groq Whisper (ultra-fast whisper-large-v3-turbo) if Groq provider key or GROQ_API_KEY is present.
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
            return Some(text);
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
            return Some(text);
        }
    }

    // 3. Fallback: local `whisper` CLI on PATH (offline STT).
    local_whisper_transcribe(path).await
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
    let mut in_code = false;
    let mut code_buf = String::new();
    let lines: Vec<&str> = text.split('\n').collect();

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            if !in_code {
                in_code = true;
                code_buf.clear();
            } else {
                in_code = false;
                out.push_str("<pre><code>");
                out.push_str(&escape_html(code_buf.trim_end_matches('\n')));
                out.push_str("</code></pre>");
                if idx + 1 < lines.len() {
                    out.push('\n');
                }
            }
            continue;
        }
        if in_code {
            code_buf.push_str(line);
            code_buf.push('\n');
            continue;
        }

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
    if in_code {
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
    // Split on inline backticks first so code spans are never transformed as bold/italic.
    let mut out = String::with_capacity(line.len() + 16);
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        let before = &rest[..start];
        out.push_str(&bold_to_html(before));
        let after = &rest[start + 1..];
        if let Some(end) = after.find('`') {
            out.push_str("<code>");
            out.push_str(&escape_html(&after[..end]));
            out.push_str("</code>");
            rest = &after[end + 1..];
        } else {
            out.push('`');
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
/// (`*bold*`, preserving ```` ```code``` ```` and inline `` `code` `` verbatim).
pub fn markdown_to_whatsapp(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_code = false;
    let lines: Vec<&str> = text.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            out.push_str("```");
            if idx + 1 < lines.len() {
                out.push('\n');
            }
            continue;
        }
        if in_code {
            out.push_str(line);
        } else if let Some(rest) = strip_heading(trimmed) {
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
}
