//! Seatbelt denials from the unified log. While a sandboxed process (or one started with
//! `sandbox_trace`) runs, `log stream` is read; each denial is attributed to the managed
//! process whose tree holds the denying pid, appended to that session's
//! `sandbox-violations.jsonl` and sent as `Event::Sandbox`.
//! Message format: see memory `sandbox-log-format` (`Sandbox: <proc>(<pid>) deny(<n>) <op> <target>`).

use std::process::Stdio;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use kadeh_proto::{Event, SandboxViolation};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

use crate::monitor;
use crate::session;
use crate::supervisor::{Inner, State};

pub const LOG_BINARY: &str = "/usr/bin/log";
const ANCESTOR_LIMIT: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denial {
    pub pid: u32,
    pub process_name: String,
    pub operation: String,
    pub target: String,
}

/// Parse the `eventMessage` text of a denial. Duplicates (`N duplicate report for ...`) parse too.
pub fn parse_message(msg: &str) -> Option<Denial> {
    let start = msg.find("Sandbox: ")? + "Sandbox: ".len();
    let s = &msg[start..];
    let deny = s.find(" deny(")?;
    let head = &s[..deny];
    let open = head.rfind('(')?;
    let pid = head[open + 1..].strip_suffix(')')?.parse().ok()?;
    let process_name = head[..open].to_string();
    let after = &s[deny + " deny(".len()..];
    let close = after.find(')')?;
    let rest = after[close + 1..].trim();
    let (operation, target) = match rest.split_once(' ') {
        Some((op, t)) => (op.to_string(), t.trim().to_string()),
        None => (rest.to_string(), String::new()),
    };
    if operation.is_empty() {
        return None;
    }
    Some(Denial { pid, process_name, operation, target })
}

/// Parse one NDJSON line of `log stream`. Non-JSON lines (the "Filtering..." banner) give `None`.
pub fn parse_line(line: &str) -> Option<(DateTime<Utc>, Denial)> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let denial = parse_message(v.get("eventMessage")?.as_str()?)?;
    let ts = v
        .get("timestamp")
        .and_then(|t| t.as_str())
        .and_then(|t| DateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S%.f%z").ok())
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);
    Some((ts, denial))
}

/// A running `log stream`. Dropping it stops the reader and kills the child.
pub struct TraceHandle {
    child: Child,
    reader: JoinHandle<()>,
}

impl Drop for TraceHandle {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        self.reader.abort();
    }
}

/// Start or stop the `log stream` reader so it runs exactly while something needs tracing.
pub(crate) fn sync(inner: &Arc<Inner>) {
    let mut st = inner.state.lock().unwrap();
    let want = st.procs.values().any(|m| m.is_running() && (m.info.sandboxed || m.trace));
    match (want, st.trace.is_some()) {
        (true, false) => match start(inner) {
            Ok(h) => {
                tracing::info!("sandbox trace started");
                st.trace = Some(h);
            }
            Err(e) => tracing::warn!(error = %e, "cannot start sandbox trace"),
        },
        (false, true) => {
            st.trace = None;
            tracing::info!("sandbox trace stopped");
        }
        _ => {}
    }
}

fn start(inner: &Arc<Inner>) -> std::io::Result<TraceHandle> {
    let mut child = Command::new(LOG_BINARY)
        .args(["stream", "--style", "ndjson", "--predicate", r#"sender == "Sandbox""#])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout from log stream"))?;
    let inner = inner.clone();
    let reader = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some((ts, denial)) = parse_line(&line) {
                record(&inner, ts, denial).await;
            }
        }
    });
    Ok(TraceHandle { child, reader })
}

/// Find the managed process that owns `pid` (the pid itself, then its ancestors), as of the
/// last tree snapshot.
fn attribute(st: &State, pid: u32) -> Option<(u64, String, std::path::PathBuf)> {
    let mut cur = pid;
    for _ in 0..ANCESTOR_LIMIT {
        if let Some(owner) = st.owners.get(&cur) {
            let dir = st.procs.get(&owner.id)?.info.session_dir.clone();
            return Some((owner.id, owner.bottle.clone(), dir));
        }
        cur = *st.ppid.get(&cur)?;
    }
    None
}

/// Attribute a denial. A miss usually means the process was born after the last tree
/// snapshot, so the tree is refreshed once and the lookup retried. A short-lived child that
/// already exited cannot be attributed; its denial is dropped with a debug log.
async fn record(inner: &Arc<Inner>, ts: DateTime<Utc>, d: Denial) {
    let mut owner = attribute(&inner.state_lock(), d.pid);
    if owner.is_none() {
        let _ = monitor::refresh_tree(inner).await;
        owner = attribute(&inner.state_lock(), d.pid);
    }
    let Some((id, bottle, dir)) = owner else {
        tracing::debug!(pid = d.pid, process = %d.process_name, "sandbox denial not attributable");
        return;
    };
    let v = SandboxViolation {
        ts,
        pid: d.pid,
        process_name: d.process_name,
        operation: d.operation,
        target: d.target,
        process_id: Some(id),
        bottle: Some(bottle),
    };
    if let Err(e) = session::append_violation(&dir, &v) {
        tracing::warn!(error = %e, "cannot record sandbox violation");
    }
    let _ = inner.events.send(Event::Sandbox(v));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_denial_messages() {
        let d = parse_message("Sandbox: cat(60622) deny(1) file-read-data /private/tmp/x/secret.txt").unwrap();
        assert_eq!(
            d,
            Denial {
                pid: 60622,
                process_name: "cat".into(),
                operation: "file-read-data".into(),
                target: "/private/tmp/x/secret.txt".into()
            }
        );
        let n = parse_message("Sandbox: curl(60623) deny(1) network-outbound remote:*:80").unwrap();
        assert_eq!((n.operation.as_str(), n.target.as_str()), ("network-outbound", "remote:*:80"));
        let dup = parse_message("1 duplicate report for Sandbox: securityd(395) deny(1) system-info vfs.disk-space")
            .unwrap();
        assert_eq!((dup.pid, dup.operation.as_str()), (395, "system-info"));
        let dotted = parse_message("Sandbox: com.apple.WebKit.GPU(1343) deny(1) mach-lookup com.apple.diagnosticd")
            .unwrap();
        assert_eq!((dotted.process_name.as_str(), dotted.pid), ("com.apple.WebKit.GPU", 1343));
        assert!(parse_message("Filtering the log data using \"sender == ...\"").is_none());
    }

    #[test]
    fn parses_ndjson_lines_and_skips_the_banner() {
        let line = r#"{"timestamp":"2026-12-21 02:20:39.895127+0300","processID":0,"eventMessage":"Sandbox: cat(60622) deny(1) file-read-data /x"}"#;
        let (ts, d) = parse_line(line).unwrap();
        assert_eq!(d.pid, 60622);
        // 02:20:39 at +03:00 is 23:20:39 UTC on the previous day.
        assert_eq!(ts.to_rfc3339(), "2026-12-20T23:20:39.895127+00:00");
        assert!(parse_line("Filtering the log data using ...").is_none());
    }
}
