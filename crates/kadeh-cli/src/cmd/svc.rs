//! svc list|install|start|stop|restart|rm (Windows services inside a bottle).

use anyhow::Result;
use kadeh_proto::{Reply, Request, WinServiceAction, WinServiceSpec};

use super::{print_json, unexpected};
use crate::app::App;
use crate::cli::SvcCmd;
use crate::out;

pub async fn svc(app: &App, cmd: SvcCmd) -> Result<i32> {
    let (request, done) = match cmd {
        SvcCmd::List { bottle } => return list(app, bottle).await,
        SvcCmd::Install(args) => {
            let spec = WinServiceSpec {
                name: args.name.clone(),
                display_name: args.display,
                binary: args.binary,
                kind: args.kind.into(),
                start: args.start.into(),
            };
            (
                Request::WinServiceInstall { bottle: args.bottle.clone(), spec },
                format!("registered service {} in {}", out::bold(&args.name), out::bold(&args.bottle)),
            )
        }
        SvcCmd::Start { bottle, name } => control(bottle, name, WinServiceAction::Start, "started"),
        SvcCmd::Stop { bottle, name } => control(bottle, name, WinServiceAction::Stop, "stopped"),
        SvcCmd::Restart { bottle, name } => control(bottle, name, WinServiceAction::Restart, "restarted"),
        SvcCmd::Rm { bottle, name } => control(bottle, name, WinServiceAction::Delete, "deleted"),
    };
    let reply = app.call(request).await?;
    if app.json {
        print_json(&reply)?;
    } else {
        println!("{done}");
    }
    Ok(0)
}

fn control(bottle: String, name: String, action: WinServiceAction, done: &str) -> (Request, String) {
    let text = format!("{done} service {} in {}", out::bold(&name), out::bold(&bottle));
    (Request::WinServiceControl { bottle, name, action }, text)
}

async fn list(app: &App, bottle: String) -> Result<i32> {
    let reply = app.call(Request::WinServiceList { bottle }).await?;
    if app.json {
        print_json(&reply)?;
        return Ok(0);
    }
    let Reply::WinServices(services) = reply else { return Err(unexpected(&reply)) };
    if services.is_empty() {
        println!("no services");
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = services
        .iter()
        .map(|s| {
            vec![
                out::bold(&s.name),
                s.display_name.clone(),
                match s.state.as_str() {
                    "RUNNING" => out::green(&s.state),
                    "STOPPED" => out::dim(&s.state),
                    _ => out::yellow(&s.state),
                },
                s.kind.clone(),
                s.start.clone(),
                s.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
                s.binary.clone().unwrap_or_else(|| "-".into()),
            ]
        })
        .collect();
    print!("{}", out::table(&["NAME", "DISPLAY", "STATE", "TYPE", "START", "PID", "BINARY"], &rows));
    Ok(0)
}
