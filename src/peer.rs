//! Which program is at the other end of a connection to the background service.
//!
//! Anything that runs as the user can read the service's token and open a connection to it: a
//! script, an older copy of LS Code, a command an AI was told to run. What only the user's own
//! hand may ask for (starting a crew they switched off) is therefore taken only from LS Code
//! itself, and "itself" is checked here: the system is asked which process holds the other end of
//! the connection, and the program that process runs is compared, byte for byte, with the one the
//! service is.
//!
//! On Windows a copy installed from the Microsoft Store also counts: nothing but the Store can
//! put a file in that folder. Where the system cannot be asked (macOS), the answer is yes, as it
//! was before this check existed.

use std::net::SocketAddr;

#[cfg(any(windows, target_os = "linux"))]
mod same {
    use std::io::Read;
    use std::path::Path;
    use std::sync::OnceLock;

    use sha2::{Digest, Sha256};

    pub type Sum = [u8; 32];

    /// The program file's sum. It is read every time: a file's size and time of writing can be
    /// made to match another file's, so nothing short of its bytes says what it is.
    pub fn sum(path: &Path) -> Option<Sum> {
        let mut file = std::fs::File::open(path).ok()?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => hasher.update(&buf[..n]),
                Err(_) => return None,
            }
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(&hasher.finalize());
        Some(out)
    }

    static MINE: OnceLock<Option<Sum>> = OnceLock::new();

    /// This program's own sum, taken once: an update puts another file in its place later.
    pub fn mine() -> Option<Sum> {
        *MINE.get_or_init(|| {
            #[cfg(target_os = "linux")]
            let own = Path::new("/proc/self/exe").to_path_buf();
            #[cfg(windows)]
            let own = crate::copy::path().map(Path::to_path_buf).or_else(|| std::env::current_exe().ok())?;
            sum(&own)
        })
    }
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    /// MIB_TCPROW_OWNER_PID. The ports are in network order, in the low half.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Row {
        state: u32,
        local_addr: u32,
        local_port: u32,
        remote_addr: u32,
        remote_port: u32,
        pid: u32,
    }

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetExtendedTcpTable(table: *mut c_void, size: *mut u32, order: i32, family: u32, class: u32, reserved: u32) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(process: *mut c_void, flags: u32, name: *mut u16, size: *mut u32) -> i32;
        fn GetProcessTimes(process: *mut c_void, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GetSystemWindowsDirectoryW(name: *mut u16, size: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const AF_INET: u32 = 2;
    const TCP_TABLE_OWNER_PID_CONNECTIONS: u32 = 4;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    fn port(field: u32) -> u16 {
        u16::from_be((field & 0xffff) as u16)
    }

    /// The process that holds the end of a local connection that goes from `from` to `to`.
    fn holder(from: u16, to: u16) -> Option<u32> {
        let mut size: u32 = 0;
        // The table can grow between the question for its size and the question for the table.
        for _ in 0..4 {
            let mut buf = vec![0u32; (size as usize).div_ceil(4) + 1];
            let mut len = (buf.len() * 4) as u32;
            let said = unsafe { GetExtendedTcpTable(buf.as_mut_ptr().cast(), &mut len, 0, AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) };
            if said == ERROR_INSUFFICIENT_BUFFER {
                size = len + 1024;
                continue;
            }
            if said != 0 {
                return None;
            }
            let rows = buf[0] as usize;
            if 4 + rows * std::mem::size_of::<Row>() > buf.len() * 4 {
                return None;
            }
            let first = unsafe { buf.as_ptr().add(1).cast::<Row>() };
            return (0..rows).map(|i| unsafe { *first.add(i) }).find(|r| port(r.local_port) == from && port(r.remote_port) == to).map(|r| r.pid);
        }
        None
    }

    /// The file a process runs, as the system knows it (not as the process says, and the file it
    /// is now, should it have been renamed since the process started). None for a process that
    /// began after `before`: the number of a process that has ended is given out again, and the
    /// program that holds a connection was there when the connection was made.
    fn program(pid: u32, before: SystemTime) -> Option<PathBuf> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let (mut created, mut exited, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
        let timed = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
        let mut name = vec![0u16; 4096];
        let mut len = name.len() as u32;
        let named = unsafe { QueryFullProcessImageNameW(handle, 0, name.as_mut_ptr(), &mut len) };
        unsafe { CloseHandle(handle) };
        // Both clocks count hundreds of nanoseconds; the system's starts in 1601.
        let before = before.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos() / 100 + 116_444_736_000_000_000;
        (timed != 0 && named != 0 && (created as u128) <= before).then(|| PathBuf::from(String::from_utf16_lossy(&name[..len as usize])))
    }

    /// Where the Microsoft Store installs programs. Asked of the system, not read from a variable
    /// that whoever started this process could have set.
    fn store_apps() -> Option<String> {
        let mut name = vec![0u16; 260];
        let len = unsafe { GetSystemWindowsDirectoryW(name.as_mut_ptr(), name.len() as u32) } as usize;
        // "C:\Windows": the Store's folder is on the same drive, under Program Files.
        let windows = String::from_utf16_lossy(name.get(..len)?);
        let drive = windows.get(..3).filter(|d| d.ends_with(":\\"))?;
        Some(format!("{drive}Program Files\\WindowsApps").to_lowercase())
    }

    /// LS Code as the Microsoft Store installed it. Only the Store can write there.
    fn from_the_store(path: &Path) -> bool {
        let Some(apps) = store_apps() else { return false };
        let path = path.to_string_lossy().to_lowercase();
        let Some(rest) = path.strip_prefix(&format!("{apps}\\")) else { return false };
        let mut parts = rest.split('\\');
        matches!((parts.next(), parts.next(), parts.next()), (Some(package), Some("lscode.exe"), None) if package.starts_with("hurerah.lscode_"))
    }

    pub fn is_lscode(from: u16, to: u16, since: SystemTime) -> bool {
        let Some(path) = holder(from, to).and_then(|pid| program(pid, since)) else { return false };
        from_the_store(&path) || super::same::mine().is_some_and(|mine| super::same::sum(&path) == Some(mine))
    }

    #[cfg(test)]
    pub fn store_path_is_known(path: &str) -> bool {
        from_the_store(Path::new(path))
    }

    #[cfg(test)]
    pub fn store_folder() -> String {
        store_apps().unwrap()
    }
}

#[cfg(target_os = "linux")]
mod os {
    use std::path::PathBuf;

    /// The processes that hold the end of a local connection that goes from `from` to `to`.
    fn holders(from: u16, to: u16) -> Vec<u32> {
        let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else { return Vec::new() };
        // sl local_address rem_address st ... uid timeout inode: the ports are in hex after the colon.
        let port = |field: &str| field.rsplit(':').next().and_then(|p| u16::from_str_radix(p, 16).ok());
        let Some(inode) = table.lines().skip(1).find_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            (f.len() > 9 && port(f[1]) == Some(from) && port(f[2]) == Some(to)).then(|| f[9].to_string())
        }) else {
            return Vec::new();
        };
        let wanted = format!("socket:[{inode}]");
        let Ok(procs) = std::fs::read_dir("/proc") else { return Vec::new() };
        procs
            .flatten()
            .filter_map(|p| p.file_name().to_str().and_then(|n| n.parse::<u32>().ok()))
            .filter(|pid| std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| fds.flatten().any(|fd| std::fs::read_link(fd.path()).is_ok_and(|to| to.to_string_lossy() == wanted))))
            .collect()
    }

    fn same_executable(pid: u32, mine: super::same::Sum) -> bool {
        use std::os::unix::fs::MetadataExt;
        if pid == std::process::id() {
            return true;
        }
        let exe = PathBuf::from(format!("/proc/{pid}/exe"));
        // The Linux kernel forbids modifying a running executable (ETXTBSY), so two live
        // processes whose `/proc/*/exe` point to the exact same (dev, ino) are running the
        // exact same immutable binary bytes without needing to re-hash hundreds of megabytes.
        if let (Ok(own_meta), Ok(peer_meta)) = (std::fs::metadata("/proc/self/exe"), std::fs::metadata(&exe)) {
            if own_meta.dev() == peer_meta.dev() && own_meta.ino() == peer_meta.ino() && own_meta.len() == peer_meta.len() {
                return true;
            }
        }
        super::same::sum(&exe) == Some(mine)
    }

    pub fn is_lscode(from: u16, to: u16, _since: std::time::SystemTime) -> bool {
        let Some(mine) = super::same::mine() else { return false };
        // Whoever has the connection open at this moment: there is no stale number to go by.
        let pids = holders(from, to);
        // The link is to the program itself, whatever has been done to its name since it started.
        !pids.is_empty() && pids.iter().all(|pid| same_executable(*pid, mine))
    }
}

/// Notes which program this is, before an update can put another file where it was started from.
pub fn note() {
    #[cfg(any(windows, target_os = "linux"))]
    let _ = same::mine();
}

/// Whether the program at the other end of a local connection is LS Code itself: the same program
/// as this process, or (on Windows) the copy the Microsoft Store installed. `peer` and `local` are
/// the connection's two ends as this process sees them, and `since` is when the connection was
/// taken. The program's file is read for it (a twentieth of a second or so), so this is called
/// off the async threads and only when the answer matters.
pub fn is_lscode(peer: SocketAddr, local: SocketAddr, since: std::time::SystemTime) -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        peer.ip().is_loopback() && os::is_lscode(peer.port(), local.port(), since)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (peer, local, since);
        true
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn this_program_is_told_from_another_one() {
        crate::copy::note();
        note();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        // A connection this very program opened.
        let _own = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (got, peer) = listener.accept().unwrap();
        let now = std::time::SystemTime::now();
        assert!(is_lscode(peer, got.local_addr().unwrap(), now), "this program is itself");
        // A process that began after the connection was made cannot be the one that made it: its
        // number was somebody else's then.
        #[cfg(windows)]
        assert!(!is_lscode(peer, got.local_addr().unwrap(), std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)));

        // One opened by another program that knows the port: a shell, here.
        #[cfg(windows)]
        let mut other = std::process::Command::new("powershell");
        #[cfg(windows)]
        other.args(["-NoProfile", "-Command", &format!("$c = New-Object Net.Sockets.TcpClient('127.0.0.1', {port}); Start-Sleep -Seconds 20")]);
        #[cfg(target_os = "linux")]
        let mut other = std::process::Command::new("bash");
        #[cfg(target_os = "linux")]
        other.args(["-c", &format!("exec 3<>/dev/tcp/127.0.0.1/{port}; sleep 20")]);
        let mut child = other.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        listener.set_nonblocking(false).unwrap();
        let (got, peer) = listener.accept().unwrap();
        let said = is_lscode(peer, got.local_addr().unwrap(), std::time::SystemTime::now());
        let _ = child.kill();
        let _ = child.wait();
        assert!(!said, "a shell that connects is not LS Code");

        // A connection that is not there any more belongs to nobody.
        assert!(!is_lscode(SocketAddr::from(([127, 0, 0, 1], 9)), SocketAddr::from(([127, 0, 0, 1], port)), std::time::SystemTime::now()));
    }

    #[cfg(windows)]
    #[test]
    fn only_the_stores_own_folder_counts_as_the_store() {
        let apps = os::store_folder();
        assert!(apps.ends_with(":\\program files\\windowsapps"), "{apps}");
        assert!(os::store_path_is_known(&format!("{apps}\\Hurerah.LSCode_1.42.2.0_x64__k1j6k8fjcbdja\\lscode.exe")));
        assert!(os::store_path_is_known(&format!("{}\\hurerah.lscode_9.0.0.0_x64__abc\\LSCODE.EXE", apps.to_uppercase())));
        // A folder that only looks like it, anywhere a program of the user's can write.
        assert!(!os::store_path_is_known("C:\\Temp\\WindowsApps\\Hurerah.LSCode_1.42.2.0_x64__k1j6k8fjcbdja\\lscode.exe"));
        assert!(!os::store_path_is_known(&format!("{apps}\\Other.App_1.0.0.0_x64__abc\\lscode.exe")));
        assert!(!os::store_path_is_known(&format!("{apps}\\Hurerah.LSCode_1.42.2.0_x64__k1j6k8fjcbdja\\tools\\lscode.exe")));
        assert!(!os::store_path_is_known(&format!("{apps}\\Hurerah.LSCode_1.42.2.0_x64__k1j6k8fjcbdja\\powershell.exe")));
    }
}
