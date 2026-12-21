# Graphics backends: handoff

Status (2026-12-21, update): committed (3b5378a, `feat: add graphics backend components and kadeh
graphics`); `graphics::prepare` restores from `base_runtime_name` and compiles; clippy (config.rs
derives) is fixed (a0c63b3). The `kadeh graphics test --all` matrix is PARKED by the user's
priority change (Steam + CS2 first); no FPS numbers exist yet.

Most important finding: GPTK 3.0's D3DMetal does NOT work on upstream wine-devel 11.23 as imported.
Every GPTK PE DLL (dxgi, d3d10, d3d11, d3d12, atidxx64, nvapi64) imports `ntdll.__wine_unix_call`
(Wine 7.x ABI; check: `x86_64-w64-mingw32-objdump -p <dll> | grep __wine_unix_call`). The 11.23
ntdll exports only `__wine_unix_call_dispatcher`, so any process that loads D3D aborts with
"Call from ... to unimplemented function ntdll.dll.__wine_unix_call, aborting" (seen in Steam's
steamwebhelper). This also explains the earlier `d3d11.dll failed to initialize`. Options: a shim
export `__wine_unix_call(h, code, args) { return __wine_unix_call_dispatcher(h, code, args); }`
(patched ntdll, or an import-table redirect to a small kadeh DLL), then check that the GPTK unix .so
files still load on 11.23; or use DXMT/DXVK for CS2 DX11; or CS2 `-vulkan` on MoltenVK. Note also
that a bottle cloned from the `-d3dmetal` template has the GPTK DLLs in system32 until the next
launch with another backend restores them.

Earlier status: partially done. Code is written for components, per-bottle keys, launch wiring,
the test runner and the CLI. Live testing has started but has NOT passed for any backend.
Nothing is committed. Other agents' work (config system, mouse probe, `kadeh-input`,
`kadeh-probe`) is in the same tree; do not revert it.

## 1. Goal

Every graphics backend selectable per bottle and testable one by one, for CS2 first:

- wined3d (built in), D3DMetal (GPTK), DXMT v0.81, DXVK 3.2.1, DXVK-macOS 1.10.3,
  vkd3d-proton 3.2 (D3D12), Vulkan drivers: MoltenVK bundled in the runtime, MoltenVK 1.4.2,
  KosmicKrisp (local build only).
- `kadeh graphics list|install|remove|test` with a comparison table and `--json`.
- Probe exe `kadeh-gfxprobe.exe` (D3D11, D3D12, Vulkan), run in the bottle, prints one JSON line.

## 2. Design decisions and why

### 2.1 Component store
- Location: `<KADEH_HOME>/components/<name>/<version>/`, marker `kadeh-component.toml`
  (name, version, source URL or `local:<dir>`, sha256 or `none`, installed_at).
- Install = download (curl) into `cache/components/<name>-<ver>/`, check sha256
  (`/usr/bin/shasum -a 256`) against the digest pinned in `components::CATALOG`, extract
  (`tar -xzf` / `tar --zstd -xf` / `tar -xf`), strip a single top-level directory, rename
  into place. A version that is already installed is refused.
- No published digest (dxvk-macos) => the computed sha256 is recorded and reported.
- KosmicKrisp has no public download (only GitHub Actions artifacts, which need auth), so it
  is installed with `--from <dir>`.
- Reason for CLI-local (no service) execution: no new protocol requests were added (the
  shared `kadeh-proto` Request enum is untouched except the new enum types). The service
  is not involved in `graphics` commands. Tradeoff: `graphics test` drives the bottle's
  prefix directly, so stop the bottle's programs first.

### 2.2 Per-bottle keys
`BottleConfig` gained, with serde defaults (old bottle.toml files load):
- `graphics`: `wined3d | d3dmetal | dxvk | dxmt | dxvk-macos` (old values unchanged).
- `dx12`: `runtime` (default; the runtime's own d3d12.dll, D3DMetal in a `-d3dmetal`
  runtime, Wine's own otherwise) | `d3dmetal` (requires a `-d3dmetal` runtime) |
  `vkd3d-proton`.
- `vulkan`: `moltenvk-bundled` (default; `VK_DRIVER_FILES` = runtime's
  `share/vulkan/icd.d/MoltenVK_icd.json`) | `moltenvk` (component) | `kosmickrisp` (component).
- Spelled in `bottle set` via `bottle.rs::apply_key`, completion in `complete.rs`
  (`KEYS`, `values_for`), `bottle info` shows them.
- The brief's `vkd3d` (standalone WineHQ vkd3d) is NOT implemented. Wine's own d3d12 is
  covered by `dx12=runtime`.

### 2.3 How a launch applies a backend (`graphics::prepare`, called from `launch::plan_with_config`)
1. Restore every managed DLL (`MANAGED_DLLS`: d3d8, d3d9, d3d10, d3d10_1, d3d10core, d3d11,
   d3d12, d3d12core, dxgi, nvapi64, nvngx, winemetal) in system32 and syswow64 from the
   BASE runtime's template prefix (clonefile), or delete it if the template has none. This
   makes switches clean (see memory `prefix-dll-state`).
2. Copy the component's PE DLLs (APFS clone, `util::clone_tree`) into system32/syswow64
   per `Recipe.dll_dirs`:
   - dxmt: `x86_64-windows`->system32, `i386-windows`->syswow64; unix `x86_64-unix`.
   - dxvk: `x64`->system32, `x32`->syswow64.
   - dxvk-macos: same layout as dxvk.
   - vkd3d-proton: `x64`->system32, `x86`->syswow64.
3. Unix side (DXMT only): build a runtime overlay at
   `<KADEH_HOME>/overlays/<base runtime>/<component-version>/` = clone of the runtime
   (`util::clone_contents`) plus component `x86_64-unix/*` copied into
   `lib/wine/x86_64-unix/`. Stamp file `kadeh-overlay.stamp` (key + runtime binary mtime);
   rebuilt when stale. The overlay is the launch runtime (`Runtime.name` = `<rt>+<key>`).
   This follows the brief ("cloned runtime overlay like D3DMetal").
4. DLL overrides: `WINEDLLOVERRIDES` gets each recipe's entry first, the bottle's own
   `dll_overrides` last (the bottle wins). Entries: dxmt `d3d10core,d3d11,dxgi=n,b`; dxvk
   `d3d8,d3d9,d3d10core,d3d11,dxgi=n,b`; dxvk-macos adds `d3d10,d3d10_1`; vkd3d-proton
   `d3d12,d3d12core=n,b`.
5. Vulkan ICD: `VK_DRIVER_FILES` = the chosen ICD json (see 2.4).

Sandbox: `sandbox.rs` gained a read-only rule for `paths.components()` (ICD json and dylib
live there, and KADEH_HOME defaults under /Users which the profile denies). The overlay is
under the runtime path logic, so it is readable already.

### 2.4 Vulkan ICD selection (verified facts, see memory `vulkan-loader-icd`)
- winevulkan.so links only ntdll and win32u. It dlopens `libvulkan.1.dylib` at run time.
  The runtime `lib/` bundles `libvulkan.1.dylib` (loader 1.4.350), `libMoltenVK.dylib`
  and `share/vulkan/icd.d/MoltenVK_icd.json`.
- The loader picks ICDs from `VK_DRIVER_FILES`. Measured in the first live run:
  MoltenVK 1.4.0 (bundled, a 1.4.0 runtime build) on "Apple M3", Vulkan 1.4.323, 145
  extensions including VK_KHR_portability_subset, VK_EXT_robustness2, descriptor indexing
  family, VK_KHR_push_descriptor.

## 3. Files

Created:
- `crates/kadeh-core/src/components.rs`: CATALOG (dxmt 0.81, dxvk 3.2.1, dxvk-macos 1.10.3,
  vkd3d-proton 3.2, moltenvk 1.4.2, kosmickrisp local), install/list/find/remove, download,
  sha256 check, extract, strip_single_top_dir, marker. Unit tests.
- `crates/kadeh-core/src/graphics.rs`: Recipe table (DXMT, DXVK, DXVK_MACOS, VKD3D_PROTON),
  `prepare`, `restore_managed`, `copy_dlls`, `overlay`, `component_file`,
  `base_runtime_name`, `uses_component`, `remove_component` (refuses while a bottle uses the
  component). Unit tests.
- `crates/kadeh-core/src/gfxtest.rs`: `Case`/`CASES` (13 combinations, labels like
  `dxmt-d3d11`, `vulkan-kosmickrisp`), `run` (sequential, restores the saved backend state
  at the end via `restore_saved`), `attempt` (in-memory config override, runtime choice:
  `-d3dmetal` variant only for D3DMetal cases, base runtime otherwise), `ProbeReport`
  parse of the last `{...}` stdout line, `Outcome` (serde), `default_probe`
  (`$KADEH_GFXPROBE` or next to `kadeh`). Session dir `sessions/gfxtest-<pid>-<i>` keeps
  `probe.stdout`, `probe.stderr`, sandbox.sb.
- `crates/kadeh-cli/src/cmd/graphics.rs`: list / install / remove / test, results table,
  JSON output, `shorten`.
- `crates/kadeh-gfxprobe/` (other agent, finished): `main.rs`, `cli.rs`, `report.rs`,
  `stats.rs`, `scene.rs`, `bench.rs`, `emit.rs`, `win.rs`, `shaders.rs`, `d3d11.rs`,
  `d3d12.rs`, `vulkan.rs`, `Cargo.toml` (windows 0.101, ash 0.38, naga 31 for WGSL->SPIR-V).
  Build: `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=/opt/homebrew/bin/x86_64-w64-mingw32-gcc
  cargo build -p kadeh-gfxprobe --target x86_64-pc-windows-gnu --release`
  -> `target/x86_64-pc-windows-gnu/release/kadeh-gfxprobe.exe`. 22 unit tests pass.
  Output contract: one JSON line `{api, ok, error, adapter, feature_level, vk_api_version,
  present_mode, frames, seconds, avg_fps, frame_ms_p50, frame_ms_p99, frame_ms_max}`; exit 0
  ok / 1 failed / 2 bad args. Watchdog exits at `--seconds + 60`. Not yet run inside Wine
  successfully (see section 5).

Changed (additive unless noted):
- `crates/kadeh-proto/src/lib.rs`: `Graphics` gained `Dxmt`, `DxvkMacos` (serde
  `dxvk-macos`); new enums `Dx12` (`runtime`, `d3dmetal`, `vkd3d-proton`) and
  `VulkanDriver` (`moltenvk-bundled`, `moltenvk`, `kosmickrisp`); `BottleConfig` gained
  `dx12`, `vulkan` (Default impl set). No Request/Reply changes.
- `crates/kadeh-core/src/lib.rs`: `pub mod components; pub mod gfxtest; pub mod graphics;`
- `crates/kadeh-core/src/paths.rs`: `components()` and `overlays()` accessors.
- `crates/kadeh-core/src/launch.rs`: `plan` now wraps `plan_with_config(cfg: &BottleConfig)`.
  Graphics checks (D3DMetal, dx12=d3dmetal) replace the old "dxvk not supported" error. Calls
  `graphics::prepare` after the prefix check; uses the overlay runtime when returned; merges
  overrides and `VK_DRIVER_FILES`.
- `crates/kadeh-core/src/bottle.rs`: `apply_key` handles `dx12` and `vulkan`; unknown-key hint.
- `crates/kadeh-core/src/sandbox.rs`: read rule for components dir (ancestors and allow).
- `crates/kadeh-core/src/runtime.rs`: `remove` also removes `overlays/<name>`; two
  collapsible-if clippy fixes (`default_name`, `remove`).
- `crates/kadeh-cli/src/cli.rs`: `Command::Graphics(GraphicsCmd)`, `GraphicsCmd`,
  `GraphicsInstallArgs`, `GraphicsTestArgs` (`--backend` repeatable, `--all`, `--seconds`,
  `--probe`, `--hud`).
- `crates/kadeh-cli/src/main.rs`: dispatch `Command::Graphics` (sync, like config).
- `crates/kadeh-cli/src/cmd/mod.rs`: `pub mod graphics;`
- `crates/kadeh-cli/src/cmd/bottle.rs`: `graphics_name` for new variants, `dx12_name`,
  `vulkan_name`, dx12/vulkan rows in `bottle info`.
- `crates/kadeh-cli/src/complete.rs`: keys `dx12=`, `vulkan=`; values for graphics/dx12/
  vulkan; `component_names`, `GraphicsCase` completer; test updated for new values.
- `Cargo.toml` (root): member `crates/kadeh-gfxprobe` added (other agents' members kept).
- `crates/kadeh-gfxprobe/Cargo.toml`, `src/main.rs`: created as stub, then replaced by probe agent.

## 4. Backends: where files go, verification, results

Downloaded archives (all in `/private/tmp/claude-501/s/103961178805/scratchpad/dl/`):
- `dxmt/dxmt-v0.81.tar.gz` (sha256 476e59ec..., verified against gh digest)
- `dxvk/dxvk-3.2.1.tar.gz` (18798917..., verified)
- `dxvkmacos/dxvk-v1.10.3.tar.gz` (no digest; computed 5644f5c0...)
- `vkd3d/vkd3d-proton-3.2.tar.zst` (48c7bec7..., verified)
- `moltenvk/MoltenVK-macos.tar` (f95765a6..., verified)
- `kosmickrisp/arm64/` (from `gh run download 41408932567`, artifact `kosmickrisp-arm64`:
  `kosmickrisp_mesa_icd.json` + `libvulkan_kosmickrisp.dylib`)
Extracted copies sit in the `*/x` subdirectories.

Installed into the test home `/private/tmp/claude-501/s/103961178805/scratchpad/core-e2e/components/`:
dxmt/0.81, dxvk/3.2.1, dxvk-macos/1.10.3, vkd3d-proton/3.2, moltenvk/1.4.2,
kosmickrisp/local (all installed OK via `kadeh --home <K> graphics install ...`).

Per backend:
- wined3d: nothing placed; runs the base runtime. Live: the first case FAILED
  (`D3D11CreateDeviceAndSwapChain 0x80004005`) but that run was really the d3dmetal
  config (see section 5). A clean wined3d run has NOT been verified.
- D3DMetal (GPTK): runtime `wine-devel-11.23-d3dmetal` (existing). Live: `d3d11.dll failed to
  initialize` when the probe ran in the cs2 bottle (cause: template mismatch, see 5.1).
- DXMT: DLLs in system32 (`x86_64-windows`) + winemetal.so in overlay. `winemetal.so`
  deps: `@rpath/winemetal.so`, `@rpath/winemac.so`, `@rpath/ntdll.so` (Wine's own) and
  Metal/MetalFX frameworks. Not yet run live.
- DXVK 3.2.1: x64/x32 DLLs, Wine >= 10 per README. Not yet run live.
- DXVK-macOS 1.10.3: DX10/11 only, MoltenVK 1.1+. Not yet run live.
- vkd3d-proton 3.2: needs Vulkan 1.3, 1M UpdateAfterBind descriptors, VK_EXT_robustness2,
  VK_KHR_push_descriptor, samplerMirrorClampToEdge, shaderDrawParameters. MoltenVK 1.4.0 in
  the runtime reports robustness2 and push_descriptor (see 2.4). Not yet run live.
- MoltenVK bundled (1.4.0 runtime build): loads and enumerates the M3. Verified by the
  probe run's stderr (MoltenVK version 1.4.0, Vulkan 1.4.323).
- MoltenVK 1.4.2 component: json `MoltenVK/dynamic/dylib/macOS/MoltenVK_icd.json`
  (library_path `./libMoltenVK.dylib`). Not yet run live.
- KosmicKrisp: `kosmickrisp_mesa_icd.json` (library_path `./libvulkan_kosmickrisp.dylib`,
  api 1.4.366). Not yet run live. Note: the KosmicKrisp ICD is built against its own
  loader expectations; loader 1.4.350 is the bundled one.

No measured FPS or p99 numbers exist yet.

## 5. Half-done, known bugs, open questions

5.1 Template source (FIXED in the last edit, NOT yet compiled): `graphics::prepare` used
   `template_prefix(rt.name)`. For a `-d3dmetal` runtime that template holds GPTK's
   `d3d11.dll` etc., so the restore put D3DMetal copies into system32 and the probe failed
   with `d3d11.dll failed to initialize, aborting` (status 80000100). Fix: `prepare` now
   takes the template from `base_runtime_name(&rt.name)` (strips `+overlay` and
   `-d3dmetal`). The bottle's current system32/d3d11.dll (sha 05fa6f70...) is still the
   D3DMetal copy and must be restored by the next launch or
   `kadeh --home K bottle reset cs2`. Verify `shasum system32/d3d11.dll` equals the
   base template hash (58196f57...) afterwards.
5.2 A `graphics test` run restores the saved backend state at the end via `restore_saved`.
   If the run is interrupted, the prefix keeps the last case's DLLs until the next launch.
5.3 `graphics test` runs in-process. It does not stop the service or the bottle's wine
   processes. The bottle must not run in parallel.
5.4 Prefix DLL state can be changed while a process of the same bottle is running (the
   service does not know). No locking.
5.5 KosmicKrisp only via `--from`; the artifact download needs gh auth. Not a public URL.
5.6 `graphics=dxmt` and others: the bottle runtime should be the base runtime, not the
   `-d3dmetal` one, otherwise GPTK's DLLs are in the builtin path. `gfxtest::attempt`
   already picks the base runtime for non-D3DMetal cases, but a normal `kadeh run` uses the
   bottle's configured runtime. Recommend `kadeh bottle set cs2 runtime=wine-devel-11.23`
   when testing DXMT/DXVK via `kadeh run`.
5.7 Vulkan `VK_DRIVER_FILES` is always set (default MoltenVK bundled json) when the
   runtime has it. Not verified that this does not change wined3d behaviour.
5.8 Probe stderr shows only MoltenVK's startup log; probe-level errors are only in the
   JSON line. The probe is run with the bottle's WINEDEBUG; for diagnosis use
   `kadeh run --debug graphics`.
5.9 `kadeh graphics test` exit code is 0 even when cases fail (table is the result).
5.10 Clippy: `config.rs` (`impl Default` can be derived, lines 115 and 200) fails `-D warnings`.
   That is the config agent's file. Not fixed.
5.11 `Cargo.toml` root: `kadeh-input` is reported as an unused workspace dependency
   (other agent).
5.12 Dry-run `kadeh debug plan` also restores DLLs in the prefix (plan has side effects).

## 6. Downloaded archives and cleanup
- Scratch archives: `scratchpad/dl/` (about 300 MB total). Delete once components are
  confirmed installed.
- Test home: `scratchpad/core-e2e/` (components, overlays, sessions `gfxtest-*`).
- Probe build output: `target/x86_64-pc-windows-gnu/`.

## 7. Trust notes (third-party builds)
- DXMT (3Shain/dxmt v0.81): official GitHub release, published sha256 verified.
- DXVK (doitsujin v3.2.1): official, sha256 verified. Upstream README warns that DLL
  replacement in online multiplayer games may count as cheating (CS2 VAC risk: use at own
  risk; this is an open question for the user).
- DXVK-macOS (Gcenx v1.10.3): third-party fork, no digest published, the release page warns
  not to use the `dxvk-async` variant (ban risk). Only the plain `dxvk-v1.10.3.tar.gz` is
  used.
- vkd3d-proton 3.2: official, sha256 verified.
- MoltenVK 1.4.2: official KhronosGroup, sha256 verified.
- KosmicKrisp: no release. CI artifacts from `shadexternals/mesa-kosmickrisp` (builds Mesa
  KosmicKrisp and the Vulkan loader; "Build success" on main, head 89621426). Unsigned,
  no checksum, third-party account. Rebuild from upstream Mesa before relying on it. Also
  seen: candidate `zef334/kosmickrisp-dxvk` (DXVK under an external Wine), not investigated.
- The Wine build itself: Gcenx wine-devel 11.23 (third-party build of upstream Wine).

## 8. Recommendation for CS2 (provisional, not measured)
CS2 is a DX11 game on Windows with a `-vulkan` option. On this Mac the only backend with
measured results so far is D3DMetal (the existing path, the cs2 profile). Until the
matrix runs, keep `graphics=d3dmetal` for DX11. The Vulkan path (`-vulkan` with
MoltenVK bundled) is worth testing once the probe passes the Vulkan case, since it avoids
the D3D translation layer. Measure with `kadeh graphics test cs2 --all` (after stopping
CS2) and compare avg FPS and p99 across d3dmetal-d3d11 and vulkan-moltenvk-bundled.

## 9. Next steps, in order
1. Verify `crates/kadeh-core` and the workspace compile after the last `graphics.rs` edit:
   `cargo build --workspace`, `cargo test -p kadeh-core -p kadeh-cli -p kadeh-proto`.
   Note: `base_runtime_name` was added after the last successful build; it has not been
   compiled yet.
2. Reset the cs2 test prefix DLLs: run any `graphics test` case, or re-run
   `kadeh run` (the bottle's own config restores the template DLLs). Check the d3d11 hash.
3. Run the probe for wined3d (`kadeh graphics test cs2 --backend wined3d-d3d11 --probe
   <exe> --seconds 6`), then `--backend d3dmetal-d3d11` (the baseline), then one by one:
   dxmt-d3d11, dxvk-d3d11, dxvk-macos-d3d11, then the D3D12 cases, then the Vulkan cases.
   For failures read `sessions/gfxtest-*/probe.stdout|stderr` and `kadeh run --debug graphics`.
4. Fix probe-side issues found in step 3 (the probe was never run under Wine).
5. Measure FPS and p99 for every working case. Record numbers in memory.
6. Run `cargo clippy --workspace --all-targets -- -D warnings` (config.rs lints need the
   config agent).
7. Commit only when the user asks.

## 10. Process notes
- At the time of writing, a `kadeh service run` from `/Users/hasircioglu/.cargo/bin/kadeh`
  and one from `target/debug/kadeh` (pids 8269, 10727, both ppid 1) were killed by mistake
  during cleanup. One is possibly the user's LaunchAgent service (see memory `launchd-install`).
  Restart with `kadeh service start` if the user's service is not running.
- External wineserver and winedevice processes were not ours and are untouched.
