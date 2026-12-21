//! Turns a run request into the exact command the service spawns.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use kadeh_proto::{BottleConfig, DebugOptions, DebugPreset, Dx12, Graphics, LaunchPlanView};

use crate::bottle;
use crate::config::Config;
use crate::graphics;
use crate::runtime::{self, Runtime};
use crate::sandbox;
use crate::util;
use crate::{Error, Paths, Result};

const ENV_BIN: &str = "/usr/bin/env";

/// Programs that keep Wine's own d3d DLLs when D3DMetal is on (colon-separated file names).
const D3DMETAL_EXCLUDE: &str = "steamwebhelper.exe";

/// WINE_APPEND_CMDLINE rules (`file.exe=args`, `|`-separated). Steam's web view draws a
/// black window when it runs its own GPU process under Wine, so it renders in-process
/// without the GPU and without Chromium's sandbox.
const APPEND_CMDLINE: &str = "steamwebhelper.exe=--no-sandbox --in-process-gpu --disable-gpu";

#[derive(Debug, Clone)]
pub struct LaunchPlan {
    /// `/usr/bin/sandbox-exec` (args start with `-f <profile> /usr/bin/env DYLD_...=... <wine> ...`)
    /// or the wine binary.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The complete environment; the service clears the inherited one and sets only this.
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub sandbox_profile: Option<String>,
    /// Host files to copy into the bottle before launch: (host, inside-bottle).
    pub imports: Vec<(PathBuf, PathBuf)>,
    /// The WINEDEBUG value in effect.
    pub winedebug: String,
    /// The wineserver binary, for `wineserver -k` on kill.
    pub wineserver: PathBuf,
    pub prefix: PathBuf,
}

impl LaunchPlan {
    pub fn view(&self) -> LaunchPlanView {
        LaunchPlanView {
            program: self.program.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            cwd: self.cwd.clone(),
            sandbox_profile: self.sandbox_profile.clone(),
            imports: self.imports.clone(),
        }
    }
}

pub fn winedebug_for(preset: DebugPreset) -> &'static str {
    match preset {
        DebugPreset::Off => "-all",
        DebugPreset::Errors => "err+all,fixme-all",
        DebugPreset::Crash => "err+all,fixme-all,+seh,+loaddll,+module",
        DebugPreset::Graphics => "err+all,fixme-all,+d3d,+dxgi,+vulkan,+wgl",
        DebugPreset::Input => "err+all,fixme-all,+rawinput,+cursor,+event,+macdrv",
        DebugPreset::Sync => "err+all,fixme-all,+sync,+server",
        DebugPreset::Full => "+all",
    }
}

/// Environment that only locates a runtime: PATH, dyld fallback paths, LANG, HOME.
pub(crate) fn runtime_env(rt: &Runtime, home: &Path) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), format!("/usr/bin:/bin:/usr/sbin:/sbin:{}", rt.root.join("bin").display()));
    env.insert(
        "DYLD_FALLBACK_LIBRARY_PATH".into(),
        format!(
            "{}:{}:{}",
            rt.root.join("lib/external").display(),
            rt.root.join("lib").display(),
            rt.root.join("lib64").display()
        ),
    );
    // A vendor Wine build finds its support files (D3DMetal in lib64/apple_gptk and others) from CX_ROOT.
    if rt.root.join("bin/wineloader").is_file() {
        env.insert("CX_ROOT".into(), rt.root.display().to_string());
    }
    env.insert("LANG".into(), "en_US.UTF-8".into());
    env.insert("HOME".into(), home.display().to_string());
    env
}

/// Full Wine environment for one prefix: runtime env plus WINEPREFIX, WINEDEBUG,
/// WINEDLLOVERRIDES (skipped when empty) and TMPDIR.
pub(crate) fn wine_env(
    rt: &Runtime,
    prefix: &Path,
    home: &Path,
    tmp: &Path,
    winedebug: &str,
    dll_overrides: &str,
) -> BTreeMap<String, String> {
    let mut env = runtime_env(rt, home);
    env.insert("WINEPREFIX".into(), prefix.display().to_string());
    env.insert("WINEDEBUG".into(), winedebug.into());
    if !dll_overrides.is_empty() {
        env.insert("WINEDLLOVERRIDES".into(), dll_overrides.into());
    }
    env.insert("TMPDIR".into(), tmp.display().to_string());
    env
}

/// Environment that turns on D3DMetal from a runtime's `lib64/apple_gptk` when the bottle
/// asks for it (graphics or dx12 = d3dmetal). Our Wine searches WINEDLLPATH_PREPEND before
/// its own DLLs; a vendor Wine picks the backend from CX_GRAPHICS_BACKEND. Both read
/// libd3dshared from CX_APPLEGPTK_LIBD3DSHARED_PATH.
pub(crate) fn d3dmetal_env(cfg: &BottleConfig, rt: &Runtime) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let wanted = cfg.graphics == Graphics::D3dmetal || cfg.dx12 == Dx12::D3dmetal;
    let Some(gptk) = runtime::gptk_dir(&rt.root) else { return env };
    env.insert(
        "CX_APPLEGPTK_LIBD3DSHARED_PATH".into(),
        gptk.join("external/libd3dshared.dylib").display().to_string(),
    );
    if wanted {
        env.insert("WINEDLLPATH_PREPEND".into(), gptk.join("wine").display().to_string());
        // Steam's web view (CEF) crashes its GPU process on D3DMetal; it keeps wined3d.
        // A bottle can override this with env.WINEDLLPATH_PREPEND_EXCLUDE.
        env.insert("WINEDLLPATH_PREPEND_EXCLUDE".into(), D3DMETAL_EXCLUDE.into());
        env.insert("CX_GRAPHICS_BACKEND".into(), "d3dmetal".into());
    }
    env
}

fn dll_overrides_string(map: &BTreeMap<String, String>) -> String {
    map.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(";")
}

/// Build the plan. `session_dir` already exists; the sandbox profile is also written there.
/// `program`: Windows path, Wine builtin name, or host path (imported into
/// `drive_c/kadeh-imports/`). Env: WINEPREFIX, WINEDEBUG, WINEDLLOVERRIDES, PATH, HOME
/// (pointed into the bottle), TMPDIR, LANG, DYLD_FALLBACK_LIBRARY_PATH for the runtime,
/// ROSETTA_ADVERTISE_AVX, MTL_HUD_ENABLED, bottle env, run env (last wins).
pub fn plan(
    paths: &Paths,
    bottle_name: &str,
    program: &str,
    args: &[String],
    debug: &DebugOptions,
    session_dir: &Path,
) -> Result<LaunchPlan> {
    let cfg = bottle::load_config(paths, bottle_name)?;
    plan_with_config(paths, bottle_name, &cfg, program, args, debug, session_dir)
}

/// [`plan`] with the bottle settings given by the caller (`kadeh graphics test` varies them
/// per run without saving them). Applies the graphics backends of `cfg` to the prefix.
pub fn plan_with_config(
    paths: &Paths,
    bottle_name: &str,
    cfg: &BottleConfig,
    program: &str,
    args: &[String],
    debug: &DebugOptions,
    session_dir: &Path,
) -> Result<LaunchPlan> {
    let global = Config::load(paths)?;
    let rt_name = if cfg.runtime.is_empty() {
        runtime::default_name(paths)?.ok_or_else(|| Error::NotFound("runtime: none installed".into()))?
    } else {
        cfg.runtime.clone()
    };
    let rt = runtime::resolve(paths, &rt_name)?;
    if cfg.graphics == Graphics::D3dmetal && !rt.d3dmetal {
        return Err(Error::InvalidArgument(format!(
            "bottle {bottle_name} uses graphics=d3dmetal but runtime {rt_name} has no D3DMetal \
             (hint: run `kadeh gptk import {rt_name}`, or `kadeh bottle set {bottle_name} graphics=wined3d`)"
        )));
    }
    if cfg.dx12 == Dx12::D3dmetal && !rt.d3dmetal {
        return Err(Error::InvalidArgument(format!(
            "bottle {bottle_name} uses dx12=d3dmetal but runtime {rt_name} has no D3DMetal \
             (hint: run `kadeh gptk import {rt_name}`, or `kadeh bottle set {bottle_name} dx12=runtime`)"
        )));
    }

    let prefix = paths.bottle_prefix(bottle_name);
    if !prefix.join("drive_c").is_dir() {
        return Err(Error::NotFound(format!("prefix of bottle {bottle_name} (run `kadeh bottle reset`)")));
    }
    crate::mounts::sync(&prefix, &cfg.mounts)?;
    let setup = graphics::prepare(paths, cfg, &rt, &prefix)?;
    let rt = setup.runtime.clone().unwrap_or(rt);
    let home = paths.bottle(bottle_name).join("home");
    let tmp = util::wine_tmp_dir(&prefix);

    let winedebug = match (&debug.winedebug, debug.preset) {
        (Some(raw), _) => raw.clone(),
        (None, Some(preset)) => winedebug_for(preset).to_string(),
        (None, None) => winedebug_for(cfg.debug).to_string(),
    };

    // Backend overrides first, then the bottle's own: the bottle wins on the same DLL.
    let mut overrides = setup.overrides.clone();
    overrides.push(dll_overrides_string(&cfg.dll_overrides));
    overrides.retain(|s| !s.is_empty());
    let mut env = wine_env(&rt, &prefix, &home, &tmp, &winedebug, &overrides.join(";"));
    env.extend(setup.env.clone());
    env.extend(d3dmetal_env(cfg, &rt));
    // kadeh-wine appends these to matching programs' command lines (a bottle's env wins).
    env.insert("WINE_APPEND_CMDLINE".into(), APPEND_CMDLINE.into());
    if cfg.avx {
        env.insert("ROSETTA_ADVERTISE_AVX".into(), "1".into());
    }
    if debug.metal_hud {
        env.insert("MTL_HUD_ENABLED".into(), "1".into());
    }
    env.extend(cfg.env.clone());
    env.extend(debug.env.clone());

    let mut imports = Vec::new();
    let wine_program = resolve_program(program, &prefix, &mut imports)?;
    let mut wine_args = vec![wine_program];
    wine_args.extend(args.iter().cloned());

    let (program_path, argv, sandbox_profile) = if cfg.sandbox && !debug.no_sandbox {
        let text = sandbox::profile(paths, bottle_name, cfg, &rt, session_dir, &global.sandbox);
        let sb = session_dir.join("sandbox.sb");
        fs::write(&sb, &text)?;
        let mut argv = vec!["-f".to_string(), sb.display().to_string()];
        // sandbox-exec is SIP-protected, so dyld strips DYLD_* from its environment and Wine
        // could not dlopen the runtime's gnutls, freetype or MoltenVK. /usr/bin/env sets them
        // again from argv, which dyld does not touch, just before exec'ing Wine.
        argv.push(ENV_BIN.to_string());
        argv.extend(env.iter().filter(|(k, _)| k.starts_with("DYLD_")).map(|(k, v)| format!("{k}={v}")));
        argv.push(rt.wine.display().to_string());
        argv.extend(wine_args);
        (PathBuf::from(sandbox::SANDBOX_EXEC), argv, Some(text))
    } else {
        (rt.wine.clone(), wine_args, None)
    };

    Ok(LaunchPlan {
        program: program_path,
        args: argv,
        env,
        cwd: prefix.join("drive_c"),
        sandbox_profile,
        imports,
        winedebug,
        wineserver: rt.wineserver.clone(),
        prefix,
    })
}

/// Windows path, builtin name, or host file (imported). See [`plan`].
fn resolve_program(program: &str, prefix: &Path, imports: &mut Vec<(PathBuf, PathBuf)>) -> Result<String> {
    if is_windows_path(program) {
        return Ok(program.to_string());
    }
    if !program.contains('/') && !program.contains('\\') {
        return Ok(program.to_string());
    }
    let host = fs::canonicalize(program)
        .map_err(|_| Error::InvalidArgument(format!("program {program:?} is not a Windows path, a builtin, or an existing file")))?;
    if !host.is_file() {
        return Err(Error::InvalidArgument(format!("program {} is not a file", host.display())));
    }
    let drive_c = fs::canonicalize(prefix.join("drive_c")).unwrap_or_else(|_| prefix.join("drive_c"));
    if let Ok(rel) = host.strip_prefix(&drive_c) {
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        return Ok(format!("C:\\{}", parts.join("\\")));
    }
    let name = host
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| Error::InvalidArgument(format!("program {} has no file name", host.display())))?;
    let inside = prefix.join("drive_c/kadeh-imports").join(&name);
    imports.push((host, inside));
    Ok(format!("C:\\kadeh-imports\\{name}"))
}

fn is_windows_path(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Copy `plan.imports` into the bottle (clonefile where possible) and create the
/// `HOME` and `TMPDIR` dirs from the plan's environment.
pub fn apply_imports(plan: &LaunchPlan) -> Result<()> {
    for (host, inside) in &plan.imports {
        if let Some(parent) = inside.parent() {
            fs::create_dir_all(parent)?;
        }
        util::clone_tree(host, inside)?;
    }
    for key in ["HOME", "TMPDIR"] {
        if let Some(dir) = plan.env.get(key) {
            fs::create_dir_all(dir)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime_at(root: &Path) -> Runtime {
        Runtime {
            name: "t".into(),
            root: root.to_path_buf(),
            wine: root.join("bin/wine"),
            wineserver: root.join("bin/wineserver"),
            d3dmetal: true,
        }
    }

    #[test]
    fn d3dmetal_env_from_gptk_dir() {
        let root = std::env::temp_dir().join(format!("kadeh-launch-gptk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("lib64/apple_gptk/wine")).unwrap();
        fs::create_dir_all(root.join("lib64/apple_gptk/external")).unwrap();
        fs::write(root.join("lib64/apple_gptk/external/libd3dshared.dylib"), b"").unwrap();
        let rt = runtime_at(&root);

        let mut cfg = BottleConfig { graphics: Graphics::Wined3d, dx12: Dx12::Runtime, ..Default::default() };
        let env = d3dmetal_env(&cfg, &rt);
        assert!(env.contains_key("CX_APPLEGPTK_LIBD3DSHARED_PATH"));
        assert!(!env.contains_key("WINEDLLPATH_PREPEND"));

        cfg.graphics = Graphics::D3dmetal;
        let env = d3dmetal_env(&cfg, &rt);
        assert_eq!(env["WINEDLLPATH_PREPEND"], root.join("lib64/apple_gptk/wine").display().to_string());
        assert_eq!(env["CX_GRAPHICS_BACKEND"], "d3dmetal");
        assert_eq!(env["WINEDLLPATH_PREPEND_EXCLUDE"], "steamwebhelper.exe");

        fs::remove_dir_all(&root).unwrap();
        assert!(d3dmetal_env(&cfg, &rt).is_empty());
    }
}
