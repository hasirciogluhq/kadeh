//! Frame time statistics. Pure, so it is unit tested on the host.

/// Summary of the recorded frames. All zero when no frame was recorded.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub frames: u64,
    pub seconds: f64,
    pub avg_fps: f64,
    pub frame_ms_p50: f64,
    pub frame_ms_p99: f64,
    pub frame_ms_max: f64,
}

impl Stats {
    /// Builds the summary from frame times in milliseconds and the wall time
    /// (seconds) over which the frames were recorded.
    pub fn from_frame_times(times_ms: &[f64], elapsed_s: f64) -> Stats {
        if times_ms.is_empty() || !elapsed_s.is_finite() || elapsed_s <= 0.0 {
            return Stats::default();
        }
        let mut sorted = times_ms.to_vec();
        sorted.sort_by(f64::total_cmp);
        let frames = sorted.len();
        Stats {
            frames: frames as u64,
            seconds: elapsed_s,
            avg_fps: frames as f64 / elapsed_s,
            frame_ms_p50: percentile(&sorted, 50.0),
            frame_ms_p99: percentile(&sorted, 99.0),
            frame_ms_max: sorted[frames - 1],
        }
    }
}

/// Nearest-rank percentile of an ascending slice. Returns 0 for an empty slice.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let n = sorted.len();
    let rank = ((p / 100.0) * n as f64).ceil() as usize;
    sorted[rank.clamp(1, n) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 50.0), 50.0);
        assert_eq!(percentile(&v, 99.0), 99.0);
        assert_eq!(percentile(&v, 100.0), 100.0);
        assert_eq!(percentile(&v, 0.0), 1.0);
    }

    #[test]
    fn percentile_small_and_empty() {
        assert_eq!(percentile(&[], 50.0), 0.0);
        assert_eq!(percentile(&[7.5], 99.0), 7.5);
        assert_eq!(percentile(&[1.0, 2.0, 3.0], 50.0), 2.0);
    }

    #[test]
    fn stats_from_unsorted_times() {
        let s = Stats::from_frame_times(&[4.0, 1.0, 3.0, 2.0], 2.0);
        assert_eq!(s.frames, 4);
        assert_eq!(s.seconds, 2.0);
        assert_eq!(s.avg_fps, 2.0);
        assert_eq!(s.frame_ms_p50, 2.0);
        assert_eq!(s.frame_ms_p99, 4.0);
        assert_eq!(s.frame_ms_max, 4.0);
    }

    #[test]
    fn stats_empty_is_zero() {
        assert_eq!(Stats::from_frame_times(&[], 1.0), Stats::default());
        assert_eq!(Stats::from_frame_times(&[1.0], 0.0), Stats::default());
    }
}
