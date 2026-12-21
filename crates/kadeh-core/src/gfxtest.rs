//! `kadeh graphics test`: runs the graphics probe (`kadeh-gfxprobe.exe`) inside a bottle once
//! per backend combination and collects the JSON results.
//!
//! Each run goes through the same launch plan as `kadeh run`, with the bottle's settings
//! overridden in memory only (the saved `bottle.toml` is not changed). Runs are sequential.
//! Only one Wine prefix is used, so stop the bottle's own processes first.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use kadeh_proto::{DebugOptions, Dx12, Graphics, VulkanDriver};
use serde::{Deserialize, Serialize};

use crate::{bottle, graphics, launch, runtime, util, Error, Paths, Progress, Result};

/// The API the probe renders with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Api {
    D3d11,
    D3d12,
    Vulkan,
}

impl Api {
    pub fn arg(self) -> &'static str {
        match self {
            Api::D3d11 => "d3d11",
            Api::D3d12 => "d3d12",
            Api::Vulkan => "vulkan",
        }
    }
}

/// One backend combination to test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Case {
    pub label: &'static str,
    pub graphics: Graphics,
    pub dx12: Dx12,
    pub vulkan: VulkanDriver,
    pub api: Api,
}

/// Every combination `--all` runs.
pub const CASES: &[Case] = &[
    Case { label: "wined3d-d3d11", graphics: Graphics::Wined3d, dx12: Dx12::Runtime, vulkan: VulkanDriver::MoltenvkBundled, api: Api::D3d11 },
    Case { label: "d3dmetal-d3d11", graphics: Graphics::D3dmetal, dx12: Dx12::Runtime, vulkan: VulkanDriver::MoltenvkBundled, api: Api::D3d11 },
    Case { label: "dxmt-d3d11", graphics: Graphics::Dxmt, dx12: Dx12::Runtime, vulkan: VulkanDriver::MoltenvkBundled, api: Api::D3d11 },
    Case { label: "dxvk-d3d11", graphics: Graphics::Dxvk, dx12: Dx12::Runtime, vulkan: VulkanDriver::Moltenvk, api: Api::D3d11 },
    Case { label: "dxvk-kosmickrisp-d3d11", graphics: Graphics::Dxvk, dx12: Dx12::Runtime, vulkan: VulkanDriver::Kosmickrisp, api: Api::D3d11 },
    Case { label: "dxvk-macos-d3d11", graphics: Graphics::DxvkMacos, dx12: Dx12::Runtime, vulkan: VulkanDriver::Moltenvk, api: Api::D3d11 },
    Case { label: "d3dmetal-d3d12", graphics: Graphics::D3dmetal, dx12: Dx12::D3dmetal, vulkan: VulkanDriver::MoltenvkBundled, api: Api::D3d12 },
    Case { label: "builtin-d3d12", graphics: Graphics::Wined3d, dx12: Dx12::Runtime, vulkan: VulkanDriver::MoltenvkBundled, api: Api::D3d12 },
    Case { label: "vkd3d-proton-d3d12", graphics: Graphics::Wined3d, dx12: Dx12::VkD3dProton, vulkan: VulkanDriver::Moltenvk, api: Api::D3d12 },
    Case { label: "vkd3d-proton-kosmickrisp-d3d12", graphics: Graphics::Wined3d, dx12: Dx12::VkD3dProton, vulkan: VulkanDriver::Kosmickrisp, api: Api::D3d12 },
    Case { label: "vulkan-moltenvk-bundled", graphics: Graphics::Wined3d, dx12: Dx12::Runtime, vulkan: VulkanDriver::MoltenvkBundled, api: Api::Vulkan },
    Case { label: "vulkan-moltenvk", graphics: Graphics::Wined3d, dx12: Dx12::Runtime, vulkan: VulkanDriver::Moltenvk, api: Api::Vulkan },
    Case { label: "vulkan-kosmickrisp", graphics: Graphics::Wined3d, dx12: Dx12::Runtime, vulkan: VulkanDriver::Kosmickrisp, api: Api::Vulkan },
];

/// One finished run. `ok` mirrors the probe; a run that never produced a result has `ok=false`.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub label: String,
    pub api: String,
    pub graphics: String,
    pub dx12: String,
    pub vulkan: String,
    pub ok: bool,
    pub error: Option<String>,
    pub adapter: Option<String>,
    pub feature_level: Option<String>,
    pub vk_api_version: Option<String>,
    pub present_mode: Option<String>,
    pub frames: u64,
    pub seconds: f64,
    pub avg_fps: f64,
    pub frame_ms_p50: f64,
    pub frame_ms_p99: f64,
    pub frame_ms_max: f64,
    /// Wall time of the whole run (Wine start, probe, shutdown).
    pub wall_seconds: f64,
    /// Where stdout and stderr of the probe were saved.
    pub log_dir: PathBuf,
}

/// The JSON line the probe prints (see crates/kadeh-gfxprobe).
#[derive(Debug, Deserialize)]
struct ProbeReport {
    ok: bool,
    error: Option<String>,
    adapter: Option<String>,
    feature_level: Option<String>,
    vk_api_version: Option<String>,
    present_mode: Option<String>,
    #[serde(default)]
    frames: u64,
    #[serde(default)]
    seconds: f64,
    #[serde(default)]
    avg_fps: f64,
    #[serde(default)]
    frame_ms_p50: f64,
    #[serde(default)]
    frame_ms_p99: f64,
    #[serde(default)]
    frame_ms_max: f64,
}

/// The name a serde enum serializes to (`dxvk-macos`, `vkd3d-proton`, ...).
fn name<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|j| j.as_str().map(str::to_string)).unwrap_or_default()
}

/// Cases whose label is in `labels` (all of them when `labels` is empty), in catalog order.
pub fn select(labels: &[String]) -> Result<Vec<Case>> {
    if labels.is_empty() {
        return Ok(CASES.to_vec());
    }
    let mut out = Vec::new();
    for l in labels {
        let case = CASES.iter().find(|c| c.label == l).ok_or_else(|| {
            let known: Vec<&str> = CASES.iter().map(|c| c.label).collect();
            Error::InvalidArgument(format!("unknown backend {l:?}; known: {}", known.join(", ")))
        })?;
        out.push(*case);
    }
    Ok(out)
}

/// Probe exe from `$KADEH_GFXPROBE`, else `kadeh-gfxprobe.exe` next to the `kadeh` binary.
pub fn default_probe() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("KADEH_GFXPROBE").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.join("kadeh-gfxprobe.exe");
    p.is_file().then_some(p)
}

/// Run every case in `cases` and return the outcomes in order. Restores the bottle's saved
/// backend state at the end.
pub fn run(
    paths: &Paths,
    bottle_name: &str,
    probe: &Path,
    cases: &[Case],
    seconds: u64,
    metal_hud: bool,
    progress: Progress,
) -> Result<Vec<Outcome>> {
    if !probe.is_file() {
        return Err(Error::NotFound(format!("probe {} (build it with the windows target, or pass --probe)", probe.display())));
    }
    bottle::load_config(paths, bottle_name)?;
    let stamp = std::process::id();
    let mut out = Vec::with_capacity(cases.len());
    for (i, case) in cases.iter().enumerate() {
        progress(&format!("[{}/{}] {}", i + 1, cases.len(), case.label));
        let session = paths.sessions().join(format!("gfxtest-{stamp}-{i}"));
        out.push(run_case(paths, bottle_name, probe, case, seconds, metal_hud, &session));
    }
    restore_saved(paths, bottle_name)?;
    Ok(out)
}

fn run_case(
    paths: &Paths,
    bottle_name: &str,
    probe: &Path,
    case: &Case,
    seconds: u64,
    metal_hud: bool,
    session: &Path,
) -> Outcome {
    let started = Instant::now();
    let result = attempt(paths, bottle_name, probe, case, seconds, metal_hud, session);
    let wall = started.elapsed().as_secs_f64();
    match result {
        Ok(mut o) => {
            o.wall_seconds = wall;
            o
        }
        Err(e) => failed(case, &format!("{e:#}"), wall, session),
    }
}

fn attempt(
    paths: &Paths,
    bottle_name: &str,
    probe: &Path,
    case: &Case,
    seconds: u64,
    metal_hud: bool,
    session: &Path,
) -> Result<Outcome> {
    let mut cfg = bottle::load_config(paths, bottle_name)?;
    cfg.graphics = case.graphics;
    cfg.dx12 = case.dx12;
    cfg.vulkan = case.vulkan;
    // A `-d3dmetal` runtime carries GPTK's D3D DLLs in its builtin path, so runs that must not
    // use D3DMetal (wined3d, the runtime's own d3d12) get the plain base runtime, and runs that
    // need D3DMetal get the variant.
    let saved = if cfg.runtime.is_empty() { runtime::default_name(paths)?.unwrap_or_default() } else { cfg.runtime.clone() };
    let base = saved.strip_suffix("-d3dmetal").unwrap_or(&saved).to_string();
    let wants_d3dmetal = case.graphics == Graphics::D3dmetal || case.dx12 == Dx12::D3dmetal;
    let wanted = if wants_d3dmetal { format!("{base}-d3dmetal") } else { base };
    if runtime::resolve(paths, &wanted).is_ok() {
        cfg.runtime = wanted;
    }

    util::remove_any(session)?;
    fs::create_dir_all(session)?;
    let args = vec!["--api".to_string(), case.api.arg().to_string(), "--seconds".to_string(), seconds.to_string()];
    let debug = DebugOptions { metal_hud, ..DebugOptions::default() };
    let plan = launch::plan_with_config(paths, bottle_name, &cfg, &probe.display().to_string(), &args, &debug, session)?;
    launch::apply_imports(&plan)?;

    let mut cmd = Command::new(&plan.program);
    cmd.args(&plan.args).env_clear().envs(&plan.env).current_dir(&plan.cwd);
    let run = util::run(&mut cmd, Duration::from_secs(seconds + 90));
    // Stop this prefix's wineserver whatever the probe did.
    let _ = Command::new(&plan.wineserver).arg("-k").env_clear().envs(&plan.env).status();

    let out = run?;
    fs::write(session.join("probe.stdout"), &out.stdout)?;
    fs::write(session.join("probe.stderr"), &out.stderr)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let report = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .and_then(|l| serde_json::from_str::<ProbeReport>(l).ok());
    let Some(r) = report else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(3)..].join(" | ");
        return Ok(failed(case, &format!("no result from the probe (exit {}): {tail}", out.status), 0.0, session));
    };
    Ok(Outcome {
        label: case.label.to_string(),
        api: case.api.arg().to_string(),
        graphics: name(&case.graphics),
        dx12: name(&case.dx12),
        vulkan: name(&case.vulkan),
        ok: r.ok,
        error: r.error,
        adapter: r.adapter,
        feature_level: r.feature_level,
        vk_api_version: r.vk_api_version,
        present_mode: r.present_mode,
        frames: r.frames,
        seconds: r.seconds,
        avg_fps: r.avg_fps,
        frame_ms_p50: r.frame_ms_p50,
        frame_ms_p99: r.frame_ms_p99,
        frame_ms_max: r.frame_ms_max,
        wall_seconds: 0.0,
        log_dir: session.to_path_buf(),
    })
}

fn failed(case: &Case, error: &str, wall: f64, session: &Path) -> Outcome {
    Outcome {
        label: case.label.to_string(),
        api: case.api.arg().to_string(),
        graphics: name(&case.graphics),
        dx12: name(&case.dx12),
        vulkan: name(&case.vulkan),
        ok: false,
        error: Some(error.to_string()),
        adapter: None,
        feature_level: None,
        vk_api_version: None,
        present_mode: None,
        frames: 0,
        seconds: 0.0,
        avg_fps: 0.0,
        frame_ms_p50: 0.0,
        frame_ms_p99: 0.0,
        frame_ms_max: 0.0,
        wall_seconds: wall,
        log_dir: session.to_path_buf(),
    }
}

/// Make the prefix match the bottle's saved settings again after a test run.
fn restore_saved(paths: &Paths, bottle_name: &str) -> Result<()> {
    let saved = bottle::load_config(paths, bottle_name)?;
    let name = if saved.runtime.is_empty() { runtime::default_name(paths)?.unwrap_or_default() } else { saved.runtime.clone() };
    let rt = runtime::resolve(paths, &name)?;
    graphics::prepare(paths, &saved, &rt, &paths.bottle_prefix(bottle_name))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_unique_and_selectable() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CASES {
            assert!(seen.insert(c.label), "duplicate {}", c.label);
        }
        assert_eq!(select(&[]).unwrap().len(), CASES.len());
        assert!(select(&["nope".to_string()]).is_err());
        assert_eq!(select(&["dxmt-d3d11".to_string()]).unwrap()[0].graphics, Graphics::Dxmt);
    }

    #[test]
    fn serde_names_match_the_cli_values() {
        assert_eq!(name(&Graphics::DxvkMacos), "dxvk-macos");
        assert_eq!(name(&Dx12::VkD3dProton), "vkd3d-proton");
        assert_eq!(name(&VulkanDriver::MoltenvkBundled), "moltenvk-bundled");
        assert_eq!(name(&Dx12::Runtime), "runtime");
    }
}
