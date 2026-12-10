//! Which copy of the program this process is.
//!
//! An update puts a new file where the program was started from, and every process that is already
//! running carries on as the old copy. Each process notes the file it started from, so it can tell
//! later that another one lies there now. The background service then hands over to the new copy by
//! itself (see `daemon`), and a window or terminal that is itself the old copy leaves a newer
//! service alone.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static STARTED: OnceLock<Option<(PathBuf, String)>> = OnceLock::new();

/// A file's size and time of writing as a short text. Two copies of the program differ in it.
fn mark(path: &Path) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() {
        return None;
    }
    let at = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{:x}-{:x}", m.len(), at.as_millis()))
}

fn started() -> Option<&'static (PathBuf, String)> {
    STARTED
        .get_or_init(|| {
            let path = std::env::current_exe().ok()?;
            let mark = mark(&path)?;
            Some((path, mark))
        })
        .as_ref()
}

/// Called first thing, before anything can put another file in this one's place.
pub fn note() {
    let _ = started();
}

/// This copy's mark. Empty when the program's own file could not be read.
pub fn id() -> &'static str {
    started().map(|(_, m)| m.as_str()).unwrap_or("")
}

/// The file this process was started from.
pub fn path() -> Option<&'static Path> {
    started().map(|(p, _)| p.as_path())
}

/// The mark of the copy that lies where this one was started from, when it is another one. None
/// while this is still the installed copy, and while no file is there at all (an update half way).
pub fn replaced_by() -> Option<String> {
    let (path, mine) = started()?;
    newer_at(path, mine)
}

fn newer_at(path: &Path, mine: &str) -> Option<String> {
    mark(path).filter(|now| now != mine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_put_in_the_programs_place_is_noticed() {
        let dir = std::env::temp_dir().join(format!("lscode-copy-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("lscode");
        std::fs::write(&exe, b"first copy").unwrap();
        let mine = mark(&exe).unwrap();
        assert_eq!(newer_at(&exe, &mine), None, "the same file is not another copy");

        // An update moves the running copy aside and puts the new one where it was.
        std::fs::rename(&exe, dir.join("lscode.old")).unwrap();
        assert_eq!(newer_at(&exe, &mine), None, "half way through, nothing is there to hand over to");
        std::fs::write(&exe, b"the second copy, of another size").unwrap();
        let other = newer_at(&exe, &mine).expect("another copy lies there now");
        assert_ne!(other, mine);
        assert_eq!(newer_at(&exe, &other), None, "and to that copy, it is itself");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn this_process_knows_its_own_copy() {
        note();
        assert!(!id().is_empty() && path().is_some_and(|p| p.is_file()));
        assert_eq!(replaced_by(), None);
    }
}
