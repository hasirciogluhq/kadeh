//! Process supervisor: spawns Wine processes into session dirs, tails their output files,
//! watches exit and restarts on failure, kills process trees and re-adopts survivors after a
//! service restart.
//!
//! Children write straight into `stdout.log` / `stderr.log` (no pipes), so they keep running
//! and logging when the service dies; a new service re-adopts them from `meta.json`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use kadeh_core::config::Config;
use kadeh_core::launch::{self, LaunchPlan};
use kadeh_core::Paths;
use kadeh_proto::{
    ApiError, BottleConfig, DebugOptions, ErrorCode, Event, HealthEvent, HealthKind, HostProcess, LogLine,
    LogStreamSel, MemoryPressure, ProcessId, ProcessInfo, ProcessState, RestartPolicy,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::memory::MemSample;
use crate::sandbox_trace;
use crate::session::{self, SessionMeta};
use crate::tree;
use crate::util::{self, now};

const TAIL_POLL: Duration = Duration::from_millis(100);
const CRASH_PATTERNS: [&str; 2] = ["Unhandled exception", "Unhandled page fault"];

/// The service state shared by every request, monitor and supervise task.
pub(crate) struct Inner {
    pub paths: Paths,
    /// The configuration the service started with (`[processes]`, `[memory]`, ...).
    pub config: Config,
    pub started_at: DateTime<Utc>,
    pub events: broadcast::Sender<Event>,
    pub state: Mutex<State>,
    pub next_id: Mutex<u64>,
    pub shutdown: watch::Sender<bool>,
    pub requests: AtomicU64,
}

#[derive(Default)]
pub(crate) struct State {
    pub procs: BTreeMap<ProcessId, Managed>,
    /// pid -> managed process that owns it (roots and descendants, last snapshot).
    pub owners: HashMap<u32, Owner>,
    /// pid -> parent pid for every host process (last snapshot).
    pub ppid: HashMap<u32, u32>,
    /// Host processes inside managed trees (last snapshot), for `Memory` and enforcement.
    pub host: Vec<HostProcess>,
    pub memory: Option<MemSample>,
    pub pressure: Option<MemoryPressure>,
    pub mcp_url: Option<String>,
    pub trace: Option<sandbox_trace::TraceHandle>,
}

#[derive(Debug, Clone)]
pub(crate) struct Owner {
    pub id: ProcessId,
    pub bottle: String,
}

pub(crate) struct Managed {
    pub info: ProcessInfo,
    /// `None` for re-adopted processes (they cannot be restarted by this service run).
    pub plan: Option<LaunchPlan>,
    pub config: BottleConfig,
    pub keepalive: bool,
    pub trace: bool,
    pub pgid: Option<i32>,
    pub wineserver: PathBuf,
    pub prefix: PathBuf,
    pub env: BTreeMap<String, String>,
    pub kill_requested: bool,
    pub crash_seen: bool,
    pub ring: VecDeque<LogLine>,
    pub restart_times: Vec<DateTime<Utc>>,
    pub wineserver_pid: Option<u32>,
    /// Descendant pids of the root (last snapshot), used by kill and enforcement.
    pub members: Vec<u32>,
    pub combined: Option<File>,
    pub stop_tails: watch::Sender<bool>,
    pub last_meta: Instant,
    pub limit_exceeded: bool,
    /// Found running in the bottle's prefix without a launch by this service (see `external`).
    /// It has no process group of its own, so kill signals the listed pids only.
    pub external: bool,
}

impl Managed {
    pub fn is_running(&self) -> bool {
        matches!(self.info.state, ProcessState::Starting | ProcessState::Running)
    }

    pub fn meta(&self) -> SessionMeta {
        SessionMeta {
            process: self.info.clone(),
            config: self.config.clone(),
            keepalive: self.keepalive,
            trace: self.trace,
            pgid: self.pgid,
            wineserver: self.wineserver.clone(),
            prefix: self.prefix.clone(),
            env: self.env.clone(),
            external: self.external,
        }
    }

    pub fn persist(&mut self) {
        if let Err(e) = session::write_meta(&self.info.session_dir, &self.meta()) {
            tracing::warn!(process = self.info.id, error = %e, "cannot write meta.json");
        }
        self.last_meta = Instant::now();
    }

    /// Pids that belong to this process: the root, its members and the wineserver.
    pub fn tree_pids(&self) -> Vec<u32> {
        let mut pids: Vec<u32> = self.members.clone();
        pids.extend(self.wineserver_pid);
        if self.is_running() {
            pids.extend(self.info.pid);
        }
        pids
    }
}

impl Inner {
    pub fn new(paths: Paths, config: Config) -> Arc<Inner> {
        let (events, _) = broadcast::channel(config.processes.event_buffer.max(1));
        let (shutdown, _) = watch::channel(false);
        let next = session::load_next_id(&paths);
        Arc::new(Inner {
            paths,
            config,
            started_at: now(),
            events,
            state: Mutex::new(State::default()),
            next_id: Mutex::new(next),
            shutdown,
            requests: AtomicU64::new(0),
        })
    }

    pub fn state_lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn emit(&self, ev: Event) {
        let _ = self.events.send(ev);
    }

    /// Allocate the next session id and persist the counter first, so ids survive a crash.
    pub fn alloc_id(&self) -> std::io::Result<ProcessId> {
        let mut next = self.next_id.lock().unwrap_or_else(|p| p.into_inner());
        let id = *next;
        *next += 1;
        session::store_next_id(&self.paths, *next)?;
        Ok(id)
    }
}

pub fn health(kind: HealthKind, message: impl Into<String>, process_id: Option<ProcessId>, bottle: Option<String>) -> Event {
    let message = message.into();
    tracing::warn!(kind = ?kind, process_id = ?process_id, bottle = ?bottle, "{message}");
    Event::Health(HealthEvent { ts: now(), kind, message, process_id, bottle })
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError::internal(e)
}

/// A launch that has been prepared (session dir, plan) and is ready to spawn.
pub(crate) struct Spawn {
    pub id: ProcessId,
    pub plan: LaunchPlan,
    pub config: BottleConfig,
    pub bottle: String,
    pub program: String,
    pub args: Vec<String>,
    pub keepalive: bool,
    pub trace: bool,
}

/// Spawn a child with stdout/stderr redirected to the session's log files.
pub(crate) fn spawn_child(plan: &LaunchPlan, dir: &Path) -> std::io::Result<Child> {
    let out = session::open_append(&dir.join(session::STDOUT_LOG))?;
    let err = session::open_append(&dir.join(session::STDERR_LOG))?;
    Command::new(&plan.program)
        .args(&plan.args)
        .env_clear()
        .envs(&plan.env)
        .current_dir(&plan.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .process_group(0)
        .spawn()
}

/// Resolve the bottle, create the session dir and build the plan (blocking core calls).
/// Returns the new id, the session dir, the plan and the bottle config.
pub(crate) async fn prepare(
    inner: &Arc<Inner>,
    bottle: &str,
    program: &str,
    args: &[String],
    debug: &DebugOptions,
) -> Result<(ProcessId, PathBuf, LaunchPlan, BottleConfig), ApiError> {
    let id = inner.alloc_id().map_err(internal)?;
    let dir = inner.paths.session(id);
    let paths = inner.paths.clone();
    let (bottle, program, args, debug) = (bottle.to_string(), program.to_string(), args.to_vec(), debug.clone());
    let dir2 = dir.clone();
    let (plan, config) = tokio::task::spawn_blocking(move || -> kadeh_core::Result<(LaunchPlan, BottleConfig)> {
        fs::create_dir_all(&dir2)?;
        let config = kadeh_core::bottle::load_config(&paths, &bottle)?;
        let plan = launch::plan(&paths, &bottle, &program, &args, &debug, &dir2)?;
        Ok((plan, config))
    })
    .await
    .map_err(internal)??;
    Ok((id, dir, plan, config))
}

/// Write the session's text files, apply imports and start the process.
pub(crate) async fn launch(inner: &Arc<Inner>, s: Spawn) -> Result<ProcessInfo, ApiError> {
    let dir = inner.paths.session(s.id);
    fs::write(dir.join("command.txt"), session::command_text(&s.plan)).map_err(internal)?;
    fs::write(dir.join("env.txt"), session::env_text(&s.plan.env)).map_err(internal)?;
    if let Some(profile) = &s.plan.sandbox_profile
        && !dir.join("sandbox.sb").exists()
    {
        fs::write(dir.join("sandbox.sb"), profile).map_err(internal)?;
    }
    let plan = s.plan.clone();
    tokio::task::spawn_blocking(move || launch::apply_imports(&plan))
        .await
        .map_err(internal)??;
    Ok(start(inner, s).await)
}

/// Insert the managed entry, spawn the child and its supervision tasks.
/// A spawn failure is reported as `ProcessState::FailedToStart`, not as an error.
pub(crate) async fn start(inner: &Arc<Inner>, s: Spawn) -> ProcessInfo {
    let dir = inner.paths.session(s.id);
    let (stop_tx, _) = watch::channel(false);
    let mut info = ProcessInfo {
        id: s.id,
        bottle: s.bottle.clone(),
        program: s.program.clone(),
        args: s.args.clone(),
        pid: None,
        state: ProcessState::Starting,
        started_at: now(),
        ended_at: None,
        session_dir: dir.clone(),
        winedebug: s.plan.winedebug.clone(),
        sandboxed: s.plan.sandbox_profile.is_some(),
        rss_bytes: None,
        children: Vec::new(),
        restarts: 0,
    };
    let spawned = spawn_child(&s.plan, &dir);
    let combined = session::open_append(&dir.join(session::COMBINED_LOG)).ok();
    let mut m = Managed {
        info: info.clone(),
        plan: Some(s.plan.clone()),
        config: s.config,
        keepalive: s.keepalive,
        trace: s.trace,
        pgid: None,
        wineserver: s.plan.wineserver.clone(),
        prefix: s.plan.prefix.clone(),
        env: s.plan.env.clone(),
        kill_requested: false,
        crash_seen: false,
        ring: VecDeque::new(),
        restart_times: Vec::new(),
        wineserver_pid: None,
        members: Vec::new(),
        combined,
        stop_tails: stop_tx,
        last_meta: Instant::now(),
        limit_exceeded: false,
        external: false,
    };
    match spawned {
        Ok(child) => {
            let pid = child.id();
            info.pid = pid;
            info.state = ProcessState::Running;
            m.pgid = pid.map(|p| p as i32);
            m.info = info.clone();
            m.persist();
            let tails = spawn_tails(inner, s.id, &dir, &m.stop_tails, false);
            inner.state_lock().procs.insert(s.id, m);
            tracing::info!(process = s.id, pid = ?pid, bottle = %s.bottle, program = %s.program, "process started");
            inner.emit(Event::Process(info.clone()));
            tokio::spawn(supervise(inner.clone(), s.id, Some(child), tails, None));
        }
        Err(e) => {
            info.state = ProcessState::FailedToStart { error: e.to_string() };
            info.ended_at = Some(now());
            m.info = info.clone();
            m.persist();
            tracing::error!(process = s.id, error = %e, "process failed to start");
            inner.state_lock().procs.insert(s.id, m);
            inner.emit(Event::Process(info.clone()));
        }
    }
    info
}

pub(crate) fn spawn_tails(
    inner: &Arc<Inner>,
    id: ProcessId,
    dir: &Path,
    stop: &watch::Sender<bool>,
    from_end: bool,
) -> Vec<JoinHandle<()>> {
    vec![
        tokio::spawn(tail(inner.clone(), id, dir.join(session::STDOUT_LOG), LogStreamSel::Stdout, stop.subscribe(), from_end)),
        tokio::spawn(tail(inner.clone(), id, dir.join(session::STDERR_LOG), LogStreamSel::Stderr, stop.subscribe(), from_end)),
    ]
}

/// Follow one log file: push each complete line to the ring, `combined.log` and subscribers.
/// After `stop` is set it drains what is left and exits.
async fn tail(
    inner: Arc<Inner>,
    id: ProcessId,
    path: PathBuf,
    stream: LogStreamSel,
    mut stop: watch::Receiver<bool>,
    from_end: bool,
) {
    let mut offset = if from_end { fs::metadata(&path).map(|m| m.len()).unwrap_or(0) } else { 0 };
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let stopping = *stop.borrow_and_update();
        let chunk = read_new(&path, &mut offset).await;
        let got = !chunk.is_empty();
        pending.extend_from_slice(&chunk);
        while let Some(pos) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=pos).collect();
            emit_line(&inner, id, stream, &line[..line.len() - 1]);
        }
        if stopping && !got {
            if !pending.is_empty() {
                let rest = std::mem::take(&mut pending);
                emit_line(&inner, id, stream, &rest);
            }
            break;
        }
        if !got {
            tokio::time::sleep(TAIL_POLL).await;
        }
    }
}

async fn read_new(path: &Path, offset: &mut u64) -> Vec<u8> {
    let Ok(mut f) = tokio::fs::File::open(path).await else { return Vec::new() };
    if f.seek(SeekFrom::Start(*offset)).await.is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    match f.read_to_end(&mut buf).await {
        Ok(n) => {
            *offset += n as u64;
            buf
        }
        Err(_) => Vec::new(),
    }
}

fn emit_line(inner: &Inner, id: ProcessId, stream: LogStreamSel, raw: &[u8]) {
    let text = String::from_utf8_lossy(raw).trim_end_matches('\r').to_string();
    let ts = now();
    let line = LogLine { ts, stream, line: text.clone() };
    let mut extra = Vec::new();
    {
        let mut st = inner.state_lock();
        let Some(m) = st.procs.get_mut(&id) else { return };
        if let Some(f) = m.combined.as_mut() {
            let _ = f.write_all(session::combined_line(&ts, stream, &text).as_bytes());
        }
        if m.ring.len() >= inner.config.processes.ring_lines {
            m.ring.pop_front();
        }
        m.ring.push_back(line.clone());
        if !m.crash_seen && CRASH_PATTERNS.iter().any(|p| text.contains(p)) {
            m.crash_seen = true;
            extra.push(health(
                HealthKind::Crash,
                format!("Wine reported a crash: {}", text.trim()),
                Some(id),
                Some(m.info.bottle.clone()),
            ));
        }
        let _ = inner.events.send(Event::Log { id, line });
    }
    for ev in extra {
        inner.emit(ev);
    }
}

/// Wait for the child; restart it when the policy says so. Then finish the process.
pub(crate) async fn supervise(
    inner: Arc<Inner>,
    id: ProcessId,
    child: Option<Child>,
    tails: Vec<JoinHandle<()>>,
    adopted_pid: Option<u32>,
) {
    let (code, signal) = match (child, adopted_pid) {
        (Some(child), _) => wait_with_restarts(&inner, id, child).await,
        (None, Some(pid)) => {
            while util::pid_alive(pid) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            (None, None)
        }
        (None, None) => (None, None),
    };
    finish(&inner, id, code, signal, tails).await;
}

async fn wait_with_restarts(inner: &Arc<Inner>, id: ProcessId, mut child: Child) -> (Option<i32>, Option<i32>) {
    loop {
        let (code, signal) = match child.wait().await {
            Ok(status) => util::exit_parts(&status),
            Err(_) => (None, None),
        };
        let Some(plan) = restart_plan(inner, id, code) else { return (code, signal) };
        let (dir, attempt) = {
            let mut st = inner.state_lock();
            let Some(m) = st.procs.get_mut(&id) else { return (code, signal) };
            (m.info.session_dir.clone(), m.restart_times.len() + 1)
        };
        let detail = match signal {
            Some(sig) => format!("killed by {}", util::signal_name(sig)),
            None => format!("exit code {}", code.unwrap_or(-1)),
        };
        let max = inner.config.processes.restart_max;
        inner.emit(health(
            HealthKind::Crash,
            format!("process {id} failed ({detail}); restarting ({attempt}/{max})"),
            Some(id),
            None,
        ));
        tokio::time::sleep(Duration::from_secs(inner.config.processes.restart_delay_secs)).await;
        if inner.state_lock().procs.get(&id).is_none_or(|m| m.kill_requested) {
            return (code, signal);
        }
        match spawn_child(&plan, &dir) {
            Ok(new_child) => {
                let (ev, snapshot) = {
                    let mut st = inner.state_lock();
                    let Some(m) = st.procs.get_mut(&id) else { return (code, signal) };
                    m.info.pid = new_child.id();
                    m.pgid = new_child.id().map(|p| p as i32);
                    m.info.state = ProcessState::Running;
                    m.info.restarts += 1;
                    m.restart_times.push(now());
                    m.members.clear();
                    m.persist();
                    let bottle = m.info.bottle.clone();
                    let ev = health(
                        HealthKind::Restarted,
                        format!("restarted process {id} (restart {})", m.info.restarts),
                        Some(id),
                        Some(bottle),
                    );
                    (ev, m.info.clone())
                };
                inner.emit(ev);
                inner.emit(Event::Process(snapshot));
                child = new_child;
            }
            Err(e) => {
                tracing::error!(process = id, error = %e, "restart failed");
                return (code, signal);
            }
        }
    }
}

/// The plan to respawn with, when the policy allows a restart for this exit.
fn restart_plan(inner: &Inner, id: ProcessId, code: Option<i32>) -> Option<LaunchPlan> {
    let mut st = inner.state_lock();
    let m = st.procs.get_mut(&id)?;
    let t = now();
    let window = inner.config.processes.restart_window_secs as i64;
    m.restart_times.retain(|r| (t - *r).num_seconds() < window);
    let failed = code != Some(0);
    if m.kill_requested
        || m.config.restart != RestartPolicy::OnFailure
        || !failed
        || m.restart_times.len() >= inner.config.processes.restart_max
    {
        return None;
    }
    m.plan.clone()
}

async fn finish(inner: &Arc<Inner>, id: ProcessId, code: Option<i32>, signal: Option<i32>, tails: Vec<JoinHandle<()>>) {
    {
        let st = inner.state_lock();
        if let Some(m) = st.procs.get(&id) {
            let _ = m.stop_tails.send(true);
        }
    }
    for t in tails {
        let _ = t.await;
    }
    let events = {
        let mut st = inner.state_lock();
        let Some(m) = st.procs.get_mut(&id) else { return };
        let killed = m.kill_requested;
        m.info.state = if killed { ProcessState::Killed } else { ProcessState::Exited { code, signal } };
        m.info.ended_at = Some(now());
        m.info.rss_bytes = None;
        m.info.children.clear();
        m.members.clear();
        m.ring.clear();
        m.ring.shrink_to_fit();
        m.combined = None;
        m.persist();
        tracing::info!(process = id, state = ?m.info.state, "process ended");
        let mut evs = Vec::new();
        if !killed && signal.is_some() {
            let detail = util::signal_name(signal.unwrap_or(0));
            evs.push(health(
                HealthKind::Crash,
                format!("process {id} terminated by {detail}"),
                Some(id),
                Some(m.info.bottle.clone()),
            ));
        }
        evs.push(Event::Process(m.info.clone()));
        evs
    };
    for ev in events {
        inner.emit(ev);
    }
}

/// Run a program in a bottle and wait for it to exit. Used by `sc.exe` and keep-alive helpers.
pub(crate) async fn run_and_wait(inner: &Arc<Inner>, s: Spawn, timeout: Duration) -> Result<ProcessInfo, ApiError> {
    let id = s.id;
    let info = launch(inner, s).await?;
    if matches!(info.state, ProcessState::FailedToStart { .. }) {
        return Ok(info);
    }
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = inner.state_lock().procs.get(&id).map(|m| m.info.clone());
        match snapshot {
            Some(p) if matches!(p.state, ProcessState::Running | ProcessState::Starting) => {
                if Instant::now() >= deadline {
                    return Err(ApiError::new(ErrorCode::Unavailable, format!("process {id} did not exit in time"))
                        .with_hint(format!("kill it with `kadeh kill {id}`")));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Some(p) => return Ok(p),
            None => return Err(ApiError::new(ErrorCode::NotFound, format!("process {id}"))),
        }
    }
}

/// `wineserver -k` with the process's own environment (so it finds the same server).
pub(crate) async fn wineserver_kill(wineserver: &Path, env: &BTreeMap<String, String>) {
    if wineserver.as_os_str().is_empty() {
        return;
    }
    let fut = Command::new(wineserver)
        .arg("-k")
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match tokio::time::timeout(Duration::from_secs(15), fut).await {
        Ok(Ok(status)) => tracing::info!(status = ?status.code(), "wineserver -k"),
        Ok(Err(e)) => tracing::warn!(error = %e, "wineserver -k failed to run"),
        Err(_) => tracing::warn!("wineserver -k timed out"),
    }
}

async fn wait_gone(pgid: Option<i32>, pids: &[u32], within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if !util::group_alive(pgid, pids) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The two grace periods of a stop: after SIGTERM, and after `wineserver -k`.
fn grace_of(inner: &Inner) -> (Duration, Duration) {
    let p = &inner.config.processes;
    (Duration::from_secs(p.term_grace_secs), Duration::from_secs(p.wineserver_grace_secs))
}

/// SIGTERM the group and the listed pids, `wineserver -k` after a grace period, SIGKILL last.
async fn stop_tree(
    pgid: Option<i32>,
    pids: &[u32],
    wineserver: &Path,
    env: &BTreeMap<String, String>,
    grace: (Duration, Duration),
) {
    if let Some(g) = pgid {
        util::signal(-g, libc::SIGTERM);
    }
    for p in pids {
        util::signal(*p as i32, libc::SIGTERM);
    }
    if wait_gone(pgid, pids, grace.0).await {
        return;
    }
    wineserver_kill(wineserver, env).await;
    if wait_gone(pgid, pids, grace.1).await {
        return;
    }
    tracing::warn!(pgid = ?pgid, "tree still alive after wineserver -k, sending SIGKILL");
    if let Some(g) = pgid {
        util::signal(-g, libc::SIGKILL);
    }
    for p in pids {
        util::signal(*p as i32, libc::SIGKILL);
    }
    wait_gone(pgid, pids, Duration::from_secs(2)).await;
}

/// `KillTarget::Process`: stop one process and its whole tree.
pub(crate) async fn kill_process(inner: &Arc<Inner>, id: ProcessId) -> Result<(), ApiError> {
    let (pgid, pids, wineserver, env) = {
        let mut st = inner.state_lock();
        let m = st
            .procs
            .get_mut(&id)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, format!("process {id} not found")))?;
        m.kill_requested = true;
        (m.pgid, m.tree_pids(), m.wineserver.clone(), m.env.clone())
    };
    tracing::info!(process = id, "killing process tree");
    stop_tree(pgid, &pids, &wineserver, &env, grace_of(inner)).await;
    Ok(())
}

/// `KillTarget::Bottle`: `wineserver -k` for the bottle, then the trees of its processes.
/// Without a managed process there is no known wineserver environment, so nothing is done.
pub(crate) async fn kill_bottle(inner: &Arc<Inner>, bottle: &str) -> Result<(), ApiError> {
    let (ws, env, groups) = {
        let mut st = inner.state_lock();
        let mut ws = None;
        let mut groups = Vec::new();
        for m in st.procs.values_mut().filter(|m| m.info.bottle == bottle && m.is_running()) {
            m.kill_requested = true;
            if ws.is_none() {
                ws = Some((m.wineserver.clone(), m.env.clone()));
            }
            groups.push((m.pgid, m.tree_pids()));
        }
        match ws {
            Some((ws, env)) => (ws, env, groups),
            None => return Ok(()),
        }
    };
    tracing::info!(bottle, "killing bottle");
    wineserver_kill(&ws, &env).await;
    for (pgid, pids) in groups {
        stop_tree(pgid, &pids, &ws, &env, grace_of(inner)).await;
    }
    Ok(())
}

/// Kill every running managed process (Shutdown, SIGTERM, `KillTarget::All`).
pub(crate) async fn kill_all(inner: &Arc<Inner>) {
    let ids: Vec<ProcessId> = inner.state_lock().procs.values().filter(|m| m.is_running()).map(|m| m.info.id).collect();
    let mut set = tokio::task::JoinSet::new();
    for id in ids {
        let inner = inner.clone();
        set.spawn(async move { kill_process(&inner, id).await });
    }
    while let Some(res) = set.join_next().await {
        if let Ok(Err(e)) = res {
            tracing::warn!(error = %e, "kill failed");
        }
    }
    let bottles: Vec<String> = {
        let st = inner.state_lock();
        let mut b: Vec<String> = st.procs.values().map(|m| m.info.bottle.clone()).collect();
        b.sort();
        b.dedup();
        b
    };
    for bottle in bottles {
        let _ = kill_bottle(inner, &bottle).await;
    }
}

/// Re-adopt processes that survived an earlier service run (`meta.json` says Starting/Running
/// and the pid is still a Wine or sandbox process). Others are marked as ended.
pub(crate) async fn adopt_all(inner: &Arc<Inner>) -> usize {
    let mut adopted = 0;
    for (id, dir) in session::list(&inner.paths) {
        let Ok(mut meta) = session::read_meta(&dir) else { continue };
        if !matches!(meta.process.state, ProcessState::Starting | ProcessState::Running) {
            continue;
        }
        let alive = match meta.process.pid {
            Some(pid) if util::pid_alive(pid) => {
                // Wine rewrites its argv to a bare Windows path (`C:\...\steam.exe`), which
                // has no "wine" in it, so that form counts too.
                let args = tree::args_of(pid).await;
                let lower = args.to_ascii_lowercase();
                lower.contains("wine") || lower.contains("sandbox-exec") || tree::looks_like_wine(&args)
            }
            _ => false,
        };
        let Some(pid) = meta.process.pid.filter(|_| alive) else {
            let state = if meta.process.pid.is_some() {
                ProcessState::Exited { code: None, signal: None }
            } else {
                ProcessState::FailedToStart { error: "service stopped while starting".into() }
            };
            meta.process.state = state;
            meta.process.ended_at.get_or_insert_with(now);
            let _ = session::write_meta(&dir, &meta);
            continue;
        };
        let (stop_tx, _) = watch::channel(false);
        let m = Managed {
            info: meta.process.clone(),
            plan: None,
            config: meta.config.clone(),
            keepalive: meta.keepalive,
            trace: meta.trace,
            pgid: if meta.external { None } else { meta.pgid.or_else(|| util::pgid_of(pid)) },
            wineserver: meta.wineserver.clone(),
            prefix: meta.prefix.clone(),
            env: meta.env.clone(),
            kill_requested: false,
            crash_seen: false,
            ring: VecDeque::new(),
            restart_times: Vec::new(),
            wineserver_pid: None,
            members: Vec::new(),
            combined: session::open_append(&dir.join(session::COMBINED_LOG)).ok(),
            stop_tails: stop_tx,
            last_meta: Instant::now(),
            limit_exceeded: false,
            external: meta.external,
        };
        let bottle = m.info.bottle.clone();
        let tails = spawn_tails(inner, id, &dir, &m.stop_tails, true);
        inner.state_lock().procs.insert(id, m);
        tracing::info!(process = id, pid, bottle = %bottle, "re-adopted process");
        tokio::spawn(supervise(inner.clone(), id, None, tails, Some(pid)));
        adopted += 1;
    }
    adopted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_patterns_match_wine_messages() {
        assert!(CRASH_PATTERNS.iter().any(|p| "wine: Unhandled page fault on read access".contains(p)));
        assert!(!CRASH_PATTERNS.iter().any(|p| "err:module:import_dll".contains(p)));
    }
}
