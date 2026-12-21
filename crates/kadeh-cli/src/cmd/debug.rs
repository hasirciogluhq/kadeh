//! debug diagnose|bundle|sandbox|plan|presets.

use anyhow::Result;
use clap::ValueEnum;
use kadeh_proto::{CheckStatus, DebugPreset, Reply, Request};

use super::{print_json, unexpected};
use crate::app::App;
use crate::cli::{DebugCmd, PresetArg, RunArgs};
use crate::cmd::bottle::preset_name;
use crate::cmd::input;
use crate::cmd::runs;
use crate::out;

pub async fn debug(app: &App, cmd: DebugCmd) -> Result<i32> {
    match cmd {
        DebugCmd::Diagnose { id } => diagnose(app, id).await,
        DebugCmd::Bundle { id } => bundle(app, id).await,
        DebugCmd::Sandbox { id, bottle } => sandbox(app, id, bottle).await,
        DebugCmd::Plan(args) => plan(app, args).await,
        DebugCmd::Presets => presets(app),
        DebugCmd::Input(args) => input::run(app, args).await,
    }
}

async fn diagnose(app: &App, id: u64) -> Result<i32> {
    let reply = app.call(Request::Diagnose { id }).await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    let Reply::Diagnosis(d) = reply else { return Err(unexpected(&reply)) };
    if d.findings.is_empty() {
        println!("no known failure patterns in process {id}");
        return Ok(0);
    }
    for f in &d.findings {
        let sev = match f.severity {
            CheckStatus::Ok => out::green("info"),
            CheckStatus::Warn => out::yellow("warn"),
            CheckStatus::Fail => out::red("fail"),
        };
        println!("{sev}  {}", out::bold(&f.title));
        for e in &f.evidence {
            println!("      {}", out::dim(e));
        }
        if let Some(s) = &f.suggestion {
            println!("      {} {s}", out::cyan("try:"));
        }
    }
    Ok(0)
}

async fn bundle(app: &App, id: u64) -> Result<i32> {
    let reply = app.call(Request::DebugBundle { id }).await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    let Reply::Bundle { path } = reply else { return Err(unexpected(&reply)) };
    println!("{}", path.display());
    Ok(0)
}

async fn sandbox(app: &App, id: Option<u64>, bottle: Option<String>) -> Result<i32> {
    let reply = app.call(Request::SandboxViolations { id, bottle, limit: Some(200) }).await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    let Reply::SandboxViolations(list) = reply else { return Err(unexpected(&reply)) };
    if list.is_empty() {
        println!("no sandbox denials recorded");
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|v| {
            vec![
                v.ts.format("%H:%M:%S").to_string(),
                v.process_name.clone(),
                out::yellow(&v.operation),
                v.target.clone(),
            ]
        })
        .collect();
    print!("{}", out::table(&["TIME", "PROCESS", "OPERATION", "TARGET"], &rows));
    Ok(0)
}

async fn plan(app: &App, mut args: RunArgs) -> Result<i32> {
    args.dry_run = true;
    runs::run(app, args).await
}

fn presets(app: &App) -> Result<i32> {
    let rows: Vec<Vec<String>> = PresetArg::value_variants()
        .iter()
        .map(|p| {
            let preset: DebugPreset = (*p).into();
            let name = p.to_possible_value().map(|v| v.get_name().to_owned()).unwrap_or_default();
            vec![out::bold(name), kadeh_core::launch::winedebug_for(preset).to_owned()]
        })
        .collect();
    if app.json {
        let list: Vec<serde_json::Value> = PresetArg::value_variants()
            .iter()
            .map(|p| {
                let preset: DebugPreset = (*p).into();
                serde_json::json!({
                    "preset": preset_name(preset),
                    "winedebug": kadeh_core::launch::winedebug_for(preset),
                })
            })
            .collect();
        println!("{}", serde_json::to_string(&list)?);
        return Ok(0);
    }
    print!("{}", out::table(&["PRESET", "WINEDEBUG"], &rows));
    Ok(0)
}
