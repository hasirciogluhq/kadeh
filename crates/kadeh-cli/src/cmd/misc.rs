//! doctor, mem, mcp.

use std::sync::Arc;

use anyhow::Result;
use kadeh_proto::{Backend, Client, MemoryPressure, Reply, Request};

use super::{print_json, unexpected};
use crate::app::App;
use crate::out;

pub async fn doctor(app: &App) -> Result<i32> {
    let reply = app.call(Request::Doctor).await?;
    if app.json {
        print_json(&reply)?;
    }
    let Reply::Doctor(report) = reply else { return Err(unexpected(&reply)) };
    if !app.json {
        let rows: Vec<Vec<String>> = report
            .checks
            .iter()
            .map(|c| {
                let mut detail = c.detail.clone();
                if let Some(hint) = &c.hint {
                    detail = format!("{detail}\n{} {hint}", out::dim("->"));
                }
                vec![out::check_status(c.status), out::bold(&c.name), detail]
            })
            .collect();
        print!("{}", out::table(&["STATUS", "CHECK", "DETAIL"], &rows));
        if let Ok(Reply::Status(s)) = app.call(Request::Status).await {
            let summary = kadeh_service::launchd_summary(&app.paths, Some(s.pid));
            let mark = if summary.managed { out::green("ok") } else { out::yellow("warn") };
            println!("{mark} service: {}", summary.describe(Some(s.pid)));
        }
    }
    let failed = report.checks.iter().any(|c| c.status == kadeh_proto::CheckStatus::Fail);
    Ok(if failed { 1 } else { 0 })
}

pub async fn mem(app: &App) -> Result<i32> {
    let reply = app.call(Request::Memory).await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    let Reply::Memory(m) = reply else { return Err(unexpected(&reply)) };
    let pressure = match m.pressure {
        MemoryPressure::Normal => out::green("normal"),
        MemoryPressure::Warn => out::yellow("warn"),
        MemoryPressure::Critical => out::red("critical"),
    };
    println!("total      {}", out::bytes(m.total_bytes));
    println!("free       {}%", m.free_percent);
    println!("pressure   {pressure}");
    println!("swap used  {}", out::bytes(m.swap_used_bytes));
    println!();
    let rows: Vec<Vec<String>> = m
        .top
        .iter()
        .map(|p| {
            vec![
                p.pid.to_string(),
                p.name.clone(),
                p.bottle.clone().unwrap_or_else(|| "-".into()),
                p.process_id.map(|i| i.to_string()).unwrap_or_else(|| "-".into()),
                out::bytes(p.rss_bytes),
            ]
        })
        .collect();
    print!("{}", out::table(&["PID", "PROCESS", "BOTTLE", "ID", "RSS"], &rows));
    Ok(0)
}

/// `kadeh mcp`: MCP over stdin/stdout (stdout is the protocol, so logs go to stderr only),
/// over HTTP with `--http`, or connection info with `--info`.
pub async fn mcp(app: &App, args: crate::cli::McpArgs) -> Result<i32> {
    let token_file = kadeh_core::config::Config::load(&app.paths)?.mcp_token_file(&app.paths);
    if args.info {
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "kadeh".into());
        let status = match app.call(kadeh_proto::Request::Status).await {
            Ok(kadeh_proto::Reply::Status(s)) => s.mcp_url,
            _ => None,
        };
        println!("stdio      {exe} mcp");
        println!("claude     claude mcp add kadeh -- {exe} mcp");
        println!("http       {}", status.as_deref().unwrap_or("(service not running or MCP disabled)"));
        println!("token      {} (send as `Authorization: Bearer <token>`)", token_file.display());
        return Ok(0);
    }
    app.ensure_service().await?;
    let backend: Arc<dyn Backend> = Arc::new(Client::new(app.paths.socket()));
    match args.http {
        Some(addr) => {
            eprintln!("MCP over HTTP at http://{addr}/mcp (token: {}); Ctrl-C stops", token_file.display());
            let stop = async {
                let _ = tokio::signal::ctrl_c().await;
            };
            kadeh_mcp::serve_http(backend, addr, token_file, stop).await?;
        }
        None => kadeh_mcp::serve_stdio(backend).await?,
    }
    Ok(0)
}
