//! service run|start|stop|status|logs|install|uninstall|watchdog.

use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

use anyhow::{Context, Result};
use kadeh_core::config::Config;
use kadeh_proto::{Reply, Request};
use kadeh_service::{ServiceOptions, WatchdogReport};

use super::{print_json, unexpected};
use crate::app::{App, spawn_service};
use crate::cli::{ServiceCmd, ServiceRunArgs};
use crate::out;

pub async fn service(app: &App, cmd: ServiceCmd) -> Result<i32> {
    match cmd {
        ServiceCmd::Run(args) => run(app, args).await,
        ServiceCmd::Start => start(app).await,
        ServiceCmd::Stop => stop(app).await,
        ServiceCmd::Status => status(app).await,
        ServiceCmd::Logs { follow } => logs(app, follow).await,
        ServiceCmd::Install => install(app),
        ServiceCmd::Uninstall => uninstall(app),
        ServiceCmd::Watchdog => watchdog(app),
    }
}

/// Foreground service. Launchd runs this. It does not autostart anything.
async fn run(app: &App, args: ServiceRunArgs) -> Result<i32> {
    let config = Config::load(&app.paths)?;
    let mcp_addr = kadeh_service::resolve_mcp_addr(&config, args.mcp_addr, args.no_mcp);
    kadeh_service::serve(ServiceOptions {
        paths: app.paths.clone(),
        mcp_addr,
        log_to_stderr: args.foreground_logs,
    })
    .await?;
    Ok(0)
}

async fn start(app: &App) -> Result<i32> {
    if app.client.is_up().await {
        println!("the service is already running");
        return Ok(0);
    }
    spawn_service(&app.paths)?;
    crate::app::wait_for_service(app).await?;
    let reply = app.call(Request::Status).await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    if let Reply::Status(s) = reply {
        println!("started service pid {} (log: {})", s.pid, s.log_file.display());
    }
    Ok(0)
}

async fn stop(app: &App) -> Result<i32> {
    if !app.client.is_up().await {
        println!("the service is not running");
        return Ok(0);
    }
    let reply = app.call(Request::Shutdown).await?;
    if app.json {
        print_json(&reply)?;
    } else {
        println!("service stopping (managed processes are killed first)");
    }
    Ok(0)
}

async fn status(app: &App) -> Result<i32> {
    if !app.client.is_up().await {
        if app.json {
            println!("{{\"type\":\"status\",\"data\":null}}");
        } else {
            println!("{} the service is not running", out::red("stopped"));
        }
        return Ok(1);
    }
    let reply = app.call(Request::Status).await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    let Reply::Status(s) = reply else { return Err(unexpected(&reply)) };
    println!("{} kadeh {} pid {}", out::green("running"), s.version, s.pid);
    println!("  started    {}", s.started_at.format("%Y-%m-%d %H:%M:%S UTC"));
    println!("  uptime     {}", out::duration_secs((chrono::Utc::now() - s.started_at).num_seconds()));
    println!("  socket     {}", s.socket.display());
    println!("  log        {}", s.log_file.display());
    println!("  mcp        {}", s.mcp_url.as_deref().unwrap_or("disabled"));
    println!("  processes  {} running", s.processes_running);
    println!("  launchd    {}", kadeh_service::launchd_summary(&app.paths, Some(s.pid)).describe(Some(s.pid)));
    Ok(0)
}

/// Print the last lines of the service log. With `follow`, keep printing appended lines.
async fn logs(app: &App, follow: bool) -> Result<i32> {
    let path = app.paths.service_log();
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(_) => {
            println!("no service log at {}", path.display());
            return Ok(0);
        }
    };
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let lines: Vec<&str> = text.lines().collect();
    for line in &lines[lines.len().saturating_sub(50)..] {
        println!("{line}");
    }
    if !follow {
        return Ok(0);
    }
    let mut offset = file.stream_position()?;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => return Ok(0),
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if len < offset {
            // Rotated or truncated: start again from the top.
            offset = 0;
        }
        if len > offset {
            let mut f = std::fs::File::open(&path)?;
            f.seek(SeekFrom::Start(offset))?;
            let mut chunk = String::new();
            f.read_to_string(&mut chunk)?;
            print!("{chunk}");
            offset = len;
        }
    }
}

fn install(app: &App) -> Result<i32> {
    let exe = std::env::current_exe().context("finding the kadeh executable")?;
    let plist = kadeh_service::launchd_plist(&exe, &app.paths);
    println!("{}", out::bold("LaunchAgent to write (service; the watchdog plist is written next to it):"));
    println!("{plist}");
    let written = kadeh_service::launchd_install(&exe, &app.paths)?;
    println!("installed {} (launchd's service instance answers; managed processes were kept)", written.display());
    Ok(0)
}

fn uninstall(_app: &App) -> Result<i32> {
    kadeh_service::launchd_uninstall()?;
    println!("removed the LaunchAgents (service and watchdog)");
    Ok(0)
}

fn watchdog(app: &App) -> Result<i32> {
    let exe = std::env::current_exe().context("finding the kadeh executable")?;
    let report: WatchdogReport = kadeh_service::watchdog_once(&exe, &app.paths)?;
    if app.json {
        println!("{}", serde_json::to_string(&report)?);
        return Ok(0);
    }
    let alive = if report.service_alive { out::green("alive") } else { out::red("down") };
    println!("service {alive}");
    if let Some(ms) = report.ping_ms {
        println!("  ping       {ms} ms");
    }
    if let Some(rss) = report.service_rss_bytes {
        println!("  rss        {}", out::bytes(rss));
    }
    if let Some(free) = report.memory_free_percent {
        println!("  memory     {free}% free");
    }
    if report.actions.is_empty() {
        println!("  actions    none");
    } else {
        for a in &report.actions {
            println!("  action     {a}");
        }
    }
    Ok(0)
}
