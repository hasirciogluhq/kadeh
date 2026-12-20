//! runtime install|list|use|rm, gptk import.

use anyhow::{Result, bail};
use kadeh_proto::{ApiError, ErrorCode, Reply, Request, RuntimeInfo, RuntimeSource};

use super::{print_json, unexpected};
use crate::app::App;
use crate::cli::{GptkCmd, GptkImportArgs, RuntimeCmd, RuntimeInstallArgs};
use crate::out;

pub async fn runtime(app: &App, cmd: RuntimeCmd) -> Result<i32> {
    match cmd {
        RuntimeCmd::Install(args) => install(app, args).await,
        RuntimeCmd::List => list(app).await,
        RuntimeCmd::Use { name } => {
            let reply = app.call(Request::RuntimeUse { name: name.clone() }).await?;
            if app.json {
                print_json(&reply)?;
            } else {
                println!("default runtime is now {}", out::bold(&name));
            }
            Ok(0)
        }
        RuntimeCmd::Rm { name } => {
            let reply = app.call(Request::RuntimeRemove { name: name.clone() }).await?;
            if app.json {
                print_json(&reply)?;
            } else {
                println!("removed runtime {}", out::bold(&name));
            }
            Ok(0)
        }
    }
}

async fn install(app: &App, args: RuntimeInstallArgs) -> Result<i32> {
    let source = if let Some(path) = args.archive {
        RuntimeSource::Archive { path }
    } else if let Some(path) = args.dir {
        RuntimeSource::Directory { path, name: None }
    } else {
        RuntimeSource::Gcenx { channel: args.channel.into(), version: args.version }
    };
    let reply = app.call(Request::RuntimeInstall { source }).await?;
    if app.json {
        return print_json(&reply).map(|_| 0);
    }
    let Reply::Runtime(info) = reply else { return Err(unexpected(&reply)) };
    println!("installed runtime {} ({})", out::bold(&info.name), info.wine_version);
    Ok(0)
}

async fn list(app: &App) -> Result<i32> {
    let reply = app.call(Request::RuntimeList).await?;
    if app.json {
        return print_json(&reply).map(|_| 0);
    }
    let Reply::Runtimes(runtimes) = reply else { return Err(unexpected(&reply)) };
    if runtimes.is_empty() {
        println!("no runtimes; install one with `kadeh runtime install`");
        return Ok(0);
    }
    print!("{}", table(&runtimes));
    Ok(0)
}

pub fn table(runtimes: &[RuntimeInfo]) -> String {
    let yes_no = |b: bool| if b { out::green("yes") } else { out::dim("no") };
    let rows: Vec<Vec<String>> = runtimes
        .iter()
        .map(|r| {
            vec![
                out::bold(&r.name),
                r.wine_version.clone(),
                yes_no(r.d3dmetal),
                yes_no(r.has_template),
                if r.is_default { out::green("default") } else { String::new() },
                r.path.display().to_string(),
            ]
        })
        .collect();
    out::table(&["NAME", "WINE", "D3DMETAL", "TEMPLATE", "", "PATH"], &rows)
}

pub async fn gptk(app: &App, cmd: GptkCmd) -> Result<i32> {
    match cmd {
        GptkCmd::Import(args) => gptk_import(app, args).await,
    }
}

async fn gptk_import(app: &App, args: GptkImportArgs) -> Result<i32> {
    let base = match args.base {
        Some(base) => base,
        None => default_runtime(app).await?,
    };
    let reply = app.call(Request::GptkImport { base, gptk_app: args.app }).await?;
    if app.json {
        return print_json(&reply).map(|_| 0);
    }
    let Reply::Runtime(info) = reply else { return Err(unexpected(&reply)) };
    println!("created runtime {} with D3DMetal ({})", out::bold(&info.name), info.wine_version);
    println!("use it with `kadeh bottle create NAME --runtime {}`", info.name);
    Ok(0)
}

/// The default runtime's name, or an error that asks for `--base`.
async fn default_runtime(app: &App) -> Result<String> {
    let reply = app.call(Request::RuntimeList).await?;
    let Reply::Runtimes(runtimes) = reply else { return Err(unexpected(&reply)) };
    match runtimes.into_iter().find(|r| r.is_default) {
        Some(r) => Ok(r.name),
        None => {
            let err = ApiError::new(ErrorCode::InvalidArgument, "no default runtime is set")
                .with_hint("pass --base NAME, or run `kadeh runtime use NAME`");
            bail!(err)
        }
    }
}
