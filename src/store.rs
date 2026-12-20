//! The copy of LS Code that is installed from the Microsoft Store.
//!
//! Windows runs that copy as a packaged program: its folder cannot be written to and the Store
//! replaces it when a new version is published. So it must not update itself, and it should not
//! tell people to type /update. Everything else is the same program.

use std::path::{Path, PathBuf};

/// Windows protocol URI that opens LS Code directly inside the Microsoft Store app.
pub const STORE_URI: &str = "ms-windows-store://pdp/?ProductId=9N17VM1CXMHM";
/// Web fallback URL for LS Code on the Microsoft Store.
pub const STORE_WEB_URL: &str = "https://apps.microsoft.com/detail/9N17VM1CXMHM";

/// What `lscode update` and `/update` say in the Store copy.
pub const UPDATE_NOTE: &str = "This copy of LS Code came from the Microsoft Store, which keeps it up to date. Open Microsoft Store (https://apps.microsoft.com/detail/9N17VM1CXMHM) or go to Downloads and choose \"Check for updates\".";

/// Opens LS Code's listing in the Microsoft Store app, falling back to the Store web page.
pub fn open_store() -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        if open::that(STORE_URI).is_ok() {
            return Ok(());
        }
    }
    open::that(STORE_WEB_URL).map_err(|e| anyhow::anyhow!("Could not open Microsoft Store: {e}"))
}

/// Whether this program is running as a Store (packaged) install.
#[cfg(windows)]
pub fn packaged() -> bool {
    use std::sync::OnceLock;
    static PACKAGED: OnceLock<bool> = OnceLock::new();
    *PACKAGED.get_or_init(|| {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentPackageFullName(length: *mut u32, name: *mut u16) -> i32;
        }
        // Asked with no room for the answer, Windows says "too small" for a packaged program and
        // "this process has no package" (15700) for an ordinary one.
        const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
        let mut length: u32 = 0;
        // SAFETY: a null buffer with a zero length is the documented way to ask for the size only.
        let code = unsafe { GetCurrentPackageFullName(&mut length, std::ptr::null_mut()) };
        code == ERROR_INSUFFICIENT_BUFFER
    })
}

#[cfg(not(windows))]
pub fn packaged() -> bool {
    false
}

/// Whether `cwd` is a place the Start menu drops a packaged program in, not one a person chose:
/// the program's own folder (read-only) or the Windows system folder.
fn dropped_there(cwd: &Path, program_dir: Option<&Path>, system_dir: Option<&Path>) -> bool {
    let same = |a: &Path, b: &Path| a.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'));
    program_dir.is_some_and(|p| same(cwd, p)) || system_dir.is_some_and(|s| same(cwd, s))
}

/// Started from the Start menu, the Store copy opens in its own read-only folder. Nobody means to
/// work there, so it moves to the home folder. Started from a terminal, the folder is left alone.
pub fn leave_package_folder() {
    if !packaged() {
        return;
    }
    let Ok(cwd) = std::env::current_dir() else { return };
    let program_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    let system_dir = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32"));
    if dropped_there(&cwd, program_dir.as_deref(), system_dir.as_deref()) {
        if let Some(home) = dirs::home_dir() {
            let _ = std::env::set_current_dir(home);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_install_is_not_a_store_copy() {
        // Tests run as a plain program, never from a Store package.
        assert!(!packaged());
    }

    #[test]
    fn only_the_start_menu_folders_are_left() {
        let program = Path::new(r"C:\Program Files\WindowsApps\LessStrict.LSCode_1.0.0.0_x64__abc");
        let system = Path::new(r"C:\WINDOWS\System32");
        assert!(dropped_there(Path::new(r"C:\Program Files\WindowsApps\LessStrict.LSCode_1.0.0.0_x64__abc\"), Some(program), Some(system)));
        assert!(dropped_there(Path::new(r"c:\windows\system32"), Some(program), Some(system)));
        assert!(!dropped_there(Path::new(r"C:\Users\me\project"), Some(program), Some(system)));
        // A project folder below the system folder was chosen by the user.
        assert!(!dropped_there(Path::new(r"C:\WINDOWS\System32\drivers"), Some(program), Some(system)));
        assert!(!dropped_there(Path::new(r"C:\Users\me"), None, None));
    }
}
