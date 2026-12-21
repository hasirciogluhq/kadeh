//! `kadeh`: command line for the kadeh service. Talks to `kadeh service` over its socket.

mod app;
mod cli;
mod cmd;
mod complete;
mod completions;
mod out;

use anyhow::Result;
use clap::{CommandFactory, Parser};
use kadeh_proto::ApiError;

use app::App;
use cli::{Cli, Command};

fn main() {
    clap_complete::CompleteEnv::with_factory(Cli::command).complete();

    let cli = Cli::parse();
    out::init();
    if let Some(home) = &cli.home {
        // SAFETY: still single-threaded; no other thread reads the environment yet.
        unsafe { std::env::set_var("KADEH_HOME", home) };
    }
    // The service configures its own logging. For everything else, client tracing goes to stderr.
    let is_service = matches!(cli.command, Command::Service(cli::ServiceCmd::Run(_)));
    if !is_service && (cli.verbose > 0 || matches!(cli.command, Command::Mcp(_))) {
        init_tracing(cli.verbose);
    }
    let json = cli.json;
    let code = match real_main(cli) {
        Ok(code) => code,
        Err(err) => report(&err, json),
    };
    std::process::exit(code);
}

fn real_main(cli: Cli) -> Result<i32> {
    let app = App::new(&cli);
    match cli.command {
        Command::Completions(args) => completions::run(args),
        command => tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(dispatch(&app, command)),
    }
}

async fn dispatch(app: &App, command: Command) -> Result<i32> {
    match command {
        Command::Doctor => cmd::misc::doctor(app).await,
        Command::Runtime(c) => cmd::runtime::runtime(app, c).await,
        Command::Gptk(c) => cmd::runtime::gptk(app, c).await,
        Command::Graphics(c) => cmd::graphics::run(app, c),
        Command::Bottle(c) => cmd::bottle::bottle(app, c).await,
        Command::Run(a) => cmd::runs::run(app, a).await,
        Command::Ps(a) => cmd::runs::ps(app, a).await,
        Command::Kill(a) => cmd::runs::kill(app, a).await,
        Command::Logs(a) => cmd::runs::logs(app, a).await,
        Command::Events(a) => cmd::runs::events(app, a).await,
        Command::Debug(c) => cmd::debug::debug(app, c).await,
        Command::Mem => cmd::misc::mem(app).await,
        Command::Svc(c) => cmd::svc::svc(app, c).await,
        Command::Service(c) => cmd::service::service(app, c).await,
        Command::Config(c) => cmd::config::run(app, c),
        Command::Mcp(a) => cmd::misc::mcp(app, a).await,
        Command::Completions(_) => Ok(0),
    }
}

fn init_tracing(verbose: u8) {
    let default = match verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    let filter = tracing_subscriber::EnvFilter::try_from_env("KADEH_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
}

/// Print an error: the API message and hint, or the plain chain. With `--json` the error is
/// printed as JSON on stdout, for scripts. Returns the exit code.
fn report(err: &anyhow::Error, json: bool) -> i32 {
    match err.downcast_ref::<ApiError>() {
        Some(api) => {
            if json {
                if let Ok(s) = serde_json::to_string(api) {
                    println!("{{\"type\":\"error\",\"data\":{s}}}");
                }
            } else {
                eprintln!("{}", out::api_error(api));
            }
        }
        None => eprintln!("{} {err:#}", out::red("error:")),
    }
    1
}
