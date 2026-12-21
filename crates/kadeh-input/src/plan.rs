//! Synthetic motion schedule. Deterministic: the same call gives the same steps.
//!
//! The schedule is a sequence of segments, each a run of X steps at 1 kHz, separated by
//! pauses. Every segment is named so the report can show loss per step size.

use crate::analysis::{Motion, SegmentWindow};

/// Steps of at most this many points count as slow movement for the zero-motion ratio.
pub const SLOW_STEP_PT: f64 = 1.0;

/// Interval between posted steps: 1 kHz.
pub const STEP_NS: i64 = 1_000_000;

/// Pause between segments. Longer than the attribution tail, so segments do not overlap.
pub const PAUSE_NS: i64 = 400_000_000;

/// Points a fixed-step segment travels out and back.
const EXCURSION_PT: f64 = 100.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub motions: Vec<Motion>,
    pub segments: Vec<SegmentWindow>,
    /// Time from the first step to the end of the last segment.
    pub duration_ns: i64,
}

/// The default suite: fixed steps of 0.25, 0.5, 1 and 3 points (each twice), a slow ramp, and
/// bursts of 1-point steps with pseudo-random pauses.
pub fn synthetic() -> Plan {
    let mut plan = Builder::default();
    for _ in 0..2 {
        for step in [0.25, 0.5, 1.0, 3.0] {
            let n = (EXCURSION_PT / step).round() as usize;
            plan.segment(&format!("fixed {step} pt"), step <= SLOW_STEP_PT, |c| {
                for _ in 0..n {
                    c.step(step);
                }
                for _ in 0..n {
                    c.step(-step);
                }
            });
        }
    }
    plan.segment("ramp 0-0.5 pt", true, |c| {
        let n = 400;
        for i in 1..=n {
            c.step(0.5 * i as f64 / n as f64);
        }
        for i in (0..n).rev() {
            c.step(-0.5 * i as f64 / n as f64);
        }
    });
    plan.segment("bursts 1 pt", true, |c| {
        let mut rng = Lcg(0x6b61_6468);
        let mut pos = 0.0_f64;
        for _ in 0..40 {
            let n = 10 + rng.below(51);
            // Turn back when the cursor drifts more than 50 points from the start.
            let dir = if pos > 0.0 { -1.0 } else { 1.0 };
            for _ in 0..n {
                c.step(dir);
                pos += dir;
            }
            c.idle((20 + rng.below(61)) as i64 * 1_000_000);
        }
    });
    plan.finish()
}

/// Cursor over the timeline of one segment: `step` posts a 1 kHz step, `idle` waits.
pub struct Cursor {
    t: i64,
    steps: Vec<(i64, f64)>,
}

impl Cursor {
    fn step(&mut self, dx: f64) {
        self.steps.push((self.t, dx));
        self.t += STEP_NS;
    }

    fn idle(&mut self, ns: i64) {
        self.t += ns;
    }
}

#[derive(Default)]
struct Builder {
    motions: Vec<Motion>,
    segments: Vec<SegmentWindow>,
    /// Time of the next segment's first step, relative to the plan start.
    next: i64,
}

impl Builder {
    fn segment(&mut self, name: &str, slow: bool, body: impl FnOnce(&mut Cursor)) {
        let index = self.segments.len() as u32;
        let start = self.next;
        let mut cursor = Cursor { t: start, steps: Vec::new() };
        body(&mut cursor);
        let end = cursor.steps.last().map(|s| s.0).unwrap_or(start);
        for (t_ns, dx) in cursor.steps {
            self.motions.push(Motion { t_ns, dx, dy: 0.0, segment: index, slow });
        }
        self.segments.push(SegmentWindow { name: name.to_owned(), start_ns: start, end_ns: end, slow });
        self.next = cursor.t + PAUSE_NS;
    }

    fn finish(self) -> Plan {
        let duration_ns = self.segments.last().map(|s| s.end_ns).unwrap_or(0);
        Plan { motions: self.motions, segments: self.segments, duration_ns }
    }
}

/// Small deterministic generator. No external crate, no clock.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_suite_has_all_segments() {
        let p = synthetic();
        // 4 steps x 2 repeats + ramp + bursts
        assert_eq!(p.segments.len(), 10);
        assert_eq!(p.segments[0].name, "fixed 0.25 pt");
        assert!(p.segments[0].slow);
        assert!(!p.segments[7].slow); // fixed 3 pt, second repeat
        assert_eq!(p.segments[8].name, "ramp 0-0.5 pt");
    }

    #[test]
    fn fixed_steps_go_out_and_back() {
        let p = synthetic();
        let seg0: Vec<&Motion> = p.motions.iter().filter(|m| m.segment == 0).collect();
        assert_eq!(seg0.len(), 800);
        let net: f64 = seg0.iter().map(|m| m.dx).sum();
        assert!(net.abs() < 1e-9);
        let travelled: f64 = seg0.iter().map(|m| m.dx.abs()).sum();
        assert!((travelled - 200.0).abs() < 1e-9);
    }

    #[test]
    fn steps_are_one_millisecond_apart_inside_a_segment() {
        let p = synthetic();
        let seg: Vec<&Motion> = p.motions.iter().filter(|m| m.segment == 1).collect();
        for w in seg.windows(2) {
            assert_eq!(w[1].t_ns - w[0].t_ns, STEP_NS);
        }
    }

    #[test]
    fn segments_do_not_overlap() {
        let p = synthetic();
        for w in p.segments.windows(2) {
            assert!(w[1].start_ns - w[0].end_ns >= PAUSE_NS);
        }
    }

    #[test]
    fn bursts_stay_near_the_start() {
        let p = synthetic();
        let last = p.segments.len() as u32 - 1;
        let mut pos = 0.0;
        let mut max = 0.0_f64;
        for m in p.motions.iter().filter(|m| m.segment == last) {
            pos += m.dx;
            max = max.max(pos.abs());
        }
        assert!(max <= 61.0, "max excursion {max}");
    }

    #[test]
    fn plan_is_deterministic() {
        assert_eq!(synthetic(), synthetic());
    }
}
