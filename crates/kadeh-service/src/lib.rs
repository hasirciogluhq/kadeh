//! `kadeh service`: the long-running daemon.
//!
//! - listens on `Paths::socket()` (NDJSON, see `kadeh_proto`);
//! - supervises Wine processes (spawn from `kadeh_core::launch::plan`, track the process
//!   tree, capture stdout/stderr per session, kill with `wineserver -k`);
//! - debugging: session dirs, live log fan-out, sandbox-denial capture, crash detection,
//!   diagnosis, debug bundles;
//! - hosts the MCP HTTP endpoint (`kadeh_mcp::serve_http`) with an in-process backend.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kadeh_core::Paths;
use kadeh_proto::Backend;

#[derive(Debug, Clone)]
pub struct ServiceOptions {
    pub paths: Paths,
    /// MCP HTTP address; `None` disables the endpoint.
    pub mcp_addr: Option<SocketAddr>,
    /// Also log to stderr (foreground runs).
    pub log_to_stderr: bool,
}

/// Run the service in the foreground until `Shutdown`, SIGINT or SIGTERM.
/// Fails if another instance already answers on the socket.
pub async fn serve(opts: ServiceOptions) -> anyhow::Result<()> {
    todo!()
}

/// An in-process backend over a fresh service state, for tests and embedding.
pub fn in_process_backend(paths: Paths) -> Arc<dyn Backend> {
    todo!()
}

/// LaunchAgent label.
pub const LAUNCHD_LABEL: &str = "dev.kadeh.service";

/// `~/Library/LaunchAgents/dev.kadeh.service.plist` contents that run `<exe> service run`.
pub fn launchd_plist(exe: &Path, paths: &Paths) -> String {
    todo!()
}

/// Write the plist and `launchctl bootstrap gui/<uid>` it. Returns the plist path.
pub fn launchd_install(exe: &Path, paths: &Paths) -> anyhow::Result<PathBuf> {
    todo!()
}

/// `launchctl bootout` and delete the plists (service and watchdog).
pub fn launchd_uninstall() -> anyhow::Result<()> {
    todo!()
}

/// LaunchAgent label of the watchdog, which runs `<exe> service watchdog` every 30 s
/// (`StartInterval`), separate from the service process.
pub const WATCHDOG_LABEL: &str = "dev.kadeh.watchdog";

/// What one watchdog pass saw and did.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WatchdogReport {
    pub service_alive: bool,
    pub ping_ms: Option<u64>,
    pub service_rss_bytes: Option<u64>,
    /// `kern.memorystatus_level` (percent of memory free) when readable.
    pub memory_free_percent: Option<u32>,
    pub actions: Vec<String>,
}

/// One self-healing pass, run in its own process (`kadeh service watchdog`):
/// ping with a timeout; on no answer or a hang, SIGKILL the pid in `kadeh.pid`, remove the
/// stale socket/pid and start the service again; restart it when its RSS grows past a limit;
/// under memory pressure, log it and ask the service to drop caches; record every action
/// in `logs/watchdog.log`.
pub fn watchdog_once(exe: &Path, paths: &Paths) -> anyhow::Result<WatchdogReport> {
    todo!()
}
