//! `kadeh graphics`: components and backend tests. Runs in-process, without the service:
//! components are files under KADEH_HOME, and `test` drives one bottle's prefix directly.

use anyhow::{Result, anyhow};
use kadeh_core::gfxtest::{self, Outcome};
use kadeh_core::{Paths, components, graphics};

use crate::app::App;
use crate::cli::{GraphicsCmd, GraphicsInstallArgs, GraphicsTestArgs};
use crate::out;

pub fn run(app: &App, cmd: GraphicsCmd) -> Result<i32> {
    let paths = Paths::discover();
    match cmd {
        GraphicsCmd::List => list(app, &paths),
        GraphicsCmd::Install(a) => install(app, &paths, a),
        GraphicsCmd::Remove { component } => remove(app, &paths, &component),
        GraphicsCmd::Test(a) => test(app, &paths, a),
    }
}

fn list(app: &App, paths: &Paths) -> Result<i32> {
    let installed = components::list(paths)?;
    if app.json {
        println!("{}", serde_json::to_string(&installed)?);
        return Ok(0);
    }
    let rows: Vec<Vec<String>> = components::CATALOG
        .iter()
        .map(|s| {
            let have: Vec<String> = installed.iter().filter(|c| c.name == s.name).map(|c| c.version.clone()).collect();
            let state = if have.is_empty() { out::dim("-") } else { out::green(have.join(", ")) };
            vec![out::bold(s.name), s.default_version.to_owned(), state, s.description.to_owned()]
        })
        .collect();
    print!("{}", out::table(&["COMPONENT", "DEFAULT", "INSTALLED", "DESCRIPTION"], &rows));
    Ok(0)
}

fn install(app: &App, paths: &Paths, a: GraphicsInstallArgs) -> Result<i32> {
    let quiet = app.json;
    let progress = move |m: &str| {
        if !quiet {
            eprintln!("{}", out::dim(m));
        }
    };
    let c = components::install(paths, &a.component, a.from.as_deref(), &progress)?;
    if app.json {
        println!("{}", serde_json::to_string(&c)?);
    } else {
        println!("installed {} at {}", out::bold(format!("{}@{}", c.name, c.version)), c.dir.display());
        println!("  source {}", c.source);
        println!("  sha256 {}", c.sha256);
    }
    Ok(0)
}

fn remove(app: &App, paths: &Paths, spec: &str) -> Result<i32> {
    let (name, version) = components::parse_spec(spec)?;
    let removed = graphics::remove_component(paths, &name, version.as_deref())?;
    if app.json {
        println!("{}", serde_json::json!({ "removed": removed }));
    } else {
        for r in removed {
            println!("removed {r}");
        }
    }
    Ok(0)
}

fn test(app: &App, paths: &Paths, a: GraphicsTestArgs) -> Result<i32> {
    let labels = if a.all { Vec::new() } else { a.backend };
    let cases = gfxtest::select(&labels)?;
    let probe = a.probe.or_else(gfxtest::default_probe).ok_or_else(|| {
        anyhow!("no probe exe: build crates/kadeh-gfxprobe for x86_64-pc-windows-gnu and pass --probe (or set KADEH_GFXPROBE)")
    })?;
    let quiet = app.json;
    let progress = move |m: &str| {
        if !quiet {
            eprintln!("{}", out::dim(m));
        }
    };
    let outcomes = gfxtest::run(paths, &a.bottle, &probe, &cases, a.seconds, a.hud, &progress)?;
    if app.json {
        println!("{}", serde_json::to_string(&outcomes)?);
    } else {
        print!("{}", results_table(&outcomes));
    }
    Ok(0)
}

fn results_table(outcomes: &[Outcome]) -> String {
    let rows: Vec<Vec<String>> = outcomes
        .iter()
        .map(|o| {
            let result = if o.ok { out::green("works") } else { out::red("fails") };
            let detail = if o.ok {
                [&o.adapter, &o.feature_level, &o.vk_api_version, &o.present_mode]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" / ")
            } else {
                o.error.clone().unwrap_or_default()
            };
            let num = |v: f64| if o.ok { format!("{v:.1}") } else { "-".to_owned() };
            vec![
                out::bold(&o.label),
                o.api.clone(),
                result,
                num(o.avg_fps),
                num(o.frame_ms_p50),
                num(o.frame_ms_p99),
                num(o.frame_ms_max),
                shorten(&detail, 110),
            ]
        })
        .collect();
    let mut text = out::table(&["BACKEND", "API", "RESULT", "FPS", "P50 MS", "P99 MS", "MAX MS", "DETAIL"], &rows);
    for o in outcomes.iter().filter(|o| !o.ok) {
        text.push_str(&format!("  {} logs: {}\n", o.label, o.log_dir.display()));
    }
    text
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let head: String = s.chars().take(max.saturating_sub(3)).collect();
        format!("{head}...")
    }
}
