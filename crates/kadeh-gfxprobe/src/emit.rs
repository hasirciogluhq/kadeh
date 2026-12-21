//! Process-wide output. Exactly one JSON line is printed, by whichever path finishes first:
//! the normal result, a panic, or the watchdog deadline.

use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::report::{Info, Report};
use crate::stats::Stats;

struct State {
    api: Option<String>,
    info: Info,
}

static STATE: Mutex<State> = Mutex::new(State {
    api: None,
    info: Info { adapter: None, feature_level: None, vk_api_version: None, present_mode: None },
});

static PRINTED: AtomicBool = AtomicBool::new(false);

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn set_api(api: &str) {
    state().api = Some(api.to_string());
}

/// Records facts learned during setup, so that later error lines include them.
pub fn update_info(update: impl FnOnce(&mut Info)) {
    update(&mut state().info);
}

/// Builds a report from the recorded facts.
pub fn snapshot(ok: bool, error: Option<String>, stats: Stats) -> Report {
    let st = state();
    Report { api: st.api.clone(), ok, error, info: st.info.clone(), stats }
}

/// Prints the report as one line unless a result was already printed. Returns true when it printed.
pub fn print_once(report: &Report) -> bool {
    if PRINTED.swap(true, Ordering::SeqCst) {
        return false;
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", report.to_json());
    let _ = out.flush();
    true
}

/// Ends the process with an error result, from any thread. Does nothing if a result was already printed,
/// because that run is about to finish on its own.
pub fn fail_now(message: String) {
    let report = snapshot(false, Some(message), Stats::default());
    if print_once(&report) {
        std::process::exit(1);
    }
}

/// Prints an error result and ends the process if the deadline passes first.
/// A hung D3D or Vulkan call cannot be interrupted, so the watchdog exits the process; the core
/// also kills it if it outlives the deadline.
pub fn spawn_watchdog(deadline: Instant) {
    std::thread::spawn(move || {
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        fail_now("timed out: no result before the deadline (--seconds + 60 s); the graphics driver may be hung".to_string());
    });
}

/// Routes panics to the same JSON error line.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        fail_now(format!("internal panic: {info}"));
    }));
}
