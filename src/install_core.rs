//! Installing a build of LS Code that was made and checked on this computer, so that the user gets
//! it by opening LS Code the way they always do, with the copy that ran before kept to go back to.
//!
//! Shared by `lscode install` (which stages a build) and the launcher, `lscode-app` (which puts a
//! staged build in place the next time LS Code is opened, and goes back to the earlier copy when
//! the new one does not come up). It is kept to the standard library, serde and sha2, so that the
//! small launcher can carry it (`#[path]` include).
//!
//! In an install folder:
//!
//! ```text
//! lscode.exe              the program
//! lscode.next.exe         a checked build, waiting for the next start
//! lscode.good.exe         the copy that ran before the last switch: the one to go back to
//! lscode.install.json     what is where: hashes, versions, when, whether the new copy came up
//! lscode.install.lock     held by whoever changes any of this, one at a time
//! lscode-app.exe, lscode-app.good.exe   the launcher, and the one before it
//! ```
//!
//! Nothing is ever copied onto a program that may be running: files are only renamed, which Windows
//! allows for a running program, and a running copy carries on as what it was until it ends.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const PROGRAM: &str = if cfg!(windows) { "lscode.exe" } else { "lscode" };
pub const LAUNCHER: &str = if cfg!(windows) { "lscode-app.exe" } else { "lscode-app" };
/// How often a new copy may be started without showing that it came up before it is given up.
#[allow(dead_code)] // the launcher's
pub const MAX_UNCONFIRMED_STARTS: u32 = 3;
/// What a launcher that knows about staged builds answers to `--check`. An older launcher does
/// not know the switch and would open a window instead, so it is never asked: `lscode install`
/// looks for these words in the file first.
pub const LAUNCHER_CHECK: &str = "lscode-app: starts staged builds";
const STATE: &str = "lscode.install.json";
const LOCK: &str = "lscode.install.lock";
const HISTORY: usize = 60;

/// One build of the program: which file exactly, and what it says it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Build {
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub version: String,
    /// Where it was installed from.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub at: u64,
}

/// The build that is the program now.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Active {
    #[serde(flatten)]
    pub build: Build,
    /// The file's size and time of writing: how a running copy knows it is this build without
    /// reading the whole file (the same mark as `copy`).
    #[serde(default)]
    pub mark: String,
    /// It came up: its window was ready and a session opened in the background service.
    #[serde(default)]
    pub confirmed: bool,
    /// How often the launcher started it before that.
    #[serde(default)]
    pub starts: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub at: u64,
    pub what: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// A checked build waiting to be put in place (`lscode.next.exe`).
    #[serde(default)]
    pub staged: Option<Build>,
    /// The mark of the program that was in place when the build was staged. When another way put a
    /// program there since (an update, a copy by hand), that one stays and the waiting build is not used.
    #[serde(default)]
    pub staged_over: String,
    #[serde(default)]
    pub active: Option<Active>,
    /// The copy that ran before the last switch (`lscode.good.exe`).
    #[serde(default)]
    pub good: Option<Build>,
    #[serde(default)]
    pub launcher: Option<Build>,
    #[serde(default)]
    pub history: Vec<Note>,
}

impl State {
    fn note(&mut self, what: impl Into<String>) {
        self.history.push(Note { at: now(), what: what.into() });
        if self.history.len() > HISTORY {
            let extra = self.history.len() - HISTORY;
            self.history.drain(..extra);
        }
    }
}

/// An install folder and the names in it.
#[derive(Debug, Clone)]
pub struct Folder {
    pub dir: PathBuf,
}

/// `lscode.exe` with a word put in: `lscode.next.exe` (`lscode.next` where programs have no ending).
fn named(file: &str, word: &str) -> String {
    match file.rsplit_once('.') {
        Some((stem, ext)) if cfg!(windows) => format!("{stem}.{word}.{ext}"),
        _ => format!("{file}.{word}"),
    }
}

impl Folder {
    pub fn new(dir: impl Into<PathBuf>) -> Folder {
        Folder { dir: dir.into() }
    }
    pub fn live(&self) -> PathBuf {
        self.dir.join(PROGRAM)
    }
    pub fn next(&self) -> PathBuf {
        self.dir.join(named(PROGRAM, "next"))
    }
    pub fn good(&self) -> PathBuf {
        self.dir.join(named(PROGRAM, "good"))
    }
    pub fn launcher(&self) -> PathBuf {
        self.dir.join(LAUNCHER)
    }
    pub fn launcher_good(&self) -> PathBuf {
        self.dir.join(named(LAUNCHER, "good"))
    }
    pub fn state_path(&self) -> PathBuf {
        self.dir.join(STATE)
    }
    /// Where a copy that something still runs is moved out of the way: a name the program's own
    /// clean-up at start (`update::cleanup`) removes once nothing runs it any more.
    fn old_aside(&self, file: &str) -> PathBuf {
        self.dir.join(format!("{file}.old-{}", stamp()))
    }
    /// A name that is free in the folder: `<stem>.<word>-<stamp>[-n].<ext>`.
    fn aside(&self, file: &str, word: &str) -> PathBuf {
        let base = named(file, &format!("{word}-{}", stamp()));
        let mut p = self.dir.join(&base);
        let mut n = 1;
        while p.exists() {
            p = self.dir.join(named(file, &format!("{word}-{}-{n}", stamp())));
            n += 1;
        }
        p
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn stamp() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("{ms}")
}

/// A file's size and time of writing, as `copy` marks the program a process started from.
pub fn mark(path: &Path) -> Option<String> {
    let m = fs::metadata(path).ok()?;
    if !m.is_file() {
        return None;
    }
    let at = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!("{:x}-{:x}", m.len(), at.as_millis()))
}

pub fn sha256_file(path: &Path) -> io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        h.update(&buf[..k]);
        n += k as u64;
    }
    Ok((h.finalize().iter().map(|b| format!("{b:02x}")).collect(), n))
}

pub fn short(sha: &str) -> &str {
    &sha[..sha.len().min(12)]
}

/// Whether a program file is in use: some process runs it. Windows refuses to open a running
/// program's file for writing, however much sharing is offered. (Opening it to read, even with
/// sharing refused, works: that is no test. Seen in install_e2e run 1.) Nothing is written.
pub fn in_use(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4; // read, write, delete
        if !path.exists() {
            return false;
        }
        for _ in 0..5 {
            match OpenOptions::new().write(true).share_mode(SHARE_ALL).open(path) {
                // A virus scanner can hold a new file for a moment; a running program holds it for good.
                Err(e) if e.raw_os_error() == Some(32) => std::thread::sleep(Duration::from_millis(100)),
                // Opened, or refused for another reason (a read-only file is refused writing, running or
                // not): nothing shows that it runs. Renaming it, all a switch does, works either way.
                _ => return false,
            }
        }
        true
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Held while the install folder changes. The operating system lets go of it when the holder ends,
/// however it ends, so a crash cannot leave the folder locked.
pub struct Held(#[allow(dead_code)] File);

pub fn lock(f: &Folder, wait: Duration) -> Option<Held> {
    let until = Instant::now() + wait;
    // A folder that cannot be written to is given up at once: only someone holding the lock is waited for.
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(f.dir.join(LOCK)).ok()?;
    loop {
        match file.try_lock() {
            Ok(()) => return Some(Held(file)),
            Err(fs::TryLockError::WouldBlock) => {}
            Err(_) => return None,
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn read(f: &Folder) -> Option<State> {
    serde_json::from_str(&fs::read_to_string(f.state_path()).ok()?).ok()
}

pub fn write(f: &Folder, s: &State) -> io::Result<()> {
    let tmp = f.dir.join(format!("{STATE}.{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(s).map_err(io::Error::other)?)?;
    fs::rename(&tmp, f.state_path())
}

/// Runs a program and says what version it gives, or None when it does not start.
pub type Probe<'a> = &'a dyn Fn(&Path) -> Option<String>;

fn copy_checked(from: &Path, to: &Path) -> Result<(String, u64), String> {
    let (want, size) = sha256_file(from).map_err(|e| format!("{} could not be read: {e}", from.display()))?;
    fs::copy(from, to).map_err(|e| format!("could not copy to {}: {e}", to.display()))?;
    // All of it on disk before it counts (Windows only flushes a file opened for writing).
    OpenOptions::new().write(true).open(to).and_then(|f| f.sync_all()).map_err(|e| format!("could not write {}: {e}", to.display()))?;
    let (got, _) = sha256_file(to).map_err(|e| e.to_string())?;
    if got != want {
        let _ = fs::remove_file(to);
        return Err(format!("the copy in {} is not the same as {} (hash differs)", to.display(), from.display()));
    }
    Ok((want, size))
}

/// Stages `program` in the folder as `lscode.next.exe`, after checking that it starts, there. Under
/// the lock. The launcher, when given, is checked with `check_launcher` and put in place at once
/// when nothing runs it (it is a moment's program), keeping the one before it. Everything is
/// checked before anything is put anywhere, so a refusal leaves the folder as it was.
pub fn stage(f: &Folder, program: &Path, launcher: Option<&Path>, probe: Probe, check_launcher: Probe) -> Result<Vec<String>, String> {
    let mut said = Vec::new();
    let version = probe(program).ok_or_else(|| format!("{} does not start (`--version` failed); nothing was installed", program.display()))?;
    let tmp = f.dir.join(named(PROGRAM, &format!("next.tmp-{}", std::process::id())));
    let (sha, size) = copy_checked(program, &tmp).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    // Started from where it is going to be, so that a folder that cannot run programs is found now.
    if probe(&tmp).as_deref() != Some(version.as_str()) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("the copy in {} does not start; nothing was installed", f.dir.display()));
    }
    let app = match launcher {
        Some(app) => {
            let at = f.dir.join(named(LAUNCHER, &format!("next.tmp-{}", std::process::id())));
            let checked = copy_checked(app, &at).and_then(|got| match check_launcher(&at) {
                Some(_) => Ok(got),
                None => Err(format!("the launcher {} does not answer as one that starts staged builds (`--check`)", app.display())),
            });
            match checked {
                Ok(got) => Some((app, at, got)),
                Err(e) => {
                    let _ = fs::remove_file(&at);
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("{e}; nothing was installed"));
                }
            }
        }
        None => None,
    };
    let next = f.next();
    let placed = if next.exists() && fs::remove_file(&next).is_err() {
        Err(format!("{} is in use", next.display()))
    } else {
        fs::rename(&tmp, &next).map_err(|e| format!("could not stage the build in {}: {e}", f.dir.display()))
    };
    if let Err(e) = placed {
        let _ = fs::remove_file(&tmp);
        if let Some((_, at, _)) = &app {
            let _ = fs::remove_file(at);
        }
        return Err(format!("{e}; nothing was installed"));
    }
    let mut s = read(f).unwrap_or_default();
    s.staged = Some(Build { sha256: sha.clone(), size, version: version.clone(), source: program.display().to_string(), at: now() });
    s.staged_over = mark(&f.live()).unwrap_or_default();
    s.note(format!("staged {version} ({}) from {}", short(&sha), program.display()));
    said.push(format!("staged {version} ({}) as {}", short(&sha), next.display()));

    if let Some((app, at, (asha, asize))) = app {
        let live = f.launcher();
        if sha256_file(&live).is_ok_and(|(have, _)| have == asha) {
            // The same launcher again: the one kept from before stays the one kept.
            let _ = fs::remove_file(&at);
            said.push(format!("launcher {} is the one in place already", short(&asha)));
        } else {
            let put = if in_use(&live) { Err("it is in use right now".to_string()) } else { put_launcher(f, &at, &live) };
            match put {
                Ok(good) => {
                    s.launcher = Some(Build { sha256: asha.clone(), size: asize, version: String::new(), source: app.display().to_string(), at: now() });
                    s.note(format!("launcher {} put in place; the one before is kept as {}", short(&asha), good.display()));
                    said.push(format!("launcher {} in place (the one before kept as {})", short(&asha), named(LAUNCHER, "good")));
                }
                Err(e) => {
                    let _ = fs::remove_file(&at);
                    s.note(format!("launcher left as it was: {e}"));
                    said.push(format!("the launcher was left as it was: {e}"));
                }
            }
        }
    }
    write(f, &s).map_err(|e| format!("could not write {}: {e}", f.state_path().display()))?;
    Ok(said)
}

/// Puts a checked launcher in place, keeping the one that was there. Returns where that one is.
fn put_launcher(f: &Folder, checked: &Path, live: &Path) -> Result<PathBuf, String> {
    let good = f.launcher_good();
    let kept = live.exists();
    if kept {
        if good.exists() && fs::remove_file(&good).is_err() {
            let _ = fs::rename(&good, f.old_aside(LAUNCHER));
        }
        fs::rename(live, &good).map_err(|e| format!("could not keep the launcher that was there: {e}"))?;
    }
    if let Err(e) = fs::rename(checked, live) {
        if kept {
            let _ = fs::rename(&good, live);
        }
        return Err(format!("could not put the launcher in place: {e}"));
    }
    Ok(good)
}

/// Puts the staged build in place, when there is one, keeping the copy that runs now as the one to
/// go back to. Under the lock. The new copy must start (`probe`), or the earlier one is put back.
pub fn activate(f: &Folder, probe: Probe) -> Result<Option<String>, String> {
    let mut s = read(f).unwrap_or_default();
    let Some(staged) = s.staged.clone() else { return Ok(None) };
    let (live, next, good) = (f.live(), f.next(), f.good());
    let fail = |s: &mut State, why: String| -> Result<Option<String>, String> {
        s.staged = None;
        s.staged_over.clear();
        s.note(format!("not switched: {why}"));
        let _ = write(f, s);
        Err(why)
    };
    if !s.staged_over.is_empty() && mark(&live).is_some_and(|m| m != s.staged_over) {
        let _ = fs::rename(&next, f.aside(PROGRAM, "superseded"));
        return fail(&mut s, "another program was put in place after this build was staged (an update, or a copy by hand), and that one stays".to_string());
    }
    match sha256_file(&next) {
        Ok((sha, _)) if sha == staged.sha256 => {}
        Ok(_) => {
            let _ = fs::rename(&next, f.aside(PROGRAM, "rejected"));
            return fail(&mut s, "the staged file is not the build that was checked (its hash differs)".to_string());
        }
        Err(e) => return fail(&mut s, format!("the staged build could not be read: {e}")),
    }
    // What runs now, to go back to.
    let before = if live.is_file() {
        let (sha, size) = sha256_file(&live).map_err(|e| e.to_string())?;
        let version = match &s.active {
            Some(a) if a.build.sha256 == sha => a.build.version.clone(),
            _ => probe(&live).unwrap_or_default(),
        };
        Some(Build { sha256: sha, size, version, source: "the copy that ran before".to_string(), at: now() })
    } else {
        None
    };
    if before.is_some() {
        // An older copy kept from before goes; one that something still runs is moved aside instead.
        if good.exists() && fs::remove_file(&good).is_err() {
            if let Err(e) = fs::rename(&good, f.old_aside(PROGRAM)) {
                return fail(&mut s, format!("the copy kept from before is in the way: {e}"));
            }
        }
        if let Err(e) = fs::rename(&live, &good) {
            return fail(&mut s, format!("the program could not be moved aside: {e}"));
        }
    }
    if let Err(e) = fs::rename(&next, &live) {
        if before.is_some() {
            let _ = fs::rename(&good, &live);
        }
        return fail(&mut s, format!("the new build could not be put in place: {e}"));
    }
    let Some(version) = probe(&live) else {
        // It does not start here: the copy that ran before goes back in place.
        let failed = f.aside(PROGRAM, "failed");
        let _ = fs::rename(&live, &failed);
        if before.is_some() {
            let _ = fs::rename(&good, &live);
        }
        return fail(&mut s, format!("the new build did not start (`--version`); the copy that ran before is back, the new one kept as {}", failed.display()));
    };
    let what = format!(
        "switched to {version} ({}); the copy before{} is kept as {}",
        short(&staged.sha256),
        before.as_ref().map(|b| format!(", {} ({})", b.version, short(&b.sha256))).unwrap_or_default(),
        good.display()
    );
    if before.is_some() {
        s.good = before;
    }
    s.active = Some(Active { build: Build { version, ..staged }, mark: mark(&live).unwrap_or_default(), confirmed: false, starts: 0 });
    s.staged = None;
    s.staged_over.clear();
    s.note(what.clone());
    write(f, &s).map_err(|e| e.to_string())?;
    Ok(Some(what))
}

/// Goes back to the copy that ran before the last switch. Under the lock. The copy that is given
/// up is kept beside it (`lscode.failed-<time>.exe`), for looking into.
pub fn rollback(f: &Folder, why: &str) -> Result<String, String> {
    let (live, good) = (f.live(), f.good());
    if !good.is_file() {
        return Err("there is no earlier copy to go back to".to_string());
    }
    let failed = f.aside(PROGRAM, "failed");
    if live.exists() {
        fs::rename(&live, &failed).map_err(|e| format!("the program could not be moved aside: {e}"))?;
    }
    if let Err(e) = fs::rename(&good, &live) {
        let _ = fs::rename(&failed, &live);
        return Err(format!("the earlier copy could not be put back: {e}"));
    }
    let mut s = read(f).unwrap_or_default();
    let back = s.good.take().unwrap_or_default();
    let what = format!(
        "went back to {} ({}): {why}. The copy given up is kept as {}",
        if back.version.is_empty() { "the earlier copy" } else { back.version.as_str() },
        short(&back.sha256),
        failed.display()
    );
    s.active = Some(Active { build: back, mark: mark(&live).unwrap_or_default(), confirmed: true, starts: 0 });
    s.note(what.clone());
    write(f, &s).map_err(|e| e.to_string())?;
    Ok(what)
}

/// Takes back a build that waits to be put in place, so that the next start changes nothing. Under
/// the lock. The waiting copy is kept beside it (`lscode.withdrawn-<time>.exe`).
pub fn withdraw(f: &Folder) -> Result<Option<String>, String> {
    let mut s = read(f).unwrap_or_default();
    let Some(staged) = s.staged.take() else { return Ok(None) };
    let next = f.next();
    let kept = if next.exists() {
        let to = f.aside(PROGRAM, "withdrawn");
        fs::rename(&next, &to).map_err(|e| format!("the waiting build could not be moved aside: {e}"))?;
        format!("; it is kept as {}", to.display())
    } else {
        String::new()
    };
    s.staged_over.clear();
    let what = format!(
        "took back the waiting build {} ({}), so the program in place stays{kept}",
        if staged.version.is_empty() { "?" } else { staged.version.as_str() },
        short(&staged.sha256)
    );
    s.note(what.clone());
    write(f, &s).map_err(|e| e.to_string())?;
    Ok(Some(what))
}

/// Another way put a program in place (`lscode update`, `/update`): the record is told, under the
/// lock the caller holds, so that it names what is there now. That copy came from a signed release
/// and is not watched.
pub fn adopt(f: &Folder, version: &str, how: &str) {
    let Some(mut s) = read(f) else { return };
    let Ok((sha, size)) = sha256_file(&f.live()) else { return };
    s.active = Some(Active {
        build: Build { sha256: sha.clone(), size, version: version.to_string(), source: how.to_string(), at: now() },
        mark: mark(&f.live()).unwrap_or_default(),
        confirmed: true,
        starts: 0,
    });
    s.note(format!("{version} ({}) put in place by {how}", short(&sha)));
    let _ = write(f, &s);
}

/// The new copy says it came up. Only the copy the folder's record names counts, and only once.
pub fn confirm(f: &Folder, own_mark: &str, how: &str) -> bool {
    let Some(_held) = lock(f, Duration::from_secs(5)) else { return false };
    let Some(mut s) = read(f) else { return false };
    let Some(a) = s.active.as_mut().filter(|a| !a.confirmed && !own_mark.is_empty() && a.mark == own_mark) else { return false };
    a.confirmed = true;
    let what = format!("{} came up: {how}", if a.build.version.is_empty() { "the new copy".to_string() } else { a.build.version.clone() });
    s.note(what);
    write(f, &s).is_ok()
}

/// What the launcher is to do about the copy it is about to start.
#[allow(dead_code)] // the launcher's
#[derive(Debug, PartialEq)]
pub enum Launch {
    /// Start it as always.
    Plain,
    /// Start it and watch it: it has not yet shown that it comes up.
    Watch,
}

/// Before the launcher starts the program: a staged build is put in place, and a new copy that was
/// started too often without coming up is given up for the earlier one.
#[allow(dead_code)] // the launcher's
pub fn at_launch(f: &Folder, probe: Probe) -> Launch {
    if !f.state_path().is_file() {
        return Launch::Plain;
    }
    let Some(_held) = lock(f, Duration::from_secs(10)) else { return Launch::Plain };
    let _ = activate(f, probe);
    let Some(mut s) = read(f) else { return Launch::Plain };
    let live_mark = mark(&f.live()).unwrap_or_default();
    let Some(a) = s.active.as_mut().filter(|a| !a.confirmed && a.mark == live_mark) else { return Launch::Plain };
    a.starts += 1;
    if a.starts > MAX_UNCONFIRMED_STARTS {
        let _ = rollback(f, &format!("it was started {MAX_UNCONFIRMED_STARTS} times without its window coming up"));
        return Launch::Plain;
    }
    let _ = write(f, &s);
    Launch::Watch
}

/// What became of a new copy the launcher started.
#[allow(dead_code)] // the launcher's
#[derive(Debug, PartialEq)]
pub enum Watched {
    Confirmed,
    /// It ended before it came up: with a failure (it broke), or without one (the window was
    /// closed that soon), and how.
    Ended { failed: bool, how: String },
    /// Still starting when the launcher stopped waiting; counted at the next start.
    StillStarting,
}

/// Watches a new copy the launcher started, until it shows it came up or ends.
#[allow(dead_code)] // the launcher's
pub fn watch(f: &Folder, child: &mut std::process::Child, wait: Duration) -> Watched {
    let until = Instant::now() + wait;
    loop {
        if read(f).and_then(|s| s.active).is_some_and(|a| a.confirmed) {
            return Watched::Confirmed;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // It may have said so just before it ended.
                if read(f).and_then(|s| s.active).is_some_and(|a| a.confirmed) {
                    return Watched::Confirmed;
                }
                return Watched::Ended { failed: !status.success(), how: status.to_string() };
            }
            Ok(None) => {}
            Err(e) => return Watched::Ended { failed: true, how: e.to_string() },
        }
        if Instant::now() >= until {
            return Watched::StillStarting;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
