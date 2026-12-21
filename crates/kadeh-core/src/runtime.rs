//! Wine runtimes under `<root>/runtimes/<name>`.
//!
//! Each installed runtime has a `kadeh-runtime.toml` marker in its root (wine version,
//! D3DMetal flag, source, install time). A runtime without a marker still works; its
//! version is read from `wine --version`.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kadeh_proto::{RuntimeInfo, RuntimeSource, WineChannel};
use serde::{Deserialize, Serialize};

use crate::config::{self, Config, RuntimeConfig};
use crate::launch::runtime_env;
use crate::util;
use crate::{bottle, Error, Paths, Progress, Result};

pub const MARKER_FILE: &str = "kadeh-runtime.toml";
/// Built-in default of `[runtime] gptk_app` in config.toml: the Game Porting Toolkit app.
pub const GPTK_APP: &str = "/Applications/Game Porting Toolkit.app";

/// A resolved, installed runtime.
#[derive(Debug, Clone)]
pub struct Runtime {
    pub name: String,
    pub root: PathBuf,
    /// `bin/wineloader` (A vendor Wine build), `bin/wine` (wine ≥ 9 wow64 builds) or
    /// `bin/wine64` (older builds such as GPTK 7.7).
    pub wine: PathBuf,
    pub wineserver: PathBuf,
    pub d3dmetal: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Marker {
    wine_version: String,
    d3dmetal: bool,
    /// For `-d3dmetal` runtimes: the base runtime they were cloned from.
    base: Option<String>,
    source: String,
    installed_at: u64,
}

fn load(paths: &Paths, name: &str) -> Option<Runtime> {
    let root = paths.runtime(name);
    // A vendor tree: `bin/wine` is a Perl wrapper that needs its own bottle;
    // `bin/wineloader` is the real loader.
    let wine = if root.join("bin/wineloader").is_file() {
        root.join("bin/wineloader")
    } else if root.join("bin/wine").is_file() {
        root.join("bin/wine")
    } else if root.join("bin/wine64").is_file() {
        root.join("bin/wine64")
    } else {
        return None;
    };
    let marker = read_marker(&root);
    Some(Runtime {
        name: name.to_string(),
        wineserver: root.join("bin/wineserver"),
        wine,
        d3dmetal: marker.d3dmetal || gptk_dir(&root).is_some(),
        root,
    })
}

/// `lib64/apple_gptk` of a runtime that ships D3DMetal there (a vendor Wine tree, or our
/// own build with a local D3DMetal copy). Its `wine/` holds the PE and unix d3d DLLs, which
/// are loaded through the DLL search path rather than copied into the prefix.
pub fn gptk_dir(root: &Path) -> Option<PathBuf> {
    let dir = root.join("lib64/apple_gptk");
    (dir.join("external/libd3dshared.dylib").is_file() && dir.join("wine").is_dir()).then_some(dir)
}

fn read_marker(root: &Path) -> Marker {
    fs::read_to_string(root.join(MARKER_FILE)).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
}

fn write_marker(root: &Path, marker: &Marker) -> Result<()> {
    let text = toml::to_string(marker).map_err(|e| Error::Other(e.into()))?;
    util::write_atomic(&root.join(MARKER_FILE), &text)
}

/// Names of the directories under `runtimes/`, sorted.
fn names(paths: &Paths) -> Result<Vec<String>> {
    let mut out = Vec::new();
    match fs::read_dir(paths.runtimes()) {
        Ok(rd) => {
            for e in rd {
                let e = e?;
                if e.file_type()?.is_dir() {
                    out.push(e.file_name().to_string_lossy().into_owned());
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    out.sort();
    Ok(out)
}

/// True when the runtime's template prefix exists (wineboot finished).
pub fn has_template(paths: &Paths, name: &str) -> bool {
    paths.template_prefix(name).join("system.reg").is_file()
}

pub fn list(paths: &Paths) -> Result<Vec<RuntimeInfo>> {
    let default = default_name(paths)?;
    let mut out = Vec::new();
    for name in names(paths)? {
        let Some(rt) = load(paths, &name) else { continue };
        let marker = read_marker(&rt.root);
        let wine_version = if marker.wine_version.is_empty() {
            wine_version_of(&rt).unwrap_or_else(|_| "unknown".into())
        } else {
            marker.wine_version
        };
        out.push(RuntimeInfo {
            path: rt.root.clone(),
            wine_version,
            d3dmetal: rt.d3dmetal,
            is_default: default.as_deref() == Some(name.as_str()),
            has_template: has_template(paths, &name),
            name,
        });
    }
    Ok(out)
}

pub fn resolve(paths: &Paths, name: &str) -> Result<Runtime> {
    load(paths, name).ok_or_else(|| Error::NotFound(format!("runtime {name}")))
}

/// The default runtime from `config.toml` (if still installed), else the most recently
/// installed one.
pub fn default_name(paths: &Paths) -> Result<Option<String>> {
    if let Some(name) = Config::load(paths)?.default_runtime
        && load(paths, &name).is_some()
    {
        return Ok(Some(name));
    }
    let mut newest: Option<(u64, String)> = None;
    for name in names(paths)? {
        let Some(rt) = load(paths, &name) else { continue };
        let t = read_marker(&rt.root).installed_at;
        if newest.as_ref().is_none_or(|(best, _)| t > *best) {
            newest = Some((t, name));
        }
    }
    Ok(newest.map(|(_, n)| n))
}

pub fn set_default(paths: &Paths, name: &str) -> Result<()> {
    resolve(paths, name)?;
    config::set_in_file(paths, "default_runtime", name)
}

/// Download (curl), unpack (tar) or clone (`cp -c -R`) a runtime, then build its template
/// prefix (see [`crate::bottle::build_template`]). Repository and timeouts come from `[runtime]`.
pub fn install(paths: &Paths, source: &RuntimeSource, progress: Progress) -> Result<RuntimeInfo> {
    paths.ensure()?;
    let settings = Config::load(paths)?.runtime;
    let name = match source {
        RuntimeSource::Gcenx { channel, version } => {
            let chan = match channel {
                WineChannel::Devel => "devel",
                WineChannel::Staging => "staging",
            };
            let ver = match version {
                Some(v) => v.clone(),
                None => latest_gcenx_version(&settings, progress)?,
            };
            let name = format!("wine-{chan}-{ver}");
            ensure_absent(paths, &name)?;
            let file = format!("wine-{chan}-{ver}-macos-x64.tar.xz");
            let url = format!("https://github.com/{}/releases/download/{ver}/{file}", settings.gcenx_repo);
            let archive = paths.cache().join(&file);
            if archive.is_file() {
                progress(&format!("using cached {}", archive.display()));
            } else {
                download(&url, &archive, &settings, progress)?;
            }
            install_archive(paths, &settings, &archive, &name, &format!("gcenx:{chan}:{ver}"), progress)?;
            name
        }
        RuntimeSource::Archive { path } => {
            let name = archive_runtime_name(path)?;
            ensure_absent(paths, &name)?;
            install_archive(paths, &settings, path, &name, &format!("archive:{}", path.display()), progress)?;
            name
        }
        RuntimeSource::Directory { path, name } => {
            let name = match name {
                Some(n) => n.clone(),
                None => path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            };
            validate_runtime_name(&name)?;
            ensure_absent(paths, &name)?;
            let dst = paths.runtime(&name);
            progress(&format!("cloning {} into {name}", path.display()));
            let result = util::clone_contents(path, &dst)
                .and_then(|_| finish_install(paths, &name, &format!("directory:{}", path.display()), progress));
            if let Err(e) = result {
                let _ = util::remove_any(&dst);
                return Err(e);
            }
            name
        }
    };
    info(paths, &name)
}

fn info(paths: &Paths, name: &str) -> Result<RuntimeInfo> {
    list(paths)?.into_iter().find(|r| r.name == name).ok_or_else(|| Error::NotFound(format!("runtime {name}")))
}

fn ensure_absent(paths: &Paths, name: &str) -> Result<()> {
    if paths.runtime(name).exists() {
        return Err(Error::AlreadyExists(format!("runtime {name}")));
    }
    Ok(())
}

fn validate_runtime_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 100
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        && !name.starts_with('.');
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidArgument(format!("invalid runtime name {name:?}: use letters, digits, - _ .")))
    }
}

/// `wine-devel-11.23-macos-x64.tar.xz` -> `wine-devel-11.23`.
fn archive_runtime_name(path: &Path) -> Result<String> {
    let file = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = file.strip_suffix(".tar.xz").unwrap_or(&file);
    let stem = match stem.find("-macos-") {
        Some(i) => &stem[..i],
        None => stem,
    };
    validate_runtime_name(stem)?;
    Ok(stem.to_string())
}

fn latest_gcenx_version(settings: &RuntimeConfig, progress: Progress) -> Result<String> {
    progress("looking up the latest Gcenx wine release");
    let url = format!("https://api.github.com/repos/{}/releases/latest", settings.gcenx_repo);
    let body = util::run_ok(
        Command::new("/usr/bin/curl").args(["-fsSL", "--retry", "3", "-H", "Accept: application/vnd.github+json", "-H", "User-Agent: kadeh"]).arg(&url),
        Duration::from_secs(60),
    )?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| Error::Other(e.into()))?;
    v.get("tag_name")
        .and_then(|t| t.as_str())
        .map(str::to_string)
        .ok_or_else(|| Error::Other(anyhow::anyhow!("GitHub release has no tag_name")))
}

fn download(url: &str, dest: &Path, settings: &RuntimeConfig, progress: Progress) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    progress(&format!("downloading {url}"));
    let part = dest.with_extension("xz.part");
    util::run_ok(
        Command::new("/usr/bin/curl").args(["-fL", "--retry", "3", "-o"]).arg(&part).arg(url),
        Duration::from_secs(settings.download_timeout_secs),
    )?;
    fs::rename(&part, dest)?;
    Ok(())
}

/// Unpack a Gcenx-layout archive and move its wine tree to `runtimes/<name>`.
fn install_archive(
    paths: &Paths,
    settings: &RuntimeConfig,
    archive: &Path,
    name: &str,
    source: &str,
    progress: Progress,
) -> Result<()> {
    let work = paths.cache().join(format!("unpack-{name}-{}", std::process::id()));
    util::remove_any(&work)?;
    fs::create_dir_all(&work)?;
    let result = (|| -> Result<()> {
        progress(&format!("unpacking {}", archive.display()));
        util::run_ok(
            Command::new("/usr/bin/tar").arg("-xJf").arg(archive).arg("-C").arg(&work),
            Duration::from_secs(settings.unpack_timeout_secs),
        )?;
        let wine_root = find_wine_root(&work).ok_or_else(|| {
            Error::Other(anyhow::anyhow!("{} holds no wine install (bin/wineserver)", archive.display()))
        })?;
        let dst = paths.runtime(name);
        fs::rename(&wine_root, &dst)?;
        if let Err(e) = finish_install(paths, name, source, progress) {
            let _ = util::remove_any(&dst);
            return Err(e);
        }
        Ok(())
    })();
    let _ = util::remove_any(&work);
    result
}

/// Breadth-first search (depth 4) for a directory that holds `bin/wineserver`.
fn find_wine_root(top: &Path) -> Option<PathBuf> {
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::from([(top.to_path_buf(), 0)]);
    while let Some((dir, depth)) = queue.pop_front() {
        if dir.join("bin/wineserver").is_file() {
            return Some(dir);
        }
        if depth >= 4 {
            continue;
        }
        if let Ok(rd) = fs::read_dir(&dir) {
            for e in rd.flatten() {
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    queue.push_back((e.path(), depth + 1));
                }
            }
        }
    }
    None
}

/// Common tail of every install: check the binaries, write the marker, build the template.
fn finish_install(paths: &Paths, name: &str, source: &str, progress: Progress) -> Result<()> {
    let rt = load(paths, name).ok_or_else(|| Error::Other(anyhow::anyhow!("{name} has no bin/wine or bin/wine64")))?;
    let marker = Marker {
        wine_version: wine_version_of(&rt)?,
        d3dmetal: false,
        base: None,
        source: source.to_string(),
        installed_at: now_secs(),
    };
    write_marker(&rt.root, &marker)?;
    bottle::build_template(paths, &rt, progress)
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn wine_version_of(rt: &Runtime) -> Result<String> {
    let env = runtime_env(rt, &rt.root);
    let out = util::run_ok(
        Command::new(&rt.wine).arg("--version").env_clear().envs(&env).current_dir(&rt.root),
        Duration::from_secs(120),
    )?;
    Ok(out.trim().to_string())
}

/// Clone `base` into `<base>-d3dmetal` and copy D3DMetal from the GPTK app into it.
/// `gptk_app` defaults to `[runtime] gptk_app` from config.toml.
pub fn import_gptk(paths: &Paths, base: &str, gptk_app: Option<&Path>, progress: Progress) -> Result<RuntimeInfo> {
    let base_rt = resolve(paths, base)?;
    let app = match gptk_app {
        Some(app) => app.to_path_buf(),
        None => Config::load(paths)?.runtime.gptk_app,
    };
    let gwine = app.join("Contents/Resources/wine");
    let d3d = gwine.join("lib/external/D3DMetal.framework");
    let shared = gwine.join("lib/external/libd3dshared.dylib");
    if !d3d.exists() || !shared.exists() {
        return Err(Error::NotFound(format!("D3DMetal in {} (install the Game Porting Toolkit app)", app.display())));
    }
    let name = format!("{base}-d3dmetal");
    ensure_absent(paths, &name)?;
    let dst = paths.runtime(&name);
    let base_marker = read_marker(&base_rt.root);

    let result = (|| -> Result<()> {
        progress(&format!("cloning {base} into {name}"));
        util::clone_contents(&base_rt.root, &dst)?;

        progress("copying D3DMetal");
        let ext = dst.join("lib/external");
        fs::create_dir_all(&ext)?;
        util::clone_tree(&d3d, &ext.join("D3DMetal.framework"))?;
        util::clone_tree(&shared, &ext.join("libd3dshared.dylib"))?;

        let win = ["dxgi.dll", "d3d10.dll", "d3d11.dll", "d3d12.dll", "atidxx64.dll", "nvapi64.dll"];
        let unix = ["dxgi.so", "d3d10.so", "d3d11.so", "d3d12.so", "nvngx-on-metalfx.so"];
        let mut copied = 0;
        for (sub, files) in [("x86_64-windows", &win[..]), ("x86_64-unix", &unix[..])] {
            for f in files {
                let src = gwine.join("lib/wine").join(sub).join(f);
                if src.is_file() {
                    util::clone_tree(&src, &dst.join("lib/wine").join(sub).join(f))?;
                    copied += 1;
                }
            }
        }
        progress(&format!("copied {copied} D3D DLL/SO files from GPTK"));

        let marker = Marker {
            wine_version: base_marker.wine_version.clone(),
            d3dmetal: true,
            base: Some(base.to_string()),
            source: format!("gptk:{}", app.display()),
            installed_at: now_secs(),
        };
        write_marker(&dst, &marker)?;
        let rt = load(paths, &name).ok_or_else(|| Error::Other(anyhow::anyhow!("{name} lost its wine binary")))?;
        bottle::build_template(paths, &rt, progress)
    })();
    if let Err(e) = result {
        let _ = util::remove_any(&dst);
        return Err(e);
    }
    info(paths, &name)
}

/// Remove a runtime and its template. Refused while a bottle uses it.
pub fn remove(paths: &Paths, name: &str) -> Result<()> {
    if !paths.runtime(name).exists() {
        return Err(Error::NotFound(format!("runtime {name}")));
    }
    for b in bottle::names(paths)? {
        if let Ok(cfg) = bottle::load_config(paths, &b)
            && cfg.runtime == name
        {
            return Err(Error::InvalidArgument(format!("runtime {name} is used by bottle {b}; remove that bottle first")));
        }
    }
    util::remove_any(&paths.runtime(name))?;
    util::remove_any(&paths.templates().join(name))?;
    util::remove_any(&paths.overlays().join(name))?;
    if Config::read_file(paths)?.default_runtime.as_deref() == Some(name) {
        config::unset_in_file(paths, "default_runtime")?;
    }
    Ok(())
}
