//! Starting other programs without a window.
//!
//! On Windows a console program started by a process that has no console of its own gets a brand new
//! console window. LS Code's background service has no console, so every command, git call, hook and
//! MCP server it started flashed a terminal window on screen for a moment. `quiet()` tells Windows
//! not to make one. It changes nothing about what the program does or what LS Code reads from it.

pub trait Quiet {
    fn quiet(&mut self) -> &mut Self;
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

impl Quiet for std::process::Command {
    fn quiet(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

impl Quiet for tokio::process::Command {
    fn quiet(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(CREATE_NO_WINDOW);
        self
    }
}

/// Ends a process and everything it started, on Windows, at once and without another program.
///
/// It used to be `taskkill /T`, started and not waited for, right before the process itself was
/// ended. `taskkill` takes a moment to start, and by then the process it was to begin with was
/// gone: it found nothing, and the children (`cargo`, `node`, a dev server) went on running, holding
/// their ports and file locks, while the model was told the command had been stopped. Here the
/// children are looked up first and then all of them are ended.
#[cfg(windows)]
pub(crate) fn end_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    // A child can start another between the look and the end. A second look catches those.
    let mut ended: Vec<(u32, u64)> = Vec::new();
    for _ in 0..3 {
        let found = win::descendants(pid, &ended);
        let first = ended.is_empty();
        if found.is_empty() && !first {
            break;
        }
        if first {
            ended.push((pid, win::started(pid).unwrap_or(0)));
            win::end(pid);
        }
        for (child, at) in found {
            win::end(child);
            ended.push((child, at));
        }
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn Process32NextW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn TerminateProcess(process: *mut c_void, code: u32) -> i32;
        fn GetProcessTimes(process: *mut c_void, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    /// PROCESSENTRY32W, as Windows documents it.
    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }

    const SNAP_PROCESS: u32 = 0x2;
    const TERMINATE: u32 = 0x1;
    const QUERY_LIMITED: u32 = 0x1000;
    const INVALID: isize = -1;

    /// When a process was started, in Windows' own count of time. None when it cannot be asked.
    pub fn started(pid: u32) -> Option<u64> {
        // SAFETY: plain calls into Windows; the handle is closed before returning.
        unsafe {
            let h = OpenProcess(QUERY_LIMITED, 0, pid);
            if h.is_null() {
                return None;
            }
            let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
            let ok = GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user) != 0;
            CloseHandle(h);
            ok.then_some(created)
        }
    }

    pub fn end(pid: u32) {
        // SAFETY: as above. A process that is already gone gives no handle, which is fine.
        unsafe {
            let h = OpenProcess(TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }

    /// Every process running now that `root`, or one already ended in `known`, started, directly or
    /// further down, with when each was started.
    ///
    /// Windows keeps the number of a process's parent after the parent is gone, and gives the
    /// number to a new process later. So a child counts only if it was started after its parent:
    /// that keeps a stranger that merely carries an old number out of it.
    pub fn descendants(root: u32, known: &[(u32, u64)]) -> Vec<(u32, u64)> {
        let mut all: Vec<(u32, u32)> = Vec::new();
        // SAFETY: the structure has the documented layout and its size is set before the first call.
        unsafe {
            let snap = CreateToolhelp32Snapshot(SNAP_PROCESS, 0);
            if snap.is_null() || snap as isize == INVALID {
                return Vec::new();
            }
            let mut e: Entry = std::mem::zeroed();
            e.size = std::mem::size_of::<Entry>() as u32;
            let mut more = Process32FirstW(snap, &mut e) != 0;
            while more {
                all.push((e.pid, e.parent));
                more = Process32NextW(snap, &mut e) != 0;
            }
            CloseHandle(snap);
        }
        let mut parents: Vec<(u32, u64)> = if known.is_empty() { vec![(root, started(root).unwrap_or(0))] } else { known.to_vec() };
        let mut found: Vec<(u32, u64)> = Vec::new();
        let mut i = 0;
        while i < parents.len() {
            let (parent, parent_at) = parents[i];
            i += 1;
            for &(pid, ppid) in &all {
                if ppid != parent || pid == 0 || pid == parent || parents.iter().any(|(p, _)| *p == pid) {
                    continue;
                }
                let Some(at) = started(pid) else { continue };
                if at < parent_at {
                    continue;
                }
                parents.push((pid, at));
                found.push((pid, at));
            }
        }
        found
    }
}

/// A started program together with everything it starts in turn (`npx` starts `node`, which may
/// start a browser). Ending it ends them all, and so does letting go of it, which is what happens
/// when LS Code itself ends, however it ends.
pub(crate) struct Tree {
    #[cfg(windows)]
    job: usize,
    #[cfg(unix)]
    group: i32,
}

#[cfg(windows)]
mod tie {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[repr(C)]
    struct BasicLimits {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    const KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const EXTENDED_LIMIT_INFORMATION: i32 = 9;

    fn limit(job: *mut c_void, flags: u32) -> bool {
        // SAFETY: a zeroed structure of the documented layout, and a job handle the caller holds.
        unsafe {
            let mut limits: ExtendedLimits = std::mem::zeroed();
            limits.basic.limit_flags = flags;
            SetInformationJobObject(job, EXTENDED_LIMIT_INFORMATION, &limits as *const ExtendedLimits as *const c_void, std::mem::size_of::<ExtendedLimits>() as u32) != 0
        }
    }

    /// A job that holds `process` and whatever it starts. 0 when Windows would not make one.
    pub fn make(process: *mut c_void) -> usize {
        // SAFETY: plain calls into Windows, and a process handle that is alive because its owner
        // is borrowed by the caller.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                return 0;
            }
            if !limit(job, KILL_ON_JOB_CLOSE) || AssignProcessToJobObject(job, process) == 0 {
                CloseHandle(job);
                return 0;
            }
            job as usize
        }
    }

    pub fn end(job: usize) {
        if job != 0 {
            // SAFETY: the handle came from `make` and is closed only by `close`, once.
            unsafe {
                TerminateJobObject(job as *mut c_void, 1);
            }
        }
    }

    /// Lets what is in the job live on after the job is closed.
    pub fn free(job: usize) {
        if job != 0 {
            limit(job as *mut c_void, 0);
        }
    }

    pub fn close(job: usize) {
        if job != 0 {
            // SAFETY: as above. Closing the last handle to the job ends what is still in it.
            unsafe {
                CloseHandle(job as *mut c_void);
            }
        }
    }
}

#[cfg(unix)]
unsafe extern "C" {
    fn killpg(group: i32, signal: i32) -> i32;
}

impl Tree {
    pub(crate) fn of(child: &tokio::process::Child) -> Tree {
        #[cfg(windows)]
        {
            Tree { job: child.raw_handle().map(|h| tie::make(h as *mut std::ffi::c_void)).unwrap_or(0) }
        }
        #[cfg(unix)]
        {
            // The program was started as the head of a group of its own, which has its number.
            Tree { group: child.id().map(|id| id as i32).unwrap_or(0) }
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = child;
            Tree {}
        }
    }

    /// Whether ending the tree is in this one's hands. When not, the caller falls back on asking the system.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn held(&self) -> bool {
        #[cfg(windows)]
        {
            self.job != 0
        }
        #[cfg(unix)]
        {
            self.group > 1
        }
        #[cfg(not(any(windows, unix)))]
        {
            false
        }
    }

    pub(crate) fn end(&self) {
        #[cfg(windows)]
        tie::end(self.job);
        #[cfg(unix)]
        if self.group > 1 {
            // SAFETY: a plain system call; 9 is "end now". A group that is already gone is a harmless error.
            unsafe {
                killpg(self.group, 9);
            }
        }
    }

    /// Lets go without ending anything: what the program left running on purpose (a build daemon,
    /// a window it opened) lives on. For a command that finished by itself.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn release(mut self) {
        #[cfg(windows)]
        {
            tie::free(self.job);
            tie::close(self.job);
            self.job = 0;
        }
        #[cfg(unix)]
        {
            self.group = 0;
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.end();
        #[cfg(windows)]
        tie::close(self.job);
    }
}
