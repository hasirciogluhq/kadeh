//! The `Dispatcher`: answers every `Request`. Implements `kadeh_proto::Backend`, so the socket
//! server, the MCP endpoint and `in_process_backend` all run the same code.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use kadeh_core::config::Config;
use kadeh_core::{bottle, runtime, Paths};
use kadeh_proto::{
    ApiError, BottleInfo, Backend, DebugOptions, ErrorCode, Event, KillTarget, LogStreamSel, MemoryStatus, Reply,
    Request, ServiceStatus, PROTOCOL_VERSION, ProcessId, ProcessInfo, SandboxViolation,
};
use tokio::sync::{broadcast, mpsc};

use crate::supervisor::{self, Inner, Spawn};
use crate::{bundle, diagnose, memory, monitor, services, session};

/// The service's request handler and state holder. Cheap to clone.
#[derive(Clone)]
pub struct Dispatcher {
    pub(crate) inner: Arc<Inner>,
}

impl Dispatcher {
    /// State only: no tasks are spawned, so this works outside a runtime too. Reads
    /// config.toml; a file that does not load falls back to the defaults (`serve` refuses to
    /// start on such a file instead).
    pub fn new(paths: Paths) -> Self {
        let config = Config::load(&paths).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "config.toml does not load; using the defaults");
            Config::default()
        });
        Self::with_config(paths, config)
    }

    /// Like [`Dispatcher::new`] with a configuration that is already loaded.
    pub fn with_config(paths: Paths, config: Config) -> Self {
        Self { inner: Inner::new(paths, config) }
    }

    /// The configuration this dispatcher runs with.
    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    /// Re-adopt surviving processes and start the monitor loops. Returns the number of
    /// re-adopted processes.
    pub async fn start(&self) -> usize {
        let adopted = supervisor::adopt_all(&self.inner).await;
        monitor::spawn(self.inner.clone());
        if adopted > 0 {
            self.inner.emit(supervisor::health(
                kadeh_proto::HealthKind::ServiceRecovered,
                format!("service restarted; re-adopted {adopted} running process(es)"),
                None,
                None,
            ));
        }
        adopted
    }

    pub fn paths(&self) -> &Paths {
        &self.inner.paths
    }

    /// Record the MCP endpoint URL reported by `Status`.
    pub fn set_mcp_url(&self, url: Option<String>) {
        self.inner.state_lock().mcp_url = url;
    }

    /// Release memory the service can give back: trim log rings, return malloc pages.
    pub fn drop_caches(&self) {
        {
            let mut st = self.inner.state_lock();
            let keep = self.inner.config.memory.critical_ring_lines;
            for m in st.procs.values_mut() {
                while m.ring.len() > keep {
                    m.ring.pop_front();
                }
                m.ring.shrink_to_fit();
            }
        }
        memory::release_malloc_caches();
    }

    /// Receiver for `Event`s, for embedders that want the raw stream.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Stop every managed process and ask the server to exit.
    pub async fn shutdown(&self) {
        supervisor::kill_all(&self.inner).await;
        let _ = self.inner.shutdown.send(true);
    }

    async fn handle(&self, request: Request, progress: Option<mpsc::Sender<Event>>) -> Result<Reply, ApiError> {
        let inner = self.inner.clone();
        let paths = inner.paths.clone();
        match request {
            Request::Ping => Ok(Reply::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
                protocol: PROTOCOL_VERSION,
                pid: std::process::id(),
            }),
            Request::Shutdown => {
                self.shutdown().await;
                Ok(Reply::Ok)
            }
            Request::Status => Ok(Reply::Status(self.status())),
            Request::Doctor => blocking(move || Ok(kadeh_core::doctor::run(&paths))).await.map(Reply::Doctor),
            Request::RuntimeList => blocking(move || runtime::list(&paths)).await.map(Reply::Runtimes),
            Request::RuntimeInstall { source } => {
                let tx = progress;
                tokio::task::spawn_blocking(move || {
                    let cb = progress_cb(tx);
                    runtime::install(&paths, &source, &cb)
                })
                .await
                .map_err(join_err)?
                .map(Reply::Runtime)
                .map_err(ApiError::from)
            }
            Request::RuntimeRemove { name } => blocking(move || runtime::remove(&paths, &name)).await.map(|_| Reply::Ok),
            Request::RuntimeUse { name } => {
                blocking(move || runtime::set_default(&paths, &name)).await.map(|_| Reply::Ok)
            }
            Request::GptkImport { base, gptk_app } => {
                let tx = progress;
                tokio::task::spawn_blocking(move || {
                    let cb = progress_cb(tx);
                    runtime::import_gptk(&paths, &base, gptk_app.as_deref(), &cb)
                })
                .await
                .map_err(join_err)?
                .map(Reply::Runtime)
                .map_err(ApiError::from)
            }
            Request::BottleList => {
                let mut bottles = blocking(move || bottle::list(&paths)).await?;
                for b in &mut bottles {
                    b.running = self.running_ids(&b.name);
                }
                Ok(Reply::Bottles(bottles))
            }
            Request::BottleCreate { name, profile, runtime } => {
                let tx = progress;
                let info = tokio::task::spawn_blocking(move || {
                    let cb = progress_cb(tx);
                    bottle::create(&paths, &name, profile, runtime.as_deref(), &cb)
                })
                .await
                .map_err(join_err)?
                .map_err(ApiError::from)?;
                Ok(Reply::Bottle(self.with_running(info)))
            }
            Request::BottleRemove { name } => {
                self.refuse_if_running(&name, "remove")?;
                blocking(move || bottle::remove(&paths, &name)).await.map(|_| Reply::Ok)
            }
            Request::BottleInfo { name } => {
                let info = blocking(move || bottle::info(&paths, &name)).await?;
                Ok(Reply::Bottle(self.with_running(info)))
            }
            Request::BottleSet { name, key, value } => {
                let info = blocking(move || bottle::set(&paths, &name, &key, &value)).await?;
                Ok(Reply::Bottle(self.with_running(info)))
            }
            Request::BottleReset { name } => {
                self.refuse_if_running(&name, "reset")?;
                let tx = progress;
                let info = tokio::task::spawn_blocking(move || {
                    let cb = progress_cb(tx);
                    bottle::reset(&paths, &name, &cb)
                })
                .await
                .map_err(join_err)?
                .map_err(ApiError::from)?;
                Ok(Reply::Bottle(self.with_running(info)))
            }
            Request::Run { bottle, program, args, debug, dry_run } => {
                run(&inner, &bottle, &program, &args, &debug, dry_run).await
            }
            Request::ProcessList => {
                let st = inner.state_lock();
                Ok(Reply::Processes(st.procs.values().map(|m| m.info.clone()).collect()))
            }
            Request::ProcessInfo { id } => self.process(id).map(Reply::Process),
            Request::Kill { target } => {
                match target {
                    KillTarget::Process(id) => supervisor::kill_process(&inner, id).await?,
                    KillTarget::Bottle(name) => supervisor::kill_bottle(&inner, &name).await?,
                    KillTarget::All => supervisor::kill_all(&inner).await,
                }
                Ok(Reply::Ok)
            }
            Request::Logs { id, stream, tail, grep, follow: false } => {
                let dir = self.session_dir(id)?;
                let default_tail = inner.config.processes.logs_default_tail;
                let lines = blocking(move || {
                    session::read_logs(&dir, stream, tail.unwrap_or(default_tail), grep.as_deref())
                        .map_err(kadeh_core::Error::from)
                })
                .await?;
                Ok(Reply::Logs(lines))
            }
            Request::Logs { follow: true, .. } | Request::Events { .. } => Err(ApiError::new(
                ErrorCode::InvalidArgument,
                "streaming request sent as a plain call",
            )
            .with_hint("use Backend::stream for Logs { follow: true } and Events")),
            Request::SandboxViolations { id, bottle, limit } => {
                let list = self.violations(id, bottle, limit.unwrap_or(inner.config.processes.violations_default)).await;
                Ok(Reply::SandboxViolations(list))
            }
            Request::DebugBundle { id } => {
                let path: PathBuf = bundle::create(&inner, id).await?;
                Ok(Reply::Bundle { path })
            }
            Request::Diagnose { id } => {
                let dir = self.session_dir(id)?;
                let d = blocking(move || Ok(diagnose::diagnose(&dir))).await?;
                Ok(Reply::Diagnosis(d))
            }
            Request::Memory => self.memory().await.map(Reply::Memory),
            Request::WinServiceList { bottle } => services::list(&inner, &bottle).await.map(Reply::WinServices),
            Request::WinServiceInstall { bottle, spec } => {
                services::install(&inner, &bottle, &spec).await.map(|_| Reply::Ok)
            }
            Request::WinServiceControl { bottle, name, action } => {
                services::control(&inner, &bottle, &name, action).await.map(|_| Reply::Ok)
            }
            Request::BottleKeepAlive { bottle, enabled } => {
                services::keep_alive(&inner, &bottle, enabled).await.map(|_| Reply::Ok)
            }
        }
    }

    /// Test hook: start a hand-built plan as a managed process, skipping core (no imports,
    /// no bottle lookup). Program, args and env come from `plan`.
    #[cfg(test)]
    pub(crate) async fn start_plan_for_tests(
        &self,
        bottle: &str,
        plan: kadeh_core::launch::LaunchPlan,
        config: kadeh_proto::BottleConfig,
    ) -> Result<ProcessInfo, ApiError> {
        let id = self.inner.alloc_id().map_err(ApiError::internal)?;
        std::fs::create_dir_all(self.inner.paths.session(id)).map_err(ApiError::internal)?;
        let spawn = Spawn {
            id,
            program: plan.program.display().to_string(),
            args: plan.args.clone(),
            bottle: bottle.to_string(),
            plan,
            config,
            keepalive: false,
            trace: false,
        };
        Ok(supervisor::start(&self.inner, spawn).await)
    }

    fn status(&self) -> ServiceStatus {
        let st = self.inner.state_lock();
        ServiceStatus {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            started_at: self.inner.started_at,
            socket: self.inner.paths.socket(),
            log_file: self.inner.paths.service_log(),
            mcp_url: st.mcp_url.clone(),
            processes_running: st.procs.values().filter(|m| m.is_running()).count(),
        }
    }

    fn running_ids(&self, bottle: &str) -> Vec<ProcessId> {
        self.inner
            .state_lock()
            .procs
            .values()
            .filter(|m| m.is_running() && m.info.bottle == bottle)
            .map(|m| m.info.id)
            .collect()
    }

    fn with_running(&self, mut info: BottleInfo) -> BottleInfo {
        info.running = self.running_ids(&info.name);
        info
    }

    fn refuse_if_running(&self, bottle: &str, what: &str) -> Result<(), ApiError> {
        if self.running_ids(bottle).is_empty() {
            return Ok(());
        }
        Err(ApiError::new(ErrorCode::InvalidArgument, format!("cannot {what} bottle {bottle}: processes are running"))
            .with_hint("stop them first with `kadeh kill --bottle <name>`"))
    }

    fn process(&self, id: ProcessId) -> Result<ProcessInfo, ApiError> {
        self.inner
            .state_lock()
            .procs
            .get(&id)
            .map(|m| m.info.clone())
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, format!("process {id} not found")))
    }

    /// Session dir of a process, from memory or from disk (for ended processes).
    fn session_dir(&self, id: ProcessId) -> Result<PathBuf, ApiError> {
        if let Some(m) = self.inner.state_lock().procs.get(&id) {
            return Ok(m.info.session_dir.clone());
        }
        let dir = self.inner.paths.session(id);
        if dir.is_dir() {
            Ok(dir)
        } else {
            Err(ApiError::new(ErrorCode::NotFound, format!("process {id} not found")))
        }
    }

    async fn violations(&self, id: Option<ProcessId>, bottle: Option<String>, limit: usize) -> Vec<SandboxViolation> {
        let dirs: Vec<PathBuf> = match id {
            Some(id) => self.session_dir(id).map(|d| vec![d]).unwrap_or_default(),
            None => session::list(&self.inner.paths).into_iter().map(|(_, d)| d).collect(),
        };
        let mut all: Vec<SandboxViolation> = blocking_plain(move || {
            dirs.iter()
                .flat_map(|d| session::read_violations(d))
                .filter(|v| bottle.as_ref().is_none_or(|b| v.bottle.as_ref() == Some(b)))
                .collect()
        })
        .await;
        all.sort_by_key(|v| v.ts);
        let skip = all.len().saturating_sub(limit);
        all.split_off(skip)
    }

    async fn memory(&self) -> Result<MemoryStatus, ApiError> {
        let sample = memory::sample().await.map_err(ApiError::internal)?;
        let pressure = self.inner.config.memory.pressure_for(sample.free_percent);
        let mut top = self.inner.state_lock().host.clone();
        top.sort_by_key(|h| std::cmp::Reverse(h.rss_bytes));
        top.truncate(self.inner.config.processes.top_processes);
        self.inner.state_lock().pressure = Some(pressure);
        Ok(MemoryStatus {
            total_bytes: sample.total_bytes,
            free_percent: sample.free_percent,
            pressure,
            swap_used_bytes: sample.swap_used_bytes,
            top,
        })
    }

    /// `Logs { follow: true }`: backfill (ring for running processes, files for ended ones),
    /// then live `Event::Log` until the process ends or the client leaves.
    async fn stream_logs(
        &self,
        id: ProcessId,
        sel: LogStreamSel,
        tail: Option<usize>,
        grep: Option<String>,
        out: mpsc::Sender<Event>,
    ) -> Result<(), ApiError> {
        let needle = grep.as_ref().map(|g| g.to_lowercase());
        let matches_line = |line: &kadeh_proto::LogLine| {
            (sel == LogStreamSel::Both || line.stream == sel)
                && needle.as_ref().is_none_or(|n| line.line.to_lowercase().contains(n))
        };
        let backfill_n = tail.unwrap_or(self.inner.config.processes.follow_backfill);
        let (backfill, mut rx, running) = {
            let st = self.inner.state_lock();
            match st.procs.get(&id) {
                Some(m) if m.is_running() => {
                    let lines: Vec<_> = m.ring.iter().filter(|l| matches_line(l)).cloned().collect();
                    let skip = lines.len().saturating_sub(backfill_n);
                    (lines[skip..].to_vec(), Some(self.inner.events.subscribe()), true)
                }
                _ => (Vec::new(), None, false),
            }
        };
        let Some(mut rx) = rx.take() else {
            let dir = self.session_dir(id)?;
            let lines = blocking(move || {
                session::read_logs(&dir, sel, backfill_n, needle.as_deref()).map_err(kadeh_core::Error::from)
            })
            .await?;
            for line in lines {
                if out.send(Event::Log { id, line }).await.is_err() {
                    return Ok(());
                }
            }
            return Ok(());
        };
        debug_assert!(running);
        for line in backfill {
            if out.send(Event::Log { id, line }).await.is_err() {
                return Ok(());
            }
        }
        loop {
            tokio::select! {
                _ = out.closed() => return Ok(()),
                ev = rx.recv() => match ev {
                    Ok(Event::Log { id: lid, line }) if lid == id && matches_line(&line) => {
                        if out.send(Event::Log { id, line }).await.is_err() {
                            return Ok(());
                        }
                    }
                    Ok(Event::Process(info)) if info.id == id && !matches!(info.state, kadeh_proto::ProcessState::Starting | kadeh_proto::ProcessState::Running) => {
                        return Ok(());
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(lagged = n, process = id, "log follower fell behind");
                    }
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
            }
        }
    }

    /// `Events`: every event of the service, optionally only for one bottle.
    async fn stream_events(&self, bottle: Option<String>, out: mpsc::Sender<Event>) -> Result<(), ApiError> {
        let mut rx = self.inner.events.subscribe();
        loop {
            tokio::select! {
                _ = out.closed() => return Ok(()),
                ev = rx.recv() => match ev {
                    Ok(ev) => {
                        if self.event_in_bottle(&ev, bottle.as_deref()) && out.send(ev).await.is_err() {
                            return Ok(());
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(lagged = n, "event follower fell behind");
                    }
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
            }
        }
    }

    fn event_in_bottle(&self, ev: &Event, bottle: Option<&str>) -> bool {
        let Some(want) = bottle else { return true };
        match ev {
            Event::Log { id, .. } => self
                .inner
                .state_lock()
                .procs
                .get(id)
                .is_some_and(|m| m.info.bottle == want),
            Event::Process(info) => info.bottle == want,
            Event::Sandbox(v) => v.bottle.as_deref() == Some(want),
            Event::Health(h) => h.bottle.as_deref() == Some(want),
            Event::Progress { .. } => false,
        }
    }
}

#[async_trait]
impl Backend for Dispatcher {
    async fn call(&self, request: Request, progress: Option<mpsc::Sender<Event>>) -> Result<Reply, ApiError> {
        let method = method_name(&request);
        let start = Instant::now();
        let seq = self.inner.requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let result = self.handle(request, progress).await;
        log_outcome(seq, method, start, &result);
        result
    }

    async fn stream(&self, request: Request, events: mpsc::Sender<Event>) -> Result<(), ApiError> {
        let method = method_name(&request);
        let start = Instant::now();
        let seq = self.inner.requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let result = match request {
            Request::Logs { id, stream, tail, grep, follow: true } => {
                self.stream_logs(id, stream, tail, grep, events).await
            }
            Request::Events { bottle } => self.stream_events(bottle, events).await,
            _ => Err(ApiError::new(ErrorCode::InvalidArgument, "not a streaming request")),
        };
        log_outcome(seq, method, start, &result.as_ref().map(|_| Reply::Ok).map_err(|e| e.clone()));
        result
    }
}

fn log_outcome(seq: u64, method: &str, start: Instant, result: &Result<Reply, ApiError>) {
    let ms = start.elapsed().as_millis() as u64;
    match result {
        Ok(_) if method == "ping" => tracing::debug!(req = seq, method, ms, "ok"),
        Ok(_) => tracing::info!(req = seq, method, ms, "ok"),
        Err(e) => tracing::warn!(req = seq, method, ms, code = ?e.code, error = %e.message, "failed"),
    }
}

fn method_name(r: &Request) -> &'static str {
    match r {
        Request::Ping => "ping",
        Request::Shutdown => "shutdown",
        Request::Doctor => "doctor",
        Request::RuntimeList => "runtime_list",
        Request::RuntimeInstall { .. } => "runtime_install",
        Request::RuntimeRemove { .. } => "runtime_remove",
        Request::RuntimeUse { .. } => "runtime_use",
        Request::GptkImport { .. } => "gptk_import",
        Request::BottleList => "bottle_list",
        Request::BottleCreate { .. } => "bottle_create",
        Request::BottleRemove { .. } => "bottle_remove",
        Request::BottleInfo { .. } => "bottle_info",
        Request::BottleSet { .. } => "bottle_set",
        Request::BottleReset { .. } => "bottle_reset",
        Request::Run { .. } => "run",
        Request::ProcessList => "process_list",
        Request::ProcessInfo { .. } => "process_info",
        Request::Kill { .. } => "kill",
        Request::Logs { .. } => "logs",
        Request::Events { .. } => "events",
        Request::SandboxViolations { .. } => "sandbox_violations",
        Request::DebugBundle { .. } => "debug_bundle",
        Request::Diagnose { .. } => "diagnose",
        Request::Status => "status",
        Request::Memory => "memory",
        Request::WinServiceList { .. } => "winservice_list",
        Request::WinServiceInstall { .. } => "winservice_install",
        Request::WinServiceControl { .. } => "winservice_control",
        Request::BottleKeepAlive { .. } => "bottle_keep_alive",
    }
}

/// `Run`: prepare the session, then spawn (or return the plan for `dry_run`).
async fn run(
    inner: &Arc<Inner>,
    bottle: &str,
    program: &str,
    args: &[String],
    debug: &DebugOptions,
    dry_run: bool,
) -> Result<Reply, ApiError> {
    let (id, dir, plan, config) = supervisor::prepare(inner, bottle, program, args, debug).await?;
    if dry_run {
        let _ = fs::remove_dir_all(&dir);
        return Ok(Reply::Plan(plan.view()));
    }
    let spawn = Spawn {
        id,
        plan,
        config,
        bottle: bottle.to_string(),
        program: program.to_string(),
        args: args.to_vec(),
        keepalive: false,
        trace: debug.sandbox_trace || inner.config.sandbox.trace_by_default,
    };
    let info = supervisor::launch(inner, spawn).await?;
    Ok(Reply::Process(info))
}

/// Run blocking core code on the blocking pool.
async fn blocking<T, F>(f: F) -> Result<T, ApiError>
where
    F: FnOnce() -> kadeh_core::Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(join_err)?.map_err(ApiError::from)
}

async fn blocking_plain<T, F>(f: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static + Default,
{
    tokio::task::spawn_blocking(f).await.unwrap_or_default()
}

fn join_err(e: tokio::task::JoinError) -> ApiError {
    ApiError::internal(format!("background task failed: {e}"))
}

/// A progress callback for blocking core code that forwards `Event::Progress` to the client.
fn progress_cb(tx: Option<mpsc::Sender<Event>>) -> impl Fn(&str) + Sync {
    move |msg: &str| {
        if let Some(tx) = &tx {
            let _ = tx.blocking_send(Event::Progress { message: msg.to_string() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_request_has_a_name() {
        assert_eq!(method_name(&Request::Status), "status");
        assert_eq!(method_name(&Request::Kill { target: KillTarget::All }), "kill");
    }
}
