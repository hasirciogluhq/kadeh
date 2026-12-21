//! bottle create|list|info|set|reset|rm|keepalive.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Result, bail};
use kadeh_proto::{ApiError, BottleConfig, BottleInfo, Dx12, DebugPreset, ErrorCode, Graphics, Profile, Reply, Request, VulkanDriver};

use super::{print_json, unexpected};
use crate::app::App;
use crate::cli::{BottleCmd, BottleCreateArgs};
use crate::out;

pub async fn bottle(app: &App, cmd: BottleCmd) -> Result<i32> {
    match cmd {
        BottleCmd::Create(args) => create(app, args).await,
        BottleCmd::List => list(app).await,
        BottleCmd::Info { name } => info(app, &name).await,
        BottleCmd::Set { name, pairs } => set(app, &name, &pairs).await,
        BottleCmd::Mount { name, drive, path } => {
            // The service may run with another cwd: send an absolute path.
            let abs = std::path::absolute(&path)?;
            let letter = drive.trim_end_matches(':').to_ascii_lowercase();
            let key = format!("mount.{letter}");
            let reply = app
                .call(Request::BottleSet { name: name.clone(), key, value: abs.display().to_string() })
                .await?;
            if app.json {
                return print_json(&reply).map(|_| 0);
            }
            let Reply::Bottle(info) = reply else { return Err(unexpected(&reply)) };
            let shown = info.config.mounts.get(&letter).cloned().unwrap_or(abs);
            println!(
                "mounted {} as {}: in {} (read/write in the sandbox)",
                shown.display(),
                letter.to_ascii_uppercase(),
                out::bold(&name)
            );
            Ok(0)
        }
        BottleCmd::Unmount { name, drive } => {
            let letter = drive.trim_end_matches(':').to_ascii_lowercase();
            let key = format!("mount.{letter}");
            let reply = app.call(Request::BottleSet { name: name.clone(), key, value: String::new() }).await?;
            if app.json {
                return print_json(&reply).map(|_| 0);
            }
            println!("removed drive {}: from {}", letter.to_ascii_uppercase(), out::bold(&name));
            Ok(0)
        }
        BottleCmd::Reset { name } => {
            let reply = app.call(Request::BottleReset { name: name.clone() }).await?;
            if app.json {
                return print_json(&reply).map(|_| 0);
            }
            println!("reset bottle {} (prefix cloned from the template)", out::bold(&name));
            Ok(0)
        }
        BottleCmd::Rm { name, yes } => rm(app, &name, yes).await,
        BottleCmd::Keepalive { name, state } => {
            let enabled = state.enabled();
            let reply = app.call(Request::BottleKeepAlive { bottle: name.clone(), enabled }).await?;
            if app.json {
                return print_json(&reply).map(|_| 0);
            }
            println!("keep_alive for {} is {}", out::bold(&name), if enabled { "on" } else { "off" });
            Ok(0)
        }
    }
}

async fn create(app: &App, args: BottleCreateArgs) -> Result<i32> {
    let request = Request::BottleCreate {
        name: args.name.clone(),
        profile: args.profile.map(Profile::from),
        runtime: args.runtime,
    };
    let reply = app.call(request).await?;
    if app.json {
        return print_json(&reply).map(|_| 0);
    }
    let Reply::Bottle(info) = reply else { return Err(unexpected(&reply)) };
    println!("created bottle {} (runtime {})", out::bold(&info.name), info.config.runtime);
    println!("  profile {}, graphics {}", profile_name(info.config.profile), graphics_name(info.config.graphics));
    println!("next: `kadeh run {} PROGRAM`", info.name);
    Ok(0)
}

async fn list(app: &App) -> Result<i32> {
    let reply = app.call(Request::BottleList).await?;
    if app.json {
        return print_json(&reply).map(|_| 0);
    }
    let Reply::Bottles(bottles) = reply else { return Err(unexpected(&reply)) };
    if bottles.is_empty() {
        println!("no bottles; create one with `kadeh bottle create NAME`");
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = bottles
        .iter()
        .map(|b| {
            vec![
                out::bold(&b.name),
                b.config.runtime.clone(),
                profile_name(b.config.profile).to_owned(),
                graphics_name(b.config.graphics).to_owned(),
                if b.config.sandbox { "on".into() } else { out::yellow("off") },
                if b.config.network { "on".into() } else { "off".into() },
                if b.running.is_empty() { out::dim("-") } else { out::green(b.running.len().to_string()) },
                b.size_bytes.map(out::bytes).unwrap_or_else(|| "-".into()),
            ]
        })
        .collect();
    print!(
        "{}",
        out::table(&["NAME", "RUNTIME", "PROFILE", "GRAPHICS", "SANDBOX", "NETWORK", "RUNNING", "SIZE"], &rows)
    );
    Ok(0)
}

async fn info(app: &App, name: &str) -> Result<i32> {
    let reply = app.call(Request::BottleInfo { name: name.to_owned() }).await?;
    if app.json {
        return print_json(&reply).map(|_| 0);
    }
    let Reply::Bottle(info) = reply else { return Err(unexpected(&reply)) };
    print_info(&info);
    Ok(0)
}

fn print_info(info: &BottleInfo) {
    println!("{}  {}", out::bold(&info.name), out::dim(info.path.display().to_string()));
    for (key, value) in config_pairs(&info.config) {
        println!("  {:<18} {}", key, value);
    }
    if !info.running.is_empty() {
        let ids: Vec<String> = info.running.iter().map(|i| i.to_string()).collect();
        println!("  {:<18} {}", "running", ids.join(", "));
    }
    if let Some(size) = info.size_bytes {
        println!("  {:<18} {}", "size", out::bytes(size));
    }
}

/// Key/value rows of a bottle configuration, in `bottle set` key spelling.
fn config_pairs(c: &BottleConfig) -> Vec<(String, String)> {
    let mut rows = vec![
        ("runtime".to_owned(), c.runtime.clone()),
        ("profile".to_owned(), profile_name(c.profile).to_owned()),
        ("graphics".to_owned(), graphics_name(c.graphics).to_owned()),
        ("dx12".to_owned(), dx12_name(c.dx12).to_owned()),
        ("vulkan".to_owned(), vulkan_name(c.vulkan).to_owned()),
        ("network".to_owned(), c.network.to_string()),
        ("sandbox".to_owned(), c.sandbox.to_string()),
        ("avx".to_owned(), c.avx.to_string()),
        ("retina".to_owned(), c.retina.to_string()),
        ("debug".to_owned(), preset_name(c.debug).to_owned()),
        ("memory_limit_mb".to_owned(), c.memory_limit_mb.map(|m| m.to_string()).unwrap_or_else(|| "-".into())),
        ("memory_policy".to_owned(), format!("{:?}", c.memory_policy).to_lowercase()),
        ("kill_first".to_owned(), if c.kill_first.is_empty() { "-".into() } else { c.kill_first.join(",") }),
        ("restart".to_owned(), format!("{:?}", c.restart).to_lowercase()),
        ("keep_alive".to_owned(), c.keep_alive.to_string()),
    ];
    for (k, v) in &c.env {
        rows.push((format!("env.{k}"), v.clone()));
    }
    for (k, v) in &c.dll_overrides {
        rows.push((format!("dll.{k}"), v.clone()));
    }
    for (k, v) in &c.mounts {
        rows.push((format!("mount.{k}"), v.display().to_string()));
    }
    rows
}

async fn set(app: &App, name: &str, pairs: &[String]) -> Result<i32> {
    let mut last = None;
    for pair in pairs {
        let Some((key, value)) = pair.split_once('=') else {
            let err = ApiError::new(ErrorCode::InvalidArgument, format!("`{pair}` is not KEY=VALUE"))
                .with_hint("example: kadeh bottle set NAME graphics=d3dmetal network=false");
            bail!(err);
        };
        let reply = app
            .call(Request::BottleSet { name: name.to_owned(), key: key.to_owned(), value: value.to_owned() })
            .await?;
        last = Some(reply);
    }
    let Some(reply) = last else { return Ok(0) };
    if app.json {
        return print_json(&reply).map(|_| 0);
    }
    let Reply::Bottle(info) = reply else { return Err(unexpected(&reply)) };
    println!("updated {} ({} key{})", out::bold(name), pairs.len(), if pairs.len() == 1 { "" } else { "s" });
    print_info(&info);
    Ok(0)
}

async fn rm(app: &App, name: &str, yes: bool) -> Result<i32> {
    if !yes {
        if !std::io::stdin().is_terminal() {
            let err = ApiError::new(ErrorCode::InvalidArgument, "refusing to delete without confirmation")
                .with_hint("pass --yes to delete without asking");
            bail!(err);
        }
        print!("delete bottle {} and its prefix? This cannot be undone. [y/N] ", out::bold(name));
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("kept {name}");
            return Ok(1);
        }
    }
    let reply = app.call(Request::BottleRemove { name: name.to_owned() }).await?;
    if app.json {
        return print_json(&reply).map(|_| 0);
    }
    println!("deleted bottle {}", out::bold(name));
    Ok(0)
}

pub fn profile_name(p: Option<Profile>) -> &'static str {
    match p {
        None => "-",
        Some(Profile::Default) => "default",
        Some(Profile::Game) => "game",
        Some(Profile::Steam) => "steam",
        Some(Profile::Untrusted) => "untrusted",
    }
}

pub fn graphics_name(g: Graphics) -> &'static str {
    match g {
        Graphics::Wined3d => "wined3d",
        Graphics::D3dmetal => "d3dmetal",
        Graphics::Dxvk => "dxvk",
        Graphics::Dxmt => "dxmt",
        Graphics::DxvkMacos => "dxvk-macos",
    }
}

pub fn dx12_name(d: Dx12) -> &'static str {
    match d {
        Dx12::Runtime => "runtime",
        Dx12::D3dmetal => "d3dmetal",
        Dx12::VkD3dProton => "vkd3d-proton",
    }
}

pub fn vulkan_name(v: VulkanDriver) -> &'static str {
    match v {
        VulkanDriver::MoltenvkBundled => "moltenvk-bundled",
        VulkanDriver::Moltenvk => "moltenvk",
        VulkanDriver::Kosmickrisp => "kosmickrisp",
    }
}

pub fn preset_name(p: DebugPreset) -> &'static str {
    match p {
        DebugPreset::Off => "off",
        DebugPreset::Errors => "errors",
        DebugPreset::Crash => "crash",
        DebugPreset::Graphics => "graphics",
        DebugPreset::Input => "input",
        DebugPreset::Sync => "sync",
        DebugPreset::Full => "full",
    }
}
