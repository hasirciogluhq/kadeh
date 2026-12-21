//! config path|show|get|set|unset|edit|init|validate: settings in config.toml. The command reads
//! and writes the file directly, so it works without the service.

use std::process::Command;

use anyhow::{bail, Context, Result};
use kadeh_core::config::{self as settings, Config};
use serde_json::json;

use crate::app::App;
use crate::cli::ConfigCmd;
use crate::out;

pub fn run(app: &App, cmd: ConfigCmd) -> Result<i32> {
    match cmd {
        ConfigCmd::Path => {
            println!("{}", app.paths.config_file().display());
            Ok(0)
        }
        ConfigCmd::Show => show(app),
        ConfigCmd::Get { key } => get(app, &key),
        ConfigCmd::Set { key, value } => set(app, &key, &value),
        ConfigCmd::Unset { key } => unset(app, &key),
        ConfigCmd::Edit => edit(app),
        ConfigCmd::Init { force } => {
            let file = settings::init(&app.paths, force)?;
            println!("{} {}", out::green("wrote"), file.display());
            Ok(0)
        }
        ConfigCmd::Validate => validate(app),
    }
}

/// The effective value as shown to people: `(unset)` when the key has no value.
fn shown(cfg: &Config, key: &str) -> Result<String> {
    Ok(settings::value_of(cfg, key)?.unwrap_or_else(|| "(unset)".into()))
}

fn show(app: &App) -> Result<i32> {
    let cfg = Config::load(&app.paths)?;
    let rows = settings::sources(&app.paths)?;
    if app.json {
        let items = rows
            .iter()
            .map(|(info, source)| {
                let value = settings::value_of(&cfg, info.key).ok().flatten();
                json!({ "key": info.key, "value": value, "source": source.label() })
            })
            .collect::<Vec<_>>();
        println!("{}", serde_json::to_string(&items)?);
        return Ok(0);
    }
    let mut table = Vec::new();
    for (info, source) in &rows {
        table.push(vec![info.key.to_string(), shown(&cfg, info.key)?, source.label()]);
    }
    print!("{}", out::table(&["KEY", "VALUE", "SOURCE"], &table));
    println!("{}", out::dim(format!("file: {}", app.paths.config_file().display())));
    Ok(0)
}

fn get(app: &App, key: &str) -> Result<i32> {
    let cfg = Config::load(&app.paths)?;
    // Unset values print nothing, so scripts can test for them.
    if let Some(value) = settings::value_of(&cfg, key)? {
        println!("{value}");
    }
    Ok(0)
}

fn set(app: &App, key: &str, value: &str) -> Result<i32> {
    settings::set_in_file(&app.paths, key, value)?;
    let cfg = Config::load(&app.paths)?;
    println!("{} {key} = {}", out::green("set"), shown(&cfg, key)?);
    report_overrides(app, key)?;
    println!("{}", out::dim(apply_note(key)));
    Ok(0)
}

fn unset(app: &App, key: &str) -> Result<i32> {
    settings::unset_in_file(&app.paths, key)?;
    println!("{} {key}", out::green("unset"));
    report_overrides(app, key)?;
    println!("{}", out::dim(apply_note(key)));
    Ok(0)
}

/// Tell the person when an environment variable hides the value they just wrote.
fn report_overrides(app: &App, key: &str) -> Result<()> {
    for (info, source) in settings::sources(&app.paths)? {
        if info.key == key {
            if let settings::Source::Env(name) = source {
                println!("{}", out::yellow(format!("note: {name} is set and overrides this value in this shell")));
            }
        }
    }
    Ok(())
}

/// When a changed value takes effect.
fn apply_note(key: &str) -> &'static str {
    if key == "watchdog.interval_secs" {
        return "applies after `kadeh service install` (the LaunchAgent carries the interval)";
    }
    let service_only = ["service.", "mcp.", "memory.", "processes.", "sandbox.trace_by_default"];
    if service_only.iter().any(|p| key.starts_with(p)) {
        return "applies when the service next starts: `kadeh service stop`, then `kadeh service start`";
    }
    "applies to the next run, install or watchdog pass"
}

fn edit(app: &App) -> Result<i32> {
    let file = app.paths.config_file();
    if !file.exists() {
        settings::init(&app.paths, false)?;
    }
    let editor = std::env::var("EDITOR").ok().filter(|e| !e.trim().is_empty()).unwrap_or_else(|| "vi".to_string());
    // $EDITOR may carry arguments (`code -w`), so the shell splits it.
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("kadeh-editor")
        .arg(&file)
        .status()
        .with_context(|| format!("starting the editor {editor}"))?;
    if !status.success() {
        bail!("the editor {editor} exited with {status}");
    }
    validate(app)
}

fn validate(app: &App) -> Result<i32> {
    let file = app.paths.config_file();
    if !file.exists() {
        println!("no {} yet: the built-in defaults apply", file.display());
    }
    match Config::load(&app.paths) {
        Ok(_) => {
            println!("{} {}", out::green("valid:"), file.display());
            Ok(0)
        }
        Err(e) => {
            eprintln!("{} {e}", out::red("invalid:"));
            Ok(1)
        }
    }
}
