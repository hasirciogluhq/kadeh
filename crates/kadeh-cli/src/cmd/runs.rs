//! run, ps, kill, logs, events.

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::time::Duration;

use anyhow::{Result, bail};
use kadeh_proto::{
    ApiError, DebugOptions, ErrorCode, Event, KillTarget, LaunchPlanView, LogLine, LogStreamSel, ProcessInfo,
    ProcessState, Reply, Request, SandboxViolation, HealthEvent,
};

use super::{print_json, unexpected};
use crate::app::App;
use crate::cli::{EventsArgs, KillArgs, LogsArgs, PsArgs, RunArgs};
use crate::out;

pub async fn run(app: &App, args: RunArgs) -> Result<i32> {
    let mut words = args.cmd.into_iter();
    let program = words.next().unwrap_or_default();
    let program_args: Vec<String> = words.collect();
    let debug = DebugOptions {
        preset: args.debug.map(Into::into),
        winedebug: args.winedebug,
        metal_hud: args.hud,
        sandbox_trace: args.trace_sandbox,
        no_sandbox: args.no_sandbox,
        env: parse_env(&args.env)?,
    };
    let dry_run = args.dry_run;
    let reply = app
        .call(Request::Run { bottle: args.bottle.clone(), program, args: program_args, debug, dry_run })
        .await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    match reply {
        Reply::Plan(plan) => {
            print_plan(&plan);
            Ok(0)
        }
        Reply::Process(info) => {
            if args.detach {
                println!("{}", info.id);
                eprintln!(
                    "started process {} ({}) in bottle {}; reattach with `kadeh logs {} -f`",
                    out::bold(info.id.to_string()),
                    out::basename(&info.program),
                    info.bottle,
                    info.id
                );
                return Ok(0);
            }
            follow(app, info).await
        }
        other => Err(unexpected(&other)),
    }
}

/// Parse `KEY=VAL` pairs given with `-e`.
pub fn parse_env(pairs: &[String]) -> Result<BTreeMap<String, String>> {
    let mut env = BTreeMap::new();
    for pair in pairs {
        let Some((k, v)) = pair.split_once('=') else {
            let err = ApiError::new(ErrorCode::InvalidArgument, format!("`{pair}` is not KEY=VAL"));
            bail!(err);
        };
        env.insert(k.to_owned(), v.to_owned());
    }
    Ok(env)
}

/// Print what a run would execute (`run --dry-run`, `debug plan`).
pub fn print_plan(plan: &LaunchPlanView) {
    let mut command = vec![plan.program.display().to_string()];
    command.extend(plan.args.iter().cloned());
    println!("{}  {}", out::bold("command"), command.join(" "));
    println!("{}  {}", out::bold("cwd    "), plan.cwd.display());
    println!("{}", out::bold("env"));
    for (k, v) in &plan.env {
        println!("  {k}={v}");
    }
    match &plan.sandbox_profile {
        Some(profile) => println!("{}  {}", out::bold("sandbox"), profile),
        None => println!("{}  {}", out::bold("sandbox"), out::dim("off")),
    }
    if !plan.imports.is_empty() {
        println!("{}", out::bold("copies into the bottle before launch"));
        for (host, inside) in &plan.imports {
            println!("  {} -> {}", host.display(), inside.display());
        }
    }
}

/// Live output of one process until it ends. Ctrl-C detaches; a second Ctrl-C within 3 s kills it.
async fn follow(app: &App, info: ProcessInfo) -> Result<i32> {
    let id = info.id;
    eprintln!(
        "{} process {} ({}) in bottle {}; Ctrl-C detaches",
        out::dim("started"),
        id,
        out::basename(&info.program),
        info.bottle
    );

    let logs = app.stream(
        Request::Logs { id, stream: LogStreamSel::Both, tail: None, grep: None, follow: true },
        |ev| {
            if let Event::Log { line, .. } = ev {
                print_log_line(&line);
            }
            ControlFlow::Continue(())
        },
    );
    // Log lines come from the `logs` stream above; the events stream only adds the rest.
    let events = app.stream(Request::Events { bottle: Some(info.bottle.clone()) }, |ev| {
        if matches!(ev, Event::Log { .. }) {
            return ControlFlow::Continue(());
        }
        if let Some(text) = format_event(&ev, Some(id)) {
            eprintln!("{text}");
        }
        ControlFlow::Continue(())
    });
    // Events never end the wait on their own, so keep them polled without completing the select.
    let events_forever = async {
        let _ = events.await;
        std::future::pending::<()>().await
    };

    tokio::select! {
        r = logs => r?,
        _ = events_forever => {}
        _ = tokio::signal::ctrl_c() => return interrupted(app, id).await,
    }

    let reply = app.call(Request::ProcessInfo { id }).await?;
    let Reply::Process(done) = reply else { return Err(unexpected(&reply)) };
    let code = out::exit_code_of(&done.state);
    eprintln!("{} process {} {}", out::dim("finished"), id, process_summary(&done.state));
    Ok(code)
}

async fn interrupted(app: &App, id: u64) -> Result<i32> {
    eprintln!(
        "\ndetached: process {id} keeps running. Reattach with `kadeh logs {id} -f`. \
         Press Ctrl-C again within 3 s to kill it."
    );
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            app.call(Request::Kill { target: KillTarget::Process(id) }).await?;
            eprintln!("killed process {id}");
            Ok(130)
        }
        _ = tokio::time::sleep(Duration::from_secs(3)) => Ok(0),
    }
}

fn print_log_line(line: &LogLine) {
    match line.stream {
        LogStreamSel::Stderr => eprintln!("{}", out::paint_err("31", &line.line)),
        _ => println!("{}", line.line),
    }
}

/// One event as a text line. `only` keeps events of that process (plus bottle-level health).
pub fn format_event(ev: &Event, only: Option<u64>) -> Option<String> {
    match ev {
        Event::Log { id, line } => {
            if only.is_some_and(|o| o != *id) {
                return None;
            }
            Some(format!("{} {}", out::dim(format!("[{id}]")), line.line))
        }
        Event::Process(info) => {
            if only.is_some_and(|o| o != info.id) {
                return None;
            }
            Some(out::dim(format!(
                "process {} {} {}",
                info.id,
                out::basename(&info.program),
                process_summary(&info.state)
            )))
        }
        Event::Sandbox(v) => {
            if only.is_some_and(|o| v.process_id != Some(o)) {
                return None;
            }
            Some(sandbox_line(v))
        }
        Event::Health(h) => {
            if only.is_some_and(|o| h.process_id.is_some_and(|p| p != o)) {
                return None;
            }
            Some(health_line(h))
        }
        Event::Progress { message } => Some(out::dim(message)),
    }
}

fn sandbox_line(v: &SandboxViolation) -> String {
    out::yellow(format!("sandbox denied {} {} {} (pid {})", v.process_name, v.operation, v.target, v.pid))
}

fn health_line(h: &HealthEvent) -> String {
    let text = format!("health {:?}: {}", h.kind, h.message);
    match h.kind {
        kadeh_proto::HealthKind::Crash | kadeh_proto::HealthKind::KilledForMemory => out::red(text),
        _ => out::yellow(text),
    }
}

pub fn process_summary(state: &ProcessState) -> String {
    match state {
        ProcessState::Exited { code: Some(c), .. } => format!("exited with code {c}"),
        ProcessState::Exited { code: None, signal: Some(s) } => format!("killed by signal {s}"),
        ProcessState::Exited { .. } => "exited".into(),
        ProcessState::Killed => "killed".into(),
        ProcessState::FailedToStart { error } => format!("failed to start: {error}"),
        ProcessState::Starting => "starting".into(),
        ProcessState::Running => "running".into(),
    }
}

pub async fn ps(app: &App, args: PsArgs) -> Result<i32> {
    let reply = app.call(Request::ProcessList).await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    let Reply::Processes(mut procs) = reply else { return Err(unexpected(&reply)) };
    if !args.all {
        procs.retain(|p| matches!(p.state, ProcessState::Starting | ProcessState::Running));
    }
    if procs.is_empty() {
        println!("no processes{}", if args.all { "" } else { " running (use --all to include exited)" });
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = procs
        .iter()
        .map(|p| {
            vec![
                p.id.to_string(),
                p.bottle.clone(),
                out::basename(&p.program).to_owned(),
                out::process_state(&p.state),
                p.pid.map(|x| x.to_string()).unwrap_or_else(|| "-".into()),
                p.rss_bytes.map(out::bytes).unwrap_or_else(|| "-".into()),
                out::uptime(p.started_at, p.ended_at),
            ]
        })
        .collect();
    print!("{}", out::table(&["ID", "BOTTLE", "PROGRAM", "STATE", "PID", "RSS", "UPTIME"], &rows));
    Ok(0)
}

pub async fn kill(app: &App, args: KillArgs) -> Result<i32> {
    let target = match (args.id, args.bottle, args.all) {
        (Some(id), _, _) => KillTarget::Process(id),
        (None, Some(bottle), _) => KillTarget::Bottle(bottle),
        (None, None, true) => KillTarget::All,
        (None, None, false) => {
            bail!(ApiError::new(ErrorCode::InvalidArgument, "give a process ID, --bottle or --all"));
        }
    };
    let reply = app.call(Request::Kill { target }).await?;
    if app.json {
        print_json(&reply)?;
    } else {
        println!("killed");
    }
    Ok(0)
}

pub async fn logs(app: &App, args: LogsArgs) -> Result<i32> {
    let stream: LogStreamSel = args.stream.into();
    if args.follow {
        let fut = app.stream(
            Request::Logs { id: args.id, stream, tail: args.tail, grep: args.grep.clone(), follow: true },
            |ev| {
                if let Event::Log { line, .. } = ev {
                    print_log_line(&line);
                }
                ControlFlow::Continue(())
            },
        );
        tokio::select! {
            r = fut => r?,
            _ = tokio::signal::ctrl_c() => {}
        }
        return Ok(0);
    }
    let reply = app
        .call(Request::Logs { id: args.id, stream, tail: args.tail, grep: args.grep, follow: false })
        .await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    let Reply::Logs(lines) = reply else { return Err(unexpected(&reply)) };
    for line in &lines {
        print_log_line(line);
    }
    Ok(0)
}

pub async fn events(app: &App, args: EventsArgs) -> Result<i32> {
    let json = app.json;
    let fut = app.stream(Request::Events { bottle: args.bottle }, |ev| {
        if json {
            if let Ok(s) = serde_json::to_string(&ev) {
                println!("{s}");
            }
        } else if let Some(text) = format_event(&ev, None) {
            println!("{text}");
        }
        ControlFlow::Continue(())
    });
    tokio::select! {
        r = fut => r?,
        _ = tokio::signal::ctrl_c() => {}
    }
    Ok(0)
}
