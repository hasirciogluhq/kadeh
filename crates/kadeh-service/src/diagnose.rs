//! `Diagnose`: scan one session's logs, exit state and sandbox denials for known failure
//! patterns, and suggest what to try next.

use std::path::Path;

use kadeh_proto::{CheckStatus, Diagnosis, Finding, ProcessState};

use crate::session;

const EVIDENCE_LINES: usize = 5;

pub fn diagnose(dir: &Path) -> Diagnosis {
    let lines: Vec<String> = session::all_lines(dir).into_iter().map(|l| l.line).collect();
    let meta = session::read_meta(dir).ok();
    let violations = session::read_violations(dir);
    let mut findings = Vec::new();

    if let Some(m) = &meta {
        match &m.process.state {
            ProcessState::Exited { code: Some(c), signal: None } if *c != 0 => findings.push(Finding {
                severity: CheckStatus::Fail,
                title: format!("exited with code {c}"),
                evidence: tail(&lines, EVIDENCE_LINES),
                suggestion: Some(
                    "Read the last stderr lines above; rerun with `--preset crash` for module and exception detail."
                        .into(),
                ),
            }),
            ProcessState::Exited { code: None, signal: Some(sig) } => findings.push(Finding {
                severity: CheckStatus::Fail,
                title: format!("terminated by signal {sig}"),
                evidence: tail(&lines, EVIDENCE_LINES),
                suggestion: Some(if *sig == libc::SIGKILL {
                    "SIGKILL usually comes from the memory monitor or a kill; check `kadeh memory` and the health events."
                        .into()
                } else {
                    "A signal means a crash inside Wine or the program; rerun with `--preset crash`.".into()
                }),
            }),
            ProcessState::FailedToStart { error } => findings.push(Finding {
                severity: CheckStatus::Fail,
                title: "failed to start".into(),
                evidence: vec![error.clone()],
                suggestion: Some("Run `kadeh doctor` to check the runtime, sandbox-exec and the bottle.".into()),
            }),
            _ => {}
        }
    }

    let missing: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains("import_dll") && l.contains("not found"))
        .collect();
    if !missing.is_empty() {
        let names: Vec<String> = missing.iter().filter_map(|l| missing_dll(l)).collect();
        findings.push(Finding {
            severity: CheckStatus::Fail,
            title: format!("missing DLL: {}", names.join(", ")),
            evidence: missing.iter().take(EVIDENCE_LINES).map(|s| s.to_string()).collect(),
            suggestion: Some(
                "The DLL is not in the bottle or the runtime. Copy it into the bottle's system32 or add a \
                 DLL override (`kadeh bottle set <name> dll.<dll>=native,builtin`)."
                    .into(),
            ),
        });
    }

    let crash = matching(&lines, |l| l.contains("Unhandled exception") || l.contains("Unhandled page fault"));
    if !crash.is_empty() {
        findings.push(Finding {
            severity: CheckStatus::Fail,
            title: "Wine reported an unhandled exception".into(),
            evidence: crash.iter().take(EVIDENCE_LINES).cloned().collect(),
            suggestion: Some(
                "Rerun with `--preset crash` (+seh,+loaddll,+module): the err:seh lines before the exception name \
                 the faulting module."
                    .into(),
            ),
        });
    }

    let graphics = matching(&lines, |l| {
        l.contains("err:") && ["d3dmetal", "dxgi", "d3d11", "d3d12", "vulkan", "moltenvk"].iter().any(|k| l.to_lowercase().contains(k))
    });
    if !graphics.is_empty() {
        findings.push(Finding {
            severity: CheckStatus::Fail,
            title: "graphics stack failed to load or initialise".into(),
            evidence: graphics.iter().take(EVIDENCE_LINES).cloned().collect(),
            suggestion: Some(
                "Check `graphics=d3dmetal` in the bottle and that the runtime has D3DMetal (`kadeh doctor`). \
                 `--preset graphics` shows the d3d/dxgi trace."
                    .into(),
            ),
        });
    }

    let seh = matching(&lines, |l| l.contains("err:seh:"));
    if !seh.is_empty() {
        findings.push(Finding {
            severity: CheckStatus::Warn,
            title: format!("{} structured exception (err:seh) lines", seh.len()),
            evidence: seh.iter().take(EVIDENCE_LINES).cloned().collect(),
            suggestion: Some("The first err:seh line is usually the cause; later ones are fallout.".into()),
        });
    }

    let oom = matching(&lines, |l| {
        let lower = l.to_lowercase();
        lower.contains("not enough memory")
            || lower.contains("out of memory")
            || lower.contains("cannot allocate memory")
            || l.contains("ENOMEM")
            || l.contains("kadeh: killed")
    });
    if !oom.is_empty() {
        findings.push(Finding {
            severity: CheckStatus::Fail,
            title: "out of memory".into(),
            evidence: oom.iter().take(EVIDENCE_LINES).cloned().collect(),
            suggestion: Some(
                "Set `memory_limit_mb` and `kill_first` (e.g. steamwebhelper.exe) on the bottle; check `kadeh memory`."
                    .into(),
            ),
        });
    }

    if !violations.is_empty() {
        let mut targets: Vec<String> = violations.iter().map(|v| format!("{} {}", v.operation, v.target)).collect();
        targets.sort();
        targets.dedup();
        findings.push(Finding {
            severity: CheckStatus::Warn,
            title: format!("{} sandbox denial(s)", violations.len()),
            evidence: targets.into_iter().take(EVIDENCE_LINES).collect(),
            suggestion: Some(
                "Rerun with `--no-sandbox`. If the run then works, the sandbox blocks something the program needs; \
                 see `kadeh sandbox-violations` for the full list."
                    .into(),
            ),
        });
    }

    if findings.is_empty() {
        findings.push(Finding {
            severity: CheckStatus::Ok,
            title: "no known failure pattern found".into(),
            evidence: tail(&lines, 2),
            suggestion: Some("Rerun with `--preset crash` or `--preset graphics` for more detail.".into()),
        });
    }
    Diagnosis { findings }
}

/// `err:module:import_dll Library X.dll (which is needed by ...) not found` -> `X.dll`.
fn missing_dll(line: &str) -> Option<String> {
    let rest = line.split("Library ").nth(1)?;
    let name = rest.split(" (").next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn matching(lines: &[String], pred: impl Fn(&str) -> bool) -> Vec<String> {
    lines.iter().filter(|l| pred(l)).cloned().collect()
}

fn tail(lines: &[String], n: usize) -> Vec<String> {
    lines[lines.len().saturating_sub(n)..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_dll_names() {
        let line = "err:module:import_dll Library steam_api64.dll (which is needed by L\"C:\\\\cs2.exe\") not found";
        assert_eq!(missing_dll(line).as_deref(), Some("steam_api64.dll"));
    }
}
