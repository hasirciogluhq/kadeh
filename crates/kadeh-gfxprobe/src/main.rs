//! kadeh-gfxprobe: renders an animated scene with one graphics API and prints one JSON line on stdout.
//!
//! Stdout contract: the last line of output is a single JSON object (see `report.rs`).
//! Diagnostics go to stderr. Exit code: 0 when ok, 1 when the run failed, 2 for bad arguments
//! or when run off Windows.

// Off Windows only the argument parser and the JSON path run; the rest exists for the Windows build.
#![cfg_attr(not(windows), allow(dead_code))]

mod bench;
mod cli;
mod emit;
mod report;
mod scene;
mod stats;

#[cfg(windows)]
mod d3d11;
#[cfg(windows)]
mod d3d12;
#[cfg(windows)]
mod shaders;
#[cfg(windows)]
mod vulkan;
#[cfg(windows)]
mod win;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use report::{Info, Report};
use stats::Stats;

/// Extra time after `--seconds` before the watchdog gives up (device creation and warm-up).
const WATCHDOG_GRACE: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    let start = Instant::now();
    emit::install_panic_hook();

    let args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    let cfg = match cli::parse(args) {
        Ok(cfg) => cfg,
        Err(e) => {
            let report = Report {
                api: e.api,
                ok: false,
                error: Some(e.message),
                info: Info::default(),
                stats: Stats::default(),
            };
            emit::print_once(&report);
            return ExitCode::from(2);
        }
    };

    let deadline = start + Duration::from_secs_f64(cfg.seconds) + WATCHDOG_GRACE;
    emit::set_api(cfg.api.as_str());
    emit::spawn_watchdog(deadline);

    let report = run(&cfg, deadline);
    let code = exit_code(&report);
    emit::print_once(&report);
    ExitCode::from(code)
}

fn exit_code(report: &Report) -> u8 {
    if report.ok {
        0
    } else if cfg!(windows) {
        1
    } else {
        2
    }
}

#[cfg(not(windows))]
fn run(_cfg: &cli::Config, _deadline: Instant) -> Report {
    emit::snapshot(false, Some("kadeh-gfxprobe only runs on Windows".to_string()), Stats::default())
}

#[cfg(windows)]
fn run(cfg: &cli::Config, deadline: Instant) -> Report {
    let window = match win::Window::create(cfg.width, cfg.height) {
        Ok(window) => window,
        Err(e) => return emit::snapshot(false, Some(e), Stats::default()),
    };
    let mut backend = match create_backend(cfg, &window) {
        Ok(backend) => backend,
        Err(e) => return emit::snapshot(false, Some(e), Stats::default()),
    };
    let outcome = bench::run(backend.as_mut(), cfg, deadline, || window.pump());
    // The process exits right after the report is printed. Releasing GPU objects here could block
    // on a hung driver, so they are leaked on purpose.
    std::mem::forget(backend);
    emit::snapshot(outcome.error.is_none(), outcome.error, outcome.stats)
}

#[cfg(windows)]
fn create_backend(cfg: &cli::Config, window: &win::Window) -> Result<Box<dyn bench::Backend>, String> {
    let hwnd = window.hwnd();
    let backend: Box<dyn bench::Backend> = match cfg.api {
        cli::Api::D3d11 => Box::new(d3d11::Renderer::new(hwnd, cfg.width, cfg.height)?),
        cli::Api::D3d12 => Box::new(d3d12::Renderer::new(hwnd, cfg.width, cfg.height)?),
        cli::Api::Vulkan => Box::new(vulkan::Renderer::new(hwnd, cfg.width, cfg.height)?),
    };
    Ok(backend)
}
