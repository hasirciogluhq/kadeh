//! `kadeh service`: the long-running daemon.
//!
//! - listens on `Paths::socket()` (NDJSON, see `kadeh_proto`), one task per request;
//! - supervises Wine processes: spawn from `kadeh_core::launch::plan` into a session dir,
//!   output in `stdout.log` / `stderr.log` / `combined.log`, kill with `wineserver -k`;
//! - tracks host process trees (RSS, children, Windows exe names) and enforces memory policy;
//! - debugging: sandbox denials from the unified log, `Diagnose`, `DebugBundle`, live logs;
//! - hosts the MCP HTTP endpoint (`kadeh_mcp::serve_http`) over the same in-process `Dispatcher`;
//! - `watchdog_once` is the separate self-healing pass run by launchd.
//!
//! Shutdown: a `Shutdown` request, SIGTERM and SIGINT kill every managed process first.
//! SIGUSR1 drops caches (the watchdog sends it under critical memory pressure).

mod bundle;
mod dispatch;
#[cfg(test)]
mod tests;
mod diagnose;
mod external;
mod launchd;
mod logging;
mod memory;
mod monitor;
mod sandbox_trace;
mod server;
mod services;
mod session;
mod supervisor;
mod tree;
mod util;
mod watchdog;

use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use kadeh_core::config::Config;
use kadeh_core::Paths;
use kadeh_proto::Backend;
use tokio::signal::unix::{signal, SignalKind};

pub use dispatch::Dispatcher;

#[derive(Debug, Clone)]
pub struct ServiceOptions {
    pub paths: Paths,
    /// MCP HTTP address; `None` disables the endpoint. See [`resolve_mcp_addr`].
    pub mcp_addr: Option<SocketAddr>,
    /// Also log to stderr (foreground runs).
    pub log_to_stderr: bool,
}

/// The MCP address `kadeh service run` binds. `disabled` (`--no-mcp`) wins, then an explicit
/// address (`--mcp-addr`), then `[mcp]` in config.toml (`enabled`, `addr`).
pub fn resolve_mcp_addr(config: &Config, flag: Option<SocketAddr>, disabled: bool) -> Option<SocketAddr> {
    if disabled {
        None
    } else if flag.is_some() {
        flag
    } else if config.mcp.enabled {
        Some(config.mcp.addr)
    } else {
        None
    }
}

/// Run the service in the foreground until `Shutdown`, SIGINT or SIGTERM.
/// SIGHUP stops it without killing managed processes.
/// Fails if another instance already answers on the socket, or if config.toml does not load.
pub async fn serve(opts: ServiceOptions) -> anyhow::Result<()> {
    let paths = opts.paths.clone();
    // Load before anything is created or bound: a broken config.toml stops the start cleanly.
    let config = Config::load(&paths)?;
    for dir in [paths.root().to_path_buf(), paths.run_dir(), paths.logs(), paths.sessions()] {
        fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    logging::init(&paths, &config, opts.log_to_stderr);

    // A hung service accepts but never answers; that counts as "nothing answers".
    let probe = kadeh_proto::Client::new(paths.socket());
    let ping_timeout = Duration::from_secs(config.watchdog.ping_timeout_secs);
    if matches!(tokio::time::timeout(ping_timeout, probe.is_up()).await, Ok(true)) {
        let msg = format!("kadeh service already answers on {}", paths.socket().display());
        if started_by_launchd() {
            // Exit 0: with `KeepAlive/SuccessfulExit=false` launchd does not respawn this in a
            // loop. The watchdog stops the other instance and kickstarts the job.
            tracing::warn!("{msg}; launchd's instance steps aside until the watchdog hands the service back");
            eprintln!("{msg}; launchd's instance exits quietly, the watchdog will hand the service back to launchd");
            return Ok(());
        }
        anyhow::bail!(msg);
    }
    let _ = fs::remove_file(paths.socket());
    let listener = tokio::net::UnixListener::bind(paths.socket())
        .with_context(|| format!("cannot bind {}", paths.socket().display()))?;
    fs::set_permissions(paths.socket(), fs::Permissions::from_mode(0o600))?;
    fs::write(paths.pid_file(), std::process::id().to_string())?;

    let dispatcher = Dispatcher::with_config(paths.clone(), config.clone());
    let adopted = dispatcher.start().await;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        pid = std::process::id(),
        socket = %paths.socket().display(),
        adopted,
        "service started"
    );
    {
        let inner = dispatcher.inner.clone();
        tokio::spawn(async move { services::resume_keep_alive(&inner).await });
    }
    if let Some(addr) = opts.mcp_addr {
        start_mcp(&dispatcher, addr, config.mcp_token_file(&paths));
    }

    let accept = tokio::spawn(server::accept_loop(listener, dispatcher.clone(), dispatcher.inner.shutdown.subscribe()));
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut usr1 = signal(SignalKind::user_defined1())?;
    let mut hup = signal(SignalKind::hangup())?;
    let stopped = server::wait_flag(dispatcher.inner.shutdown.subscribe());
    tokio::pin!(stopped);
    loop {
        tokio::select! {
            _ = term.recv() => {
                tracing::info!("SIGTERM: stopping; managed processes are killed");
                dispatcher.shutdown().await;
                break;
            }
            _ = interrupt.recv() => {
                tracing::info!("SIGINT: stopping; managed processes are killed");
                dispatcher.shutdown().await;
                break;
            }
            _ = hup.recv() => {
                // Used by `service install` and the watchdog to replace this instance:
                // managed processes keep running and the next instance re-adopts them.
                tracing::info!("SIGHUP: stopping; managed processes keep running");
                let _ = dispatcher.inner.shutdown.send(true);
                break;
            }
            _ = usr1.recv() => {
                tracing::info!("SIGUSR1: dropping caches");
                dispatcher.drop_caches();
            }
            _ = &mut stopped => {
                tracing::info!("shutdown requested");
                break;
            }
        }
    }
    // Let the last replies leave before the listener goes away.
    tokio::time::sleep(Duration::from_millis(300)).await;
    accept.abort();
    let _ = fs::remove_file(paths.socket());
    let _ = fs::remove_file(paths.pid_file());
    tracing::info!("service stopped");
    Ok(())
}

/// Serve the MCP endpoint in its own task. The URL is reported in `Status` only once the
/// endpoint has stayed up for half a second; a failure is logged and the service keeps running.
fn start_mcp(dispatcher: &Dispatcher, addr: SocketAddr, token_file: PathBuf) {
    let backend: Arc<dyn Backend> = Arc::new(dispatcher.clone());
    let stop = server::wait_flag(dispatcher.inner.shutdown.subscribe());
    let mut handle = tokio::spawn(async move { kadeh_mcp::serve_http(backend, addr, token_file, stop).await });
    let url = format!("http://{addr}/mcp");
    // Reported right away so `Status` right after start shows it; cleared if serving fails.
    dispatcher.set_mcp_url(Some(url.clone()));
    let d = dispatcher.clone();
    tokio::spawn(async move {
        match tokio::time::timeout(Duration::from_millis(500), &mut handle).await {
            Err(_) => {
                tracing::info!(url = %url, "MCP endpoint up");
                let res = handle.await;
                report_mcp_end(res, &d);
            }
            Ok(res) => report_mcp_end(res, &d),
        }
    });
}

fn report_mcp_end(res: Result<anyhow::Result<()>, tokio::task::JoinError>, d: &Dispatcher) {
    d.set_mcp_url(None);
    match res {
        Ok(Ok(())) => tracing::info!("MCP endpoint stopped"),
        Ok(Err(e)) => tracing::warn!(error = %format!("{e:#}"), "MCP endpoint failed; the service keeps running"),
        Err(e) => tracing::warn!(error = %e, "MCP endpoint task aborted; the service keeps running"),
    }
}

/// An in-process backend over a fresh service state, for tests and embedding.
/// Monitors and re-adoption start when called inside a tokio runtime.
pub fn in_process_backend(paths: Paths) -> Arc<dyn Backend> {
    let dispatcher = Dispatcher::new(paths);
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let d = dispatcher.clone();
        handle.spawn(async move {
            d.start().await;
        });
    }
    Arc::new(dispatcher)
}

/// LaunchAgent label.
pub const LAUNCHD_LABEL: &str = "dev.kadeh.service";

/// `~/Library/LaunchAgents/dev.kadeh.service.plist` contents that run `<exe> service run`.
pub fn launchd_plist(exe: &Path, paths: &Paths) -> String {
    launchd::service_plist(exe, paths)
}

/// Write both plists to `~/Library/LaunchAgents` and `launchctl bootstrap gui/<uid>` them.
/// A running service (launchd's or not) is first stopped with SIGHUP so managed Wine processes
/// survive, and the call returns once launchd's own instance answers.
/// Returns the service plist path.
pub fn launchd_install(exe: &Path, paths: &Paths) -> anyhow::Result<PathBuf> {
    let dir = launchd::agents_dir()?;
    launchd::install_into(&dir, exe, paths, true)
}

/// True when launchd started this process (`XPC_SERVICE_NAME` is the job label).
fn started_by_launchd() -> bool {
    std::env::var("XPC_SERVICE_NAME").is_ok_and(|v| v == LAUNCHD_LABEL)
}

pub use launchd::LaunchdSummary;

/// How the service with this pid (when running) relates to the launchd job of this home.
pub fn launchd_summary(paths: &Paths, service_pid: Option<u32>) -> LaunchdSummary {
    launchd::summary(paths, service_pid)
}

/// Start the service through its LaunchAgent (`launchctl kickstart`, only when the job is not
/// already running). `Ok(false)`: no LaunchAgent of this home is loaded; start it directly.
pub fn launchd_start(paths: &Paths) -> anyhow::Result<bool> {
    launchd::start(paths)
}

/// `launchctl bootout` and delete the plists (service and watchdog).
pub fn launchd_uninstall() -> anyhow::Result<()> {
    let dir = launchd::agents_dir()?;
    launchd::uninstall_from(&dir, true)
}

/// LaunchAgent label of the watchdog, which runs `<exe> service watchdog` every
/// `watchdog.interval_secs` (`StartInterval`), separate from the service process.
pub const WATCHDOG_LABEL: &str = "dev.kadeh.watchdog";

/// Contents of the watchdog plist, with the interval from config.toml.
pub fn watchdog_plist(exe: &Path, paths: &Paths) -> anyhow::Result<String> {
    let config = Config::load(paths)?;
    Ok(launchd::watchdog_plist(exe, paths, config.watchdog.interval_secs))
}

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
    watchdog::watchdog_once(exe, paths)
}
