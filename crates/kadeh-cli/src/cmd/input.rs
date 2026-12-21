//! `kadeh debug input`: measure how much mouse motion the Wine input path loses or delays.
//!
//! Runs kadeh-probe in a bottle (through the service) or with `--external` (for example
//! another Wine launcher), then either posts known CGEvent moves (synthetic) or reads the real
//! mouse through IOHIDManager (physical). The probe capture is analysed in kadeh-input.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use kadeh_input::analysis::{self, Input, Motion, Received, SegmentWindow, Stats};
use kadeh_input::hid::{self, HidError};
use kadeh_input::report::{PhysicalSummary, ProbeSummary, Report, SignalReport};
use kadeh_input::{cg, clock, plan};
use kadeh_probe::format::{self as probe_format, ClientRect, Reason};
use kadeh_proto::{DebugOptions, ProcessState, Reply, Request};
use serde::Deserialize;

use super::unexpected;
use crate::app::App;
use crate::cli::{InputArgs, InputModeArg};
use crate::out;

/// Windows directory the probe writes to inside a kadeh bottle.
const BOTTLE_DIR: &str = "C:\\kadeh-probe";
/// Analysis bin width, longest lag searched, and how long after a segment ends its
/// received samples are still attributed to it.
const BIN_NS: i64 = 1_000_000;
const MAX_LAG_NS: i64 = 500_000_000;
const ATTRIBUTION_TAIL_NS: i64 = 200_000_000;
/// Probe duration for physical runs when `--seconds` is not given.
const PHYSICAL_SECONDS: f64 = 20.0;

/// The ready file the probe writes once its window is up.
#[derive(Debug, Deserialize)]
struct Ready {
    qpc_hz: i64,
    start: i64,
    client: ClientRect,
}

/// The probe's process: a kadeh process id, or a child we spawned for `--external`.
enum Runner {
    Kadeh { id: u64 },
    External { child: Child, log: PathBuf },
}

pub async fn run(app: &App, args: InputArgs) -> Result<i32> {
    let synthetic = matches!(args.mode, InputModeArg::Synthetic);
    match (&args.bottle, &args.external) {
        (None, None) => bail!("give a bottle name, or --external with the command that runs the probe"),
        (Some(_), Some(_)) => bail!("give either a bottle name or --external, not both"),
        _ => {}
    }
    if synthetic && !cg::post_access_granted() {
        cg::request_post_access();
        bail!(
            "posting mouse events needs Accessibility permission for this terminal app\n\
             hint: System Settings > Privacy & Security > Accessibility: enable the app that runs kadeh, then run again"
        );
    }

    let suite = plan::synthetic();
    let suite_s = suite.duration_ns as f64 / 1e9;
    let seconds = args.seconds.unwrap_or(if synthetic { suite_s + 3.0 } else { PHYSICAL_SECONDS });
    if synthetic && seconds < suite_s + 1.0 {
        bail!("the synthetic suite runs {suite_s:.1} s: give --seconds {:.0} or more", suite_s + 1.0);
    }
    let probe_exe = find_probe(args.probe.as_deref())?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%3f").to_string();
    let out_dir = app.paths.root().join("input").join(&stamp);
    std::fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    // Names are unique per run: a stale ready or capture file from an earlier run must never be read.
    let ready_name = format!("probe-{stamp}.ready");
    let capture_name = format!("probe-{stamp}.ndjson");

    let mut notes: Vec<String> = Vec::new();
    // Start IOHIDManager before the probe so the two captures overlap.
    let hid_capture = match hid::Capture::start() {
        Ok(c) => Some(c),
        Err(HidError::NotPermitted) if synthetic => {
            notes.push("Input Monitoring is missing, so the physical mouse was not read".into());
            None
        }
        Err(HidError::NotPermitted) => bail!(
            "reading the physical mouse needs Input Monitoring for this terminal app\n\
             hint: System Settings > Privacy & Security > Input Monitoring: enable the app that runs kadeh, then run again"
        ),
        Err(e) => bail!("IOHIDManager: {e}"),
    };

    // Where the probe writes. A kadeh bottle gets its own directory; an external Wine gets the
    // host directory through its Z: drive.
    let (mut runner, capture_dir, target) = if let Some(bottle) = &args.bottle {
        let prefix = app.paths.bottle_prefix(bottle);
        if !prefix.join("drive_c").is_dir() {
            bail!("bottle {bottle} has no prefix (run `kadeh bottle reset {bottle}`)");
        }
        let host_dir = prefix.join("drive_c").join("kadeh-probe");
        std::fs::create_dir_all(&host_dir).with_context(|| format!("creating {}", host_dir.display()))?;
        let run_args = probe_args(
            &format!("{BOTTLE_DIR}\\{capture_name}"),
            seconds,
            args.recenter,
            &format!("{BOTTLE_DIR}\\{ready_name}"),
        );
        let reply = app
            .call(Request::Run {
                bottle: bottle.clone(),
                program: probe_exe.display().to_string(),
                args: run_args,
                debug: DebugOptions::default(),
                dry_run: false,
            })
            .await?;
        let Reply::Process(info) = reply else { return Err(unexpected(&reply)) };
        (Runner::Kadeh { id: info.id }, host_dir, format!("kadeh bottle {bottle}"))
    } else {
        let command = args.external.clone().unwrap_or_default();
        let mut words = command.split_whitespace().map(str::to_owned);
        let program = words.next().ok_or_else(|| anyhow!("--external is empty"))?;
        let mut cmd = Command::new(&program);
        cmd.args(words)
            .arg(wine_path_of(&probe_exe))
            .args(probe_args(
                &wine_path_of(&out_dir.join(&capture_name)),
                seconds,
                args.recenter,
                &wine_path_of(&out_dir.join(&ready_name)),
            ))
            .stdin(Stdio::null());
        let log = out_dir.join("probe.log");
        let log_file = std::fs::File::create(&log).with_context(|| format!("creating {}", log.display()))?;
        let log_err = log_file.try_clone()?;
        cmd.stdout(Stdio::from(log_file)).stderr(Stdio::from(log_err));
        let child = cmd.spawn().with_context(|| format!("starting `{program}`"))?;
        (Runner::External { child, log }, out_dir.clone(), format!("external: {command}"))
    };

    let ready = wait_for_ready(app, &mut runner, &capture_dir.join(&ready_name)).await?;
    // The probe stamps its start right before writing the ready file, and we see the file
    // within about a millisecond, so the difference of the two clocks at that moment is the
    // offset to within a millisecond or two.
    let observed_ns = clock::now_ns();
    let estimated_offset_ns = clock::qpc_to_ns(ready.start, ready.qpc_hz) - observed_ns;
    let offset_ns = match args.offset_ms {
        Some(ms) => {
            notes.push(format!("clock offset {ms:.3} ms given with --offset-ms"));
            (ms * 1e6) as i64
        }
        None => {
            notes.push(format!(
                "clock offset {:+.3} ms estimated from the probe's ready file (about 1 ms)",
                estimated_offset_ns as f64 / 1e6
            ));
            estimated_offset_ns
        }
    };

    let (sent, segments) = if synthetic {
        let centre = cg::Point {
            x: f64::from(ready.client.x) + f64::from(ready.client.w) / 2.0,
            y: f64::from(ready.client.y) + f64::from(ready.client.h) / 2.0,
        };
        cg::warp(centre);
        // A click activates the probe window, so the synthetic moves reach it.
        cg::click(centre);
        std::thread::sleep(Duration::from_millis(300));
        let at = cg::cursor_position();
        if (at.x - centre.x).abs() > 1.0 || (at.y - centre.y).abs() > 1.0 {
            notes.push(format!(
                "warp check: the cursor is at ({:.1}, {:.1}) after warping to ({:.1}, {:.1}); window coordinates may not be points",
                at.x, at.y, centre.x, centre.y
            ));
        }
        let base = clock::now_ns() + 300_000_000;
        let sent = post_schedule(&suite.motions, centre, base);
        let net_x: f64 = sent.iter().map(|m| m.dx).sum();
        let end = cg::cursor_position();
        notes.push(format!(
            "cursor check: after the suite the cursor is at ({:.2}, {:.2}); the posted moves should leave it at x = {:.2}",
            end.x,
            end.y,
            centre.x + net_x
        ));
        (sent, suite.segments)
    } else {
        eprintln!("{}", out::bold(format!("physical mode: move the mouse now, the probe records for {seconds:.0} s")));
        (Vec::new(), Vec::new())
    };

    let capture_text = wait_for_capture(app, &mut runner, &capture_dir.join(&capture_name), seconds).await?;
    let hid_ran = hid_capture.is_some();
    let device_values = hid_capture.map(hid::Capture::finish).unwrap_or_default();
    finish_runner(runner);
    let capture = probe_format::parse(&capture_text).context("reading the probe capture")?;
    let hz = capture.meta.qpc_hz;

    let physical_motions: Vec<Motion> = device_values
        .iter()
        .filter(|v| v.value != 0)
        .map(|v| Motion {
            t_ns: v.t_ns,
            dx: if v.x_axis { v.value as f64 } else { 0.0 },
            dy: if v.x_axis { 0.0 } else { v.value as f64 },
            segment: 0,
            slow: false,
        })
        .collect();
    let (sent_for_analysis, segments) = if synthetic {
        (sent, segments)
    } else {
        (physical_motions, Vec::new())
    };

    let raw = analysis::raw_deltas(&capture.events, 0, hz);
    let moves = analysis::move_deltas(&capture.events, 0, hz);
    let raw_stats = signal_stats(&sent_for_analysis, &raw, &segments, offset_ns);
    let move_stats = signal_stats(&sent_for_analysis, &moves, &segments, offset_ns);

    let probe_seconds = (capture.meta.end - capture.meta.start) as f64 / hz.max(1) as f64;
    if synthetic {
        notes.push(format!(
            "{} physical device values were seen during the synthetic run (the physical mouse should be idle)",
            device_values.len()
        ));
        if raw.is_empty() && moves.is_empty() {
            notes.push(
                "the probe received no mouse input: check that its window had focus when the synthetic moves started"
                    .into(),
            );
        }
    } else {
        notes.push("physical counts are device counts, not points: loss % is not comparable in this mode".into());
    }
    if capture.meta.dropped > 0 {
        notes.push(format!("the probe dropped {} events (buffer full)", capture.meta.dropped));
    }

    let report = Report {
        target,
        mode: if synthetic { "synthetic".into() } else { "physical".into() },
        probe: ProbeSummary {
            seconds: probe_seconds,
            recenter: capture.meta.recenter,
            raw_events: capture.meta.raw_events,
            move_events: capture.meta.move_events,
            warp_events: capture.meta.warp_events,
            dropped: capture.meta.dropped,
            reason: reason_name(capture.meta.reason),
        },
        offset_ms: offset_ns as f64 / 1e6,
        signals: vec![
            SignalReport { signal: "raw", stats: raw_stats },
            SignalReport { signal: "move", stats: move_stats },
        ],
        physical: hid_ran.then(|| physical_summary(&device_values, probe_seconds)),
        notes,
    };

    let report_path = out_dir.join("report.json");
    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)
        .with_context(|| format!("writing {}", report_path.display()))?;
    if app.json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        print!("{}", report.to_text());
        println!("\nreport   {}", report_path.display());
        println!("capture  {}", capture_dir.join(&capture_name).display());
    }
    Ok(0)
}

fn probe_args(out: &str, seconds: f64, recenter: bool, ready: &str) -> Vec<String> {
    let mut v = vec![
        "--out".to_owned(),
        out.to_owned(),
        "--seconds".to_owned(),
        format!("{seconds}"),
        "--ready".to_owned(),
        ready.to_owned(),
    ];
    if recenter {
        v.push("--recenter".to_owned());
    }
    v
}

/// The Windows path of a host file under an external Z: drive (Z: is the macOS root).
fn wine_path_of(host: &Path) -> String {
    format!("Z:{}", host.display().to_string().replace('/', "\\"))
}

fn reason_name(r: Reason) -> String {
    match r {
        Reason::Timeout => "timeout",
        Reason::Escape => "escape",
        Reason::Closed => "closed",
    }
    .into()
}

fn find_probe(explicit: Option<&Path>) -> Result<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    if let Some(p) = std::env::var_os("KADEH_PROBE") {
        candidates.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("kadeh-probe.exe"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        for profile in ["release", "debug"] {
            candidates.push(cwd.join("target/x86_64-pc-windows-gnu").join(profile).join("kadeh-probe.exe"));
        }
    }
    match candidates.into_iter().find(|c| c.is_file()) {
        Some(found) => std::fs::canonicalize(&found).with_context(|| format!("resolving {}", found.display())),
        None => bail!(
            "kadeh-probe.exe not found (looked at --probe, $KADEH_PROBE, next to kadeh and under target/x86_64-pc-windows-gnu)\n\
             hint: cargo build -p kadeh-probe --target x86_64-pc-windows-gnu"
        ),
    }
}

/// Poll for the ready file, failing early if the probe has already exited.
async fn wait_for_ready(app: &App, runner: &mut Runner, path: &Path) -> Result<Ready> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut polls: u32 = 0;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(ready) = serde_json::from_str::<Ready>(&text)
        {
            return Ok(ready);
        }
        polls += 1;
        if polls.is_multiple_of(200) {
            check_alive(app, runner, "before it opened its window").await?;
        }
        if Instant::now() > deadline {
            bail!("the probe did not open its window within 60 s (see {})", describe_log(runner));
        }
        // 1 ms: the clock offset estimate is only as good as this poll.
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Poll for the finished capture: a file that parses, meta line included.
async fn wait_for_capture(app: &App, runner: &mut Runner, path: &Path, seconds: f64) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds + 30.0);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && probe_format::parse(&text).is_ok()
        {
            return Ok(text);
        }
        check_alive(app, runner, "without writing its capture").await?;
        if Instant::now() > deadline {
            bail!("no capture at {} after {seconds:.0} s (see {})", path.display(), describe_log(runner));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn check_alive(app: &App, runner: &mut Runner, when: &str) -> Result<()> {
    match runner {
        Runner::Kadeh { id } => {
            let reply = app.call(Request::ProcessInfo { id: *id }).await?;
            let Reply::Process(info) = reply else { return Err(unexpected(&reply)) };
            match info.state {
                ProcessState::Exited { .. } | ProcessState::Killed | ProcessState::FailedToStart { .. } => {
                    bail!("the probe (process {id}) ended {when}: {}", describe_state(&info.state))
                }
                _ => Ok(()),
            }
        }
        Runner::External { child, .. } => match child.try_wait()? {
            Some(status) => bail!("the probe command exited {when}: {status}"),
            None => Ok(()),
        },
    }
}

fn describe_state(state: &ProcessState) -> String {
    match state {
        ProcessState::Exited { code: Some(c), .. } => format!("exit code {c}"),
        ProcessState::Exited { signal: Some(s), .. } => format!("signal {s}"),
        ProcessState::Exited { .. } => "exited".into(),
        ProcessState::Killed => "killed".into(),
        ProcessState::FailedToStart { error } => format!("failed to start: {error}"),
        ProcessState::Starting => "starting".into(),
        ProcessState::Running => "running".into(),
    }
}

fn describe_log(runner: &Runner) -> String {
    match runner {
        Runner::Kadeh { id } => format!("`kadeh logs {id}`"),
        Runner::External { log, .. } => log.display().to_string(),
    }
}

/// Reap an external probe after its capture is read. A kadeh process keeps its own lifecycle.
fn finish_runner(runner: Runner) {
    if let Runner::External { mut child, .. } = runner {
        let _ = child.wait();
    }
}

/// Post every planned step at its scheduled time. Returns what was sent, each stamped with
/// the mach time it was posted.
fn post_schedule(motions: &[Motion], start: cg::Point, base_ns: i64) -> Vec<Motion> {
    let mut sent = Vec::with_capacity(motions.len());
    let mut pos = start;
    for m in motions {
        wait_until(base_ns + m.t_ns);
        pos.x += m.dx;
        pos.y += m.dy;
        let t_ns = clock::now_ns();
        cg::post_move(pos, m.dx, m.dy);
        sent.push(Motion { t_ns, dx: m.dx, dy: m.dy, segment: m.segment, slow: m.slow });
    }
    sent
}

/// Sleep until `target_ns` on the mach clock: a coarse sleep, then a spin for the last 2 ms.
fn wait_until(target_ns: i64) {
    loop {
        let now = clock::now_ns();
        if now >= target_ns {
            return;
        }
        let remaining = target_ns - now;
        if remaining > 2_000_000 {
            std::thread::sleep(Duration::from_nanos((remaining - 1_000_000) as u64));
        } else {
            std::hint::spin_loop();
        }
    }
}

fn signal_stats(sent: &[Motion], recv: &[Received], segments: &[SegmentWindow], offset_ns: i64) -> Stats {
    analysis::analyse(&Input {
        sent,
        received: recv,
        segments,
        offset_ns,
        bin_ns: BIN_NS,
        max_lag_ns: MAX_LAG_NS,
        attribution_tail_ns: ATTRIBUTION_TAIL_NS,
    })
}

fn physical_summary(values: &[hid::DeviceValue], probe_seconds: f64) -> PhysicalSummary {
    let counts_x: f64 = values.iter().filter(|v| v.x_axis).map(|v| v.value.abs() as f64).sum();
    let counts_y: f64 = values.iter().filter(|v| !v.x_axis).map(|v| v.value.abs() as f64).sum();
    PhysicalSummary {
        device_values: values.len(),
        counts_x,
        counts_y,
        values_per_s: if probe_seconds > 0.0 { values.len() as f64 / probe_seconds } else { 0.0 },
        note: "device counts, not points".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wine_path_maps_host_root_to_z() {
        assert_eq!(wine_path_of(Path::new("/private/tmp/x/probe.ndjson")), "Z:\\private\\tmp\\x\\probe.ndjson");
    }

    #[test]
    fn probe_args_carry_flags_in_order() {
        let a = probe_args("C:\\p\\o.ndjson", 3.5, true, "C:\\p\\o.ready");
        assert_eq!(a, vec!["--out", "C:\\p\\o.ndjson", "--seconds", "3.5", "--ready", "C:\\p\\o.ready", "--recenter"]);
        let b = probe_args("o", 2.0, false, "r");
        assert!(!b.iter().any(|s| s == "--recenter"));
    }

    #[test]
    fn ready_file_parses() {
        let text = "{\"hwnd\":12,\"qpc_hz\":10000000,\"start\":500,\"client\":{\"x\":100,\"y\":100,\"w\":1280,\"h\":720}}";
        let r: Ready = serde_json::from_str(text).unwrap();
        assert_eq!(r.qpc_hz, 10_000_000);
        assert_eq!(r.client.w, 1280);
    }
}
