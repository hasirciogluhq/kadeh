//! Service logging: `logs/service.log` (compact text) and, for foreground runs, stderr.
//! Level and rotation size come from `[service]` in config.toml (`KADEH_LOG` overrides the
//! level). The file is rotated to `service.log.1` at start when it grows past `log_max_mb`.

use std::fs;
use std::sync::OnceLock;

use kadeh_core::config::Config;
use kadeh_core::Paths;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};

static GUARD: OnceLock<WorkerGuard> = OnceLock::new();

/// Install the global subscriber. Safe to call more than once; later calls do nothing.
pub fn init(paths: &Paths, config: &Config, to_stderr: bool) {
    let logs = paths.logs();
    if fs::create_dir_all(&logs).is_err() {
        return;
    }
    let max_bytes = config.service.log_max_mb.saturating_mul(1024 * 1024);
    let log_file = paths.service_log();
    if fs::metadata(&log_file).map(|m| m.len() > max_bytes).unwrap_or(false) {
        let _ = fs::rename(&log_file, logs.join("service.log.1"));
    }
    let appender = tracing_appender::rolling::never(&logs, "service.log");
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let _ = GUARD.set(guard);
    let filter = EnvFilter::try_new(&config.service.log_level).unwrap_or_else(|_| EnvFilter::new("info"));
    let file_layer = fmt::layer().with_writer(writer).with_ansi(false).with_target(false);
    let registry = tracing_subscriber::registry().with(filter).with(file_layer);
    if to_stderr {
        let _ = registry.with(fmt::layer().with_writer(std::io::stderr).with_target(false)).try_init();
    } else {
        let _ = registry.try_init();
    }
}
