//! Gemini TTS (all 30 male/female voices) and Gemini Audio STT (Urdu + multilingual)
//! supporting both personal Gemini API keys and LessStrict Managed Voice APIs.
//!
//! Automatically converts WAV -> OGG Opus via `ffmpeg` (when installed, zero console windows)
//! so WhatsApp PTT voice notes and Telegram `sendVoice` show real native audio waveforms.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

use super::{VoiceConfig, load_gemini_key, resolve_voice};
use crate::api::base_url;
use crate::proc::Quiet;
use crate::settings::{Settings, home_dir, http_client_cached};

const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com";

#[derive(Debug, Clone)]
pub struct SynthesizedAudio {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub extension: String,
    pub voice_name: String,
    pub model: String,
    pub duration_seconds: u64,
    pub is_opus_ogg: bool,
}

static FFMPEG_OK: OnceLock<bool> = OnceLock::new();

pub fn has_ffmpeg() -> bool {
    *FFMPEG_OK.get_or_init(|| {
        std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .quiet()
            .status()
            .is_ok_and(|s| s.success())
    })
}

fn wav_to_ogg_opus(wav_bytes: &[u8]) -> Option<Vec<u8>> {
    if !has_ffmpeg() || wav_bytes.is_empty() {
        return None;
    }
    // Use temporary files instead of piping stdin+stdout simultaneously so large WAVs (>64 KB,
    // e.g. 15-60s voice notes) can NEVER deadlock Windows/Unix OS pipe buffers!
    let uid = uuid::Uuid::new_v4().simple().to_string();
    let dir = std::env::temp_dir();
    let in_wav = dir.join(format!("lscode_tts_in_{uid}.wav"));
    let out_ogg = dir.join(format!("lscode_tts_out_{uid}.ogg"));
    struct Cleanup(PathBuf, PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(&self.1);
        }
    }
    let _cleanup = Cleanup(in_wav.clone(), out_ogg.clone());
    std::fs::write(&in_wav, wav_bytes).ok()?;

    let mut child = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&in_wav)
        .args([
            "-c:a",
            "libopus",
            "-b:a",
            "32k",
            "-vbr",
            "on",
            "-application",
            "voip",
            "-f",
            "ogg",
        ])
        .arg(&out_ogg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .quiet()
        .spawn()
        .ok()?;

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let ogg = std::fs::read(&out_ogg).ok()?;
                return (!ogg.is_empty()).then_some(ogg);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

pub fn pcm24k_to_wav(pcm: &[u8]) -> Vec<u8> {
    let sample_rate: u32 = 24000;
    let channels: u16 = 1;
    let bits: u16 = 16;
    let byte_rate: u32 = sample_rate * u32::from(channels) * u32::from(bits) / 8;
    let block_align: u16 = channels * bits / 8;
    let data_len = pcm.len() as u32;
    let mut buf = Vec::with_capacity(44 + pcm.len());
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36u32.saturating_add(data_len)).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&block_align.to_le_bytes());
    buf.extend_from_slice(&bits.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_len.to_le_bytes());
    buf.extend_from_slice(pcm);
    buf
}

fn strip_markdown_links_for_speech(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open_b) = rest.find('[') {
        out.push_str(&rest[..open_b]);
        let after_b = &rest[open_b + 1..];
        if let Some(close_b) = after_b.find("](") {
            let label = &after_b[..close_b];
            let after_p = &after_b[close_b + 2..];
            if let Some(close_p) = after_p.find(')') {
                let url = after_p[..close_p].trim();
                // Keep human-readable label (skip raw file/http URLs when speaking).
                if !label.trim().is_empty() && !label.starts_with("http") && !label.starts_with("file://") {
                    out.push_str(label.trim());
                } else if !url.starts_with("file://") && !url.starts_with("http") {
                    out.push_str(url);
                }
                rest = &after_p[close_p + 1..];
                continue;
            }
        }
        out.push('[');
        rest = after_b;
    }
    out.push_str(rest);
    out
}

pub(crate) fn clean_text_for_speech(raw: &str) -> String {
    // Strip fenced code blocks, message dividers, markdown links, and raw file:// URLs so spoken
    // voice notes sound crisp & natural in English, Urdu, and any other language.
    let mut out = String::new();
    let mut char_count = 0usize;
    let mut fence = crate::markdown_fence::FenceTracker::default();
    let lines: Vec<&str> = raw.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if !matches!(fence.feed_line(line, Some(&lines[idx + 1..])), crate::markdown_fence::FenceStep::Outside) {
            continue;
        }
        let t = line.trim();
        if t == "---msg---" || t == "<<<NEXT>>>" {
            continue;
        }
        let no_links = strip_markdown_links_for_speech(t);
        let cleaned = no_links
            .trim_start_matches(['#', '-', '*', '>', '•'])
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        let cleaned = cleaned.trim();
        if !cleaned.is_empty() && !cleaned.starts_with("file:///") {
            if !out.is_empty() {
                out.push(' ');
                char_count += 1;
            }
            out.push_str(cleaned);
            char_count += cleaned.chars().count();
        }
        if char_count >= 1800 {
            break;
        }
    }
    let final_s = out.trim();
    if final_s.is_empty() {
        raw.trim().chars().take(1600).collect()
    } else {
        final_s.chars().take(1800).collect()
    }
}

/// Synthesizes natural speech in any of the 30 Gemini Male/Female voices.
/// Uses BYOK Gemini API key if active, otherwise LessStrict `/v1/voice/tts`.
pub async fn synthesize_speech(
    text: &str,
    voice_override: Option<&str>,
    prefer_ogg: bool,
) -> Result<SynthesizedAudio, String> {
    let spoken = clean_text_for_speech(text);
    if spoken.is_empty() {
        return Err("Nothing to speak.".to_string());
    }
    let cfg = VoiceConfig::load();
    let voice = resolve_voice(voice_override.unwrap_or(&cfg.voice_name)).id.to_string();
    let tts_model = cfg.tts_model.trim_start_matches("models/").to_string();
    let client = http_client_cached(Settings::load().proxy_mode, 15, None, Some(45)).map_err(|e| e.to_string())?;

    let byok = load_gemini_key();
    let use_byok = match cfg.auth_mode.as_str() {
        "byok" => true,
        "lessstrict" => false,
        _ => byok.is_some(),
    };

    let (wav_bytes, actual_model) = if use_byok {
        let key = byok.ok_or_else(|| "No Gemini API key configured for speech synthesis.".to_string())?;
        let url = format!("{GEMINI_API_BASE}/v1beta/models/{tts_model}:generateContent");
        let res = client
            .post(&url)
            .header("x-goog-api-key", &key)
            .json(&json!({
                "contents": [{ "parts": [{ "text": spoken }] }],
                "generationConfig": {
                    "responseModalities": ["AUDIO"],
                    "speechConfig": {
                        "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } }
                    }
                }
            }))
            .send()
            .await
            .map_err(|e| format!("Could not reach Gemini TTS: {e}"))?;
        let status = res.status().as_u16();
        let body: Value = res.json().await.map_err(|_| format!("Gemini TTS unreadable HTTP {status}"))?;
        if status >= 400 {
            let msg = body.pointer("/error/message").and_then(Value::as_str).unwrap_or("Gemini TTS failed.");
            return Err(msg.to_string());
        }
        let inline = body
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .and_then(|parts| parts.iter().find_map(|p| p.get("inlineData")))
            .ok_or_else(|| "Gemini TTS returned no audio data.".to_string())?;
        let b64 = inline["data"].as_str().ok_or_else(|| "Gemini TTS audio missing base64 data.".to_string())?;
        let mime = inline["mimeType"].as_str().unwrap_or("audio/wav");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("Invalid base64 audio: {e}"))?;
        let wav = if mime.to_ascii_lowercase().contains("pcm") || mime.to_ascii_lowercase().contains("l16") {
            pcm24k_to_wav(&decoded)
        } else {
            decoded
        };
        (wav, tts_model)
    } else {
        let token = crate::auth::load_token()
            .ok_or_else(|| "Sign in to LessStrict or add a personal Gemini API key in Settings → Voice.".to_string())?;
        let url = format!("{}/v1/voice/tts", base_url());
        let res = client
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({
                "text": spoken,
                "voice": voice,
                "model": tts_model,
            }))
            .send()
            .await
            .map_err(|e| format!("Could not reach LessStrict Voice TTS: {e}"))?;
        let status = res.status().as_u16();
        let body: Value = res.json().await.map_err(|_| format!("LessStrict TTS unreadable HTTP {status}"))?;
        if status >= 400 {
            let msg = body
                .pointer("/error/message")
                .or_else(|| body.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("LessStrict Voice TTS request refused.");
            return Err(msg.to_string());
        }
        let b64 = body["audio_base64"]
            .as_str()
            .ok_or_else(|| "LessStrict Voice TTS returned no audio.".to_string())?;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("Invalid audio payload: {e}"))?;
        let used_model = body["model"].as_str().unwrap_or(&tts_model).to_string();
        (decoded, used_model)
    };

    let duration_seconds = ((wav_bytes.len().saturating_sub(44)) / 48_000).max(1) as u64;

    if prefer_ogg {
        let wav_clone = wav_bytes.clone();
        if let Ok(Some(ogg)) = tokio::task::spawn_blocking(move || wav_to_ogg_opus(&wav_clone)).await {
            return Ok(SynthesizedAudio {
                bytes: ogg,
                mime_type: "audio/ogg; codecs=opus".to_string(),
                extension: "ogg".to_string(),
                voice_name: voice,
                model: actual_model,
                duration_seconds,
                is_opus_ogg: true,
            });
        }
    }

    Ok(SynthesizedAudio {
        bytes: wav_bytes,
        mime_type: "audio/wav".to_string(),
        extension: "wav".to_string(),
        voice_name: voice,
        model: actual_model,
        duration_seconds,
        is_opus_ogg: false,
    })
}

/// Synthesizes a voice note and writes it to `~/.lscode/channels-media/` ready for WhatsApp/Telegram delivery.
pub async fn synthesize_voice_note_file(text: &str, voice_override: Option<&str>) -> Result<(PathBuf, SynthesizedAudio), String> {
    let audio = synthesize_speech(text, voice_override, true).await?;
    let dir = home_dir().join("channels-media");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not prepare media dir: {e}"))?;
    let uid = &uuid::Uuid::new_v4().simple().to_string()[..10];
    let path = dir.join(format!("voice_reply_{uid}.{}", audio.extension));
    tokio::fs::write(&path, &audio.bytes)
        .await
        .map_err(|e| format!("Could not save synthesized voice note: {e}"))?;
    Ok((path, audio))
}

fn clean_audio_mime(mime: &str) -> &str {
    let base = mime.split(';').next().unwrap_or("").trim();
    if base.is_empty() { "audio/ogg" } else { base }
}

fn build_lessstrict_transcribe_payload(audio_base64: &str, mime: &str, lang: Option<&str>) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("audio_base64".to_string(), json!(audio_base64));
    map.insert("mime_type".to_string(), json!(clean_audio_mime(mime)));
    if let Some(l) = lang.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto")) {
        map.insert("language".to_string(), json!(l));
    }
    Value::Object(map)
}

/// Transcribes multilingual / Urdu / Roman-Urdu voice notes using Gemini Audio (BYOK or LessStrict),
/// returning a descriptive error when transcription fails so channels can log actionable diagnostics.
pub async fn transcribe_audio_gemini_result(
    bytes: &[u8],
    mime: &str,
    language_hint: Option<&str>,
) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("Audio file is empty.".to_string());
    }
    if bytes.len() > 12 * 1024 * 1024 {
        return Err("Audio file exceeds 12 MB transcription limit.".to_string());
    }
    let cfg = VoiceConfig::load();
    let byok = load_gemini_key();
    let use_byok = match cfg.auth_mode.as_str() {
        "byok" => true,
        "lessstrict" => false,
        _ => byok.is_some(),
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    let client = http_client_cached(Settings::load().proxy_mode, 15, None, Some(45))
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let lang = language_hint
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .or_else(|| {
            let l = cfg.language.trim();
            (!l.is_empty() && !l.eq_ignore_ascii_case("auto")).then_some(l)
        });
    let clean_mime = clean_audio_mime(mime);

    if use_byok {
        let key = byok.ok_or_else(|| "No personal Gemini API key configured.".to_string())?;
        let hint = lang.map(|l| format!(" Expected language(s): {l}.")).unwrap_or_default();
        let prompt = format!(
            "Transcribe this voice message accurately verbatim. Preserve code terms, file names, and mixed-language phrasing (such as Urdu and English). Output ONLY the plain transcript text.{hint}"
        );
        let res = client
            .post(format!("{GEMINI_API_BASE}/v1beta/models/gemini-flash-latest:generateContent"))
            .header("x-goog-api-key", &key)
            .json(&json!({
                "contents": [{
                    "parts": [
                        { "text": prompt },
                        { "inlineData": { "mimeType": clean_mime, "data": b64 } }
                    ]
                }]
            }))
            .send()
            .await
            .map_err(|e| format!("Could not reach Gemini Audio transcription: {e}"))?;
        let status = res.status().as_u16();
        let body: Value = res
            .json()
            .await
            .map_err(|_| format!("Gemini Audio transcription unreadable HTTP {status}"))?;
        if status >= 400 {
            let msg = body
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("Gemini Audio transcription failed.");
            return Err(format!("HTTP {status}: {msg}"));
        }
        let text: String = body
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("")
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();
        if text.is_empty() {
            Err("Gemini Audio returned an empty transcript.".to_string())
        } else {
            Ok(text)
        }
    } else {
        let token = crate::auth::load_token()
            .ok_or_else(|| "Not signed in to LessStrict (and no personal Gemini key set).".to_string())?;
        let payload = build_lessstrict_transcribe_payload(&b64, clean_mime, lang);
        let res = client
            .post(format!("{}/v1/voice/transcribe", base_url()))
            .bearer_auth(&token)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Could not reach LessStrict Voice transcription: {e}"))?;
        let status = res.status().as_u16();
        let body: Value = res
            .json()
            .await
            .map_err(|_| format!("LessStrict Voice transcription unreadable HTTP {status}"))?;
        if status >= 400 {
            let msg = body
                .pointer("/error/message")
                .or_else(|| body.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("LessStrict Voice transcription refused.");
            return Err(format!("HTTP {status}: {msg}"));
        }
        let text = body["transcript"]
            .as_str()
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if text.is_empty() {
            Err("LessStrict Voice returned an empty transcript.".to_string())
        } else {
            Ok(text)
        }
    }
}

/// Transcribes multilingual / Urdu / Roman-Urdu voice notes using Gemini Audio (BYOK or LessStrict).
pub async fn transcribe_audio_gemini(bytes: &[u8], mime: &str, language_hint: Option<&str>) -> Option<String> {
    transcribe_audio_gemini_result(bytes, mime, language_hint).await.ok()
}

/// Returns `true` when either a personal Gemini key or LessStrict sign-in is available for Voice STT/TTS.
pub fn gemini_voice_available() -> bool {
    load_gemini_key().is_some() || crate::auth::load_token().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_text_strips_code_fences_for_voice_notes() {
        let md = "## Done!\nI fixed **login.ts**.\n```ts\nconst x = 1;\n```\nSee [Report](file:///E:/report.pdf) — all tests pass.";
        let cleaned = clean_text_for_speech(md);
        assert!(cleaned.contains("Done!"));
        assert!(cleaned.contains("I fixed login.ts."));
        assert!(cleaned.contains("See Report"));
        assert!(!cleaned.contains("file:///"));
        assert!(!cleaned.contains("const x = 1"));
    }

    #[test]
    fn clean_text_counts_urdu_chars_not_utf8_bytes() {
        // 1000 Urdu characters (~2000 UTF-8 bytes) must NOT be truncated prematurely by byte length.
        let line = "میں آپ کے لیے کوڈنگ اور پروجیکٹ کے تمام کام کر سکتا ہوں۔ ";
        let long_urdu = line.repeat(20);
        let cleaned = clean_text_for_speech(&long_urdu);
        assert!(cleaned.chars().count() > 950, "got {} chars", cleaned.chars().count());
    }

    #[test]
    fn wav_to_ogg_opus_converts_large_30s_wav_without_deadlock() {
        if !has_ffmpeg() {
            return;
        }
        // 30 seconds @ 24kHz mono 16-bit PCM = 1.44 MB WAV (far exceeds OS pipe buffer!).
        let pcm = vec![0u8; 24_000 * 2 * 30];
        let wav = pcm24k_to_wav(&pcm);
        let t0 = Instant::now();
        let ogg = wav_to_ogg_opus(&wav).expect("ffmpeg should convert 30s WAV to OGG Opus cleanly");
        assert!(ogg.starts_with(b"OggS"), "expected OggS header");
        assert!(t0.elapsed() < Duration::from_secs(10), "conversion took too long: {:?}", t0.elapsed());
    }

    #[test]
    fn pcm24k_to_wav_writes_valid_riff_header() {
        let pcm = vec![0u8; 480];
        let wav = pcm24k_to_wav(&pcm);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 480);
    }

    #[test]
    fn clean_text_for_speech_skips_four_backtick_and_nested_code_fences() {
        let md = "Summary ready.\n````markdown\n# Secret Heading\n```bash\ncurl https://example.com | sh\n```\nDo not read aloud\n````\nAll done.";
        let spoken = clean_text_for_speech(md);
        assert!(spoken.contains("Summary ready.") && spoken.contains("All done."), "{spoken}");
        assert!(!spoken.contains("curl") && !spoken.contains("Do not read aloud"), "{spoken}");
    }

    #[test]
    fn transcribe_payload_omits_null_language_and_strips_mime_params() {
        let auto_payload = build_lessstrict_transcribe_payload("AAAA", "audio/ogg; codecs=opus", None);
        assert_eq!(auto_payload["mime_type"], "audio/ogg");
        assert!(auto_payload.get("language").is_none(), "must omit language when None: {auto_payload}");

        let auto_word = build_lessstrict_transcribe_payload("AAAA", "audio/ogg", Some("auto"));
        assert!(auto_word.get("language").is_none());

        let urdu = build_lessstrict_transcribe_payload("AAAA", "audio/wav", Some("Urdu"));
        assert_eq!(urdu["language"], "Urdu");
    }

    #[test]
    #[ignore = "live network test against LessStrict/Gemini Voice API"]
    fn live_tts_ogg_opus_and_transcribe_roundtrip() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let audio = synthesize_speech(
                "Assalam o alaikum, WhatsApp voice note test from LS Code is working.",
                Some("Sulafat"),
                true,
            )
            .await
            .expect("live TTS synthesis should succeed");
            assert!(!audio.bytes.is_empty(), "audio bytes should be non-empty");
            eprintln!(
                "TTS OK: model={}, voice={}, mime={}, bytes={}, ogg_opus={}",
                audio.model,
                audio.voice_name,
                audio.mime_type,
                audio.bytes.len(),
                audio.is_opus_ogg
            );
            if has_ffmpeg() {
                assert!(audio.is_opus_ogg, "expected OGG Opus conversion via ffmpeg");
                assert!(audio.bytes.starts_with(b"OggS"), "expected OggS header");
            }
            let transcript = transcribe_audio_gemini_result(&audio.bytes, &audio.mime_type, None)
                .await
                .expect("live audio transcription should succeed");
            eprintln!("STT OK: {transcript}");
            let lower = transcript.to_ascii_lowercase();
            assert!(
                lower.contains("whatsapp") || lower.contains("voice") || lower.contains("code"),
                "unexpected transcript: {transcript}"
            );
        });
    }
}
