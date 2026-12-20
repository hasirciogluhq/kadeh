//! Bottles under `<root>/bottles/<name>`: a `bottle.toml` plus a `prefix/` cloned from the
//! runtime's template prefix with APFS clonefile.

use kadeh_proto::{BottleConfig, BottleInfo, Profile};

use crate::runtime::Runtime;
use crate::{Paths, Progress, Result};

/// Bottle names: `[a-z0-9][a-z0-9_-]{0,63}`.
pub fn validate_name(name: &str) -> Result<()> {
    todo!()
}

/// Defaults for a profile (graphics, network, avx, debug...). `runtime` is filled in by the caller.
pub fn profile_config(profile: Profile) -> BottleConfig {
    todo!()
}

/// Run `wineboot --init` into `<root>/templates/<runtime>/prefix`, then isolate it:
/// remove the `z:` drive and replace the user shell-folder symlinks with real dirs.
pub fn build_template(paths: &Paths, runtime: &Runtime, progress: Progress) -> Result<()> {
    todo!()
}

/// `running` is left empty; the service fills it in.
pub fn list(paths: &Paths) -> Result<Vec<BottleInfo>> {
    todo!()
}

pub fn create(
    paths: &Paths,
    name: &str,
    profile: Option<Profile>,
    runtime: Option<&str>,
    progress: Progress,
) -> Result<BottleInfo> {
    todo!()
}

pub fn info(paths: &Paths, name: &str) -> Result<BottleInfo> {
    todo!()
}

pub fn load_config(paths: &Paths, name: &str) -> Result<BottleConfig> {
    todo!()
}

pub fn save_config(paths: &Paths, name: &str, config: &BottleConfig) -> Result<()> {
    todo!()
}

/// `key` is a `BottleConfig` field (`graphics`, `network`, `sandbox`, `avx`, `retina`,
/// `debug`, `runtime`, `profile`) or `env.<NAME>` / `dll.<name>`; an empty value removes
/// an `env.`/`dll.` entry.
pub fn set(paths: &Paths, name: &str, key: &str, value: &str) -> Result<BottleInfo> {
    todo!()
}

pub fn reset(paths: &Paths, name: &str, progress: Progress) -> Result<BottleInfo> {
    todo!()
}

pub fn remove(paths: &Paths, name: &str) -> Result<()> {
    todo!()
}
