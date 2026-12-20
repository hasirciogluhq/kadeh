//! Wine runtimes under `<root>/runtimes/<name>`.

use std::path::{Path, PathBuf};

use kadeh_proto::{RuntimeInfo, RuntimeSource};

use crate::{Paths, Progress, Result};

/// A resolved, installed runtime.
#[derive(Debug, Clone)]
pub struct Runtime {
    pub name: String,
    pub root: PathBuf,
    /// `bin/wine` (wine ≥ 9 wow64 builds) or `bin/wine64` (older builds such as GPTK 7.7).
    pub wine: PathBuf,
    pub wineserver: PathBuf,
    pub d3dmetal: bool,
}

pub fn list(paths: &Paths) -> Result<Vec<RuntimeInfo>> {
    todo!()
}

pub fn resolve(paths: &Paths, name: &str) -> Result<Runtime> {
    todo!()
}

/// The default runtime from `config.toml`, else the newest installed one.
pub fn default_name(paths: &Paths) -> Result<Option<String>> {
    todo!()
}

pub fn set_default(paths: &Paths, name: &str) -> Result<()> {
    todo!()
}

/// Download (curl), unpack (tar) or clone (`cp -c -R`) a runtime, then build its template
/// prefix (see [`crate::bottle::build_template`]).
pub fn install(paths: &Paths, source: &RuntimeSource, progress: Progress) -> Result<RuntimeInfo> {
    todo!()
}

pub fn remove(paths: &Paths, name: &str) -> Result<()> {
    todo!()
}

/// Clone `base` into `<base>-d3dmetal` and copy D3DMetal from the GPTK app into it.
/// `gptk_app` defaults to `/Applications/Game Porting Toolkit.app`.
pub fn import_gptk(paths: &Paths, base: &str, gptk_app: Option<&Path>, progress: Progress) -> Result<RuntimeInfo> {
    todo!()
}
