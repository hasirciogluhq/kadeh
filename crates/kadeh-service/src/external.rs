//! Wine processes that run in a known bottle prefix but that no managed process owns.
//!
//! This happens when a launcher restarts itself (Steam exits with code 42 after an update and
//! starts a fresh `steam.exe` through `start.exe`, detached to ppid 1), when the session file
//! was lost, or when something outside kadeh started a program in the prefix. Such processes
//! get an "external" managed entry so `ps`, `mem`, `kill` and the memory policy see them.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use kadeh_core::Paths;
use kadeh_proto::{BottleConfig, Event, ProcessInfo, ProcessState};
use tokio::sync::watch;

use crate::session;
use crate::supervisor::{Inner, Managed};
use crate::tree::{self, PsRow};
use crate::util::now;

/// Wine's own helper processes. They do not justify an entry on their own: a prefix that runs
/// nothing but these is idle.
const SYSTEM_EXES: [&str; 12] = [
    "services.exe",
    "winedevice.exe",
    "plugplay.exe",
    "svchost.exe",
    "rpcss.exe",
    "explorer.exe",
    "conhost.exe",
    "start.exe",
    "winemenubuilder.exe",
    "tabtip.exe",
    "wineboot.exe",
    "cmd.exe",
];

/// Marker appended to the program name of an external entry.
pub(crate) const EXTERNAL_SUFFIX: &str = " (external)";

/// An unowned program found in a known bottle.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub bottle: String,
    pub prefix: PathBuf,
    pub config: BottleConfig,
    pub wineserver: PathBuf,
    pub env: BTreeMap<String, String>,
    pub root: PsRow,
}

pub(crate) fn canonical(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn is_system_exe(args: &str) -> bool {
    let name = tree::display_name(args).to_ascii_lowercase();
    SYSTEM_EXES.contains(&name.as_str())
}

/// Scan the process table for Wine programs in the prefix of every known bottle that has no
/// running managed process (`covered` holds the canonical prefixes that do).
pub(crate) fn find(paths: &Paths, rows: &[PsRow], covered: &HashSet<PathBuf>) -> Vec<Candidate> {
    let wine: Vec<&PsRow> = rows.iter().filter(|r| !tree::is_wineserver(&r.args) && tree::looks_like_wine(&r.args)).collect();
    if wine.is_empty() {
        return Vec::new();
    }
    let Ok(names) = kadeh_core::bottle::names(paths) else { return Vec::new() };
    let mut cwds: Option<Vec<(&PsRow, PathBuf)>> = None;
    let mut out = Vec::new();
    for name in names {
        let prefix = canonical(&paths.bottle_prefix(&name));
        if covered.contains(&prefix) {
            continue;
        }
        let cwds = cwds.get_or_insert_with(|| wine.iter().filter_map(|r| Some((*r, tree::cwd_of(r.pid)?))).collect());
        let mut inside: Vec<&PsRow> =
            cwds.iter().filter(|(_, cwd)| cwd.starts_with(&prefix)).map(|(r, _)| *r).collect();
        inside.sort_by_key(|r| r.pid);
        let Some(root) = inside.into_iter().find(|r| !is_system_exe(&r.args)) else { continue };
        let Ok(config) = kadeh_core::bottle::load_config(paths, &name) else { continue };
        let (wineserver, env) = server_env(paths, &name, &config, &prefix);
        out.push(Candidate { bottle: name, prefix, config, wineserver, env, root: root.clone() });
    }
    out
}

/// The wineserver binary and environment for `wineserver -k` in this bottle: those of the
/// newest session in the bottle, else derived from the bottle's runtime.
fn server_env(paths: &Paths, bottle: &str, config: &BottleConfig, prefix: &Path) -> (PathBuf, BTreeMap<String, String>) {
    for (_, dir) in session::list(paths).into_iter().rev() {
        if let Ok(meta) = session::read_meta(&dir)
            && meta.process.bottle == bottle
            && !meta.wineserver.as_os_str().is_empty()
        {
            return (meta.wineserver, meta.env);
        }
    }
    let mut env = BTreeMap::new();
    env.insert("WINEPREFIX".to_string(), prefix.display().to_string());
    env.insert("PATH".to_string(), "/usr/bin:/bin:/usr/sbin:/sbin".to_string());
    let wineserver = if config.runtime.is_empty() {
        PathBuf::new()
    } else {
        paths.runtime(&config.runtime).join("bin").join("wineserver")
    };
    (wineserver, env)
}

/// Create an external entry for every candidate whose bottle is still uncovered.
pub(crate) fn adopt(inner: &Arc<Inner>, candidates: Vec<Candidate>) -> usize {
    let mut created = 0;
    for c in candidates {
        let taken = inner.state_lock().procs.values().any(|o| o.is_running() && canonical(&o.prefix) == c.prefix);
        if taken {
            continue;
        }
        let id = match inner.alloc_id() {
            Ok(id) => id,
            Err(e) => {
                tracing::warn!(error = %e, "cannot allocate a session id for an external process");
                continue;
            }
        };
        let dir = inner.paths.session(id);
        if let Err(e) = fs::create_dir_all(&dir) {
            tracing::warn!(error = %e, "cannot create the session dir of an external process");
            continue;
        }
        let name = tree::display_name(&c.root.args);
        let info = ProcessInfo {
            id,
            bottle: c.bottle.clone(),
            program: format!("{name}{EXTERNAL_SUFFIX}"),
            args: Vec::new(),
            pid: Some(c.root.pid),
            state: ProcessState::Running,
            started_at: now(),
            ended_at: None,
            session_dir: dir.clone(),
            winedebug: String::new(),
            sandboxed: false,
            rss_bytes: None,
            children: Vec::new(),
            restarts: 0,
        };
        let (stop_tx, _) = watch::channel(false);
        let mut m = Managed {
            info: info.clone(),
            plan: None,
            config: c.config,
            keepalive: false,
            trace: false,
            // Not the pid's group: it is launchd's or a sibling's, never ours to signal.
            pgid: None,
            wineserver: c.wineserver,
            prefix: c.prefix.clone(),
            env: c.env,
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
            external: true,
        };
        {
            let mut st = inner.state_lock();
            m.persist();
            let tails = crate::supervisor::spawn_tails(inner, id, &dir, &m.stop_tails, true);
            st.procs.insert(id, m);
            tokio::spawn(crate::supervisor::supervise(inner.clone(), id, None, tails, Some(c.root.pid)));
        }
        tracing::info!(process = id, pid = c.root.pid, bottle = %c.bottle, program = %name, "adopted external process");
        inner.emit(Event::Process(info));
        created += 1;
    }
    created
}

/// One monitor pass: adopt unowned Wine programs of bottles without a managed process.
pub(crate) fn adopt_unowned(inner: &Arc<Inner>, rows: &[PsRow]) -> usize {
    let covered: HashSet<PathBuf> = {
        let st = inner.state_lock();
        st.procs.values().filter(|m| m.is_running() && m.info.pid.is_some()).map(|m| canonical(&m.prefix)).collect()
    };
    let candidates = find(&inner.paths, rows, &covered);
    if candidates.is_empty() { 0 } else { adopt(inner, candidates) }
}
