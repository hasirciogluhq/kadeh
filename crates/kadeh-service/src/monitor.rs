//! Background loops: process-tree refresh (RSS, children, owners), memory sampling and
//! enforcement (pressure, per-bottle limits, `kill_first`), and the sandbox trace sync.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use kadeh_proto::{BottleConfig, HealthKind, HostProcess, MemoryPolicy, MemoryPressure, ProcessId};

use crate::memory;
use crate::sandbox_trace;
use crate::session;
use crate::supervisor::{health, Inner, Owner, State};
use crate::tree::{self, PsRow};
use crate::util;

const META_REFRESH: Duration = Duration::from_secs(15);
const MIB: u64 = 1024 * 1024;

/// Start the periodic loop. Runs until the process exits. Periods come from `[processes]` and
/// `[memory]` in config.toml.
pub(crate) fn spawn(inner: Arc<Inner>) {
    tokio::spawn(async move {
        let tree_secs = inner.config.processes.tree_interval_secs.max(1);
        let mut tick = tokio::time::interval(Duration::from_secs(tree_secs));
        let samples_every = (inner.config.memory.sample_interval_secs / tree_secs).max(1);
        let mut n: u64 = 0;
        loop {
            tick.tick().await;
            n += 1;
            if let Err(e) = refresh_tree(&inner).await {
                tracing::debug!(error = %e, "process table unavailable");
            }
            if n.is_multiple_of(samples_every) {
                sample_memory(&inner).await;
                enforce(&inner);
            }
            sandbox_trace::sync(&inner);
        }
    });
}

/// Refresh RSS, children and owners of every running managed process from `ps`.
pub(crate) async fn refresh_tree(inner: &Arc<Inner>) -> std::io::Result<()> {
    let rows = tree::table().await?;
    let children = tree::children_map(&rows);
    let by_pid: HashMap<u32, &PsRow> = rows.iter().map(|r| (r.pid, r)).collect();
    // Programs in a known bottle that no managed process owns get an entry first, so the
    // loop below measures them like any other process.
    crate::external::adopt_unowned(inner, &rows);
    let mut owners = HashMap::new();
    let mut host = Vec::new();
    let mut st = inner.state_lock();
    for m in st.procs.values_mut() {
        if !m.is_running() {
            continue;
        }
        let (Some(root), Some(root_row)) = (m.info.pid, m.info.pid.and_then(|p| by_pid.get(&p).copied())) else {
            continue;
        };
        let id = m.info.id;
        let bottle = m.info.bottle.clone();
        let desc = tree::descendants(root, &children);
        let mut total = root_row.rss_bytes;
        let mut children_info = Vec::new();
        let mut ws = m.wineserver_pid.filter(|p| by_pid.contains_key(p));
        for d in &desc {
            let Some(row) = by_pid.get(d) else { continue };
            total += row.rss_bytes;
            if tree::is_wineserver(&row.args) {
                ws.get_or_insert(*d);
                continue;
            }
            children_info.push(HostProcess {
                pid: *d,
                ppid: row.ppid,
                name: tree::display_name(&row.args),
                rss_bytes: row.rss_bytes,
                process_id: Some(id),
                bottle: Some(bottle.clone()),
            });
        }
        if let Some(w) = ws.filter(|w| !desc.contains(w)) {
            total += by_pid.get(&w).map(|r| r.rss_bytes).unwrap_or(0);
        }
        owners.insert(root, Owner { id, bottle: bottle.clone() });
        for d in &desc {
            owners.insert(*d, Owner { id, bottle: bottle.clone() });
        }
        host.push(HostProcess {
            pid: root,
            ppid: root_row.ppid,
            name: tree::display_name(&root_row.args),
            rss_bytes: root_row.rss_bytes,
            process_id: Some(id),
            bottle: Some(bottle.clone()),
        });
        host.extend(children_info.iter().cloned());
        m.wineserver_pid = ws;
        m.members = desc;
        m.info.children = children_info;
        m.info.rss_bytes = Some(total);
        if m.last_meta.elapsed() >= META_REFRESH {
            m.persist();
        }
    }
    adopt_orphans(&mut st, &rows, &mut owners, &mut host);
    st.owners = owners;
    st.ppid = rows.iter().map(|r| (r.pid, r.ppid)).collect();
    st.host = host;
    Ok(())
}

/// Wine detaches its long-lived processes (services.exe, winedevice.exe, steam.exe started
/// through start.exe) to ppid 1, so they are not descendants of the program kadeh spawned.
/// Attribute them by their working directory, which Wine keeps inside the bottle's prefix.
/// A bottle's orphans go to its oldest running non-keep-alive process (else any).
fn adopt_orphans(st: &mut State, rows: &[PsRow], owners: &mut HashMap<u32, Owner>, host: &mut Vec<HostProcess>) {
    let mut managed: Vec<(&crate::supervisor::Managed, bool)> =
        st.procs.values().filter(|m| m.is_running() && m.info.pid.is_some()).map(|m| (m, m.keepalive)).collect();
    if managed.is_empty() {
        return;
    }
    managed.sort_by_key(|(m, keepalive)| (*keepalive, m.info.id));
    let mut prefixes: Vec<(std::path::PathBuf, ProcessId)> = Vec::new();
    for (m, _) in managed {
        let p = std::fs::canonicalize(&m.prefix).unwrap_or_else(|_| m.prefix.clone());
        if !prefixes.iter().any(|(q, _)| *q == p) {
            prefixes.push((p, m.info.id));
        }
    }
    for row in rows {
        if owners.contains_key(&row.pid) || tree::is_wineserver(&row.args) || !tree::looks_like_wine(&row.args) {
            continue;
        }
        let Some(cwd) = tree::cwd_of(row.pid) else { continue };
        let Some(&id) = tree::owner_by_cwd(&cwd, &prefixes) else { continue };
        let Some(m) = st.procs.get_mut(&id) else { continue };
        let hp = HostProcess {
            pid: row.pid,
            ppid: row.ppid,
            name: tree::display_name(&row.args),
            rss_bytes: row.rss_bytes,
            process_id: Some(id),
            bottle: Some(m.info.bottle.clone()),
        };
        m.info.rss_bytes = Some(m.info.rss_bytes.unwrap_or(0) + row.rss_bytes);
        m.info.children.push(hp.clone());
        m.members.push(row.pid);
        owners.insert(row.pid, Owner { id, bottle: m.info.bottle.clone() });
        host.push(hp);
    }
}

/// Read memory, emit `Health` on pressure changes and trim caches when critical.
async fn sample_memory(inner: &Arc<Inner>) {
    let sample = match memory::sample().await {
        Ok(s) => s,
        Err(e) => {
            tracing::debug!(error = %e, "memory sample failed");
            return;
        }
    };
    let pressure = inner.config.memory.pressure_for(sample.free_percent);
    let mut events = Vec::new();
    {
        let mut st = inner.state_lock();
        let prev = st.pressure;
        st.memory = Some(sample);
        st.pressure = Some(pressure);
        let changed = prev.unwrap_or(MemoryPressure::Normal) != pressure;
        if changed {
            events.push(health(
                HealthKind::MemoryPressure,
                format!(
                    "memory pressure {pressure:?}: {}% available, swap used {} MiB",
                    sample.free_percent,
                    sample.swap_used_bytes / MIB
                ),
                None,
                None,
            ));
        }
        if pressure == MemoryPressure::Critical && prev != Some(MemoryPressure::Critical) {
            let keep = inner.config.memory.critical_ring_lines;
            for m in st.procs.values_mut() {
                while m.ring.len() > keep {
                    m.ring.pop_front();
                }
                m.ring.shrink_to_fit();
            }
            memory::release_malloc_caches();
        }
    }
    for ev in events {
        inner.emit(ev);
    }
}

/// Per-bottle memory limits and pressure response. Kills at most
/// `memory.kill_helpers_per_pass` helpers per pass.
pub(crate) fn enforce(inner: &Arc<Inner>) {
    let mut events = Vec::new();
    {
        let mut st = inner.state_lock();
        let critical = st.pressure == Some(MemoryPressure::Critical);
        let totals = bottle_totals(&st);
        let mut roots: HashSet<u32> = st.procs.values().filter_map(|m| m.info.pid).collect();
        let configs = bottle_configs(&st);
        let per_pass = inner.config.memory.kill_helpers_per_pass;
        let mut killed = 0;
        for (bottle, cfg) in configs {
            let total = totals.get(&bottle).copied().unwrap_or(0);
            let over = cfg.memory_limit_mb.is_some_and(|mb| total > mb * MIB);
            set_limit_flags(&mut st, &bottle, over, &mut events, total, cfg.memory_limit_mb);
            if !(over || critical) || cfg.memory_policy != MemoryPolicy::KillHelpers {
                continue;
            }
            let victim = pick_helper(&st, &bottle, &cfg, &roots);
            if let Some(h) = victim {
                let reason = if over { "bottle memory limit" } else { "critical memory pressure" };
                kill_helper(&mut st, &h, reason, &mut events);
                // Excluded from the next pick of this pass: its pid is still in the snapshot.
                roots.insert(h.pid);
                killed += 1;
                if killed >= per_pass {
                    break;
                }
            }
        }
    }
    for ev in events {
        inner.emit(ev);
    }
}

fn bottle_totals(st: &State) -> HashMap<String, u64> {
    let mut totals: HashMap<String, u64> = HashMap::new();
    for h in &st.host {
        if let Some(b) = &h.bottle {
            *totals.entry(b.clone()).or_default() += h.rss_bytes;
        }
    }
    totals
}

fn bottle_configs(st: &State) -> Vec<(String, BottleConfig)> {
    let mut out: Vec<(String, BottleConfig)> = Vec::new();
    for m in st.procs.values().filter(|m| m.is_running()) {
        if !out.iter().any(|(b, _)| *b == m.info.bottle) {
            out.push((m.info.bottle.clone(), m.config.clone()));
        }
    }
    out
}

/// Flip the per-process `limit_exceeded` flag and emit one `MemoryLimit` event per crossing.
fn set_limit_flags(
    st: &mut State,
    bottle: &str,
    over: bool,
    events: &mut Vec<kadeh_proto::Event>,
    total: u64,
    limit_mb: Option<u64>,
) {
    let mut crossed = false;
    for m in st.procs.values_mut().filter(|m| m.info.bottle == bottle && m.is_running()) {
        if m.limit_exceeded != over {
            crossed = true;
        }
        m.limit_exceeded = over;
    }
    if crossed && over {
        events.push(health(
            HealthKind::MemoryLimit,
            format!(
                "bottle {bottle} uses {} MiB, above memory_limit_mb={}",
                total / MIB,
                limit_mb.unwrap_or(0)
            ),
            None,
            Some(bottle.to_string()),
        ));
    }
}

/// The biggest host process whose exe name is in `kill_first`, never a root (the program the
/// user ran) and never the main program's own exe.
fn pick_helper(st: &State, bottle: &str, cfg: &BottleConfig, roots: &HashSet<u32>) -> Option<HostProcess> {
    let kill_first: Vec<String> = cfg.kill_first.iter().map(|s| s.to_ascii_lowercase()).collect();
    if kill_first.is_empty() {
        return None;
    }
    st.host
        .iter()
        .filter(|h| h.bottle.as_deref() == Some(bottle) && !roots.contains(&h.pid))
        .filter(|h| kill_first.contains(&h.name.to_ascii_lowercase()))
        .max_by_key(|h| h.rss_bytes)
        .cloned()
}

fn kill_helper(st: &mut State, h: &HostProcess, reason: &str, events: &mut Vec<kadeh_proto::Event>) {
    util::signal(h.pid as i32, libc::SIGKILL);
    let msg = format!("killed {} (pid {}, {} MiB) for {reason}", h.name, h.pid, h.rss_bytes / MIB);
    tracing::warn!("{msg}");
    if let Some(id) = h.process_id {
        log_to_process(st, id, &msg);
    }
    events.push(health(HealthKind::KilledForMemory, msg, h.process_id, h.bottle.clone()));
}

/// Append a kadeh-authored line to the process's `combined.log` so `Diagnose` sees it.
fn log_to_process(st: &mut State, id: ProcessId, msg: &str) {
    use std::io::Write;
    if let Some(m) = st.procs.get_mut(&id)
        && let Some(f) = m.combined.as_mut()
    {
        let ts = crate::util::now();
        let _ = f.write_all(session::combined_line(&ts, kadeh_proto::LogStreamSel::Stderr, &format!("kadeh: {msg}")).as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_pick_skips_roots_and_unlisted_names() {
        let mk = |pid: u32, name: &str, rss: u64| HostProcess {
            pid,
            ppid: 1,
            name: name.into(),
            rss_bytes: rss,
            process_id: Some(1),
            bottle: Some("cs2".into()),
        };
        let st = State {
            host: vec![mk(10, "cs2.exe", 9 << 30), mk(11, "steamwebhelper.exe", 2 << 30), mk(12, "steamwebhelper.exe", 3 << 30), mk(13, "steam.exe", 4 << 30)],
            ..Default::default()
        };
        let cfg = BottleConfig { kill_first: vec!["SteamWebHelper.exe".into()], ..Default::default() };
        let roots = HashSet::from([10u32]);
        let pick = pick_helper(&st, "cs2", &cfg, &roots).unwrap();
        assert_eq!(pick.pid, 12);
        assert!(pick_helper(&st, "other", &cfg, &roots).is_none());
    }
}
