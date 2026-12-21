//! Analysis of a motion stream sent to Windows against what the probe received.
//!
//! All times are nanoseconds on one clock. The caller aligns the probe clock to the sender
//! clock (see `clock`) and passes the offset in `Input::offset_ns`.
//!
//! Definitions used here:
//! - loss: `1 - sum|received| / sum|sent|` per axis. Signed sums are reported too, so a
//!   drift shows up even when the magnitudes match.
//! - zero-motion ratio: over `bin_ns` bins that contain a slow sent motion, the share in
//!   which the probe received no motion at all.
//! - cumulative latency: for each sent step, the time until the received cumulative
//!   magnitude reaches the sent cumulative magnitude. Lost motion shifts this upward, so it
//!   is an upper bound on latency when loss is nonzero.
//! - cross-correlation lag: the lag that maximises the Pearson correlation of the binned
//!   sent and received magnitudes. It is the bulk delay of the path, not a per-event value.

use serde::Serialize;

/// One motion sample: a sent step, or a physical device report.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    pub t_ns: i64,
    pub dx: f64,
    pub dy: f64,
    /// Index into the segment list; 0 when there are no segments.
    pub segment: u32,
    /// True when the step is at most `plan::SLOW_STEP_PT`.
    pub slow: bool,
}

/// One motion sample received by the probe, derived from a raw or move record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Received {
    pub t_ns: i64,
    pub dx: f64,
    pub dy: f64,
}

/// A named time window of the sent stream. Received samples are attributed to the window
/// they fall in, extended by `Input::attribution_tail_ns`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SegmentWindow {
    pub name: String,
    pub start_ns: i64,
    pub end_ns: i64,
    pub slow: bool,
}

#[derive(Debug, Clone)]
pub struct Input<'a> {
    pub sent: &'a [Motion],
    pub received: &'a [Received],
    pub segments: &'a [SegmentWindow],
    /// Probe clock minus sender clock. Subtracted from every received time.
    pub offset_ns: i64,
    /// Bin width for zero-motion and cross-correlation. 1 ms is a good default.
    pub bin_ns: i64,
    /// Largest lag searched by the cross-correlation, in both directions.
    pub max_lag_ns: i64,
    /// Received samples later than a segment's end by up to this much still count for it.
    pub attribution_tail_ns: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AxisStats {
    pub sent_abs: f64,
    pub recv_abs: f64,
    /// Percent of the sent magnitude that never arrived. None when nothing was sent on the axis.
    pub loss_pct: Option<f64>,
    pub sent_net: f64,
    pub recv_net: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SegmentStats {
    pub name: String,
    pub slow: bool,
    pub sent_events: usize,
    pub recv_events: usize,
    pub loss_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gap {
    /// Start of the gap, ms after the first sample.
    pub start_ms: f64,
    pub gap_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bucket {
    pub value: i64,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Latency {
    pub method: &'static str,
    pub samples: usize,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ZeroMotion {
    pub slow_bins: usize,
    pub slow_zero_bins: usize,
    /// None when no slow motion was sent.
    pub ratio: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stats {
    pub x: AxisStats,
    pub y: AxisStats,
    pub sent_events: usize,
    pub recv_events: usize,
    pub duration_s: f64,
    pub sent_per_s: f64,
    pub recv_per_s: f64,
    pub zero_motion: ZeroMotion,
    pub latency_x: Latency,
    /// Lag of the best cross-correlation peak, in ms. Positive means received later.
    pub xcorr_lag_ms: Option<f64>,
    /// Pearson correlation at that lag, from -1 to 1.
    pub xcorr_peak: Option<f64>,
    pub largest_gaps: Vec<Gap>,
    /// Count of received X deltas per integer value, for |value| <= 16.
    pub quantization: Vec<Bucket>,
    /// Received X deltas with |value| > 16.
    pub quantization_over: usize,
    pub segments: Vec<SegmentStats>,
}

/// Compute everything. Empty inputs give zeros and None, never a panic.
pub fn analyse(input: &Input<'_>) -> Stats {
    let mut received: Vec<Received> = input
        .received
        .iter()
        .map(|r| Received { t_ns: r.t_ns - input.offset_ns, ..*r })
        .collect();
    received.sort_by_key(|r| r.t_ns);
    let mut sent: Vec<Motion> = input.sent.to_vec();
    sent.sort_by_key(|m| m.t_ns);

    let x = axis_stats(&sent, &received, |m| m.dx, |r| r.dx);
    let y = axis_stats(&sent, &received, |m| m.dy, |r| r.dy);

    let (t0, t1) = span(&sent, &received);
    let duration_ns = (t1 - t0).max(0);
    let duration_s = duration_ns as f64 / 1e9;
    let per_s = |n: usize| if duration_s > 0.0 { n as f64 / duration_s } else { 0.0 };

    let bins = Bins::new(&sent, &received, t0, t1, input.bin_ns);
    let zero_motion = zero_motion(&bins);
    let (xcorr_lag_ms, xcorr_peak) = xcorr(&bins, input.max_lag_ns);
    let latency_x = cumulative_latency(&sent, &received);
    let largest_gaps = largest_gaps(&sent, &received, t0);
    let (quantization, quantization_over) = quantization(&received);
    let segments = segment_stats(input, &sent, &received);

    Stats {
        x,
        y,
        sent_events: sent.len(),
        recv_events: received.len(),
        duration_s,
        sent_per_s: per_s(sent.len()),
        recv_per_s: per_s(received.len()),
        zero_motion,
        latency_x,
        xcorr_lag_ms,
        xcorr_peak,
        largest_gaps,
        quantization,
        quantization_over,
        segments,
    }
}

fn axis_stats(
    sent: &[Motion],
    received: &[Received],
    s: impl Fn(&Motion) -> f64,
    r: impl Fn(&Received) -> f64,
) -> AxisStats {
    let sent_abs: f64 = sent.iter().map(|m| s(m).abs()).sum();
    let recv_abs: f64 = received.iter().map(|x| r(x).abs()).sum();
    let sent_net: f64 = sent.iter().map(&s).sum();
    let recv_net: f64 = received.iter().map(&r).sum();
    let loss_pct = (sent_abs > 0.0).then(|| 100.0 * (1.0 - recv_abs / sent_abs));
    AxisStats { sent_abs, recv_abs, loss_pct, sent_net, recv_net }
}

fn span(sent: &[Motion], received: &[Received]) -> (i64, i64) {
    let first = sent.first().map(|m| m.t_ns).into_iter().chain(received.first().map(|r| r.t_ns)).min();
    let last = sent.last().map(|m| m.t_ns).into_iter().chain(received.last().map(|r| r.t_ns)).max();
    match (first, last) {
        (Some(a), Some(b)) => (a, b),
        _ => (0, 0),
    }
}

/// Binned magnitudes of the sent and received streams on a common grid.
struct Bins {
    bin_ns: i64,
    t0: i64,
    /// Sent |dx| per bin.
    sent: Vec<f64>,
    /// Whether any slow sent motion falls in the bin.
    slow: Vec<bool>,
    /// Received |dx| per bin.
    recv: Vec<f64>,
}

impl Bins {
    fn new(sent: &[Motion], received: &[Received], t0: i64, t1: i64, bin_ns: i64) -> Self {
        let bin_ns = bin_ns.max(1);
        let n = (((t1 - t0) / bin_ns) + 1).max(1) as usize;
        let mut b = Bins { bin_ns, t0, sent: vec![0.0; n], slow: vec![false; n], recv: vec![0.0; n] };
        for m in sent {
            let i = b.index(m.t_ns);
            b.sent[i] += m.dx.abs();
            if m.slow && m.dx != 0.0 {
                b.slow[i] = true;
            }
        }
        for r in received {
            let i = b.index(r.t_ns);
            b.recv[i] += r.dx.abs();
        }
        b
    }

    fn index(&self, t: i64) -> usize {
        let max = self.sent.len().max(1) - 1;
        (((t - self.t0) / self.bin_ns).max(0) as usize).min(max)
    }
}

fn zero_motion(bins: &Bins) -> ZeroMotion {
    let mut slow_bins = 0;
    let mut slow_zero_bins = 0;
    for (i, &is_slow) in bins.slow.iter().enumerate() {
        if is_slow {
            slow_bins += 1;
            if bins.recv[i] == 0.0 {
                slow_zero_bins += 1;
            }
        }
    }
    let ratio = (slow_bins > 0).then(|| slow_zero_bins as f64 / slow_bins as f64);
    ZeroMotion { slow_bins, slow_zero_bins, ratio }
}

/// Pearson correlation of sent and received magnitudes, searched over lags in both directions.
/// Returns (lag in ms, correlation). A positive lag means the probe received later.
fn xcorr(bins: &Bins, max_lag_ns: i64) -> (Option<f64>, Option<f64>) {
    let n = bins.sent.len();
    let max_lag = (max_lag_ns / bins.bin_ns).max(0) as isize;
    let mut best: Option<(isize, f64)> = None;
    for lag in -max_lag..=max_lag {
        let Some(c) = pearson_at(&bins.sent, &bins.recv, lag, n) else { continue };
        if best.is_none_or(|(_, b)| c > b) {
            best = Some((lag, c));
        }
    }
    match best {
        Some((lag, c)) => (Some(lag as f64 * bins.bin_ns as f64 / 1e6), Some(c)),
        None => (None, None),
    }
}

/// Correlation of a[i] with b[i + lag] over the overlapping range. None when either side is flat.
fn pearson_at(a: &[f64], b: &[f64], lag: isize, n: usize) -> Option<f64> {
    let mut pairs = Vec::with_capacity(n);
    for (i, &av) in a.iter().enumerate().take(n) {
        let j = i as isize + lag;
        if j < 0 || j as usize >= b.len() {
            continue;
        }
        pairs.push((av, b[j as usize]));
    }
    let m = pairs.len();
    if m < 2 {
        return None;
    }
    let ma = pairs.iter().map(|p| p.0).sum::<f64>() / m as f64;
    let mb = pairs.iter().map(|p| p.1).sum::<f64>() / m as f64;
    let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
    for (x, y) in pairs {
        cov += (x - ma) * (y - mb);
        va += (x - ma) * (x - ma);
        vb += (y - mb) * (y - mb);
    }
    if va <= 0.0 || vb <= 0.0 {
        return None;
    }
    Some(cov / (va.sqrt() * vb.sqrt()))
}

/// Nearest-rank percentile of a sorted slice.
pub fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (p * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.clamp(1, sorted.len()) - 1])
}

/// Time from each sent X step until the received cumulative magnitude reaches the sent
/// cumulative magnitude. Both sequences must be sorted by time.
fn cumulative_latency(sent: &[Motion], received: &[Received]) -> Latency {
    let mut r_cum_at: Vec<f64> = Vec::with_capacity(received.len());
    let mut acc = 0.0;
    for r in received {
        acc += r.dx.abs();
        r_cum_at.push(acc);
    }
    let mut lat_ms: Vec<f64> = Vec::new();
    let mut s_cum = 0.0;
    let mut r_idx = 0;
    for m in sent {
        if m.dx == 0.0 {
            continue;
        }
        s_cum += m.dx.abs();
        // Half a unit of slack so quantized received counts can still reach the target.
        while r_idx < received.len() && r_cum_at[r_idx] < s_cum - 0.5 {
            r_idx += 1;
        }
        if r_idx < received.len() {
            lat_ms.push((received[r_idx].t_ns - m.t_ns) as f64 / 1e6);
        }
    }
    lat_ms.sort_by(|a, b| a.total_cmp(b));
    Latency {
        method: "cumulative",
        samples: lat_ms.len(),
        p50_ms: percentile(&lat_ms, 0.50),
        p95_ms: percentile(&lat_ms, 0.95),
        p99_ms: percentile(&lat_ms, 0.99),
    }
}

/// The five longest gaps between received samples that have sent motion inside them.
fn largest_gaps(sent: &[Motion], received: &[Received], t0: i64) -> Vec<Gap> {
    // (start, length) of every gap between received samples that has sent motion inside it.
    let mut gaps: Vec<(i64, i64)> = received
        .windows(2)
        .map(|w| (w[0].t_ns, w[1].t_ns))
        .filter(|&(a, b)| {
            let i = sent.partition_point(|m| m.t_ns <= a);
            i < sent.len() && sent[i].t_ns < b && sent[i].dx != 0.0
        })
        .map(|(a, b)| (a, b - a))
        .collect();
    gaps.sort_by_key(|&(_, len)| std::cmp::Reverse(len));
    gaps.into_iter()
        .take(5)
        .map(|(a, len)| Gap { start_ms: (a - t0) as f64 / 1e6, gap_ms: len as f64 / 1e6 })
        .collect()
}

/// Histogram of received X deltas. Values beyond 16 in magnitude are counted separately.
fn quantization(received: &[Received]) -> (Vec<Bucket>, usize) {
    let mut counts = std::collections::BTreeMap::<i64, usize>::new();
    let mut over = 0;
    for r in received {
        if r.dx == 0.0 {
            continue;
        }
        let v = r.dx.round() as i64;
        if v.abs() > 16 {
            over += 1;
        } else {
            *counts.entry(v).or_insert(0) += 1;
        }
    }
    (counts.into_iter().map(|(value, count)| Bucket { value, count }).collect(), over)
}

fn segment_stats(input: &Input<'_>, sent: &[Motion], received: &[Received]) -> Vec<SegmentStats> {
    input
        .segments
        .iter()
        .enumerate()
        .map(|(k, seg)| {
            let mine_sent: Vec<&Motion> = sent.iter().filter(|m| m.segment as usize == k).collect();
            let window_end = seg.end_ns + input.attribution_tail_ns;
            let mine_recv: Vec<&Received> =
                received.iter().filter(|r| r.t_ns >= seg.start_ns && r.t_ns <= window_end).collect();
            let sent_abs: f64 = mine_sent.iter().map(|m| m.dx.abs()).sum();
            let recv_abs: f64 = mine_recv.iter().map(|r| r.dx.abs()).sum();
            SegmentStats {
                name: seg.name.clone(),
                slow: seg.slow,
                sent_events: mine_sent.len(),
                recv_events: mine_recv.len(),
                loss_pct: (sent_abs > 0.0).then(|| 100.0 * (1.0 - recv_abs / sent_abs)),
            }
        })
        .collect()
}

/// Received samples from raw input records. A raw record is a relative report unless
/// `flags & 1`, in which case its values are absolute and the delta is taken against the
/// previous absolute value. A warp breaks the chain.
pub fn raw_deltas(events: &[kadeh_probe::format::Record], offset_ns: i64, qpc_hz: i64) -> Vec<Received> {
    use kadeh_probe::format::{MOUSE_MOVE_ABSOLUTE, Record};
    let mut out = Vec::new();
    let mut prev_abs: Option<(i32, i32)> = None;
    for ev in events {
        match *ev {
            Record::Raw { t, x, y, flags } => {
                let t_ns = crate::clock::qpc_to_ns(t, qpc_hz) + offset_ns;
                if flags & MOUSE_MOVE_ABSOLUTE != 0 {
                    if let Some((px, py)) = prev_abs {
                        out.push(Received { t_ns, dx: (x - px) as f64, dy: (y - py) as f64 });
                    }
                    prev_abs = Some((x, y));
                } else {
                    out.push(Received { t_ns, dx: x as f64, dy: y as f64 });
                }
            }
            Record::Warp { .. } => prev_abs = None,
            Record::Move { .. } | Record::Msg { .. } => {}
        }
    }
    out
}

/// Received samples from WM_MOUSEMOVE client coordinates: differences of consecutive
/// positions. A warp breaks the chain, so the jump caused by SetCursorPos is not counted.
pub fn move_deltas(events: &[kadeh_probe::format::Record], offset_ns: i64, qpc_hz: i64) -> Vec<Received> {
    use kadeh_probe::format::Record;
    let mut out = Vec::new();
    let mut prev: Option<(i32, i32)> = None;
    for ev in events {
        match *ev {
            Record::Move { t, x, y } => {
                let t_ns = crate::clock::qpc_to_ns(t, qpc_hz) + offset_ns;
                if let Some((px, py)) = prev {
                    out.push(Received { t_ns, dx: (x - px) as f64, dy: (y - py) as f64 });
                }
                prev = Some((x, y));
            }
            Record::Warp { .. } => prev = None,
            Record::Raw { .. } | Record::Msg { .. } => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    fn sent_steps(n: usize, dx: f64, slow: bool) -> Vec<Motion> {
        (0..n)
            .map(|i| Motion { t_ns: i as i64 * MS, dx, dy: 0.0, segment: 0, slow })
            .collect()
    }

    fn recv_at(times_ms: &[i64], dx: &[f64]) -> Vec<Received> {
        times_ms
            .iter()
            .zip(dx)
            .map(|(&t, &d)| Received { t_ns: t * MS, dx: d, dy: 0.0 })
            .collect()
    }

    fn input<'a>(sent: &'a [Motion], received: &'a [Received], segments: &'a [SegmentWindow]) -> Input<'a> {
        Input {
            sent,
            received,
            segments,
            offset_ns: 0,
            bin_ns: MS,
            max_lag_ns: 20 * MS,
            attribution_tail_ns: 0,
        }
    }

    #[test]
    fn loss_is_one_minus_received_over_sent() {
        // 100 steps of 0.25 = 25 points sent. Receive 20 points.
        let sent = sent_steps(100, 0.25, true);
        let received: Vec<Received> = (0..20).map(|i| Received { t_ns: i * 5 * MS, dx: 1.0, dy: 0.0 }).collect();
        let s = analyse(&input(&sent, &received, &[]));
        assert!((s.x.sent_abs - 25.0).abs() < 1e-9);
        assert!((s.x.recv_abs - 20.0).abs() < 1e-9);
        assert!((s.x.loss_pct.unwrap() - 20.0).abs() < 1e-9);
        assert_eq!(s.y.loss_pct, None);
    }

    #[test]
    fn perfect_path_has_no_loss_and_zero_latency_when_cumulative() {
        let sent = sent_steps(50, 1.0, true);
        let received: Vec<Received> = (0..50).map(|i| Received { t_ns: i * MS, dx: 1.0, dy: 0.0 }).collect();
        let s = analyse(&input(&sent, &received, &[]));
        assert!(s.x.loss_pct.unwrap().abs() < 1e-9);
        assert_eq!(s.latency_x.samples, 50);
        assert_eq!(s.latency_x.p50_ms, Some(0.0));
        assert_eq!(s.latency_x.p99_ms, Some(0.0));
    }

    #[test]
    fn fixed_delay_shows_in_latency_percentiles_and_xcorr() {
        // Steps in 50 ms bursts with 50 ms pauses (the correlation needs variance). Each step
        // is received 4 ms late.
        let sent: Vec<Motion> = (0..400)
            .filter(|i| (i / 50) % 2 == 0)
            .map(|i| Motion { t_ns: i as i64 * MS, dx: 1.0, dy: 0.0, segment: 0, slow: true })
            .collect();
        let received: Vec<Received> = sent
            .iter()
            .map(|m| Received { t_ns: m.t_ns + 4 * MS, dx: 1.0, dy: 0.0 })
            .collect();
        let s = analyse(&input(&sent, &received, &[]));
        assert_eq!(s.latency_x.p50_ms, Some(4.0));
        assert_eq!(s.latency_x.p95_ms, Some(4.0));
        let lag = s.xcorr_lag_ms.unwrap();
        assert_eq!(s.latency_x.samples, sent.len());
        assert!((lag - 4.0).abs() < 1e-9, "lag {lag}");
        assert!(s.xcorr_peak.unwrap() > 0.99);
    }

    #[test]
    fn offset_is_removed_before_matching() {
        let sent = sent_steps(100, 1.0, true);
        // Probe clock runs 7 ms ahead; the caller says so.
        let received: Vec<Received> =
            (0..100).map(|i| Received { t_ns: i * MS + 7 * MS, dx: 1.0, dy: 0.0 }).collect();
        let mut inp = input(&sent, &received, &[]);
        inp.offset_ns = 7 * MS;
        let s = analyse(&inp);
        assert_eq!(s.latency_x.p50_ms, Some(0.0));
    }

    #[test]
    fn zero_motion_ratio_counts_slow_bins_without_received_motion() {
        // Slow steps every 1 ms for 100 ms. Received motion only in the first half.
        let sent = sent_steps(100, 0.25, true);
        let received: Vec<Received> = (0..50).map(|i| Received { t_ns: i * MS, dx: 1.0, dy: 0.0 }).collect();
        let s = analyse(&input(&sent, &received, &[]));
        assert_eq!(s.zero_motion.slow_bins, 100);
        assert_eq!(s.zero_motion.slow_zero_bins, 50);
        assert!((s.zero_motion.ratio.unwrap() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn fast_steps_do_not_count_as_slow_for_zero_motion() {
        let sent = sent_steps(20, 3.0, false);
        let s = analyse(&input(&sent, &[], &[]));
        assert_eq!(s.zero_motion.slow_bins, 0);
        assert_eq!(s.zero_motion.ratio, None);
    }

    #[test]
    fn largest_gaps_only_count_gaps_with_sent_motion_inside() {
        let sent = sent_steps(30, 1.0, true); // motion from 0 to 29 ms
        // Gaps: 2->22 (20 ms, sent motion inside), 22->23 (no sent motion inside 22..23),
        // 23->40 (17 ms, motion at 24..29 inside), 40->41 (sent ended at 29, ignored).
        let received = recv_at(&[0, 1, 2, 22, 23, 40, 41], &[1.0; 7]);
        let s = analyse(&input(&sent, &received, &[]));
        assert_eq!(s.largest_gaps.len(), 2);
        assert!((s.largest_gaps[0].gap_ms - 20.0).abs() < 1e-9);
        assert!((s.largest_gaps[0].start_ms - 2.0).abs() < 1e-9);
        assert!((s.largest_gaps[1].gap_ms - 17.0).abs() < 1e-9);
        assert!((s.largest_gaps[1].start_ms - 23.0).abs() < 1e-9);
    }

    #[test]
    fn quantization_histogram_and_overflow() {
        let received = recv_at(&[0, 1, 2, 3, 4], &[1.0, 1.0, 0.0, -2.0, 40.0]);
        let s = analyse(&input(&[], &received, &[]));
        assert_eq!(s.quantization, vec![
            Bucket { value: -2, count: 1 },
            Bucket { value: 1, count: 2 },
        ]);
        assert_eq!(s.quantization_over, 1);
    }

    #[test]
    fn segments_attribute_received_samples_by_window() {
        let mut sent = sent_steps(10, 1.0, true);
        for (i, m) in sent.iter_mut().enumerate() {
            m.segment = if i < 5 { 0 } else { 1 };
        }
        let segs = vec![
            SegmentWindow { name: "a".into(), start_ns: 0, end_ns: 4 * MS, slow: true },
            SegmentWindow { name: "b".into(), start_ns: 5 * MS, end_ns: 9 * MS, slow: false },
        ];
        // Segment a loses 2 of 5 points; segment b loses nothing.
        let received = recv_at(&[0, 1, 2, 5, 6, 7, 8, 9], &[1.0; 8]);
        let mut inp = input(&sent, &received, &segs);
        inp.attribution_tail_ns = MS / 2;
        let s = analyse(&inp);
        assert_eq!(s.segments[0].sent_events, 5);
        assert_eq!(s.segments[0].recv_events, 3);
        assert!((s.segments[0].loss_pct.unwrap() - 40.0).abs() < 1e-9);
        assert_eq!(s.segments[1].recv_events, 5);
        assert!(s.segments[1].loss_pct.unwrap().abs() < 1e-9);
    }

    #[test]
    fn empty_input_gives_zeros_not_panics() {
        let s = analyse(&input(&[], &[], &[]));
        assert_eq!(s.sent_events, 0);
        assert_eq!(s.x.loss_pct, None);
        assert_eq!(s.latency_x.samples, 0);
        assert_eq!(s.xcorr_lag_ms, None);
    }

    #[test]
    fn percentile_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(|i| i as f64).collect();
        assert_eq!(percentile(&v, 0.50), Some(50.0));
        assert_eq!(percentile(&v, 0.95), Some(95.0));
        assert_eq!(percentile(&v, 0.99), Some(99.0));
        assert_eq!(percentile(&[], 0.5), None);
    }

    #[test]
    fn absolute_raw_reports_become_deltas() {
        use kadeh_probe::format::Record;
        let events = [
            Record::Raw { t: 0, x: 100, y: 50, flags: 1 },
            Record::Raw { t: 10_000, x: 101, y: 49, flags: 1 },
            Record::Raw { t: 20_000, x: 101, y: 49, flags: 1 },
            Record::Warp { t: 25_000, x: 0, y: 0 },
            Record::Raw { t: 30_000, x: 500, y: 500, flags: 1 },
            Record::Raw { t: 40_000, x: 503, y: 500, flags: 1 },
        ];
        let d = raw_deltas(&events, 0, 10_000_000);
        let dx: Vec<f64> = d.iter().map(|r| r.dx).collect();
        assert_eq!(dx, vec![1.0, 0.0, 3.0]);
        assert_eq!(d[0].t_ns, 1_000_000);
    }

    #[test]
    fn relative_raw_reports_pass_through() {
        use kadeh_probe::format::Record;
        let events = [Record::Raw { t: 0, x: -3, y: 2, flags: 0 }];
        let d = raw_deltas(&events, 0, 10_000_000);
        assert_eq!(d, vec![Received { t_ns: 0, dx: -3.0, dy: 2.0 }]);
    }

    #[test]
    fn move_deltas_skip_the_warp_jump() {
        use kadeh_probe::format::Record;
        let events = [
            Record::Move { t: 0, x: 640, y: 360 },
            Record::Move { t: 1, x: 641, y: 360 },
            Record::Warp { t: 2, x: 640, y: 360 },
            Record::Move { t: 3, x: 640, y: 360 },
            Record::Move { t: 4, x: 642, y: 360 },
        ];
        let d = move_deltas(&events, 0, 10_000_000);
        let dx: Vec<f64> = d.iter().map(|r| r.dx).collect();
        assert_eq!(dx, vec![1.0, 2.0]);
    }

    #[test]
    fn qpc_ticks_convert_with_frequency() {
        use kadeh_probe::format::Record;
        // 10 MHz: 10 ticks = 1000 ns.
        let events = [Record::Move { t: 10, x: 0, y: 0 }, Record::Move { t: 20, x: 1, y: 0 }];
        let d = move_deltas(&events, 5, 10_000_000);
        // The first delta is between t=10 and t=20 ticks; it is stamped at the second sample.
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].t_ns, 2000 + 5);
    }
}
