//! Turns a run request into the exact command the service spawns.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kadeh_proto::{DebugOptions, DebugPreset, LaunchPlanView};

use crate::{Paths, Result};

#[derive(Debug, Clone)]
pub struct LaunchPlan {
    /// `/usr/bin/sandbox-exec` (args start with `-f <profile> <wine> ...`) or the wine binary.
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

/// Build the plan. `session_dir` already exists; the sandbox profile is also written there.
/// `program`: Windows path, Wine builtin name, or host path (imported into
/// `drive_c/kadeh-imports/`). Env: WINEPREFIX, WINEDEBUG, WINEDLLOVERRIDES, PATH, HOME
/// (pointed into the bottle), TMPDIR, LANG, DYLD_FALLBACK_LIBRARY_PATH for the runtime,
/// ROSETTA_ADVERTISE_AVX, MTL_HUD_ENABLED, WINEMSYNC, bottle env, run env (last wins).
pub fn plan(
    paths: &Paths,
    bottle: &str,
    program: &str,
    args: &[String],
    debug: &DebugOptions,
    session_dir: &Path,
) -> Result<LaunchPlan> {
    todo!()
}

/// Copy `plan.imports` into the bottle (clonefile where possible).
pub fn apply_imports(plan: &LaunchPlan) -> Result<()> {
    todo!()
}
