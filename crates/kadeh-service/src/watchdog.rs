//! Watchdog: a separate, short-lived process (`kadeh service watchdog`, every 30 s from
//! launchd). It pings the service with a timeout, recovers hangs and crashes, restarts a
//! service whose RSS grows too large, and asks the service to drop caches under critical
//! memory pressure. Every action goes to `logs/watchdog.log`.
//!
//! Restarts use SIGKILL, not SIGTERM: managed Wine processes are not children the service
//! can take down with it, so they survive and the new service re-adopts them.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kadeh_core::Paths;
use kadeh_proto::{ClientFrame, Reply, Request, ServerFrame};

use crate::memory;
use crate::util::{now, pid_running, ts_string};
use crate::WatchdogReport;

/// RSS of the service above which it is restarted.
pub const SERVICE_RSS_LIMIT_BYTES: u64 = 512 * 1024 * 1024;
const PING_TIMEOUT: Duration = Duration::from_secs(3);
const START_WAIT: Duration = Duration::from_secs(10);
const KILL_WAIT: Duration = Duration::from_secs(3);

pub fn watchdog_once(exe: &Path, paths: &Paths) -> anyhow::Result<WatchdogReport> {
    fs::create_dir_all(paths.run_dir())?;
    fs::create_dir_all(paths.logs())?;
    let mut report = WatchdogReport {
        service_alive: false,
        ping_ms: None,
        service_rss_bytes: None,
        memory_free_percent: free_percent(),
        actions: Vec::new(),
    };
    let Some(_lock) = take_lock(paths)? else {
        act(paths, &mut report, "skipped: another watchdog pass is running".into());
        return Ok(report);
    };

    match ping(&paths.socket(), PING_TIMEOUT) {
        Ok((pid, ms)) => {
            report.service_alive = true;
            report.ping_ms = Some(ms);
            report.service_rss_bytes = rss_of(pid);
            if let Some(rss) = report.service_rss_bytes.filter(|r| *r > SERVICE_RSS_LIMIT_BYTES) {
                act(
                    paths,
                    &mut report,
                    format!(
                        "service pid {pid} uses {} MiB (limit {} MiB): restarting it",
                        rss / (1024 * 1024),
                        SERVICE_RSS_LIMIT_BYTES / (1024 * 1024)
                    ),
                );
                restart(exe, paths, Some(pid), &mut report)?;
            } else if report.memory_free_percent.is_some_and(|f| f < memory::CRITICAL_FREE_PERCENT) {
                act(paths, &mut report, "memory critical: asking the service to drop caches (SIGUSR1)".into());
                // SAFETY: plain syscall; a stale pid only yields ESRCH.
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGUSR1) };
            }
        }
        Err(reason) => {
            let stale = read_pid(paths);
            act(paths, &mut report, format!("service does not answer ({reason})"));
            match stale.filter(|p| pid_running(*p)) {
                Some(pid) => {
                    act(paths, &mut report, format!("SIGKILL service pid {pid} (hung or unresponsive)"));
                    kill_and_wait(pid);
                }
                None => act(paths, &mut report, "no live service process".into()),
            }
            restart(exe, paths, None, &mut report)?;
        }
    }
    Ok(report)
}

/// Remove stale socket and pid file, start the service detached, wait until it answers.
fn restart(exe: &Path, paths: &Paths, old_pid: Option<u32>, report: &mut WatchdogReport) -> anyhow::Result<()> {
    let _ = fs::remove_file(paths.socket());
    let _ = fs::remove_file(paths.pid_file());
    if let Some(pid) = old_pid {
        kill_and_wait(pid);
    }
    let mut cmd = Command::new(exe);
    cmd.args(["service", "run"])
        .env("KADEH_HOME", &paths.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe; the child leaves the watchdog's session.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    match cmd.spawn() {
        Ok(child) => act(paths, report, format!("started service (pid {})", child.id())),
        Err(e) => {
            act(paths, report, format!("cannot start service: {e}"));
            return Ok(());
        }
    }
    let deadline = Instant::now() + START_WAIT;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        if let Ok((pid, ms)) = ping(&paths.socket(), PING_TIMEOUT) {
            report.service_alive = true;
            report.ping_ms = Some(ms);
            report.service_rss_bytes = rss_of(pid);
            act(paths, report, format!("service answers again (pid {pid}, {ms} ms)"));
            return Ok(());
        }
    }
    act(paths, report, "service did not answer within 10 s after restart".into());
    Ok(())
}

fn kill_and_wait(pid: u32) {
    // SAFETY: plain syscall.
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    let deadline = Instant::now() + KILL_WAIT;
    while pid_running(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One `Ping` with a timeout on connect, write and read. Returns the service pid and latency.
fn ping(socket: &Path, timeout: Duration) -> Result<(u32, u64), String> {
    let start = Instant::now();
    let mut stream = UnixStream::connect(socket).map_err(|e| format!("connect: {e}"))?;
    stream.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
    let mut line = serde_json::to_string(&ClientFrame { id: 1, request: Request::Ping }).map_err(|e| e.to_string())?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| format!("write: {e}"))?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).map_err(|e| format!("no reply within {} s: {e}", timeout.as_secs()))?;
    match serde_json::from_str::<ServerFrame>(&reply) {
        Ok(ServerFrame::Reply { result: Ok(Reply::Pong { pid, .. }), .. }) => {
            Ok((pid, start.elapsed().as_millis() as u64))
        }
        Ok(other) => Err(format!("unexpected reply: {other:?}")),
        Err(e) => Err(format!("bad reply: {e}")),
    }
}

fn read_pid(paths: &Paths) -> Option<u32> {
    fs::read_to_string(paths.pid_file()).ok()?.trim().parse().ok()
}

fn rss_of(pid: u32) -> Option<u64> {
    let out = Command::new("/bin/ps").args(["-o", "rss=", "-p", &pid.to_string()]).output().ok()?;
    let kb: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(kb * 1024)
}

fn free_percent() -> Option<u32> {
    let out = Command::new("/usr/sbin/sysctl").args(["-n", "kern.memorystatus_level"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// Exclusive lock so two watchdog passes (launchd overlap) do not restart the service twice.
fn take_lock(paths: &Paths) -> anyhow::Result<Option<fs::File>> {
    let file = OpenOptions::new().create(true).append(true).open(paths.run_dir().join("watchdog.lock"))?;
    // SAFETY: flock on an open fd.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(locked.then_some(file))
}

/// Record an action in the report and in `logs/watchdog.log`.
fn act(paths: &Paths, report: &mut WatchdogReport, message: String) {
    let line = format!("[{}] {message}\n", ts_string(&now()));
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(paths.logs().join("watchdog.log")) {
        let _ = f.write_all(line.as_bytes());
    }
    report.actions.push(message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_of_a_missing_socket_fails_fast() {
        let missing = std::env::temp_dir().join(format!("kadeh-no-socket-{}.sock", std::process::id()));
        assert!(ping(&missing, Duration::from_millis(200)).is_err());
    }

    #[test]
    fn free_percent_is_readable() {
        assert!(free_percent().is_some_and(|f| f <= 100));
    }
}
