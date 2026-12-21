# Handoff: mouse path measurement (kadeh-probe, kadeh debug input)

Status (2026-12-21, update): PARKED by the user's priority change (Steam + CS2 first). The workspace compiles, tests and clippy pass, and this work is committed (e1a7364, `feat: add kadeh debug input mouse probe`). The `Msg` record is finished: the probe now records WM_ACTIVATE (x = wParam), WM_SETFOCUS, WM_KILLFOCUS, WM_MOUSEACTIVATE, WM_LBUTTONDOWN/UP and counts them in `meta.msg_events`. No live run was done after that, so there are still no loss numbers.

Next when resumed: activate the Wine window before posting. `osascript -e 'tell application "System Events" to set frontmost of (first process whose unix id is <wine pid>) to true'` worked for Steam's Wine window (Accessibility is granted to the terminal); use the pid of the process that owns the probe window. Then read the `msg` lines to confirm WM_ACTIVATE. Remember the bottle must not use the GPTK D3DMetal runtime (see the graphics handoff, `__wine_unix_call`); the probe does not load D3D, so it is not affected.

The text below is the earlier state; "Build status" is now resolved.

Earlier status: partially working. The probe builds and runs in the cs2 bottle. The analysis is unit-tested. The synthetic test runs end to end, but the probe does not yet receive the synthetic moves, so no loss numbers exist yet.

## Goal

Measure, with numbers, how much mouse motion Wine (kadeh bottle, and an external Wine as baseline) loses or delays, before and after patching winemac.drv. Known cause from the Wine 11.23 source (memory note winemac-mouse-path): absolute moves are sent as floor() of the cursor point, and every SetCursorPos discards pending moves.

Required outputs: total sent vs received per axis (loss %), events per second, zero-motion ratio during slow movement, latency p50/p95/p99, largest gaps, quantization histogram. Text table and `--json`.

## Design decisions and why

- Probe is a Windows x86_64 exe (`kadeh-probe.exe`). It registers raw mouse input (RIDEV_INPUTSINK), hides and clips the cursor, optionally recenters with SetCursorPos (`--recenter`), and records WM_INPUT (lLastX/lLastY, usFlags), WM_MOUSEMOVE and warps with QueryPerformanceCounter ticks. Events go into a preallocated Vec (1<<20 entries, about 24 MB). Nothing is written until exit, so the hot loop does no I/O and no allocation.
- Capture format is NDJSON with a meta line at the end (kadeh-probe/src/format.rs). It is shared by the probe and the Mac side, so both use the same serde types.
- The probe is run through the normal service path: `kadeh run <bottle> <host path to exe>`. The service copies host paths to `C:\kadeh-imports\` (launch.rs `resolve_program`). The capture and ready file go to `<prefix>/drive_c/kadeh-probe/probe-<stamp>.{ndjson,ready}`.
- External baseline: `--external "<launcher> --bottle cs2"`. The probe is passed as a `Z:\...` path and writes to a host directory under KADEH_HOME (Z: is the macOS root in an external Wine). The external Wine bottle is never written to. NOT TESTED YET.
- Synthetic mode posts CGEvent mouse moves (CGEventCreateMouseEvent with a fractional location, delta fields rounded) to the HID event tap. Physical mode reads IOHIDManager values (relative X/Y, usage page 0x01 usages 0x30/0x31) on a thread with its own run loop.
- Clock: the probe's QPC epoch differs from mach_absolute_time by about 36,142,590 ms (about 10 h). The offset is estimated from the moment the ready file appears (QPC start stamp minus mach time observed, polled every 1 ms). Two fresh runs agreed to 2 ms (36142591 and 36142589 ms). The offset can also be given with `--offset-ms`. Cross-correlation lag (bins of 1 ms, lags up to 500 ms) gives the bulk delay. Cumulative latency (time until received cumulative |dx| reaches sent cumulative |dx|) gives percentiles. Loss is 1 - sum|recv|/sum|sent| per axis; the signed sums are also reported.
- Synthetic suite (kadeh-input/src/plan.rs, deterministic): fixed steps 0.25, 0.5, 1, 3 pt, each out and back for about 100 pt, twice; a ramp 0 to 0.5 pt; 40 bursts of 1 pt with LCG pauses. 1 kHz, 400 ms pauses between segments. Total 10.69 s. Received samples are attributed to a segment by time with a 200 ms tail.
- Rules followed: no commits; shared files (Cargo.toml, cli.rs, cmd/mod.rs, cmd/debug.rs) got small additive edits only; reads and edits via Read/Edit/Write (except one `find` listing of the tree and a few `ps`/`lsappinfo` checks run through Bash).

## Files

Created:
- `.cargo/config.toml`: `[target.x86_64-pc-windows-gnu] linker = "/opt/homebrew/bin/x86_64-w64-mingw32-gcc"`.
- `crates/kadeh-probe/Cargo.toml`: lib + bin `kadeh-probe`, deps serde, serde_json, thiserror.
- `crates/kadeh-probe/src/lib.rs`: exports `args` and `format`.
- `crates/kadeh-probe/src/args.rs`: `ProbeArgs {out, ready, seconds, recenter, width, height}`, `parse()`, tests (4 pass).
- `crates/kadeh-probe/src/format.rs`: `Record {Raw, Move, Warp, Msg}` (in memory), `Meta` (version, qpc_hz, start, end, recenter, client, raw/move/warp/msg events, dropped, reason), `Reason {Timeout, Escape, Closed}`, `Line` (serde tag "type"), `write()`, `parse()` returning `Capture {meta, events}`, `MOUSE_MOVE_ABSOLUTE`. Tests: 4 pass (before the Msg change).
- `crates/kadeh-probe/src/main.rs`: `#[cfg(windows)] mod win`; stub on other hosts.
- `crates/kadeh-probe/src/win.rs`: Windows code. Hand-declared FFI (user32, kernel32), popup window at (100,100) of width x height, raw input registration, ClipCursor and ShowCursor(0), ready file (tmp then rename) with `{hwnd, qpc_hz, start, client}`, loop with MsgWaitForMultipleObjects(1 ms), recenter at 1 kHz (`next_warp`), window proc records Raw/Move, Esc or WM_CLOSE ends, output written at exit.
- `crates/kadeh-input/Cargo.toml`, `src/lib.rs`.
- `crates/kadeh-input/src/analysis.rs`: `Motion`, `Received`, `SegmentWindow`, `Input`, `Stats` (x/y AxisStats, zero_motion, latency_x, xcorr_lag_ms/peak, largest_gaps, quantization, per-segment), `analyse()`, `raw_deltas()` (absolute raw reports are diffed, warps reset), `move_deltas()`, `percentile()`. Tests: 17 pass (before the Msg change).
- `crates/kadeh-input/src/plan.rs`: `synthetic()` returns `Plan {motions, segments, duration_ns}`. Tests: 6 pass.
- `crates/kadeh-input/src/clock.rs`: `qpc_to_ns`, and on macOS `now_ns()` and `ticks_to_ns()` via mach_absolute_time and mach_timebase_info. Tests: 2 pass.
- `crates/kadeh-input/src/report.rs`: `Report`, `ProbeSummary`, `SignalReport`, `PhysicalSummary`, `to_text()`. Tests: 2 pass.
- `crates/kadeh-input/src/cg.rs` (macOS): `Point`, `post_access_granted()`, `request_post_access()`, `cursor_position()`, `warp()`, `post_move()`, `click()`, `post_mouse()`.
- `crates/kadeh-input/src/hid.rs` (macOS): `DeviceValue`, `InputMonitoring`, `HidError` (NotPermitted = 0xE00002E2), `input_monitoring()`, `Capture::start()/finish()`.
- `crates/kadeh-cli/src/cmd/input.rs`: the command body (about 400 lines). Flow: preflight, start HID, start probe (kadeh run or external child), wait for ready file (1 ms poll), offset estimate, warp and click, post schedule (`post_schedule`, `wait_until`), wait for capture, analyse raw and move signals, write `report.json` to `<KADEH_HOME>/input/<stamp>/`, print text or JSON.
- `docs/handoff/input-probe.md`: this file.

Changed (additive):
- `Cargo.toml` (workspace): members `crates/kadeh-probe`, `crates/kadeh-input`; workspace.dependencies `kadeh-probe`, `kadeh-input`. Another agent added `crates/kadeh-gfxprobe` to members; I did not touch that.
- `crates/kadeh-cli/Cargo.toml`: deps `kadeh-input`, `kadeh-probe`.
- `crates/kadeh-cli/src/cli.rs`: `DebugCmd::Input(InputArgs)`, `InputArgs` (bottle, --external, --mode, --recenter, --seconds, --probe, --offset-ms as Option<f64>), `InputModeArg {Synthetic, Physical}`.
- `crates/kadeh-cli/src/cmd/mod.rs`: `pub mod input;`.
- `crates/kadeh-cli/src/cmd/debug.rs`: `DebugCmd::Input(args) => input::run(app, args).await` and the import.

## Build status

`cargo build --workspace` DOES NOT COMPILE right now. The last successful full build was before the `Msg` record was added. The `Msg` change is unfinished:
1. `crates/kadeh-input/src/analysis.rs`, `raw_deltas()` and `move_deltas()`: `match` on `Record` has no `Record::Msg` arm (E0004). Fix: add `Record::Msg { .. } => {}`.
2. `crates/kadeh-probe/src/win.rs`, `push()`: `match rec` has no `Record::Msg` arm (E0004). Also the `Meta { .. }` literal in `write_capture()` lacks `msg_events` (E0063). `wnd_proc` does not yet push Msg records for WM_ACTIVATE (0x0006), WM_MOUSEACTIVATE (0x0021), WM_SETFOCUS (0x0007), WM_KILLFOCUS (0x0008), WM_LBUTTONDOWN (0x0201), WM_LBUTTONUP (0x0202). The Recorder needs a `msgs` counter.
3. `crates/kadeh-cli/src/cmd/input.rs`: not yet changed for msg counts (optional: a note listing window messages seen).
The probe crate (`cargo build -p kadeh-probe --target x86_64-pc-windows-gnu`) fails for the same reason.

Last known good: `cargo build --workspace` exit 0 and `kadeh` binary built, before the Msg edit. The `kadeh-core` unused `tracing` warning and the workspace unused-dependency warning are not mine (the second one is gone once kadeh-cli uses kadeh-input).

Other agents: a graphics agent added `Graphics::Dxmt`/`DxvkMacos`, which briefly broke `cmd/bottle.rs`; that was fixed by them. Not mine.

## What works (measured)

Commands use `export KADEH_HOME=/private/tmp/claude-501/s/103961178805/scratchpad/core-e2e` (the test home; its service was started by autostart and has since exited).

1. Probe builds for Windows: `cargo build -p kadeh-probe --target x86_64-pc-windows-gnu` (before the Msg change).
2. Probe runs in the cs2 bottle through the service:
   `kadeh run cs2 <repo>/target/x86_64-pc-windows-gnu/debug/kadeh-probe.exe --out 'C:\kadeh-probe\t1.ndjson' --ready 'C:\kadeh-probe\t1.ready' --seconds 3 --recenter`
   Output: `kadeh-probe: 4 raw, 42919 move, 42917 warp events in 3.00 s, 0 dropped, stopped by Timeout`, exit 0. This was before the 1 kHz recenter fix: the loop spun at about 14k turns per second because each SetCursorPos queues a WM_MOUSEMOVE.
3. Accessibility: `CGPreflightPostEventAccess()` returned true for this terminal. No prompt, and posting worked. Recorded as: posting needs Accessibility for the terminal app; this terminal has it.
4. Posted moves do move the cursor, and fractions are kept. Cursor check after a run: `cursor at (705.50, 460.00); the posted moves should leave it at x = 705.50`.
5. Warp check passed: after warping to the window centre the cursor is at that point (window coordinates are macOS points).
6. Clock offset from ready file, fresh runs: +36142591.140 ms and +36142589.230 ms.
7. Synthetic run, default duration: `probe 13.7 s`, sent 5219 events, 3283 points |dx| sum, net -34.50, suite length 10.69 s. Received: 0 raw, 1 move (the warp echo). Loss 100 % (because nothing arrived). Per-segment rows print correctly.
8. Physical device values during a synthetic run with the mouse untouched: 2978, 3530, counts x 648 to 2120, y 1693 to 2334 (about 217 to 270 values/s). Not explained yet. Input Monitoring is probably granted, since IOHIDManagerOpen succeeded, but this is not verified with `input_monitoring()`.
9. Unit tests: kadeh-input 25 pass, kadeh-probe 8 pass (both before the Msg change). `cargo test -p kadeh-cli` was not run.

## What failed or is blocked

- Synthetic moves do not reach the probe window. `lsappinfo front` during a run reports `Terminal` as frontmost, so the probe window never became active. The left click at the window centre (`cg::click`) did not activate it. Possible causes: the window is not key, so macOS does not route mouse-moved to it; Wine's ClipCursor or ShowCursor(0) changes how the cursor is treated (Wine may disassociate the mouse); the Wine app is not frontmost. The new `Msg` records were added to diagnose this and are not yet built.
- Physical mode and `--external` (external Wine) are not tested live.
- Input Monitoring state not verified by an explicit check (only inferred).

## How to build, test, run

- Tests: `cargo test -p kadeh-probe -p kadeh-input` (host). These passed before the Msg change.
- Probe: `cargo build -p kadeh-probe --target x86_64-pc-windows-gnu` (linker in .cargo/config.toml; mingw at /opt/homebrew/bin).
- Workspace: `cargo build --workspace` (currently failing, see above).
- Synthetic run: `KADEH_HOME=<home> ./target/debug/kadeh debug input cs2` (default duration 13.7 s). Output goes to `<home>/input/<stamp>/report.json` and the capture to `<home>/bottles/cs2/prefix/drive_c/kadeh-probe/probe-<stamp>.ndjson`.
- Physical: `kadeh debug input cs2 --mode physical --seconds 20` (move the mouse during the run; needs Input Monitoring).
- external Wine: `kadeh debug input --external "<launcher> --bottle cs2" --seconds 13` (untested). Note `bin` is a symlink to "external Wine-Hosted Application".
- Probe flags: `--out <path> [--seconds N] [--recenter] [--width W] [--height H] [--ready <path>]`.

## Known bugs and open questions

1. Synthetic delivery to the window (above). Top priority.
2. Physical HID values during synthetic runs are unexplained. Next: run `--mode physical` with nothing moved to get an idle baseline; check whether synthetic posts show up in IOHID (compare sums).
3. Clock: fresh estimates agree to about 2 ms, but an earlier run showed +36052233 ms; that run may have read a stale ready file (the naming bug, now fixed). Check the offset stability over several runs.
4. Latency: cumulative latency is biased upward by loss; xcorr needs variance in the signal (the suite has pauses, so OK).
5. `--external` splits the command on whitespace only (no quoting).
6. Probe `--recenter`: 1 kHz cadence fix is not yet verified live.
7. Raw-input path in Wine for posted events is unknown: if WM_INPUT never arrives for CGEvent moves, the measurement must use WM_MOUSEMOVE only, or injected input from another source.
8. Memory note writing is not complete (see the memory files listed below).

## Next steps, in order

1. Fix the Msg build errors (analysis.rs raw_deltas/move_deltas arms; win.rs push arm, Recorder counter, Meta msg_events, wnd_proc Msg pushes). Run `cargo build --workspace` and `cargo test -p kadeh-probe -p kadeh-input`.
2. Rebuild the probe for Windows. Run one synthetic test and read the msg records (`WM_ACTIVATE`, `WM_LBUTTONDOWN`, `WM_MOUSEACTIVATE`) to see whether the window ever becomes active.
3. Fix activation: try not clipping/hiding the cursor in synthetic mode (add a probe flag), try `SetForegroundWindow` after the click, or activate the Wine app some other way. Then confirm that WM_INPUT arrives for posted moves.
4. Get a physical idle baseline and a short physical run with the mouse moved by hand.
5. Run `--external` against an external Wine bottle (read-only; the probe writes to KADEH_HOME).
6. Run `cargo clippy --workspace --all-targets` and `cargo test -p kadeh-cli`.
7. Record the measured loss %, zero-motion ratio, latency and quantization for kadeh and the external Wine, then commit (only when asked).

## Permissions

- Accessibility: needed for CGEventPost. Granted for the terminal used here (no prompt seen).
- Input Monitoring: needed for IOHIDManagerOpen (returns kIOReturnNotPermitted 0xE00002E2 without it). The code prints a hint; not yet verified explicitly.

## Processes

At the end of this session no probe or `kadeh debug input` process was left running. Two `kadeh service run`/`watchdog` processes from `~/.cargo/bin` are running; they were not started by me, so I did not touch them.
