//! The report: one struct for JSON, and a text rendering for people.

use std::fmt::Write as _;

use serde::Serialize;

use crate::analysis::Stats;

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// What was measured, e.g. `kadeh bottle cs2` or `cxstart --bottle cs2`.
    pub target: String,
    /// `synthetic` or `physical`.
    pub mode: String,
    pub probe: ProbeSummary,
    /// Clock offset that was applied (probe minus sender), in ms.
    pub offset_ms: f64,
    pub signals: Vec<SignalReport>,
    pub physical: Option<PhysicalSummary>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeSummary {
    pub seconds: f64,
    pub recenter: bool,
    pub raw_events: u64,
    pub move_events: u64,
    pub warp_events: u64,
    pub dropped: u64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SignalReport {
    /// `raw` (WM_INPUT mouse reports) or `move` (WM_MOUSEMOVE positions).
    pub signal: &'static str,
    pub stats: Stats,
}

#[derive(Debug, Clone, Serialize)]
pub struct PhysicalSummary {
    /// Pointer reports read from IOHIDManager (one per axis value).
    pub device_values: usize,
    pub counts_x: f64,
    pub counts_y: f64,
    pub values_per_s: f64,
    /// Counts are device counts, not points, so loss % is not meaningful for this mode.
    pub note: String,
}

impl Report {
    /// Human-readable text.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "target   {}", self.target);
        let _ = writeln!(s, "mode     {}", self.mode);
        let _ = writeln!(
            s,
            "probe    {:.1} s, recenter {}, raw {}, move {}, warp {}, dropped {}, stopped by {}",
            self.probe.seconds,
            if self.probe.recenter { "on" } else { "off" },
            self.probe.raw_events,
            self.probe.move_events,
            self.probe.warp_events,
            self.probe.dropped,
            self.probe.reason
        );
        let _ = writeln!(s, "clock    offset {:.3} ms applied (probe minus sender)", self.offset_ms);
        if let Some(p) = &self.physical {
            let _ = writeln!(
                s,
                "physical device values {}, counts x {:.0} y {:.0}, {:.1} values/s",
                p.device_values, p.counts_x, p.counts_y, p.values_per_s
            );
        }
        for sig in &self.signals {
            s.push('\n');
            render_signal(&mut s, sig);
        }
        if !self.notes.is_empty() {
            s.push('\n');
            for n in &self.notes {
                let _ = writeln!(s, "note: {n}");
            }
        }
        s
    }
}

fn pct(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.2} %")).unwrap_or_else(|| "n/a".into())
}

fn ms(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.2} ms")).unwrap_or_else(|| "n/a".into())
}

fn render_signal(s: &mut String, sig: &SignalReport) {
    let st = &sig.stats;
    let _ = writeln!(s, "== signal {} ==", sig.signal);
    let _ = writeln!(
        s,
        "X  sent {:.2} recv {:.2} loss {}  net sent {:+.2} recv {:+.2}",
        st.x.sent_abs,
        st.x.recv_abs,
        pct(st.x.loss_pct),
        st.x.sent_net,
        st.x.recv_net
    );
    let _ = writeln!(
        s,
        "Y  sent {:.2} recv {:.2} loss {}  net sent {:+.2} recv {:+.2}",
        st.y.sent_abs,
        st.y.recv_abs,
        pct(st.y.loss_pct),
        st.y.sent_net,
        st.y.recv_net
    );
    let _ = writeln!(
        s,
        "events sent {} ({:.1}/s), received {} ({:.1}/s) over {:.2} s",
        st.sent_events, st.sent_per_s, st.recv_events, st.recv_per_s, st.duration_s
    );
    let zm = &st.zero_motion;
    let ratio = zm.ratio.map(|r| format!("{:.1} %", r * 100.0)).unwrap_or_else(|| "n/a".into());
    let _ = writeln!(
        s,
        "zero-motion during slow movement: {ratio} ({} of {} bins of 1 ms)",
        zm.slow_zero_bins, zm.slow_bins
    );
    let l = &st.latency_x;
    let _ = writeln!(
        s,
        "latency X ({}, n={}): p50 {} p95 {} p99 {}",
        l.method,
        l.samples,
        ms(l.p50_ms),
        ms(l.p95_ms),
        ms(l.p99_ms)
    );
    let xc = match (st.xcorr_lag_ms, st.xcorr_peak) {
        (Some(lag), Some(r)) => format!("{lag:.1} ms (r = {r:.3})"),
        _ => "n/a".into(),
    };
    let _ = writeln!(s, "cross-correlation lag: {xc}");
    if st.largest_gaps.is_empty() {
        let _ = writeln!(s, "largest gaps during motion: none");
    } else {
        let gaps: Vec<String> = st
            .largest_gaps
            .iter()
            .map(|g| format!("{:.1} ms at {:.0} ms", g.gap_ms, g.start_ms))
            .collect();
        let _ = writeln!(s, "largest gaps during motion: {}", gaps.join(", "));
    }
    let q: Vec<String> = st.quantization.iter().map(|b| format!("{}:{}", b.value, b.count)).collect();
    let _ = writeln!(
        s,
        "quantization X (value:count): {} | over 16: {}",
        if q.is_empty() { "none".into() } else { q.join(" ") },
        st.quantization_over
    );
    if !st.segments.is_empty() {
        let _ = writeln!(s, "per segment:");
        let _ = writeln!(s, "  {:<18} {:>5} {:>9} {:>9} {:>10}", "SEGMENT", "SLOW", "SENT", "RECV", "LOSS");
        for seg in &st.segments {
            let _ = writeln!(
                s,
                "  {:<18} {:>5} {:>9} {:>9} {:>10}",
                seg.name,
                if seg.slow { "yes" } else { "no" },
                seg.sent_events,
                seg.recv_events,
                pct(seg.loss_pct)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{AxisStats, Bucket, Gap, Latency, SegmentStats, ZeroMotion};

    fn stats() -> Stats {
        Stats {
            x: AxisStats { sent_abs: 100.0, recv_abs: 90.0, loss_pct: Some(10.0), sent_net: 0.0, recv_net: 1.0 },
            y: AxisStats::default(),
            sent_events: 400,
            recv_events: 360,
            duration_s: 0.4,
            sent_per_s: 1000.0,
            recv_per_s: 900.0,
            zero_motion: ZeroMotion { slow_bins: 100, slow_zero_bins: 25, ratio: Some(0.25) },
            latency_x: Latency { method: "cumulative", samples: 90, p50_ms: Some(3.0), p95_ms: Some(5.0), p99_ms: None },
            xcorr_lag_ms: Some(3.0),
            xcorr_peak: Some(0.97),
            largest_gaps: vec![Gap { start_ms: 12.0, gap_ms: 20.0 }],
            quantization: vec![Bucket { value: 1, count: 80 }],
            quantization_over: 0,
            segments: vec![SegmentStats {
                name: "fixed 0.25 pt".into(),
                slow: true,
                sent_events: 800,
                recv_events: 700,
                loss_pct: Some(12.5),
            }],
        }
    }

    fn report() -> Report {
        Report {
            target: "kadeh bottle cs2".into(),
            mode: "synthetic".into(),
            probe: ProbeSummary {
                seconds: 1.0,
                recenter: false,
                raw_events: 360,
                move_events: 0,
                warp_events: 0,
                dropped: 0,
                reason: "timeout".into(),
            },
            offset_ms: 0.0,
            signals: vec![SignalReport { signal: "raw", stats: stats() }],
            physical: None,
            notes: vec!["test note".into()],
        }
    }

    #[test]
    fn text_has_the_key_numbers() {
        let t = report().to_text();
        assert!(t.contains("loss 10.00 %"), "{t}");
        assert!(t.contains("zero-motion during slow movement: 25.0 %"), "{t}");
        assert!(t.contains("p50 3.00 ms"), "{t}");
        assert!(t.contains("p99 n/a"), "{t}");
        assert!(t.contains("cross-correlation lag: 3.0 ms"), "{t}");
        assert!(t.contains("12.50 %"), "{t}");
        assert!(t.contains("note: test note"), "{t}");
    }

    #[test]
    fn json_has_loss_and_latency_fields() {
        let v = serde_json::to_value(report()).unwrap();
        let raw = &v["signals"][0]["stats"];
        assert_eq!(raw["x"]["loss_pct"], 10.0);
        assert_eq!(raw["latency_x"]["p50_ms"], 3.0);
        assert!(raw["y"]["loss_pct"].is_null());
    }
}
