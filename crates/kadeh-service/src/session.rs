//! Session directories: `<root>/sessions/<id>/` with `meta.json`, `command.txt`, `env.txt`,
//! `sandbox.sb`, `stdout.log`, `stderr.log`, `combined.log` and `sandbox-violations.jsonl`.
//! Also the persisted session-id counter and reading of log files.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use kadeh_core::launch::LaunchPlan;
use kadeh_core::Paths;
use kadeh_proto::{BottleConfig, LogLine, LogStreamSel, ProcessInfo, SandboxViolation};
use serde::{Deserialize, Serialize};

use crate::util::{shell_quote, ts_string};

pub const STDOUT_LOG: &str = "stdout.log";
pub const STDERR_LOG: &str = "stderr.log";
pub const COMBINED_LOG: &str = "combined.log";
pub const VIOLATIONS_FILE: &str = "sandbox-violations.jsonl";
pub const META_FILE: &str = "meta.json";

/// What the service needs to remember about one process, beyond `ProcessInfo`.
/// Written to `meta.json` on every state change so a restarted service can re-adopt it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub process: ProcessInfo,
    pub config: BottleConfig,
    pub keepalive: bool,
    pub trace: bool,
    pub pgid: Option<i32>,
    pub wineserver: PathBuf,
    pub prefix: PathBuf,
    pub env: BTreeMap<String, String>,
    /// Adopted from the prefix, not launched by the service.
    #[serde(default)]
    pub external: bool,
}

pub fn write_meta(dir: &Path, meta: &SessionMeta) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(meta).map_err(std::io::Error::other)?;
    write_atomic(&dir.join(META_FILE), &json)
}

pub fn read_meta(dir: &Path) -> std::io::Result<SessionMeta> {
    let bytes = fs::read(dir.join(META_FILE))?;
    serde_json::from_slice(&bytes).map_err(std::io::Error::other)
}

/// Write via a temp file and rename, so readers never see a half-written file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

/// Session dirs sorted by numeric id (non-numeric entries are skipped).
pub fn list(paths: &Paths) -> Vec<(u64, PathBuf)> {
    let mut out: Vec<(u64, PathBuf)> = match fs::read_dir(paths.sessions()) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let id = e.file_name().to_str()?.parse::<u64>().ok()?;
                Some((id, e.path()))
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    out.sort_by_key(|(id, _)| *id);
    out
}

const NEXT_ID_FILE: &str = "next_id";

/// The next free session id. Persisted in `sessions/next_id`, so ids never repeat across
/// restarts. Falls back to the highest existing session dir + 1.
pub fn load_next_id(paths: &Paths) -> u64 {
    if let Ok(text) = fs::read_to_string(paths.sessions().join(NEXT_ID_FILE))
        && let Ok(n) = text.trim().parse::<u64>()
    {
        return n.max(1);
    }
    list(paths).last().map(|(id, _)| id + 1).unwrap_or(1)
}

pub fn store_next_id(paths: &Paths, next: u64) -> std::io::Result<()> {
    fs::create_dir_all(paths.sessions())?;
    write_atomic(&paths.sessions().join(NEXT_ID_FILE), next.to_string().as_bytes())
}

/// Shell command that reproduces the run, `env -i` included, for copy-paste.
pub fn command_text(plan: &LaunchPlan) -> String {
    let mut parts = vec![format!("cd {} &&", shell_quote(&plan.cwd.display().to_string())), "env -i".to_string()];
    parts.extend(plan.env.iter().map(|(k, v)| shell_quote(&format!("{k}={v}"))));
    parts.push(shell_quote(&plan.program.display().to_string()));
    parts.extend(plan.args.iter().map(|a| shell_quote(a)));
    parts.join(" ") + "\n"
}

pub fn env_text(env: &BTreeMap<String, String>) -> String {
    env.iter().map(|(k, v)| format!("{k}={v}\n")).collect()
}

/// `[<ts>] [out|err] <text>`, the format of `combined.log`.
pub fn combined_line(ts: &chrono::DateTime<chrono::Utc>, stream: LogStreamSel, text: &str) -> String {
    let tag = if stream == LogStreamSel::Stderr { "err" } else { "out" };
    format!("[{}] [{tag}] {text}\n", ts_string(ts))
}

/// Parse one `combined.log` line back into a `LogLine`.
pub fn parse_combined(line: &str) -> Option<LogLine> {
    let rest = line.strip_prefix('[')?;
    let (ts, rest) = rest.split_once("] [")?;
    let (tag, text) = rest.split_once("] ")?;
    let stream = match tag {
        "out" => LogStreamSel::Stdout,
        "err" => LogStreamSel::Stderr,
        _ => return None,
    };
    let ts = chrono::DateTime::parse_from_rfc3339(ts).ok()?.with_timezone(&chrono::Utc);
    Some(LogLine { ts, stream, line: text.to_string() })
}

/// Last `tail` lines of `combined.log` (or only one stream), optionally filtered by a
/// case-insensitive substring. Streams the file, so memory stays bounded by `tail`.
pub fn read_logs(dir: &Path, stream: LogStreamSel, tail: usize, grep: Option<&str>) -> std::io::Result<Vec<LogLine>> {
    let file = match File::open(dir.join(COMBINED_LOG)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let needle = grep.map(|g| g.to_lowercase());
    let mut out: VecDeque<LogLine> = VecDeque::with_capacity(tail.min(4096));
    for line in BufReader::new(file).lines() {
        let Some(parsed) = parse_combined(&line?) else { continue };
        if stream != LogStreamSel::Both && parsed.stream != stream {
            continue;
        }
        if let Some(n) = &needle
            && !parsed.line.to_lowercase().contains(n)
        {
            continue;
        }
        if out.len() == tail {
            out.pop_front();
        }
        out.push_back(parsed);
    }
    Ok(out.into())
}

/// Every line of `combined.log` for one stream (diagnosis, bundles).
pub fn all_lines(dir: &Path) -> Vec<LogLine> {
    read_logs(dir, LogStreamSel::Both, usize::MAX, None).unwrap_or_default()
}

pub fn append_violation(dir: &Path, v: &SandboxViolation) -> std::io::Result<()> {
    let mut f = OpenOptions::new().create(true).append(true).open(dir.join(VIOLATIONS_FILE))?;
    let mut line = serde_json::to_string(v).map_err(std::io::Error::other)?;
    line.push('\n');
    f.write_all(line.as_bytes())
}

pub fn read_violations(dir: &Path) -> Vec<SandboxViolation> {
    let Ok(file) = File::open(dir.join(VIOLATIONS_FILE)) else { return Vec::new() };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect()
}

pub fn open_append(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    #[test]
    fn combined_lines_round_trip() {
        let ts = Utc::now();
        let text = combined_line(&ts, LogStreamSel::Stderr, "err:module:import_dll Library x.dll not found");
        let parsed = parse_combined(text.trim_end()).unwrap();
        assert_eq!(parsed.stream, LogStreamSel::Stderr);
        assert_eq!(parsed.line, "err:module:import_dll Library x.dll not found");
        assert!(parse_combined("no tag here").is_none());
    }

    #[test]
    fn read_logs_tails_and_filters() {
        let dir = std::env::temp_dir().join(format!("kadeh-session-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let ts = Utc::now();
        let mut text = String::new();
        for i in 0..10 {
            text += &combined_line(&ts, LogStreamSel::Stdout, &format!("out {i}"));
        }
        text += &combined_line(&ts, LogStreamSel::Stderr, "Unhandled page fault");
        fs::write(dir.join(COMBINED_LOG), text).unwrap();
        let last3 = read_logs(&dir, LogStreamSel::Both, 3, None).unwrap();
        assert_eq!(last3.iter().map(|l| l.line.as_str()).collect::<Vec<_>>(), ["out 8", "out 9", "Unhandled page fault"]);
        let errs = read_logs(&dir, LogStreamSel::Stderr, 10, None).unwrap();
        assert_eq!(errs.len(), 1);
        let grepped = read_logs(&dir, LogStreamSel::Both, 10, Some("PAGE")).unwrap();
        assert_eq!(grepped.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
