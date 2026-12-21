//! Environment checks: arch, macOS version, Rosetta, sandbox-exec, GPTK app and D3DMetal
//! files, installed runtimes and templates, mouse settings (acceleration, tracking speed),
//! disk space, kadeh dirs writable.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use kadeh_proto::{Check, CheckStatus, DoctorReport};

use crate::config::Config;
use crate::runtime::{self, GPTK_APP};
use crate::sandbox::SANDBOX_EXEC;
use crate::util;
use crate::{Paths, Result};

const CMD_TIMEOUT: Duration = Duration::from_secs(15);
/// Below this much free space on the kadeh volume the doctor warns.
const DISK_WARN_BYTES: u64 = 20 << 30;
const DISK_FAIL_BYTES: u64 = 5 << 30;

pub fn run(paths: &Paths) -> DoctorReport {
    let (config_check, gptk_app) = config_check(paths);
    let mut checks = vec![
        config_check,
        arch_check(),
        macos_check(),
        rosetta_check(),
        sandbox_check(),
        gptk_check(&gptk_app),
        runtimes_check(paths),
        templates_check(paths),
        default_runtime_check(paths),
    ];
    checks.extend(mouse_checks());
    checks.push(disk_check(paths));
    checks.push(root_check(paths));
    DoctorReport { checks }
}

fn check(name: &str, status: CheckStatus, detail: impl Into<String>, hint: Option<&str>) -> Check {
    Check { name: name.into(), status, detail: detail.into(), hint: hint.map(str::to_string) }
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    util::run_ok(Command::new(program).args(args), CMD_TIMEOUT).ok().map(|s| s.trim().to_string())
}

fn arch_check() -> Check {
    let arm = command_output("/usr/sbin/sysctl", &["-n", "hw.optional.arm64"]);
    let brand = command_output("/usr/sbin/sysctl", &["-n", "machdep.cpu.brand_string"]).unwrap_or_default();
    match arm.as_deref() {
        Some("1") => check("arch", CheckStatus::Ok, format!("Apple silicon ({brand})"), None),
        Some(_) => check("arch", CheckStatus::Fail, format!("not Apple silicon ({brand})"), Some("kadeh needs an arm64 Mac")),
        None => check("arch", CheckStatus::Warn, "cannot read hw.optional.arm64".to_string(), None),
    }
}

fn macos_check() -> Check {
    let Some(ver) = command_output("/usr/bin/sw_vers", &["-productVersion"]) else {
        return check("macos", CheckStatus::Warn, "sw_vers failed", None);
    };
    let major: u32 = ver.split('.').next().and_then(|m| m.parse().ok()).unwrap_or(0);
    if major >= 14 {
        check("macos", CheckStatus::Ok, format!("macOS {ver}"), None)
    } else {
        check("macos", CheckStatus::Fail, format!("macOS {ver}"), Some("Game Porting Toolkit needs macOS 14 or later"))
    }
}

fn rosetta_check() -> Check {
    let ok = util::run(Command::new("/usr/bin/arch").args(["-x86_64", "/usr/bin/true"]), CMD_TIMEOUT)
        .map(|o| o.status.success())
        .unwrap_or(false);
    if ok {
        check("rosetta", CheckStatus::Ok, "x86_64 translation works".to_string(), None)
    } else {
        check(
            "rosetta",
            CheckStatus::Fail,
            "x86_64 translation not available".to_string(),
            Some("softwareupdate --install-rosetta --agree-to-license"),
        )
    }
}

fn sandbox_check() -> Check {
    if Path::new(SANDBOX_EXEC).is_file() {
        check("sandbox-exec", CheckStatus::Ok, SANDBOX_EXEC.to_string(), None)
    } else {
        check("sandbox-exec", CheckStatus::Fail, format!("{SANDBOX_EXEC} missing"), Some("bottles cannot be sandboxed on this Mac"))
    }
}

/// The `config.toml` check, and the GPTK app path to check (the configured one, or the default
/// when the file does not load).
fn config_check(paths: &Paths) -> (Check, PathBuf) {
    match Config::load(paths) {
        Ok(cfg) => {
            let detail = format!("{} (valid)", paths.config_file().display());
            (check("config", CheckStatus::Ok, detail, None), cfg.runtime.gptk_app)
        }
        Err(e) => (
            check("config", CheckStatus::Fail, e.to_string(), Some("fix the file, or run `kadeh config validate`")),
            PathBuf::from(GPTK_APP),
        ),
    }
}

fn gptk_check(app: &Path) -> Check {
    let shown = app.display();
    let d3d = app.join("Contents/Resources/wine/lib/external/D3DMetal.framework");
    let shared = app.join("Contents/Resources/wine/lib/external/libd3dshared.dylib");
    if d3d.exists() && shared.exists() {
        check("gptk", CheckStatus::Ok, format!("D3DMetal found in {shown}"), None)
    } else if app.exists() {
        check("gptk", CheckStatus::Warn, format!("{shown} has no D3DMetal files"), Some("reinstall the Game Porting Toolkit 3.0"))
    } else {
        check(
            "gptk",
            CheckStatus::Warn,
            format!("{shown} not installed"),
            Some("install Game Porting Toolkit 3.0 (developer.apple.com) for graphics=d3dmetal, then `kadeh gptk import`"),
        )
    }
}

fn runtime_names(paths: &Paths) -> Vec<String> {
    runtime::list(paths).map(|v| v.into_iter().map(|r| r.name).collect()).unwrap_or_default()
}

fn runtimes_check(paths: &Paths) -> Check {
    let names = runtime_names(paths);
    if names.is_empty() {
        check("runtimes", CheckStatus::Warn, "no runtime installed".to_string(), Some("kadeh runtime install"))
    } else {
        check("runtimes", CheckStatus::Ok, names.join(", "), None)
    }
}

fn templates_check(paths: &Paths) -> Check {
    let missing: Vec<String> = runtime_names(paths).into_iter().filter(|n| !runtime::has_template(paths, n)).collect();
    if missing.is_empty() {
        check("templates", CheckStatus::Ok, "every runtime has a template prefix".to_string(), None)
    } else {
        check(
            "templates",
            CheckStatus::Warn,
            format!("no template for: {}", missing.join(", ")),
            Some("kadeh runtime install (or re-import) builds the template"),
        )
    }
}

fn default_runtime_check(paths: &Paths) -> Check {
    match runtime::default_name(paths) {
        Ok(Some(name)) => check("default-runtime", CheckStatus::Ok, name, None),
        _ => check("default-runtime", CheckStatus::Warn, "none".to_string(), Some("kadeh runtime use <name>")),
    }
}

fn defaults_read(key: &str) -> Option<String> {
    command_output("/usr/bin/defaults", &["read", "-g", key])
}

/// Mouse acceleration (`com.apple.mouse.linear` = 1 means off) and tracking speed
/// (`com.apple.mouse.scaling`). A low tracking speed makes Wine's Mac driver lose sub-pixel
/// deltas, so slow mouse moves stutter.
fn mouse_checks() -> Vec<Check> {
    let linear = defaults_read("com.apple.mouse.linear");
    let accel = match linear.as_deref() {
        Some("1") => check("mouse-acceleration", CheckStatus::Ok, "off".to_string(), None),
        _ => check(
            "mouse-acceleration",
            CheckStatus::Warn,
            "on".to_string(),
            Some("System Settings > Mouse: turn off pointer acceleration for games"),
        ),
    };
    let scaling = defaults_read("com.apple.mouse.scaling");
    let tracking = match scaling.as_deref().and_then(|s| s.parse::<f64>().ok()) {
        None => check("mouse-tracking", CheckStatus::Ok, "system default".to_string(), None),
        Some(v) if v < 1.0 => check(
            "mouse-tracking",
            CheckStatus::Warn,
            format!("tracking speed {v} is low"),
            Some("System Settings > Mouse: raise tracking speed to the middle or higher (slow mouse moves stutter in Wine)"),
        ),
        Some(v) => check("mouse-tracking", CheckStatus::Ok, format!("tracking speed {v}"), None),
    };
    vec![accel, tracking]
}

fn disk_check(paths: &Paths) -> Check {
    match util::free_bytes(&paths.root) {
        None => check("disk-space", CheckStatus::Warn, "cannot read free space".to_string(), None),
        Some(free) => {
            let gb = free as f64 / (1u64 << 30) as f64;
            let detail = format!("{gb:.1} GB free on the kadeh volume");
            if free < DISK_FAIL_BYTES {
                check("disk-space", CheckStatus::Fail, detail, Some("free disk space: runtimes, prefixes and installs need room"))
            } else if free < DISK_WARN_BYTES {
                check("disk-space", CheckStatus::Warn, detail, Some("low free space: large installs may not fit"))
            } else {
                check("disk-space", CheckStatus::Ok, detail, None)
            }
        }
    }
}

fn root_check(paths: &Paths) -> Check {
    let result: Result<()> = (|| {
        paths.ensure()?;
        let probe = paths.root.join(format!(".doctor-probe-{}", std::process::id()));
        fs::write(&probe, b"ok")?;
        fs::remove_file(&probe)?;
        Ok(())
    })();
    match result {
        Ok(()) => check("root-writable", CheckStatus::Ok, paths.root.display().to_string(), None),
        Err(e) => check(
            "root-writable",
            CheckStatus::Fail,
            format!("{}: {e}", paths.root.display()),
            Some("set KADEH_HOME to a writable directory"),
        ),
    }
}
