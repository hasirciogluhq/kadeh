//! Small helpers: time formatting, shell quoting, signals and process liveness.

use std::io;
use std::process::ExitStatus;

use chrono::{DateTime, SecondsFormat, Utc};
use std::os::unix::process::ExitStatusExt;

pub fn now() -> DateTime<Utc> {
    Utc::now()
}

/// RFC 3339 with milliseconds, UTC: `2026-12-21T02:20:39.895Z`.
pub fn ts_string(ts: &DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// POSIX shell quoting, safe to paste into a terminal.
pub fn shell_quote(arg: &str) -> String {
    let safe = !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe { arg.to_string() } else { format!("'{}'", arg.replace('\'', "'\\''")) }
}

pub fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGTERM => "SIGTERM",
        _ => "signal",
    }
}

/// `kill(pid, 0)`: true when the process exists (even if owned by someone else).
pub fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 performs only the existence and permission check.
    let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
    r == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Like [`pid_alive`], but a zombie (killed, not yet reaped by its parent) counts as dead.
/// Costs one `ps` call; use it where a restart decision depends on the answer.
pub fn pid_running(pid: u32) -> bool {
    if !pid_alive(pid) {
        return false;
    }
    let out = std::process::Command::new("/bin/ps").args(["-o", "stat=", "-p", &pid.to_string()]).output();
    match out {
        Ok(o) => {
            let stat = String::from_utf8_lossy(&o.stdout);
            let stat = stat.trim();
            !stat.is_empty() && !stat.starts_with('Z')
        }
        Err(_) => false,
    }
}

/// Send `sig` to a pid (`pid > 0`) or a process group (`target < 0`).
pub fn signal(target: i32, sig: i32) -> bool {
    // SAFETY: plain syscall; a stale target only yields ESRCH.
    unsafe { libc::kill(target, sig) == 0 }
}

pub fn pgid_of(pid: u32) -> Option<i32> {
    // SAFETY: plain syscall.
    let r = unsafe { libc::getpgid(pid as libc::pid_t) };
    (r > 0).then_some(r)
}

/// True while the process group or any listed member is still alive.
pub fn group_alive(pgid: Option<i32>, members: &[u32]) -> bool {
    pgid.is_some_and(|g| signal(-g, 0)) || members.iter().any(|p| pid_alive(*p))
}

pub fn exit_parts(status: &ExitStatus) -> (Option<i32>, Option<i32>) {
    (status.code(), status.signal())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_keeps_safe_words_and_escapes_others() {
        assert_eq!(shell_quote("abc-1/x.y"), "abc-1/x.y");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn own_process_is_alive() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(0x7ffffff0));
    }
}
