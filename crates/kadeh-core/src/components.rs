//! Graphics components under `<root>/components/<name>/<version>/`: DXMT, DXVK, DXVK-macOS,
//! vkd3d-proton, MoltenVK and KosmicKrisp.
//!
//! An install is the archive's contents with its single top-level directory removed, plus a
//! `kadeh-component.toml` marker (source, sha256, install time). Downloads are verified
//! against the digest pinned in [`CATALOG`] when one is known; otherwise the sha256 of the
//! download is recorded and reported.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{util, Error, Paths, Progress, Result};

pub const MARKER_FILE: &str = "kadeh-component.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Archive {
    TarGz,
    TarZst,
    Tar,
    /// No download: the component comes from a local directory (`--from`).
    LocalOnly,
}

/// A published sha256 for one version.
pub struct Pinned {
    pub version: &'static str,
    pub sha256: &'static str,
}

/// One component the catalog knows about. `{version}` in `url` is replaced by the version.
pub struct Spec {
    pub name: &'static str,
    pub description: &'static str,
    pub url: Option<&'static str>,
    pub archive: Archive,
    pub default_version: &'static str,
    pub pinned: &'static [Pinned],
}

pub const CATALOG: &[Spec] = &[
    Spec {
        name: "dxmt",
        description: "DXMT, D3D10/11 to Metal (3Shain)",
        url: Some("https://github.com/3Shain/dxmt/releases/download/v{version}/dxmt-v{version}.tar.gz"),
        archive: Archive::TarGz,
        default_version: "0.81",
        pinned: &[Pinned { version: "0.81", sha256: "476e59eccd974c3dc74510ea8a9d8d923684414ff1a67c3c76d919cc05eccbe3" }],
    },
    Spec {
        name: "dxvk",
        description: "DXVK 3.x, D3D8-11 to Vulkan (doitsujin)",
        url: Some("https://github.com/doitsujin/dxvk/releases/download/v{version}/dxvk-{version}.tar.gz"),
        archive: Archive::TarGz,
        default_version: "3.2.1",
        pinned: &[Pinned { version: "3.2.1", sha256: "18798917339c189a6b310f7f72a52fb85bbffc3b2c947b7934b5d271e522405c" }],
    },
    Spec {
        name: "dxvk-macos",
        description: "Gcenx DXVK-macOS 1.10.3, D3D10/11 only (no published checksum)",
        url: Some("https://github.com/Gcenx/DXVK-macOS/releases/download/v{version}/dxvk-v{version}.tar.gz"),
        archive: Archive::TarGz,
        default_version: "1.10.3",
        pinned: &[],
    },
    Spec {
        name: "vkd3d-proton",
        description: "vkd3d-proton, D3D12 to Vulkan (HansKristian-Work)",
        url: Some("https://github.com/HansKristian-Work/vkd3d-proton/releases/download/v{version}/vkd3d-proton-{version}.tar.zst"),
        archive: Archive::TarZst,
        default_version: "3.2",
        pinned: &[Pinned { version: "3.2", sha256: "48c7bec7ce0846d045d97998a66a9d1a34bc7643ef6dae75a3cb81e810d08d9b" }],
    },
    Spec {
        name: "moltenvk",
        description: "MoltenVK, Vulkan 1.2/1.3 on Metal (KhronosGroup)",
        url: Some("https://github.com/KhronosGroup/MoltenVK/releases/download/v{version}/MoltenVK-macos.tar"),
        archive: Archive::Tar,
        default_version: "1.4.2",
        pinned: &[Pinned { version: "1.4.2", sha256: "f95765a6229cb7b915990a2890ce12ebe36a730b021545d3d52ae69ce4c4024e" }],
    },
    Spec {
        name: "kosmickrisp",
        description: "KosmicKrisp, Mesa Vulkan on Metal; no public download, install with --from",
        url: None,
        archive: Archive::LocalOnly,
        default_version: "local",
        pinned: &[],
    },
];

/// An installed component version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Installed {
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
    /// `https://...` for downloads, `local:<dir>` for `--from`.
    pub source: String,
    /// sha256 of the download or `none` for local directories.
    pub sha256: String,
    pub installed_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Marker {
    name: String,
    version: String,
    source: String,
    sha256: String,
    installed_at: u64,
}

pub fn spec(name: &str) -> Result<&'static Spec> {
    CATALOG.iter().find(|s| s.name == name).ok_or_else(|| {
        let names: Vec<&str> = CATALOG.iter().map(|s| s.name).collect();
        Error::NotFound(format!("graphics component {name} (known: {})", names.join(", ")))
    })
}

/// `dxmt@0.81` -> (`dxmt`, Some(`0.81`)).
pub fn parse_spec(arg: &str) -> Result<(String, Option<String>)> {
    let (name, version) = match arg.split_once('@') {
        Some((n, v)) if !v.is_empty() => (n, Some(v.to_string())),
        Some((_, _)) => return Err(Error::InvalidArgument(format!("{arg}: empty version after @"))),
        None => (arg, None),
    };
    if version.as_deref().is_some_and(|v| v.contains('/') || v.contains("..")) {
        return Err(Error::InvalidArgument(format!("{arg}: invalid version")));
    }
    Ok((name.to_string(), version))
}

/// Download (or copy from `from`) and install `name[@version]`. Refuses to replace an
/// installed version.
pub fn install(paths: &Paths, arg: &str, from: Option<&Path>, progress: Progress) -> Result<Installed> {
    let (name, version) = parse_spec(arg)?;
    let spec = spec(&name)?;
    let version = version.unwrap_or_else(|| spec.default_version.to_string());
    if version.is_empty() || version.contains('/') {
        return Err(Error::InvalidArgument(format!("{name}: invalid version {version:?}")));
    }
    paths.ensure()?;
    let dir = paths.components().join(&name).join(&version);
    if dir.exists() {
        return Err(Error::AlreadyExists(format!("component {name}@{version} (kadeh graphics remove {name}@{version} first)")));
    }
    let staging = paths.components().join(&name).join(format!(".staging-{}-{}", std::process::id(), version));
    util::remove_any(&staging)?;
    fs::create_dir_all(staging.parent().unwrap_or(&staging))?;

    let (source, sha256) = match from {
        Some(src) => {
            if !src.is_dir() {
                return Err(Error::InvalidArgument(format!("--from {} is not a directory", src.display())));
            }
            progress(&format!("copying {} into {name}@{version}", src.display()));
            util::clone_tree(src, &staging)?;
            (format!("local:{}", src.display()), "none".to_string())
        }
        None => {
            let spec_url = spec.url.ok_or_else(|| {
                Error::InvalidArgument(format!("{name} has no download; pass --from <dir> with the built files"))
            })?;
            let url = spec_url.replace("{version}", &version);
            let archive = download_archive(paths, spec, &url, &version, progress)?;
            let sha = sha256_of(&archive)?;
            let pinned = spec.pinned.iter().find(|p| p.version == version);
            match pinned {
                Some(p) if p.sha256 != sha => {
                    let _ = fs::remove_file(&archive);
                    return Err(Error::Other(anyhow::anyhow!(
                        "{name}@{version}: sha256 {sha} does not match the published {}",
                        p.sha256
                    )));
                }
                Some(_) => progress("sha256 matches the published digest"),
                None => progress(&format!("no published checksum for {name}@{version}; recorded sha256 {sha}")),
            }
            progress(&format!("extracting {}", archive.display()));
            extract(spec.archive, &archive, &staging)?;
            strip_single_top_dir(&staging)?;
            (url, sha)
        }
    };

    if fs::rename(&staging, &dir).is_err() {
        util::clone_tree(&staging, &dir)?;
        util::remove_any(&staging)?;
    }
    let marker = Marker { name: name.clone(), version: version.clone(), source: source.clone(), sha256: sha256.clone(), installed_at: now_secs() };
    let text = toml::to_string(&marker).map_err(|e| Error::Other(e.into()))?;
    util::write_atomic(&dir.join(MARKER_FILE), &text)?;
    read_installed(&dir)?.ok_or_else(|| Error::Other(anyhow::anyhow!("{} lost its marker", dir.display())))
}

/// Downloads `url` into `cache/components/<name>-<version>/`, reusing a previous download.
fn download_archive(paths: &Paths, spec: &Spec, url: &str, version: &str, progress: Progress) -> Result<PathBuf> {
    let file = url.rsplit('/').next().unwrap_or("download").to_string();
    let dir = paths.cache().join("components").join(format!("{}-{version}", spec.name));
    fs::create_dir_all(&dir)?;
    let dest = dir.join(&file);
    if dest.is_file() {
        progress(&format!("using cached {}", dest.display()));
        return Ok(dest);
    }
    progress(&format!("downloading {url}"));
    let part = dir.join(format!("{file}.part"));
    util::run_ok(
        Command::new("/usr/bin/curl").args(["-fL", "--retry", "3", "-o"]).arg(&part).arg(url),
        Duration::from_secs(900),
    )?;
    fs::rename(&part, &dest)?;
    Ok(dest)
}

fn sha256_of(file: &Path) -> Result<String> {
    let out = util::run_ok(Command::new("/usr/bin/shasum").args(["-a", "256"]).arg(file), Duration::from_secs(600))?;
    out.split_whitespace()
        .next()
        .map(str::to_string)
        .ok_or_else(|| Error::Other(anyhow::anyhow!("shasum printed nothing for {}", file.display())))
}

fn extract(archive: Archive, file: &Path, into: &Path) -> Result<()> {
    fs::create_dir_all(into)?;
    let mut cmd = Command::new("/usr/bin/tar");
    match archive {
        Archive::TarGz => cmd.arg("-xzf"),
        Archive::TarZst => cmd.args(["--zstd", "-xf"]),
        Archive::Tar => cmd.arg("-xf"),
        Archive::LocalOnly => return Err(Error::InvalidArgument("nothing to extract".into())),
    };
    util::run_ok(cmd.arg(file).arg("-C").arg(into), Duration::from_secs(900))?;
    Ok(())
}

/// Replace `dir` by its only subdirectory when the archive had one top-level folder.
fn strip_single_top_dir(dir: &Path) -> Result<()> {
    let entries: Vec<PathBuf> = fs::read_dir(dir)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>()?;
    if entries.len() != 1 || !entries[0].is_dir() {
        return Ok(());
    }
    let top = &entries[0];
    let tmp = dir.with_extension("unwrapped");
    fs::rename(top, &tmp)?;
    fs::remove_dir(dir)?;
    fs::rename(&tmp, dir)?;
    Ok(())
}

fn read_installed(dir: &Path) -> Result<Option<Installed>> {
    let Ok(text) = fs::read_to_string(dir.join(MARKER_FILE)) else { return Ok(None) };
    let m: Marker = toml::from_str(&text).map_err(|e| Error::Other(anyhow::anyhow!("{}: {e}", dir.display())))?;
    Ok(Some(Installed {
        name: m.name,
        version: m.version,
        dir: dir.to_path_buf(),
        source: m.source,
        sha256: m.sha256,
        installed_at: m.installed_at,
    }))
}

/// Every installed component version, sorted by name and version.
pub fn list(paths: &Paths) -> Result<Vec<Installed>> {
    let mut out = Vec::new();
    let Ok(names) = fs::read_dir(paths.components()) else { return Ok(out) };
    for n in names.flatten() {
        if !n.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Ok(versions) = fs::read_dir(n.path()) else { continue };
        for v in versions.flatten() {
            let name = v.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if let Some(c) = read_installed(&v.path())? {
                out.push(c);
            }
        }
    }
    out.sort_by(|a, b| (a.name.as_str(), a.version.as_str()).cmp(&(b.name.as_str(), b.version.as_str())));
    Ok(out)
}

/// The installed `name` at `version`, or the most recently installed one when no version is given.
pub fn find(paths: &Paths, name: &str, version: Option<&str>) -> Result<Installed> {
    let all = list(paths)?;
    let mut matches: Vec<Installed> = all.into_iter().filter(|c| c.name == name && version.is_none_or(|v| c.version == v)).collect();
    matches.sort_by_key(|c| c.installed_at);
    matches.pop().ok_or_else(|| {
        let hint = match version {
            Some(v) => format!("{name}@{v}"),
            None => name.to_string(),
        };
        Error::NotFound(format!("graphics component {hint} is not installed (run `kadeh graphics install {hint}`)"))
    })
}

/// Remove one installed version, or every version when `version` is `None`.
pub fn remove(paths: &Paths, name: &str, version: Option<&str>) -> Result<Vec<String>> {
    let victims: Vec<Installed> = list(paths)?.into_iter().filter(|c| c.name == name && version.is_none_or(|v| c.version == v)).collect();
    if victims.is_empty() {
        return Err(Error::NotFound(format!("graphics component {name}")));
    }
    let mut removed = Vec::new();
    for c in victims {
        util::remove_any(&c.dir)?;
        removed.push(format!("{}@{}", c.name, c.version));
    }
    Ok(removed)
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_name_and_version() {
        assert_eq!(parse_spec("dxmt").unwrap(), ("dxmt".into(), None));
        assert_eq!(parse_spec("dxvk@3.2.1").unwrap(), ("dxvk".into(), Some("3.2.1".into())));
        assert!(parse_spec("dxvk@").is_err());
        assert!(parse_spec("dxvk@../x").is_err());
    }

    #[test]
    fn catalog_defaults_are_pinned_where_a_digest_exists() {
        for s in CATALOG {
            if let Some(p) = s.pinned.iter().find(|p| p.version == s.default_version) {
                assert_eq!(p.sha256.len(), 64, "{}", s.name);
            }
            if s.archive == Archive::LocalOnly {
                assert!(s.url.is_none(), "{}", s.name);
            }
        }
        assert!(spec("nope").is_err());
    }
}
