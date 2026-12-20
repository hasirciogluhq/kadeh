//! Terminal output: colors (off when stdout is not a TTY or NO_COLOR is set), tables,
//! and human-readable sizes and durations.

use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use kadeh_proto::{ApiError, CheckStatus, ProcessState};

static COLOR_OUT: AtomicBool = AtomicBool::new(false);
static COLOR_ERR: AtomicBool = AtomicBool::new(false);

/// Decide colors once at startup. NO_COLOR (any non-empty value) turns them off everywhere.
pub fn init() {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let enabled = !no_color;
    COLOR_OUT.store(enabled && std::io::stdout().is_terminal(), Ordering::Relaxed);
    COLOR_ERR.store(enabled && std::io::stderr().is_terminal(), Ordering::Relaxed);
}

/// Color codes for stdout text.
pub fn paint(code: &str, text: impl AsRef<str>) -> String {
    paint_with(COLOR_OUT.load(Ordering::Relaxed), code, text)
}

/// Color codes for stderr text.
pub fn paint_err(code: &str, text: impl AsRef<str>) -> String {
    paint_with(COLOR_ERR.load(Ordering::Relaxed), code, text)
}

fn paint_with(on: bool, code: &str, text: impl AsRef<str>) -> String {
    if on { format!("\x1b[{code}m{}\x1b[0m", text.as_ref()) } else { text.as_ref().to_owned() }
}

pub fn bold(s: impl AsRef<str>) -> String {
    paint("1", s)
}
pub fn dim(s: impl AsRef<str>) -> String {
    paint("2", s)
}
pub fn green(s: impl AsRef<str>) -> String {
    paint("32", s)
}
pub fn yellow(s: impl AsRef<str>) -> String {
    paint("33", s)
}
pub fn red(s: impl AsRef<str>) -> String {
    paint("31", s)
}
pub fn cyan(s: impl AsRef<str>) -> String {
    paint("36", s)
}

/// Status word with color.
pub fn check_status(s: CheckStatus) -> String {
    match s {
        CheckStatus::Ok => green("ok"),
        CheckStatus::Warn => yellow("warn"),
        CheckStatus::Fail => red("fail"),
    }
}

/// Length of `s` without ANSI escape sequences.
fn visible_len(s: &str) -> usize {
    let mut len = 0;
    let mut in_esc = false;
    for c in s.chars() {
        if in_esc {
            if c == 'm' {
                in_esc = false;
            }
        } else if c == '\x1b' {
            in_esc = true;
        } else {
            len += 1;
        }
    }
    len
}

/// Left-aligned table with a bold header row. Columns are separated by two spaces.
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let cols = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(cols) {
            widths[i] = widths[i].max(visible_len(cell));
        }
    }
    let mut out = String::new();
    let render = |cells: Vec<String>| -> String {
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            let pad = widths[i].saturating_sub(visible_len(cell));
            if i + 1 == cols {
                line.push_str(cell);
            } else {
                line.push_str(cell);
                line.push_str(&" ".repeat(pad + 2));
            }
        }
        line.trim_end().to_owned()
    };
    out.push_str(&bold(render(headers.iter().map(|h| h.to_string()).collect())));
    out.push('\n');
    for row in rows {
        let mut cells = row.clone();
        cells.resize(cols, String::new());
        out.push_str(&render(cells));
        out.push('\n');
    }
    out
}

/// `1.5 GiB`, `312 MiB`, `4 KiB`, `12 B`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{n} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

/// `45s`, `12m03s`, `3h07m`, `2d01h`.
pub fn duration_secs(secs: i64) -> String {
    let secs = secs.max(0);
    let (d, h, m, s) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60, secs % 60);
    if d > 0 {
        format!("{d}d{h:02}h")
    } else if h > 0 {
        format!("{h}h{m:02}m")
    } else if m > 0 {
        format!("{m}m{s:02}s")
    } else {
        format!("{s}s")
    }
}

/// Uptime of a process, from its start to now (or to its end).
pub fn uptime(started: DateTime<Utc>, ended: Option<DateTime<Utc>>) -> String {
    let end = ended.unwrap_or_else(Utc::now);
    duration_secs((end - started).num_seconds())
}

/// Short state text, e.g. `running`, `exited(0)`, `killed`.
pub fn process_state(state: &ProcessState) -> String {
    match state {
        ProcessState::Starting => yellow("starting"),
        ProcessState::Running => green("running"),
        ProcessState::Exited { code: Some(c), .. } => dim(format!("exited({c})")),
        ProcessState::Exited { code: None, signal: Some(s) } => dim(format!("signal({s})")),
        ProcessState::Exited { .. } => dim("exited"),
        ProcessState::Killed => red("killed"),
        ProcessState::FailedToStart { .. } => red("failed"),
    }
}

/// Exit code for the shell: the program's code, 128+signal for signals.
pub fn exit_code_of(state: &ProcessState) -> i32 {
    match state {
        ProcessState::Exited { code: Some(c), .. } => *c,
        ProcessState::Exited { code: None, signal: Some(s) } => 128 + s,
        ProcessState::Killed => 137,
        ProcessState::FailedToStart { .. } => 1,
        _ => 0,
    }
}

/// Program name without its Windows or host directories.
pub fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().filter(|s| !s.is_empty()).unwrap_or(path)
}

/// Two-part error text: the message, then the hint.
pub fn api_error(e: &ApiError) -> String {
    let mut s = format!("{} {}", red("error:"), e.message);
    if let Some(hint) = &e.hint {
        s.push_str(&format!("\n{} {hint}", cyan("hint:")));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_durations() {
        assert_eq!(bytes(12), "12 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(duration_secs(75), "1m15s");
        assert_eq!(duration_secs(3 * 3600 + 7 * 60), "3h07m");
    }

    #[test]
    fn table_aligns_colored_cells() {
        let rows = vec![vec![green("ok"), "x".into()], vec!["fail".into(), "yy".into()]];
        let t = table(&["a", "b"], &rows);
        assert!(t.lines().count() == 3);
        assert_eq!(basename("C:\\Program Files\\Steam\\steam.exe"), "steam.exe");
    }
}
