//! `lscode install`: puts a build of LS Code made and checked on this computer where LS Code is
//! installed, so that the user gets it the next time they open LS Code the way they always do, and
//! keeps the copy that ran before to go back to. How the folder is changed is in `install_core`,
//! which the launcher shares.
//!
//! ```text
//! lscode install --into DIR [--into DIR]... [--from FILE] [--app FILE]
//! lscode install --into DIR --status
//! lscode install --into DIR --rollback
//! ```
//!
//! A folder whose program nothing runs gets the new build at once. Where LS Code is running (the
//! window the user works in, its background service), the build waits as `lscode.next.exe`: the
//! launcher puts it in place the next time LS Code is opened from that folder, watches the new copy
//! come up, and goes back to the earlier one when it does not.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};

use crate::install_core::{self as core, Folder};

fn version_of(path: &Path) -> Option<String> {
    crate::update::version_of(path)
}

/// Whether the launcher at `path` is one that starts staged builds (the words of its answer are in
/// it). An older launcher never puts a staged build in place.
fn knows_staged(path: &Path) -> bool {
    let mark = core::LAUNCHER_CHECK.as_bytes();
    std::fs::read(path).is_ok_and(|bytes| bytes.windows(mark.len()).any(|w| w == mark))
}

/// The launcher at `path` answers as one that starts staged builds. It is only run when it says so
/// inside: an older launcher does not know `--check` and would open a window instead.
fn launcher_answers(path: &Path) -> Option<String> {
    if !knows_staged(path) {
        return None;
    }
    let out = crate::update::printed_by(path, "--check")?;
    out.starts_with(core::LAUNCHER_CHECK).then(|| out.trim().to_string())
}

pub struct Request {
    pub into: Vec<PathBuf>,
    pub from: Option<PathBuf>,
    pub app: Option<PathBuf>,
    pub status: bool,
    pub rollback: bool,
}

fn describe(f: &Folder) -> String {
    let Some(s) = core::read(f) else {
        return format!("{}: not installed into with `lscode install` (there is no lscode.install.json).\n", f.dir.display());
    };
    let b = |b: &core::Build| format!("{} ({})", if b.version.is_empty() { "?" } else { b.version.as_str() }, core::short(&b.sha256));
    let mut out = format!("{}\n", f.dir.display());
    match &s.active {
        Some(a) => {
            let how = if a.confirmed {
                ", came up".to_string()
            } else if a.starts == 0 {
                ", not opened from this folder's launcher yet".to_string()
            } else {
                format!(", has not shown that it came up (started {} time{})", a.starts, if a.starts == 1 { "" } else { "s" })
            };
            let here = core::mark(&f.live()).is_some_and(|m| m == a.mark);
            out.push_str(&format!("  program:  {}{how}{}\n", b(&a.build), if here { "" } else { " (the file there has changed since)" }));
        }
        None => out.push_str("  program:  not switched by `lscode install` yet\n"),
    }
    if let Some(n) = &s.staged {
        out.push_str(&format!("  waiting:  {} (put in place the next time LS Code is opened from here; --rollback takes it back)\n", b(n)));
    }
    if let Some(g) = s.good.as_ref().filter(|_| f.good().is_file()) {
        out.push_str(&format!("  earlier:  {} kept as {}\n", b(g), f.good().display()));
    }
    for n in s.history.iter().rev().take(6) {
        out.push_str(&format!("  {:>15}  {}\n", crate::history::ago(n.at), n.what));
    }
    out
}

pub fn run(req: Request) -> Result<String> {
    if req.into.is_empty() {
        bail!("Say where LS Code is installed: --into DIR (the folder with {}).", core::PROGRAM);
    }
    let from = match &req.from {
        Some(p) => std::path::absolute(p)?,
        None => {
            if cfg!(debug_assertions) && !req.status && !req.rollback {
                bail!("This is a development build, which is slow and not meant to be installed. Build a release (cargo build --release) and run its lscode install, or name one with --from.");
            }
            std::env::current_exe()?
        }
    };
    let app = match &req.app {
        Some(p) => Some(std::path::absolute(p)?),
        None => from.parent().map(|d| d.join(core::LAUNCHER)).filter(|p| p.is_file()),
    };
    let want = if req.status || req.rollback {
        String::new()
    } else {
        core::sha256_file(&from).map_err(|e| anyhow::anyhow!("{} could not be read: {e}", from.display()))?.0
    };
    let mut out = String::new();
    for dir in &req.into {
        let dir = std::path::absolute(dir)?;
        let f = Folder::new(&dir);
        if !f.live().is_file() {
            bail!("There is no LS Code in {} (no {}).", dir.display(), core::PROGRAM);
        }
        if dir.to_string_lossy().to_ascii_lowercase().contains("\\windowsapps\\") {
            bail!("{} is the Microsoft Store's copy, which the Store updates.", dir.display());
        }
        if req.status {
            out.push_str(&describe(&f));
            continue;
        }
        let Some(_held) = core::lock(&f, Duration::from_secs(30)) else {
            bail!("Something else is changing {} right now (another install, or LS Code starting). Try again in a moment.", dir.display());
        };
        if req.rollback {
            let said = go_back(&f).map_err(anyhow::Error::msg)?;
            out.push_str(&format!("{}: {said}\n", dir.display()));
            continue;
        }
        if same_file(&from, &f.live()) {
            bail!("{} is the copy installed in {} already.", from.display(), dir.display());
        }
        // The same build again (a second install, or two at once) changes nothing, so that the copy
        // kept to go back to stays the one from before.
        if core::sha256_file(&f.live()).is_ok_and(|(sha, _)| sha == want) {
            out.push_str(&format!("{}: this build ({}) is the program there already; nothing was changed\n", dir.display(), core::short(&want)));
            continue;
        }
        let waiting = core::read(&f).and_then(|s| s.staged).is_some_and(|b| b.sha256 == want);
        if waiting && core::sha256_file(&f.next()).is_ok_and(|(sha, _)| sha == want) {
            out.push_str(&format!("{}: this build ({}) is waiting there already; nothing was changed\n", dir.display(), core::short(&want)));
            continue;
        }
        let running = core::in_use(&f.live());
        // A build that waits for the next start needs a launcher that starts it.
        if running && app.is_none() && !knows_staged(&f.launcher()) {
            bail!(
                "LS Code is running from {} and its launcher there is an older one, which would never put a waiting build in place. Give the new launcher with --app (lscode-app.exe from the same build), or close LS Code first.",
                dir.display()
            );
        }
        for said in core::stage(&f, &from, app.as_deref(), &version_of, &launcher_answers).map_err(anyhow::Error::msg)? {
            out.push_str(&format!("{}: {said}\n", dir.display()));
        }
        if running {
            out.push_str(&format!(
                "{}: LS Code is running from here, so the new build waits. It is put in place the next time LS Code is opened from this folder, and the copy running now is kept to go back to.\n",
                dir.display()
            ));
            if !knows_staged(&f.launcher()) {
                out.push_str(&format!("{}: but the launcher there is still an older one, so the waiting build is not put in place by opening LS Code. Run this again once LS Code is closed.\n", dir.display()));
            }
        } else {
            match core::activate(&f, &version_of) {
                Ok(Some(said)) => out.push_str(&format!("{}: {said}\n", dir.display())),
                Ok(None) => {}
                Err(e) => bail!("{}: {e}", dir.display()),
            }
        }
    }
    if !req.status && !req.rollback {
        out.push_str("Automatic updates leave a build installed this way alone (/update still replaces it when you ask). See where things stand with: lscode install --status --into DIR. Go back with: lscode install --rollback --into DIR\n");
    }
    Ok(out)
}

/// `--rollback`: a build that still waits is taken back (nothing was switched yet); otherwise the
/// program goes back to the copy kept from before the last switch.
fn go_back(f: &Folder) -> Result<String, String> {
    match core::withdraw(f)? {
        Some(said) => Ok(said),
        None => core::rollback(f, "asked for with lscode install --rollback"),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The install folder this copy runs from, when `lscode install` keeps a record there.
fn own_folder() -> Option<Folder> {
    let dir = crate::copy::path()?.parent()?;
    let f = Folder::new(dir);
    f.state_path().is_file().then_some(f)
}

/// Whether this copy is a build `lscode install` put in place, and the record there still names
/// it: one made and checked on this computer, which an automatic update must not replace.
pub fn managed() -> bool {
    let id = crate::copy::id();
    !id.is_empty() && own_folder().and_then(|f| core::read(&f)).and_then(|s| s.active).is_some_and(|a| a.mark == id)
}

/// If a verified build is already staged as `lscode.next` in this install folder waiting for the
/// next launch, returns its version string (e.g. `"0.58.1"`).
pub fn staged_version() -> Option<String> {
    let f = own_folder()?;
    if !f.next().is_file() {
        return None;
    }
    let st = core::read(&f)?;
    let build = st.staged?;
    if build.version.trim().is_empty() {
        Some("new build".to_string())
    } else {
        Some(build.version)
    }
}

/// Called once a window of this copy is up (its page is ready and a session opened): the install
/// folder's record is told, so that the launcher keeps the new copy (see `install_core::watch`).
pub fn confirm_running() {
    if let Some(f) = own_folder() {
        core::confirm(&f, crate::copy::id(), &format!("its window was ready and a session opened (version {})", crate::api::VERSION));
    }
}

/// Held by `lscode update` while it puts a release in place, so that it never works on the folder
/// at the same moment as `lscode install` or the launcher. Nothing to hold where `lscode install`
/// keeps no record; an error when the folder stayed busy.
pub fn hold_for_update(dir: &Path) -> Result<Option<core::Held>, ()> {
    let f = Folder::new(dir);
    if !f.state_path().is_file() {
        return Ok(None);
    }
    core::lock(&f, Duration::from_secs(30)).map(Some).ok_or(())
}

/// After `lscode update` put a release in place: the record says so.
pub fn updated(dir: &Path, version: &str) {
    let f = Folder::new(dir);
    if f.state_path().is_file() {
        core::adopt(&f, version, "lscode update (a signed release)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install_core::{LAUNCHER, Launch, PROGRAM, Watched};
    use std::cell::Cell;
    use std::process::{Command, Stdio};

    /// A stand-in program: a text file "lscode <version>"; the probe reads it instead of running it.
    fn probe(p: &Path) -> Option<String> {
        std::fs::read_to_string(p).ok()?.strip_prefix("lscode ").map(|v| v.trim().to_string())
    }

    fn launcher_probe(p: &Path) -> Option<String> {
        std::fs::read_to_string(p).ok().filter(|t| t.starts_with("launcher")).map(|t| t.trim().to_string())
    }

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn setup() -> (Tmp, Folder, PathBuf) {
        let root = std::env::temp_dir().join(format!("lscode-install-test-{}", uuid::Uuid::new_v4().simple()));
        let dir = root.join("install");
        let src = root.join("build");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(dir.join(PROGRAM), "lscode 1.0").unwrap();
        std::fs::write(dir.join(LAUNCHER), "launcher 1").unwrap();
        std::fs::write(src.join(PROGRAM), "lscode 2.0").unwrap();
        std::fs::write(src.join(LAUNCHER), "launcher 2").unwrap();
        (Tmp(root), Folder::new(dir), src)
    }

    fn text(p: PathBuf) -> String {
        std::fs::read_to_string(p).unwrap_or_default()
    }

    fn names(f: &Folder, start: &str) -> Vec<String> {
        std::fs::read_dir(&f.dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with(start)).collect()
    }

    #[test]
    fn a_staged_build_is_put_in_place_and_the_copy_before_is_kept() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), Some(&src.join(LAUNCHER)), &probe, &launcher_probe).unwrap();
        assert_eq!(text(f.next()), "lscode 2.0");
        assert_eq!(text(f.live()), "lscode 1.0", "staging changes nothing that runs");
        // The launcher is a moment's program: it is put in place at once, the one before kept.
        assert_eq!((text(f.launcher()), text(f.launcher_good())), ("launcher 2".to_string(), "launcher 1".to_string()));
        let said = core::activate(&f, &probe).unwrap().unwrap();
        assert!(said.contains("switched to 2.0"), "{said}");
        assert_eq!((text(f.live()), text(f.good())), ("lscode 2.0".to_string(), "lscode 1.0".to_string()));
        assert!(!f.next().exists());
        let s = core::read(&f).unwrap();
        let a = s.active.clone().unwrap();
        assert_eq!((a.build.version.as_str(), a.confirmed, s.good.clone().unwrap().version, s.staged.clone()), ("2.0", false, "1.0".to_string(), None));
        // Only the copy the record names may say it came up, and only once.
        assert!(!core::confirm(&f, "another-mark", "test"));
        assert!(!core::confirm(&f, "", "test"));
        assert!(core::confirm(&f, &a.mark, "test"));
        assert!(!core::confirm(&f, &a.mark, "test"));
        assert!(core::read(&f).unwrap().active.unwrap().confirmed);
        // Nothing half-made is left behind.
        assert!(names(&f, "lscode.next").is_empty() && names(&f, "lscode-app.next").is_empty(), "{:?}", names(&f, ""));
    }

    #[test]
    fn rollback_takes_back_a_build_that_still_waits() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        // Nothing was switched yet: going back takes the waiting build back, the program stays.
        let said = go_back(&f).unwrap();
        assert!(said.contains("took back the waiting build 2.0"), "{said}");
        assert_eq!(text(f.live()), "lscode 1.0");
        assert!(!f.next().exists());
        assert_eq!(names(&f, "lscode.withdrawn-").len(), 1, "the waiting copy is kept aside: {:?}", names(&f, ""));
        assert_eq!(core::at_launch(&f, &probe), Launch::Plain, "the next start changes nothing");
        assert_eq!(text(f.live()), "lscode 1.0");
        assert!(go_back(&f).is_err(), "nothing is left to go back to");
        // Once a build was switched in, going back puts the earlier copy back.
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        core::activate(&f, &probe).unwrap();
        let said = go_back(&f).unwrap();
        assert!(said.contains("went back to 1.0"), "{said}");
        assert_eq!(text(f.live()), "lscode 1.0");
    }

    #[test]
    fn a_newer_build_replaces_one_that_still_waits() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        std::fs::write(src.join(PROGRAM), "lscode 3.0").unwrap();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        assert_eq!(text(f.next()), "lscode 3.0");
        assert_eq!(core::read(&f).unwrap().staged.unwrap().version, "3.0");
        let said = core::activate(&f, &probe).unwrap().unwrap();
        assert!(said.contains("switched to 3.0"), "{said}");
        // What is kept to go back to is what ran, not the build that only waited.
        assert_eq!((text(f.live()), text(f.good())), ("lscode 3.0".to_string(), "lscode 1.0".to_string()));
        assert!(names(&f, "lscode.next").is_empty(), "{:?}", names(&f, ""));
    }

    #[test]
    fn the_same_launcher_again_leaves_the_kept_one_alone() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), Some(&src.join(LAUNCHER)), &probe, &launcher_probe).unwrap();
        core::activate(&f, &probe).unwrap();
        // A newer program from a build whose launcher did not change.
        std::fs::write(src.join(PROGRAM), "lscode 3.0").unwrap();
        let said = core::stage(&f, &src.join(PROGRAM), Some(&src.join(LAUNCHER)), &probe, &launcher_probe).unwrap();
        assert!(said.iter().any(|s| s.contains("in place already")), "{said:?}");
        assert_eq!((text(f.launcher()), text(f.launcher_good())), ("launcher 2".to_string(), "launcher 1".to_string()));
        assert!(names(&f, "lscode-app.next").is_empty(), "{:?}", names(&f, ""));
        assert_eq!(text(f.next()), "lscode 3.0");
    }

    #[test]
    fn a_build_that_does_not_start_where_it_is_put_is_taken_out_again() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        let broken = Cell::new(true);
        let live = f.live();
        let flaky = |p: &Path| if broken.get() && text(p.to_path_buf()) == "lscode 2.0" && p == live.as_path() { None } else { probe(p) };
        let e = core::activate(&f, &flaky).unwrap_err();
        assert!(e.contains("did not start"), "{e}");
        assert_eq!(text(f.live()), "lscode 1.0", "the copy that ran before is back");
        assert_eq!(names(&f, "lscode.failed-").len(), 1, "the build that did not start is kept for looking into");
        let s = core::read(&f).unwrap();
        assert_eq!((s.staged, s.active), (None, None));
        assert!(s.history.last().unwrap().what.starts_with("not switched"));
    }

    #[test]
    fn a_staged_file_that_changed_after_its_check_is_refused() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        std::fs::write(f.next(), "lscode 6.6").unwrap();
        let e = core::activate(&f, &probe).unwrap_err();
        assert!(e.contains("hash differs"), "{e}");
        assert_eq!(text(f.live()), "lscode 1.0");
        assert!(!f.next().exists(), "the file that is not the checked build is put aside");
        assert_eq!(names(&f, "lscode.rejected-").len(), 1);
    }

    #[test]
    fn a_build_that_does_not_start_is_never_staged() {
        let (_t, f, src) = setup();
        std::fs::write(src.join(PROGRAM), "not a program").unwrap();
        assert!(core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).is_err());
        assert!(!f.next().exists() && text(f.live()) == "lscode 1.0");
        assert!(names(&f, "").iter().all(|n| !n.contains("tmp")), "{:?}", names(&f, ""));
        // A launcher that does not answer is refused, and then nothing at all is put in place.
        std::fs::write(src.join(PROGRAM), "lscode 2.0").unwrap();
        std::fs::write(src.join(LAUNCHER), "an old launcher").unwrap();
        let e = core::stage(&f, &src.join(PROGRAM), Some(&src.join(LAUNCHER)), &probe, &launcher_probe).unwrap_err();
        assert!(e.contains("nothing was installed"), "{e}");
        assert_eq!(text(f.launcher()), "launcher 1");
        assert!(!f.next().exists() && !f.state_path().exists());
        assert!(names(&f, "").iter().all(|n| !n.contains("tmp")), "{:?}", names(&f, ""));
    }

    #[test]
    fn a_new_copy_that_never_comes_up_is_given_up_after_three_starts() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        // The launcher's starts: the first puts the build in place; each start is watched.
        for n in 1..=core::MAX_UNCONFIRMED_STARTS {
            assert_eq!(core::at_launch(&f, &probe), Launch::Watch, "start {n}");
            assert_eq!(text(f.live()), "lscode 2.0");
            assert_eq!(core::read(&f).unwrap().active.unwrap().starts, n);
        }
        assert_eq!(core::at_launch(&f, &probe), Launch::Plain);
        assert_eq!(text(f.live()), "lscode 1.0", "given up for the copy that ran before");
        let s = core::read(&f).unwrap();
        assert!(s.active.as_ref().is_some_and(|a| a.confirmed && a.build.version == "1.0"), "{s:?}");
        assert!(s.history.last().unwrap().what.contains("without its window coming up"));
        assert_eq!(core::at_launch(&f, &probe), Launch::Plain, "the copy that ran before is started as always");
        // A folder that was never installed into is started as always.
        let plain = Folder::new(f.dir.join("elsewhere"));
        assert_eq!(core::at_launch(&plain, &probe), Launch::Plain);
    }

    #[test]
    fn a_copy_that_came_up_is_started_as_always_and_rollback_goes_back() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        assert_eq!(core::at_launch(&f, &probe), Launch::Watch);
        let mark = core::read(&f).unwrap().active.unwrap().mark;
        assert!(core::confirm(&f, &mark, "test"));
        assert_eq!(core::at_launch(&f, &probe), Launch::Plain);
        let said = core::rollback(&f, "asked for").unwrap();
        assert!(said.contains("went back to 1.0"), "{said}");
        assert_eq!(text(f.live()), "lscode 1.0");
        assert_eq!(names(&f, "lscode.failed-").len(), 1, "the copy given up is kept");
        assert!(core::rollback(&f, "again").is_err(), "nothing earlier is left to go back to");
    }

    #[test]
    fn a_program_put_there_another_way_after_staging_stays() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        std::fs::write(f.live(), "lscode 1.5 copied by hand").unwrap();
        let e = core::activate(&f, &probe).unwrap_err();
        assert!(e.contains("that one stays"), "{e}");
        assert_eq!(text(f.live()), "lscode 1.5 copied by hand");
        assert!(!f.next().exists() && !f.good().exists());
        assert_eq!(names(&f, "lscode.superseded-").len(), 1);
        assert_eq!(core::at_launch(&f, &probe), Launch::Plain);
    }

    #[test]
    fn a_release_put_in_place_by_an_update_is_recorded() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        core::activate(&f, &probe).unwrap();
        std::fs::write(f.live(), "lscode 3.0").unwrap();
        core::adopt(&f, "3.0", "lscode update");
        let a = core::read(&f).unwrap().active.unwrap();
        assert!(a.confirmed && a.build.version == "3.0" && a.mark == core::mark(&f.live()).unwrap());
        assert_eq!(core::at_launch(&f, &probe), Launch::Plain);
    }

    #[test]
    fn the_launcher_hears_whether_a_new_copy_came_up_or_ended() {
        let (_t, f, src) = setup();
        core::stage(&f, &src.join(PROGRAM), None, &probe, &launcher_probe).unwrap();
        assert_eq!(core::at_launch(&f, &probe), Launch::Watch);
        let me = std::env::current_exe().unwrap();
        let run = |arg: &str| Command::new(&me).arg(arg).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        // Ended well before its window came up (closed that soon): left be, counted at the next start.
        assert!(matches!(core::watch(&f, &mut run("--list"), Duration::from_secs(60)), Watched::Ended { failed: false, .. }));
        // Ended with a failure: the launcher goes back.
        assert!(matches!(core::watch(&f, &mut run("--no-such-switch-at-all"), Duration::from_secs(60)), Watched::Ended { failed: true, .. }));
        #[cfg(windows)]
        {
            let mut slow = Command::new("ping").args(["-n", "4", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
            assert_eq!(core::watch(&f, &mut slow, Duration::from_millis(500)), Watched::StillStarting);
            let mark = core::read(&f).unwrap().active.unwrap().mark;
            assert!(core::confirm(&f, &mark, "test"));
            assert_eq!(core::watch(&f, &mut slow, Duration::from_secs(60)), Watched::Confirmed);
            let _ = slow.kill();
            let _ = slow.wait();
        }
    }

    #[test]
    fn one_changer_at_a_time() {
        let (_t, f, _src) = setup();
        let first = core::lock(&f, Duration::from_millis(10)).expect("free");
        assert!(core::lock(&f, Duration::from_millis(300)).is_none(), "a second one waits and gives up");
        // A new copy saying it came up does not wait forever for an install either.
        std::fs::write(f.state_path(), "{}").unwrap();
        let started = std::time::Instant::now();
        assert!(!core::confirm(&f, "x", "test"));
        assert!(started.elapsed() >= Duration::from_secs(4));
        drop(first);
        assert!(core::lock(&f, Duration::from_millis(10)).is_some());
    }

    #[test]
    fn only_a_launcher_that_knows_the_check_is_run() {
        let dir = std::env::temp_dir().join(format!("lscode-launcher-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        // Not a program at all, and no mark: refused without being started.
        let old = dir.join("old-launcher.exe");
        std::fs::write(&old, b"MZ an older launcher that would open a window").unwrap();
        assert_eq!(launcher_answers(&old), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_running_program_is_in_use_and_a_resting_file_is_not() {
        assert!(core::in_use(&std::env::current_exe().unwrap()), "this test program runs");
        let (_t, f, _src) = setup();
        assert!(!core::in_use(&f.live()));
        assert!(!core::in_use(&f.dir.join("not-there.exe")));
        // A fresh copy that nothing else has open, while it runs and after it ended. Opening a running
        // program's file to read, sharing refused, works on Windows: the first test of `in_use` did
        // that and took the window's program for free (install_e2e run 1).
        let copy = f.dir.join("ping-copy.exe");
        std::fs::copy(std::path::Path::new(&std::env::var("WINDIR").unwrap()).join("System32").join("PING.EXE"), &copy).unwrap();
        let mut running = Command::new(&copy).args(["-n", "3", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let while_running = core::in_use(&copy);
        running.wait().unwrap();
        assert!(while_running, "a program that runs is in use");
        assert!(!core::in_use(&copy), "and free once it ended");
        // A read-only file is refused writing too, but it does not run (install_e2e run 2).
        let mut p = std::fs::metadata(&copy).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&copy, p.clone()).unwrap();
        let read_only = core::in_use(&copy);
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        std::fs::set_permissions(&copy, p).unwrap();
        assert!(!read_only, "a read-only file at rest is not in use");
    }
}
