//! Facts about other processes on this host, shared by engine discovery (runtime files,
//! 01 §11) and project locks (01 §2.4): whether a process id is alive, and the host name a
//! lock records so liveness is only judged for holders on this machine.
//!
//! These are control-plane helpers (they make syscalls); never call them on RT threads.

/// Whether the process `pid` exists on this host.
///
/// `Some(true)`: it exists (including one we may not signal or open, e.g. another user's).
/// `Some(false)`: no such process. `None`: undeterminable on this platform or on an
/// unexpected OS error; callers must then fall back to other evidence (heartbeats, port
/// binding) rather than assume either answer.
///
/// On Unix an exited child that its parent has not yet reaped (a zombie) still counts as
/// alive, as the pid is still taken; parents reap their children, and orphans are reaped by
/// init/launchd.
#[must_use]
pub fn pid_alive(pid: u32) -> Option<bool> {
    if pid == std::process::id() {
        return Some(true);
    }
    imp::pid_alive(pid)
}

/// This machine's host name (as `gethostname` / the computer name reports it), falling back
/// to the `HOSTNAME` / `COMPUTERNAME` environment variables and finally `"localhost"`.
#[must_use]
pub fn host_name() -> String {
    if let Some(name) = imp::host_name().filter(|n| !n.trim().is_empty()) {
        return name.trim().to_owned();
    }
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return v.trim().to_owned();
        }
    }
    "localhost".to_owned()
}

#[cfg(unix)]
mod imp {
    pub(super) fn pid_alive(pid: u32) -> Option<bool> {
        // pid 0 and negative pids address process groups in kill(2), never one process.
        let Ok(p) = libc::pid_t::try_from(pid) else {
            return Some(false);
        };
        if p <= 0 {
            return Some(false);
        }
        // SAFETY: signal 0 performs only the existence / permission check; nothing is
        // delivered and no memory is touched.
        if unsafe { libc::kill(p, 0) } == 0 {
            return Some(true);
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::EPERM) => Some(true),
            Some(libc::ESRCH) => Some(false),
            _ => None,
        }
    }

    pub(super) fn host_name() -> Option<String> {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is valid for `buf.len()` bytes; gethostname writes at most that many.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8(buf[..end].to_vec()).ok()
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    type Bool = i32;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x0000_1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    /// `COMPUTER_NAME_FORMAT::ComputerNameDnsHostname`.
    const COMPUTER_NAME_DNS_HOSTNAME: i32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: Bool, pid: u32) -> Handle;
        fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
        fn CloseHandle(handle: Handle) -> Bool;
        fn GetLastError() -> u32;
        fn GetComputerNameExW(format: i32, buffer: *mut u16, size: *mut u32) -> Bool;
    }

    pub(super) fn pid_alive(pid: u32) -> Option<bool> {
        // SAFETY: OpenProcess takes plain values and returns null on failure.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
        if h.is_null() {
            // SAFETY: no preconditions.
            return match unsafe { GetLastError() } {
                // Exists, but we may not open it (another user's or a protected process).
                ERROR_ACCESS_DENIED => Some(true),
                // No process with this id.
                ERROR_INVALID_PARAMETER => Some(false),
                _ => None,
            };
        }
        // A process handle is signalled once the process has exited, so this is exact even
        // for processes whose exit code happens to equal STILL_ACTIVE.
        // SAFETY: `h` is a valid process handle with SYNCHRONIZE access; a zero timeout only
        // polls its state.
        let state = unsafe { WaitForSingleObject(h, 0) };
        // SAFETY: `h` was opened above and is closed exactly once.
        unsafe { CloseHandle(h) };
        match state {
            WAIT_TIMEOUT => Some(true),
            WAIT_OBJECT_0 => Some(false),
            _ => None,
        }
    }

    pub(super) fn host_name() -> Option<String> {
        let mut buf = [0u16; 256];
        let mut len = u32::try_from(buf.len()).ok()?;
        // SAFETY: `buf` holds `len` UTF-16 units; on success `len` is the written length
        // without the terminator.
        let ok =
            unsafe { GetComputerNameExW(COMPUTER_NAME_DNS_HOSTNAME, buf.as_mut_ptr(), &mut len) };
        if ok == 0 {
            return None;
        }
        String::from_utf16(buf.get(..usize::try_from(len).ok()?)?).ok()
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    pub(super) fn pid_alive(_pid: u32) -> Option<bool> {
        None
    }

    pub(super) fn host_name() -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Child-process helper for [`liveness_follows_a_child_process`]: blocks until its stdin
    /// closes. Ignored so it only runs when that test starts it explicitly.
    #[test]
    #[ignore = "helper process for liveness_follows_a_child_process"]
    fn helper_block_until_stdin_closes() {
        let mut sink = Vec::new();
        let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
    }

    #[test]
    fn liveness_follows_a_child_process() {
        use std::process::{Command, Stdio};
        assert_eq!(pid_alive(std::process::id()), Some(true));
        let exe = std::env::current_exe().expect("test binary path");
        let mut child = Command::new(exe)
            .args([
                "--exact",
                "process::tests::helper_block_until_stdin_closes",
                "--ignored",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn helper");
        let pid = child.id();
        let expect_known = cfg!(any(unix, windows));
        let alive = pid_alive(pid);
        drop(child.stdin.take());
        let status = child.wait().expect("wait helper");
        assert!(status.success());
        if expect_known {
            assert_eq!(alive, Some(true), "a running child is alive");
            assert_eq!(
                pid_alive(pid),
                Some(false),
                "an exited, reaped child is gone"
            );
        }
    }

    #[test]
    fn impossible_pids_are_dead() {
        if cfg!(any(unix, windows)) {
            assert_eq!(pid_alive(u32::MAX - 7), Some(false));
        }
        if cfg!(unix) {
            assert_eq!(
                pid_alive(0),
                Some(false),
                "pid 0 is a process group, not a process"
            );
        }
    }

    #[test]
    fn host_name_is_never_empty() {
        let h = host_name();
        assert!(!h.is_empty());
        assert_eq!(h, h.trim());
    }
}
