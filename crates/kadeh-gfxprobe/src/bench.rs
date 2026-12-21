//! The frame loop shared by all APIs: warm-up, timed recording, window close and the overall deadline.

use std::time::{Duration, Instant};

use crate::cli::Config;
use crate::stats::Stats;

/// One graphics API. `render` updates the scene for `time_s` and presents exactly one frame.
pub trait Backend {
    fn render(&mut self, time_s: f32) -> Result<(), String>;
}

/// What the loop measured. `error` is set when the run ended early for a reason other than the time limit.
pub struct Outcome {
    pub stats: Stats,
    pub error: Option<String>,
}

/// Runs warm-up frames, then records frame times for `cfg.seconds` of wall time.
/// `pump` handles window messages and returns false once the window is closed.
pub fn run(
    backend: &mut dyn Backend,
    cfg: &Config,
    deadline: Instant,
    mut pump: impl FnMut() -> bool,
) -> Outcome {
    let start = Instant::now();
    let failed = |message: &str| Outcome { stats: Stats::default(), error: Some(message.to_string()) };

    for _ in 0..cfg.warmup {
        if Instant::now() >= deadline {
            return failed("deadline reached during warm-up");
        }
        if !pump() {
            return failed("window closed during warm-up");
        }
        if let Err(message) = backend.render(start.elapsed().as_secs_f32()) {
            return failed(&message);
        }
    }

    let record_start = Instant::now();
    let record_end = record_start + Duration::from_secs_f64(cfg.seconds);
    let mut times_ms: Vec<f64> = Vec::new();
    let mut last = record_start;
    let mut error = None;
    let mut closed = false;

    loop {
        let now = Instant::now();
        if now >= record_end {
            break;
        }
        if now >= deadline {
            error = Some("deadline reached while recording".to_string());
            break;
        }
        if !pump() {
            closed = true;
            break;
        }
        if let Err(message) = backend.render(start.elapsed().as_secs_f32()) {
            error = Some(message);
            break;
        }
        let done = Instant::now();
        times_ms.push((done - last).as_secs_f64() * 1000.0);
        last = done;
    }

    let elapsed_s = (last - record_start).as_secs_f64();
    let stats = Stats::from_frame_times(&times_ms, elapsed_s);
    let error = error.or_else(|| {
        if times_ms.is_empty() {
            Some(if closed {
                "window closed before any frame was recorded".to_string()
            } else {
                "no frame was recorded".to_string()
            })
        } else {
            None
        }
    });
    Outcome { stats, error }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counter(u32);

    impl Backend for Counter {
        fn render(&mut self, _time_s: f32) -> Result<(), String> {
            self.0 += 1;
            Ok(())
        }
    }

    struct Failing;

    impl Backend for Failing {
        fn render(&mut self, _time_s: f32) -> Result<(), String> {
            Err("present failed".to_string())
        }
    }

    fn cfg(warmup: u32, seconds: f64) -> Config {
        Config { api: crate::cli::Api::D3d11, seconds, width: 8, height: 8, warmup }
    }

    #[test]
    fn records_frames_until_time_limit() {
        let mut b = Counter(0);
        let deadline = Instant::now() + Duration::from_secs(30);
        let out = run(&mut b, &cfg(3, 0.05), deadline, || true);
        assert!(out.error.is_none());
        assert!(out.stats.frames > 0);
        assert!(b.0 as u64 >= out.stats.frames + 3);
    }

    #[test]
    fn closed_window_before_frames_is_error() {
        let mut b = Counter(0);
        let deadline = Instant::now() + Duration::from_secs(30);
        let out = run(&mut b, &cfg(0, 1.0), deadline, || false);
        assert_eq!(out.stats, Stats::default());
        assert!(out.error.is_some());
    }

    #[test]
    fn backend_error_is_reported() {
        let deadline = Instant::now() + Duration::from_secs(30);
        let out = run(&mut Failing, &cfg(0, 1.0), deadline, || true);
        assert_eq!(out.error.as_deref(), Some("present failed"));
        assert_eq!(out.stats.frames, 0);
    }

    #[test]
    fn expired_deadline_stops_the_run() {
        let mut b = Counter(0);
        let out = run(&mut b, &cfg(5, 1.0), Instant::now(), || true);
        assert!(out.error.is_some());
        assert_eq!(b.0, 0);
    }
}
