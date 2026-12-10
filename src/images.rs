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

/// The largest file sent. Bigger ones cost a lot and most providers refuse them.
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

/// Reads an image file into the form models take (a data address).
pub fn load(path: &Path) -> Result<String, String> {
    let kind = mime(path).ok_or_else(|| format!("{} is not an image LS Code can send (png, jpg, gif or webp).", path.display()))?;
    let size = std::fs::metadata(path).map_err(|_| format!("There is no file at {}.", path.display()))?.len();
    if size > MAX_BYTES {
        return Err(format!("{} is {:.1} MB; images can be at most 5 MB. Make it smaller and try again.", path.display(), size as f64 / 1_048_576.0));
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
    let candidates = QUOTED.captures_iter(text).chain(BARE.captures_iter(text)).filter_map(|c| c.get(1).map(|m| m.as_str().to_string()));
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
        let abs = dir.join("a.png");
        assert_eq!(mentioned(Path::new("/"), &format!("look at {}", abs.display())), vec![abs.clone()]);

        assert!(load(&abs).unwrap().starts_with("data:image/png;base64,iVBORw"));
        assert!(load(&dir.join("notes.txt")).unwrap_err().contains("not an image"));
        assert!(load(&dir.join("gone.png")).unwrap_err().contains("no file"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
