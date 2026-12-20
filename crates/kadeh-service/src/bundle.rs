//! `DebugBundle`: a self-contained `tar.gz` in the session dir with everything needed to
//! reproduce or analyse one run.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use kadeh_core::Paths;
use kadeh_proto::{ApiError, ErrorCode, ProcessId};
use tokio::process::Command;

use crate::session;
use crate::supervisor::Inner;

const SERVICE_LOG_LINES: usize = 500;
const CRASH_REPORTS: usize = 5;
const DIAGNOSTIC_DIR: &str = "Library/Logs/DiagnosticReports";

/// Build `<session>/kadeh-debug-<id>.tar.gz` and return its path.
pub(crate) async fn create(inner: &Arc<Inner>, id: ProcessId) -> Result<PathBuf, ApiError> {
    let dir = inner.paths.session(id);
    if !dir.is_dir() {
        return Err(ApiError::new(ErrorCode::NotFound, format!("process {id} not found")));
    }
    let paths = inner.paths.clone();
    let name = format!("kadeh-debug-{id}");
    let staging_root = dir.join("bundle-tmp");
    let staging = staging_root.join(&name);
    let _ = fs::remove_dir_all(&staging_root);
    fs::create_dir_all(&staging).map_err(ApiError::internal)?;

    let meta = session::read_meta(&dir).ok();
    copy_session_files(&dir, &staging).map_err(ApiError::internal)?;
    if let Some(m) = &meta {
        let cfg = paths.bottle_config(&m.process.bottle);
        if cfg.is_file() {
            let _ = fs::copy(&cfg, staging.join("bottle.toml"));
        }
    }
    let doctor_paths = paths.clone();
    let doctor = tokio::task::spawn_blocking(move || doctor_text(&doctor_paths))
        .await
        .unwrap_or_else(|e| format!("doctor: task failed: {e}\n"));
    let _ = fs::write(staging.join("doctor.txt"), doctor);

    let wine = wine_version(meta.as_ref()).await;
    let _ = fs::write(staging.join("wine-version.txt"), wine);
    let _ = fs::write(staging.join("system.txt"), system_info().await);

    let reports = staging.join("crash-reports");
    let _ = fs::create_dir_all(&reports);
    for src in recent_wine_crash_reports() {
        if let Some(file) = src.file_name() {
            let _ = fs::copy(&src, reports.join(file));
        }
    }
    let _ = fs::write(staging.join("service.log.tail"), tail_lines(&paths.service_log(), SERVICE_LOG_LINES));

    let archive = dir.join(format!("{name}.tar.gz"));
    let status = Command::new("/usr/bin/tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&staging_root)
        .arg(&name)
        .status()
        .await
        .map_err(ApiError::internal)?;
    let _ = fs::remove_dir_all(&staging_root);
    if !status.success() {
        return Err(ApiError::internal(format!("tar failed with {status}")));
    }
    tracing::info!(process = id, path = %archive.display(), "debug bundle written");
    Ok(archive)
}

/// Every regular file of the session dir, except the bundle staging and older archives.
fn copy_session_files(dir: &Path, staging: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if path.is_file() && !name_s.ends_with(".tar.gz") {
            fs::copy(&path, staging.join(&name))?;
        }
    }
    Ok(())
}

/// Doctor report as text. Core may be unimplemented; a panic becomes a line, not a failure.
fn doctor_text(paths: &Paths) -> String {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| kadeh_core::doctor::run(paths))) {
        Ok(report) => report
            .checks
            .iter()
            .map(|c| {
                format!(
                    "[{:?}] {}: {}{}\n",
                    c.status,
                    c.name,
                    c.detail,
                    c.hint.as_ref().map(|h| format!(" (hint: {h})")).unwrap_or_default()
                )
            })
            .collect(),
        Err(_) => "doctor: unavailable (the check panicked)\n".to_string(),
    }
}

/// `<runtime>/bin/wine --version` for the runtime that served the run.
async fn wine_version(meta: Option<&session::SessionMeta>) -> String {
    let Some(meta) = meta else { return "no meta.json\n".into() };
    let bin = meta.wineserver.parent().unwrap_or(Path::new("")).to_path_buf();
    let wine = ["wine", "wine64"].iter().map(|n| bin.join(n)).find(|p| p.is_file());
    let Some(wine) = wine else { return format!("wine binary not found next to {}\n", meta.wineserver.display()) };
    let fut = Command::new(&wine).arg("--version").env_clear().envs(&meta.env).output();
    match tokio::time::timeout(Duration::from_secs(10), fut).await {
        Ok(Ok(out)) => String::from_utf8_lossy(&out.stdout).trim().to_string() + "\n",
        Ok(Err(e)) => format!("wine --version failed: {e}\n"),
        Err(_) => "wine --version timed out\n".into(),
    }
}

async fn system_info() -> String {
    let mut out = String::new();
    for cmd in [vec!["/usr/bin/sw_vers"], vec!["/usr/bin/uname", "-a"], vec!["/usr/sbin/sysctl", "hw.model", "hw.memsize", "machdep.cpu.brand_string"]] {
        let Ok(res) = Command::new(cmd[0]).args(&cmd[1..]).output().await else { continue };
        out += &String::from_utf8_lossy(&res.stdout);
    }
    out
}

fn recent_wine_crash_reports() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME") else { return Vec::new() };
    let dir = PathBuf::from(home).join(DIAGNOSTIC_DIR);
    let Ok(rd) = fs::read_dir(&dir) else { return Vec::new() };
    let mut found: Vec<(SystemTime, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            (n.contains("wine") || n.contains("preloader")) && (n.ends_with(".ips") || n.ends_with(".crash"))
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    found.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    found.into_iter().take(CRASH_REPORTS).map(|(_, p)| p).collect()
}

/// The last `n` lines of a file, reading at most the last 2 MiB.
fn tail_lines(path: &Path, n: usize) -> String {
    const MAX_READ: u64 = 2 * 1024 * 1024;
    let Ok(mut f) = fs::File::open(path) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(MAX_READ);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = String::new();
    let _ = f.read_to_string(&mut buf);
    let lines: Vec<&str> = buf.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n") + "\n"
}
