//! Images in the conversation.
//!
//! Two ways in: the user names an image file in their message (typing the path, or dragging the file
//! into the terminal, which pastes its path), and the model asks to look at one with `view_image`
//! (a screenshot it just took, a design in the project). Either way the file is read here, checked,
//! and sent along as part of a user message, which is where models accept images.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use base64::Engine;
use regex::Regex;

/// Default single-image ceiling when no model-specific limit is passed.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// The most images taken from one message.
pub const MAX_PER_MESSAGE: usize = 4;

fn mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn format_mb_limit(max_bytes: u64) -> String {
    let mb = max_bytes as f64 / 1_048_576.0;
    if (mb - mb.round()).abs() < 0.05 {
        format!("{} MB", mb.round() as u64)
    } else {
        format!("{mb:.1} MB")
    }
}

/// Reads an image file into the form models take (a data address), enforcing the default `MAX_BYTES`.
#[allow(dead_code)]
pub fn load(path: &Path) -> Result<String, String> {
    load_with_limit(path, MAX_BYTES)
}

/// Reads an image file into a base64 data URL, enforcing the active model's `max_bytes` ceiling.
pub fn load_with_limit(path: &Path, max_bytes: u64) -> Result<String, String> {
    let kind = mime(path).ok_or_else(|| format!("{} is not an image LS Code can send (png, jpg, gif or webp).", path.display()))?;
    let size = std::fs::metadata(path).map_err(|_| format!("There is no file at {}.", path.display()))?.len();
    let cap = max_bytes.max(1);
    if size > cap {
        return Err(format!(
            "{} is {:.1} MB; the active model accepts images up to {}. Resize or compress it and try again.",
            path.display(),
            size as f64 / 1_048_576.0,
            format_mb_limit(cap),
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    Ok(format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)["']([^"'\r\n]+\.(?:png|jpe?g|gif|webp))["']"#).expect("pattern"));
static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?:^|[\s(])((?:[a-z]:[\\/]|[~./\\])?[^\s"'()<>|]+\.(?:png|jpe?g|gif|webp))(?:$|[\s),;:!?]|\.(?:\s|$))"#).expect("pattern"));

/// The image files a message points at: paths in quotes (which may have spaces) and bare paths,
/// as long as the file is really there. Addresses on the web are left alone.
pub fn mentioned(cwd: &Path, text: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut candidates: Vec<String> = QUOTED
        .captures_iter(text)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect();
    // Advance by group 1's end (not the full match) so the trailing space after `a.png` remains
    // available as the leading boundary of an immediately following `b.png`.
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(cap) = BARE.captures_at(text, pos) else { break };
        let Some(m) = cap.get(1) else { break };
        candidates.push(m.as_str().to_string());
        pos = m.end().max(pos + 1);
    }
    for raw in candidates {
        if raw.contains("://") {
            continue;
        }
        let expanded = match raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            Some(rest) => dirs_home().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(&raw)),
            None => PathBuf::from(&raw),
        };
        let path = if expanded.is_absolute() { expanded } else { cwd.join(expanded) };
        if path.is_file() && !out.contains(&path) {
            out.push(path);
        }
        if out.len() == MAX_PER_MESSAGE {
            break;
        }
    }
    out
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_image_files_named_in_a_message() {
        let dir = std::env::temp_dir().join(format!("lscode-img-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shots dir")).unwrap();
        for f in ["a.png", "shots dir/b two.JPG", "notes.txt"] {
            std::fs::write(dir.join(f), [0x89, b'P', b'N', b'G']).unwrap();
        }
        let found = mentioned(&dir, "Why is the button off in a.png and in \"shots dir/b two.JPG\"? See also missing.png, notes.txt and https://example.com/x.png");
        let names: Vec<String> = found.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["b two.JPG", "a.png"]);
        assert!(mentioned(&dir, "no pictures here, just a.pngx and the word png").is_empty());
        assert_eq!(mentioned(&dir, "What is in a.png?").len(), 1);
        assert_eq!(mentioned(&dir, "Please look at a.png.").len(), 1);
        // Consecutive space-separated bare image paths must all be captured.
        for f in ["p1.png", "p2.png", "p3.png", "p4.png"] {
            std::fs::write(dir.join(f), [0x89, b'P', b'N', b'G']).unwrap();
        }
        assert_eq!(mentioned(&dir, "Check p1.png p2.png p3.png p4.png").len(), 4);
        let abs = dir.join("a.png");
        assert_eq!(mentioned(Path::new("/"), &format!("look at {}", abs.display())), vec![abs.clone()]);

        assert!(load(&abs).unwrap().starts_with("data:image/png;base64,iVBORw"));
        assert!(load(&dir.join("notes.txt")).unwrap_err().contains("not an image"));
        assert!(load(&dir.join("gone.png")).unwrap_err().contains("no file"));

        // Per-model single-image limit check: a 3 MB image is rejected under a 2.5 MB Groq cap
        // and accepted under a 10 MB cap.
        let big = dir.join("big.png");
        let mut payload = vec![0u8; 3 * 1024 * 1024];
        payload[..4].copy_from_slice(&[0x89, b'P', b'N', b'G']);
        std::fs::write(&big, &payload).unwrap();
        let err = load_with_limit(&big, 2_600_000).unwrap_err();
        assert!(err.contains("2.5 MB"), "expected formatted limit in {err}");
        assert!(load_with_limit(&big, 10 * 1024 * 1024).unwrap().starts_with("data:image/png;base64,"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
