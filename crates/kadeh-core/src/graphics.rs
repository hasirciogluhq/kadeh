//! Per-bottle graphics backends, applied at launch.
//!
//! For one launch this module:
//! 1. restores every managed DLL in the prefix from the runtime's template (so a switch
//!    never leaves a DLL of the previous backend behind), then
//! 2. copies the chosen component's PE DLLs into `system32`/`syswow64` (APFS clones),
//! 3. builds a runtime overlay (a cloned runtime plus the component's unix libraries) when a
//!    component needs one, and
//! 4. returns the WINEDLLOVERRIDES entries and the `VK_DRIVER_FILES` ICD for the Vulkan loader.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use kadeh_proto::{BottleConfig, Dx12, Graphics, VulkanDriver};

use crate::components::{self, Installed};
use crate::runtime::{self, Runtime};
use crate::util;
use crate::{bottle, Error, Paths, Result};

/// DLL names a backend may place in a prefix. Restored from the template on every launch.
pub const MANAGED_DLLS: &[&str] = &[
    "d3d8", "d3d9", "d3d10", "d3d10_1", "d3d10core", "d3d11", "d3d12", "d3d12core", "dxgi", "nvapi64", "nvngx", "winemetal",
];

/// What one component contributes to a launch.
pub struct Recipe {
    pub component: &'static str,
    /// (directory inside the component, prefix system directory).
    pub dll_dirs: &'static [(&'static str, &'static str)],
    /// Unix libraries (`x86_64-unix`) copied into the runtime overlay.
    pub unix_dir: Option<&'static str>,
    /// WINEDLLOVERRIDES entry for the DLLs above.
    pub overrides: &'static str,
}

const DXMT: Recipe = Recipe {
    component: "dxmt",
    dll_dirs: &[("x86_64-windows", "system32"), ("i386-windows", "syswow64")],
    unix_dir: Some("x86_64-unix"),
    overrides: "d3d10core,d3d11,dxgi=n,b",
};
const DXVK: Recipe = Recipe {
    component: "dxvk",
    dll_dirs: &[("x64", "system32"), ("x32", "syswow64")],
    unix_dir: None,
    overrides: "d3d8,d3d9,d3d10core,d3d11,dxgi=n,b",
};
const DXVK_MACOS: Recipe = Recipe {
    component: "dxvk-macos",
    dll_dirs: &[("x64", "system32"), ("x32", "syswow64")],
    unix_dir: None,
    overrides: "d3d9,d3d10,d3d10_1,d3d10core,d3d11,dxgi=n,b",
};
const VKD3D_PROTON: Recipe = Recipe {
    component: "vkd3d-proton",
    dll_dirs: &[("x64", "system32"), ("x86", "syswow64")],
    unix_dir: None,
    overrides: "d3d12,d3d12core=n,b",
};

/// The component behind a D3D10/11 backend. `None` for wined3d and D3DMetal (the runtime has them).
pub fn graphics_recipe(g: Graphics) -> Option<&'static Recipe> {
    match g {
        Graphics::Dxmt => Some(&DXMT),
        Graphics::Dxvk => Some(&DXVK),
        Graphics::DxvkMacos => Some(&DXVK_MACOS),
        Graphics::Wined3d | Graphics::D3dmetal => None,
    }
}

/// The component behind a D3D12 choice. `None` when the runtime's own d3d12.dll is used.
pub fn dx12_recipe(d: Dx12) -> Option<&'static Recipe> {
    match d {
        Dx12::VkD3dProton => Some(&VKD3D_PROTON),
        Dx12::Runtime | Dx12::D3dmetal => None,
    }
}

/// True when the bottle's settings need the component `name`.
pub fn uses_component(cfg: &BottleConfig, name: &str) -> bool {
    graphics_recipe(cfg.graphics).is_some_and(|r| r.component == name)
        || dx12_recipe(cfg.dx12).is_some_and(|r| r.component == name)
        || (name == "moltenvk" && cfg.vulkan == VulkanDriver::Moltenvk)
        || (name == "kosmickrisp" && cfg.vulkan == VulkanDriver::Kosmickrisp)
}

/// Remove a component version unless a bottle uses it.
pub fn remove_component(paths: &Paths, name: &str, version: Option<&str>) -> Result<Vec<String>> {
    for b in bottle::names(paths)? {
        if let Ok(cfg) = bottle::load_config(paths, &b)
            && uses_component(&cfg, name)
        {
            return Err(Error::InvalidArgument(format!(
                "bottle {b} uses {name}; set its graphics, dx12 or vulkan key to another value first"
            )));
        }
    }
    components::remove(paths, name, version)
}

/// Result of [`prepare`]: what the launch plan must use.
#[derive(Debug, Default)]
pub struct Setup {
    /// The overlay runtime to launch with, when a component needs unix libraries.
    pub runtime: Option<Runtime>,
    /// WINEDLLOVERRIDES entries (`dll=mode`), before the bottle's own overrides.
    pub overrides: Vec<String>,
    /// Environment for the Vulkan loader (`VK_DRIVER_FILES`).
    pub env: BTreeMap<String, String>,
}

/// Make the bottle's prefix and runtime match `cfg`. `rt` is the bottle's resolved runtime,
/// `prefix` its WINEPREFIX. Safe to call on every launch.
pub fn prepare(paths: &Paths, cfg: &BottleConfig, rt: &Runtime, prefix: &Path) -> Result<Setup> {
    // The reference DLLs come from the base runtime's template: a `-d3dmetal` or overlay
    // template holds GPTK's or a component's DLLs, which must not be the "clean" state.
    let base = base_runtime_name(&rt.name);
    if !runtime::has_template(paths, base) {
        return Err(Error::NotFound(format!("template prefix of runtime {base} (run `kadeh bottle reset` after building it)")));
    }
    restore_managed(&paths.template_prefix(base), prefix)?;

    let mut setup = Setup::default();
    let mut unix_inputs: Vec<(PathBuf, String)> = Vec::new();
    let recipes = [graphics_recipe(cfg.graphics), dx12_recipe(cfg.dx12)];
    for recipe in recipes.into_iter().flatten() {
        let comp = components::find(paths, recipe.component, None)?;
        for (sub, sysdir) in recipe.dll_dirs {
            copy_dlls(&comp.dir.join(sub), &prefix.join("drive_c/windows").join(sysdir))?;
        }
        setup.overrides.push(recipe.overrides.to_string());
        if let Some(unix) = recipe.unix_dir {
            unix_inputs.push((comp.dir.join(unix), format!("{}-{}", comp.name, comp.version)));
        }
    }

    if !unix_inputs.is_empty() {
        setup.runtime = Some(overlay(paths, rt, &unix_inputs)?);
    }
    let rt_now = setup.runtime.as_ref().unwrap_or(rt);

    let icd = match cfg.vulkan {
        VulkanDriver::MoltenvkBundled => {
            let p = rt_now.root.join("share/vulkan/icd.d/MoltenVK_icd.json");
            p.is_file().then_some(p)
        }
        VulkanDriver::Moltenvk => Some(component_file(paths, "moltenvk", "MoltenVK/dynamic/dylib/macOS/MoltenVK_icd.json")?),
        VulkanDriver::Kosmickrisp => Some(component_file(paths, "kosmickrisp", "kosmickrisp_mesa_icd.json")?),
    };
    if let Some(p) = icd {
        setup.env.insert("VK_DRIVER_FILES".into(), p.display().to_string());
    }
    Ok(setup)
}

/// `wine-devel-11.23-d3dmetal+dxmt-0.81` -> `wine-devel-11.23`.
fn base_runtime_name(name: &str) -> &str {
    let plain = name.split('+').next().unwrap_or(name);
    plain.strip_suffix("-d3dmetal").unwrap_or(plain)
}

fn component_file(paths: &Paths, name: &str, rel: &str) -> Result<PathBuf> {
    let comp: Installed = components::find(paths, name, None)?;
    let p = comp.dir.join(rel);
    if !p.is_file() {
        return Err(Error::NotFound(format!("{rel} in {name}@{} (the component looks incomplete)", comp.version)));
    }
    Ok(p)
}

/// Copy every managed DLL from the template back into the prefix, or delete it when the
/// template has none. This is what keeps switches clean.
fn restore_managed(template: &Path, prefix: &Path) -> Result<()> {
    for sysdir in ["system32", "syswow64"] {
        for name in MANAGED_DLLS {
            let file = format!("{name}.dll");
            let src = template.join("drive_c/windows").join(sysdir).join(&file);
            let dst = prefix.join("drive_c/windows").join(sysdir).join(&file);
            if src.is_file() {
                util::clone_tree(&src, &dst)?;
            } else {
                util::remove_any(&dst)?;
            }
        }
    }
    Ok(())
}

/// Copy every `*.dll` of `src` into `dst` (clonefile). A missing `src` means a broken component.
fn copy_dlls(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return Err(Error::NotFound(format!("{} (the component looks incomplete)", src.display())));
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name.to_string_lossy().to_ascii_lowercase().ends_with(".dll") {
            continue;
        }
        util::clone_tree(&entry.path(), &dst.join(&name))?;
    }
    Ok(())
}

/// Runtime overlay: a clone of `rt` with the unix libraries of the given components copied
/// into `lib/wine/x86_64-unix`. Reused while the key and the runtime binary stay the same.
fn overlay(paths: &Paths, rt: &Runtime, inputs: &[(PathBuf, String)]) -> Result<Runtime> {
    let key = inputs.iter().map(|(_, k)| k.as_str()).collect::<Vec<_>>().join("+");
    let root = paths.overlays().join(&rt.name).join(&key);
    let stamp_now = format!("{key} {}", mtime_secs(&rt.wine));
    let stamp_file = root.join(STAMP_FILE);
    let fresh = fs::read_to_string(&stamp_file).ok().as_deref() == Some(stamp_now.as_str());
    if !fresh {
        util::remove_any(&root)?;
        util::clone_contents(&rt.root, &root)?;
        let dst = root.join("lib/wine/x86_64-unix");
        fs::create_dir_all(&dst)?;
        for (src, _) in inputs {
            for entry in fs::read_dir(src)? {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    util::clone_tree(&entry.path(), &dst.join(entry.file_name()))?;
                }
            }
        }
        util::write_atomic(&stamp_file, &stamp_now)?;
    }
    let rel = |p: &Path| -> Result<PathBuf> {
        p.strip_prefix(&rt.root)
            .map(|r| root.join(r))
            .map_err(|_| Error::Other(anyhow::anyhow!("{} is not inside runtime {}", p.display(), rt.name)))
    };
    Ok(Runtime {
        name: format!("{}+{key}", rt.name),
        root: root.clone(),
        wine: rel(&rt.wine)?,
        wineserver: rel(&rt.wineserver)?,
        d3dmetal: rt.d3dmetal,
    })
}

const STAMP_FILE: &str = "kadeh-overlay.stamp";

fn mtime_secs(p: &Path) -> u64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipes_cover_the_backends() {
        assert!(graphics_recipe(Graphics::Wined3d).is_none());
        assert!(graphics_recipe(Graphics::D3dmetal).is_none());
        assert_eq!(graphics_recipe(Graphics::Dxmt).unwrap().component, "dxmt");
        assert_eq!(graphics_recipe(Graphics::DxvkMacos).unwrap().component, "dxvk-macos");
        assert!(dx12_recipe(Dx12::Runtime).is_none());
        assert_eq!(dx12_recipe(Dx12::VkD3dProton).unwrap().component, "vkd3d-proton");
    }

    #[test]
    fn usage_follows_the_config() {
        let cfg = BottleConfig { graphics: Graphics::Dxvk, vulkan: VulkanDriver::Kosmickrisp, ..BottleConfig::default() };
        assert!(uses_component(&cfg, "dxvk"));
        assert!(uses_component(&cfg, "kosmickrisp"));
        assert!(!uses_component(&cfg, "moltenvk"));
        assert!(!uses_component(&cfg, "dxmt"));
    }

    #[test]
    fn overrides_name_the_managed_dlls() {
        for r in [&DXMT, &DXVK, &DXVK_MACOS, &VKD3D_PROTON] {
            for dll in r.overrides.split('=').next().unwrap().split(',') {
                assert!(MANAGED_DLLS.contains(&dll), "{dll} must be restored on switch");
            }
        }
    }
}
