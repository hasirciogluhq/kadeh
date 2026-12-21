//! Bottles under `<root>/bottles/<name>`: a `bottle.toml` plus a `prefix/` cloned from the
//! runtime's template prefix with APFS clonefile.
//!
//! The template is built once per runtime with `wineboot --init` and then isolated: the
//! `z:` drive is removed and the user's shell folders (Desktop, Documents, ...) become
//! empty real directories instead of links into the macOS home.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use kadeh_proto::{BottleConfig, BottleInfo, DebugPreset, Graphics, MemoryPolicy, Profile, RestartPolicy};
use serde::de::DeserializeOwned;

use crate::config::Config;
use crate::launch::wine_env;
use crate::runtime::{self, Runtime};
use crate::util;
use crate::{Error, Paths, Progress, Result};

pub const CONFIG_FILE: &str = "bottle.toml";

/// Bottle names: `[a-z0-9][a-z0-9_-]{0,63}`.
pub fn validate_name(name: &str) -> Result<()> {
    let ok = (1..=64).contains(&name.len())
        && name.bytes().enumerate().all(|(i, c)| match c {
            b'a'..=b'z' | b'0'..=b'9' => true,
            b'_' | b'-' => i > 0,
            _ => false,
        });
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidArgument(format!("invalid bottle name {name:?}: use [a-z0-9][a-z0-9_-]{{0,63}}")))
    }
}

/// Defaults for a profile (graphics, network, avx, debug...). `runtime` is filled in by the caller.
pub fn profile_config(profile: Profile) -> BottleConfig {
    let base = BottleConfig { profile: Some(profile), ..BottleConfig::default() };
    match profile {
        Profile::Default => base,
        Profile::Game | Profile::Steam => BottleConfig {
            graphics: Graphics::D3dmetal,
            avx: true,
            debug: DebugPreset::Off,
            memory_policy: MemoryPolicy::KillHelpers,
            kill_first: vec!["steamwebhelper.exe".into()],
            keep_alive: false,
            ..base
        },
        Profile::Untrusted => BottleConfig { network: false, ..base },
    }
}

/// Run `wineboot --init` into `<root>/templates/<runtime>/prefix`, then isolate it:
/// remove the `z:` drive and replace the user shell-folder symlinks with real dirs.
pub fn build_template(paths: &Paths, runtime: &Runtime, progress: Progress) -> Result<()> {
    let dir = paths.templates().join(&runtime.name);
    util::remove_any(&dir)?;
    let prefix = paths.template_prefix(&runtime.name);
    let home = dir.join("home");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(prefix.parent().unwrap_or(&dir))?;
    let tmp = util::wine_tmp_dir(&prefix);
    fs::create_dir_all(&tmp)?;

    progress(&format!("building template prefix for {} (wineboot, a few minutes)", runtime.name));
    let started = Instant::now();
    let env = wine_env(runtime, &prefix, &home, &tmp, "-all", "mscoree,mshtml=");
    let mut log = String::new();

    let boot_timeout = Duration::from_secs(Config::load(paths)?.runtime.template_timeout_secs);
    let boot = util::run(
        Command::new(&runtime.wine).args(["wineboot", "--init"]).env_clear().envs(&env).current_dir(&dir),
        boot_timeout,
    );
    append_log(&mut log, "wineboot", &boot);
    let server = util::run(
        Command::new(&runtime.wineserver).arg("-w").env_clear().envs(&env).current_dir(&dir),
        Duration::from_secs(120),
    );
    if server.is_err() {
        let _ = Command::new(&runtime.wineserver).arg("-k").env_clear().envs(&env).status();
    }
    append_log(&mut log, "wineserver -w", &server);
    fs::write(dir.join("build.log"), &log)?;

    if !prefix.join("system.reg").is_file() {
        let why = match boot {
            Err(e) => e.to_string(),
            Ok(_) => "no system.reg after wineboot".into(),
        };
        return Err(Error::Other(anyhow::anyhow!(
            "template build for {} failed: {why} (log: {})",
            runtime.name,
            dir.join("build.log").display()
        )));
    }
    isolate_prefix(&prefix)?;
    util::remove_any(&home)?;
    util::remove_any(&tmp)?;
    progress(&format!("template for {} ready in {:.0}s", runtime.name, started.elapsed().as_secs_f64()));
    Ok(())
}

fn append_log(log: &mut String, what: &str, res: &Result<std::process::Output>) {
    log.push_str(&format!("== {what}\n"));
    match res {
        Ok(out) => {
            log.push_str(&String::from_utf8_lossy(&out.stdout));
            log.push_str(&String::from_utf8_lossy(&out.stderr));
            log.push_str(&format!("exit: {}\n", out.status));
        }
        Err(e) => log.push_str(&format!("error: {e}\n")),
    }
}

/// Remove absolute `dosdevices` links (the `z:` drive points at `/`) and replace every
/// symlink under `drive_c/users/*/` with an empty directory.
fn isolate_prefix(prefix: &Path) -> Result<()> {
    if let Ok(rd) = fs::read_dir(prefix.join("dosdevices")) {
        for e in rd.flatten() {
            let p = e.path();
            if util::is_symlink(&p) {
                let absolute = fs::read_link(&p).map(|t| t.is_absolute()).unwrap_or(false);
                if absolute {
                    util::remove_any(&p)?;
                }
            }
        }
    }
    if let Ok(users) = fs::read_dir(prefix.join("drive_c/users")) {
        for user in users.flatten() {
            if !user.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            for entry in fs::read_dir(user.path())?.flatten() {
                let p = entry.path();
                if util::is_symlink(&p) {
                    util::remove_any(&p)?;
                    fs::create_dir_all(&p)?;
                }
            }
        }
    }
    Ok(())
}

/// Bottle names with a `bottle.toml`, sorted.
pub fn names(paths: &Paths) -> Result<Vec<String>> {
    let mut out = Vec::new();
    match fs::read_dir(paths.bottles()) {
        Ok(rd) => {
            for e in rd {
                let e = e?;
                if e.path().join(CONFIG_FILE).is_file() {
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

/// `running` is left empty and `size_bytes` is `None`; the service fills in running
/// processes, and [`info`] computes the size (it walks the whole prefix).
pub fn list(paths: &Paths) -> Result<Vec<BottleInfo>> {
    let mut out = Vec::new();
    for name in names(paths)? {
        let config = load_config(paths, &name)?;
        out.push(BottleInfo { path: paths.bottle(&name), name, config, running: Vec::new(), size_bytes: None });
    }
    Ok(out)
}

pub fn create(
    paths: &Paths,
    name: &str,
    profile: Option<Profile>,
    runtime_name: Option<&str>,
    progress: Progress,
) -> Result<BottleInfo> {
    validate_name(name)?;
    paths.ensure()?;
    if paths.bottle(name).exists() {
        return Err(Error::AlreadyExists(format!("bottle {name}")));
    }
    let global = Config::load(paths)?;
    let rt = pick_runtime(paths, &global, profile, runtime_name, progress)?;
    if !runtime::has_template(paths, &rt.name) {
        progress(&format!("runtime {} has no template yet, building it", rt.name));
        build_template(paths, &rt, progress)?;
    }

    let mut config = match profile {
        Some(p) => global.profile_config(p)?,
        None => BottleConfig::default(),
    };
    config.runtime = rt.name.clone();

    let result = (|| -> Result<()> {
        let started = Instant::now();
        progress(&format!("cloning template {} into bottle {name}", rt.name));
        util::clone_tree(&paths.template_prefix(&rt.name), &paths.bottle_prefix(name))?;
        save_config(paths, name, &config)?;
        progress(&format!("bottle {name} cloned in {:.1}s", started.elapsed().as_secs_f64()));
        Ok(())
    })();
    if let Err(e) = result {
        let _ = util::remove_any(&paths.bottle(name));
        return Err(e);
    }
    info(paths, name)
}

fn pick_runtime(
    paths: &Paths,
    global: &Config,
    profile: Option<Profile>,
    requested: Option<&str>,
    progress: Progress,
) -> Result<Runtime> {
    if let Some(name) = requested {
        return runtime::resolve(paths, name);
    }
    let base = runtime::default_name(paths)?
        .ok_or_else(|| Error::NotFound("runtime: none installed (run `kadeh runtime install`)".into()))?;
    let wants_d3dmetal = match profile {
        Some(p) => global.profile_config(p)?.graphics == Graphics::D3dmetal,
        None => false,
    };
    let base_rt = runtime::resolve(paths, &base)?;
    if wants_d3dmetal && !base_rt.d3dmetal {
        let variant = format!("{base}-d3dmetal");
        if let Ok(rt) = runtime::resolve(paths, &variant) {
            return Ok(rt);
        }
        progress(&format!("no {variant} runtime: graphics=d3dmetal will fail until `kadeh gptk import {base}` runs"));
    }
    Ok(base_rt)
}

pub fn info(paths: &Paths, name: &str) -> Result<BottleInfo> {
    let config = load_config(paths, name)?;
    let path = paths.bottle(name);
    let size_bytes = util::disk_usage(&path);
    Ok(BottleInfo { name: name.to_string(), path, config, running: Vec::new(), size_bytes })
}

pub fn load_config(paths: &Paths, name: &str) -> Result<BottleConfig> {
    let file = paths.bottle_config(name);
    let text = match fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Error::NotFound(format!("bottle {name}"))),
        Err(e) => return Err(e.into()),
    };
    toml::from_str(&text).map_err(|e| Error::Other(anyhow::anyhow!("{}: {e}", file.display())))
}

pub fn save_config(paths: &Paths, name: &str, config: &BottleConfig) -> Result<()> {
    let text = toml::to_string(config).map_err(|e| Error::Other(e.into()))?;
    util::write_atomic(&paths.bottle_config(name), &text)
}

/// `key` is a `BottleConfig` field (`graphics`, `network`, `sandbox`, `avx`, `retina`,
/// `debug`, `runtime`, `profile`) or `env.<NAME>` / `dll.<name>`; an empty value removes
/// an `env.`/`dll.` entry.
///
/// Also: `memory_limit_mb` (empty = none), `memory_policy` (`warn`|`kill_helpers`),
/// `kill_first` (comma list of exe names), `restart` (`never`|`on_failure`), `keep_alive`,
/// `mount.<drive>` (absolute host dir shown as that Wine drive; empty value unmounts).
pub fn set(paths: &Paths, name: &str, key: &str, value: &str) -> Result<BottleInfo> {
    let mut config = load_config(paths, name)?;
    apply_key(paths, &mut config, key, value)?;
    if key.starts_with("mount.") {
        crate::mounts::sync(&paths.bottle_prefix(name), &config.mounts)?;
    }
    save_config(paths, name, &config)?;
    info(paths, name)
}

fn apply_key(paths: &Paths, c: &mut BottleConfig, key: &str, value: &str) -> Result<()> {
    if let Some(var) = key.strip_prefix("env.") {
        return set_map(&mut c.env, var, value, key);
    }
    if let Some(dll) = key.strip_prefix("dll.") {
        return set_map(&mut c.dll_overrides, dll, value, key);
    }
    if let Some(drive) = key.strip_prefix("mount.") {
        let letter = crate::mounts::parse_drive(drive)?.to_string();
        if value.is_empty() {
            c.mounts.remove(&letter);
        } else {
            c.mounts.insert(letter, crate::mounts::host_path(Path::new(value))?);
        }
        return Ok(());
    }
    match key {
        "graphics" => c.graphics = parse_enum(key, value)?,
        "dx12" => c.dx12 = parse_enum(key, value)?,
        "vulkan" => c.vulkan = parse_enum(key, value)?,
        "network" => c.network = parse_bool(key, value)?,
        "sandbox" => c.sandbox = parse_bool(key, value)?,
        "avx" => c.avx = parse_bool(key, value)?,
        "retina" => c.retina = parse_bool(key, value)?,
        "keep_alive" => c.keep_alive = parse_bool(key, value)?,
        "debug" => c.debug = parse_enum(key, value)?,
        "memory_policy" => c.memory_policy = parse_enum(key, value)?,
        "restart" => c.restart = parse_enum::<RestartPolicy>(key, value)?,
        "memory_limit_mb" => {
            c.memory_limit_mb = if value.is_empty() {
                None
            } else {
                Some(value.parse().map_err(|_| Error::InvalidArgument(format!("{key}: not a number: {value:?}")))?)
            }
        }
        "kill_first" => {
            c.kill_first = value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
        }
        "runtime" => {
            runtime::resolve(paths, value)?;
            c.runtime = value.to_string();
        }
        "profile" => {
            c.profile = if value.is_empty() || value == "none" { None } else { Some(parse_enum::<Profile>(key, value)?) };
        }
        _ => {
            return Err(Error::InvalidArgument(format!(
                "unknown key {key:?}; keys: graphics dx12 vulkan network sandbox avx retina debug runtime profile \
                 memory_limit_mb memory_policy kill_first restart keep_alive env.<NAME> dll.<name> mount.<drive>"
            )))
        }
    }
    Ok(())
}

fn set_map(map: &mut BTreeMap<String, String>, k: &str, v: &str, key: &str) -> Result<()> {
    if k.is_empty() {
        return Err(Error::InvalidArgument(format!("{key}: missing name")));
    }
    if v.is_empty() {
        map.remove(k);
    } else {
        map.insert(k.to_string(), v.to_string());
    }
    Ok(())
}

fn parse_enum<T: DeserializeOwned>(key: &str, value: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(value.to_string()))
        .map_err(|_| Error::InvalidArgument(format!("{key}: invalid value {value:?}")))
}

fn parse_bool(key: &str, value: &str) -> Result<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => Err(Error::InvalidArgument(format!("{key}: expected true or false, got {value:?}"))),
    }
}

/// Re-clone the prefix from the template of the bottle's runtime; `bottle.toml` is kept.
pub fn reset(paths: &Paths, name: &str, progress: Progress) -> Result<BottleInfo> {
    let config = load_config(paths, name)?;
    let rt = runtime::resolve(paths, &config.runtime)?;
    if !runtime::has_template(paths, &rt.name) {
        build_template(paths, &rt, progress)?;
    }
    let prefix = paths.bottle_prefix(name);
    progress(&format!("re-cloning bottle {name} from {}", rt.name));
    let old_tmp = util::wine_tmp_dir(&prefix);
    util::remove_any(&old_tmp)?;
    util::clone_tree(&paths.template_prefix(&rt.name), &prefix)?;
    info(paths, name)
}

pub fn remove(paths: &Paths, name: &str) -> Result<()> {
    if !paths.bottle_config(name).is_file() {
        return Err(Error::NotFound(format!("bottle {name}")));
    }
    util::remove_any(&util::wine_tmp_dir(&paths.bottle_prefix(name)))?;
    util::remove_any(&paths.bottle(name))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_bottle_names() {
        for ok in ["cs2", "a", "my-bottle_2", "0x"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-cs2", "_x", "CS2", "a b", "a/b", &"x".repeat(65)] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn profiles_have_expected_defaults() {
        let cs2 = profile_config(Profile::Game);
        assert_eq!(cs2.graphics, Graphics::D3dmetal);
        assert!(cs2.avx);
        assert_eq!(cs2.debug, DebugPreset::Off);
        assert_eq!(cs2.memory_policy, MemoryPolicy::KillHelpers);
        assert_eq!(cs2.kill_first, vec!["steamwebhelper.exe".to_string()]);
        assert_eq!(cs2.restart, RestartPolicy::Never);
        let untrusted = profile_config(Profile::Untrusted);
        assert!(!untrusted.network);
        assert!(untrusted.sandbox);
        assert_eq!(profile_config(Profile::Default).graphics, Graphics::Wined3d);
    }

    #[test]
    fn mount_keys_add_and_remove_drives() {
        let paths = Paths::at("/nonexistent-kadeh-root");
        let mut c = BottleConfig::default();
        let dir = fs::canonicalize(std::env::temp_dir()).unwrap();
        apply_key(&paths, &mut c, "mount.D:", dir.to_str().unwrap()).unwrap();
        assert_eq!(c.mounts.get("d"), Some(&dir));
        assert!(apply_key(&paths, &mut c, "mount.c", dir.to_str().unwrap()).is_err());
        assert!(apply_key(&paths, &mut c, "mount.e", "relative").is_err());
        apply_key(&paths, &mut c, "mount.d", "").unwrap();
        assert!(c.mounts.is_empty());
    }

    #[test]
    fn parses_config_values() {
        assert!(parse_bool("k", "on").unwrap());
        assert!(!parse_bool("k", "0").unwrap());
        assert!(parse_bool("k", "maybe").is_err());
        assert_eq!(parse_enum::<DebugPreset>("debug", "graphics").unwrap(), DebugPreset::Graphics);
        assert!(parse_enum::<Graphics>("graphics", "vulkan").is_err());
    }
}
