//! Shared state of one CLI invocation: the paths, the socket client, the output mode, and
//! helpers to call the service (with autostart) and to stream from it.

use std::fs::OpenOptions;
use std::ops::ControlFlow;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::Context;
use kadeh_core::Paths;
use kadeh_proto::{ApiError, Backend, Client, ErrorCode, Event, Reply, Request};
use tokio::sync::mpsc;

use crate::cli::Cli;

pub struct App {
    pub paths: Paths,
    pub client: Client,
    pub json: bool,
    pub autostart: bool,
}

impl App {
    pub fn new(cli: &Cli) -> Self {
        let paths = match &cli.home {
            Some(home) => Paths::at(home),
            None => Paths::discover(),
        };
        let client = Client::new(paths.socket());
        Self { paths, client, json: cli.json, autostart: !cli.no_autostart }
    }

    /// Make sure the service answers. Starts it when autostart is on.
    pub async fn ensure_service(&self) -> Result<(), ApiError> {
        if self.client.is_up().await {
            return Ok(());
        }
        if !self.autostart {
            return Err(ApiError::new(ErrorCode::Unavailable, "the kadeh service is not running")
                .with_hint("start it with `kadeh service start`, or drop --no-autostart"));
        }
        spawn_service(&self.paths).map_err(ApiError::internal)?;
        wait_for_service(self).await
    }

    /// One request, one reply. Progress events are printed to stderr.
    pub async fn call(&self, request: Request) -> Result<Reply, ApiError> {
        self.ensure_service().await?;
        let (tx, mut rx) = mpsc::channel::<Event>(64);
        let printer = tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                if let Event::Progress { message } = event {
                    eprintln!("{}", crate::out::dim(format!("  {message}")));
                }
            }
        });
        let result = self.client.call(request, Some(tx)).await;
        let _ = printer.await;
        result
    }

    /// A streaming request. `on_event` gets every event and returns `Break` to stop early.
    pub async fn stream(
        &self,
        request: Request,
        mut on_event: impl FnMut(Event) -> ControlFlow<()>,
    ) -> Result<(), ApiError> {
        self.ensure_service().await?;
        let (tx, mut rx) = mpsc::channel::<Event>(256);
        let mut fut = std::pin::pin!(self.client.stream(request, tx));
        let mut result = None;
        loop {
            tokio::select! {
                r = &mut fut, if result.is_none() => result = Some(r),
                event = rx.recv() => match event {
                    Some(e) => {
                        if on_event(e).is_break() {
                            return Ok(());
                        }
                    }
                    None => break,
                },
            }
        }
        match result {
            Some(r) => r,
            None => Ok(()),
        }
    }
}

/// Start the service. With a LaunchAgent installed and loaded, launchd owns the service, so
/// the job is kickstarted instead (a second instance would keep launchd's copy failing).
/// Otherwise start `<this exe> service run` detached: own session, stdin closed, output to the
/// service log.
pub fn spawn_service(paths: &Paths) -> anyhow::Result<()> {
    if kadeh_service::launchd_start(paths).context("starting the service through launchd")? {
        return Ok(());
    }
    std::fs::create_dir_all(paths.logs()).context("creating the logs directory")?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.service_log())
        .context("opening the service log")?;
    let log_err = log.try_clone()?;
    let exe = std::env::current_exe().context("finding the kadeh executable")?;
    let mut cmd = Command::new(exe);
    cmd.args(["service", "run"])
        .env("KADEH_HOME", &paths.root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    // SAFETY: runs in the forked child before exec; setsid only touches the child.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn().context("starting the service")?;
    Ok(())
}

/// Poll `Ping` every 100 ms for up to 5 s.
pub async fn wait_for_service(app: &App) -> Result<(), ApiError> {
    for _ in 0..50 {
        if app.client.is_up().await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(ApiError::new(ErrorCode::Unavailable, "the service did not answer within 5 s")
        .with_hint(format!("see the service log: {}", app.paths.service_log().display())))
}
