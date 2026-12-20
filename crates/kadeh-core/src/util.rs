//! Host helpers shared by the modules: timed subprocesses, APFS clonefile copies, atomic
//! writes, a stable per-prefix temp dir, free-space probes.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::{Error, Result};

/// Run `cmd` with piped stdio, kill it after `timeout`. Stdin is closed.
pub fn run(cmd: &mut Command, timeout: Duration) -> Result<Output> {
    let desc = describe(cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| Error::Other(anyhow::anyhow!("cannot run {desc}: {e}")))?;
    let (tx_out, rx_out) = mpsc::channel();
    let (tx_err, rx_err) = mpsc::channel();
    let mut out = child.stdout.take().expect("piped stdout");
    let mut err = child.stderr.take().expect("piped stderr");
    thread::spawn(move || {
        let mut v = Vec::new();
        let _ = out.read_to_end(&mut v);
        let _ = tx_out.send(v);
    });
    thread::spawn(move || {
        let mut v = Vec::new();
        let _ = err.read_to_end(&mut v);
        let _ = tx_err.send(v);
    });
    let start = Instant::now();
    let status: ExitStatus = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Other(anyhow::anyhow!("{desc} timed out after {}s", timeout.as_secs())));
        }
        thread::sleep(Duration::from_millis(50));
    };
    // A daemonized child (wineserver) may still hold the pipes; do not wait for it.
    let stdout = rx_out.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let stderr = rx_err.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    Ok(Output { status, stdout, stderr })
}

/// Like [`run`] but fails with the command's stderr/stdout when it exits non-zero.
pub fn run_ok(cmd: &mut Command, timeout: Duration) -> Result<String> {
    let desc = describe(cmd);
    let out = run(cmd, timeout)?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let text = if text.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { text };
        return Err(Error::Other(anyhow::anyhow!("{desc} failed ({}): {text}", out.status)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn describe(cmd: &Command) -> String {
    let mut s = cmd.get_program().to_string_lossy().into_owned();
    for a in cmd.get_args().take(4) {
        s.push(' ');
        s.push_str(&a.to_string_lossy());
    }
    s
}

/// Remove whatever is at `p` (file, symlink or dir). Missing paths are fine.
pub fn remove_any(p: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(p),
        Ok(_) => fs::remove_file(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Copy `src` to `dst` with APFS clonefile (`cp -c -R`), falling back to a plain copy when
/// the volume cannot clone. `dst` is replaced if it exists.
pub fn clone_tree(src: &Path, dst: &Path) -> Result<()> {
    remove_any(dst)?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let cloned = Command::new("/bin/cp").args(["-c", "-R"]).arg(src).arg(dst).status();
    if matches!(cloned, Ok(s) if s.success()) {
        return Ok(());
    }
    remove_any(dst)?;
    let st = Command::new("/bin/cp").args(["-R"]).arg(src).arg(dst).status()?;
    if !st.success() {
        return Err(Error::Other(anyhow::anyhow!("copy {} -> {} failed", src.display(), dst.display())));
    }
    Ok(())
}

/// Copy the contents of directory `src` into the existing directory `dst` (clonefile).
pub fn clone_contents(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    let from = src.join(".");
    let cloned = Command::new("/bin/cp").args(["-c", "-R"]).arg(&from).arg(dst).status();
    if matches!(cloned, Ok(s) if s.success()) {
        return Ok(());
    }
    let st = Command::new("/bin/cp").args(["-R"]).arg(&from).arg(dst).status()?;
    if !st.success() {
        return Err(Error::Other(anyhow::anyhow!("copy {} -> {} failed", src.display(), dst.display())));
    }
    Ok(())
}

/// Write `contents` to `path` through a temp file and rename, so readers never see a partial file.
pub fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Allocated size of a tree in bytes (`du -sk`), or `None` when `du` fails.
pub fn disk_usage(path: &Path) -> Option<u64> {
    let out = run(Command::new("/usr/bin/du").args(["-sk"]).arg(path), Duration::from_secs(120)).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let kb: u64 = text.split_whitespace().next()?.parse().ok()?;
    Some(kb * 1024)
}

/// Free bytes on the volume holding `path` (or its nearest existing ancestor).
pub fn free_bytes(path: &Path) -> Option<u64> {
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `st` is a valid out-pointer.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

pub fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

/// Short, stable temp dir for a Wine prefix. Wine puts its server socket under `$TMPDIR`,
/// and macOS limits unix socket paths to 104 bytes, so this must stay short.
pub fn wine_tmp_dir(prefix: &Path) -> PathBuf {
    let key = prefix.to_string_lossy();
    let mut h: u32 = 0x811c_9dc5;
    for b in key.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    PathBuf::from(format!("/private/tmp/kadeh-{}/{h:08x}", uid()))
}

/// True when `p` is a symlink (not followed).
pub fn is_symlink(p: &Path) -> bool {
    fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}
