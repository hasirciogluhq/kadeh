//! Windows services inside a bottle, driven through Wine's `sc.exe`.
//! Wine runs services under `services.exe`; drivers (`type= kernel`) are hosted in user
//! mode by `winedevice.exe`. Real kernel-mode code (kernel anti-cheat) cannot work.
//!
//! These functions only build argument lists. The caller runs them as
//! `wine sc <args...>` inside the bottle.

use kadeh_proto::{WinService, WinServiceAction, WinServiceKind, WinServiceSpec, WinServiceStart};

/// `sc.exe` arguments that list every service with its state: `queryex type= all state= all`.
pub fn list_args() -> Vec<String> {
    ["queryex", "type=", "all", "state=", "all"].map(String::from).to_vec()
}

/// Parse `sc queryex` output (CRLF or LF) into services.
///
/// `sc queryex` does not print the binary path or the start type, so `binary` is `None`
/// and `start` is empty here.
pub fn parse_queryex(output: &str) -> Vec<WinService> {
    let mut out = Vec::new();
    let mut cur: Option<WinService> = None;
    for line in output.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("SERVICE_NAME:") {
            if let Some(svc) = cur.take() {
                out.push(svc);
            }
            cur = Some(WinService {
                name: name.trim().to_string(),
                display_name: String::new(),
                state: String::new(),
                kind: String::new(),
                start: String::new(),
                binary: None,
                pid: None,
            });
            continue;
        }
        let Some(svc) = cur.as_mut() else { continue };
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key.trim() {
            "DISPLAY_NAME" => svc.display_name = value.to_string(),
            // "TYPE : 10  WIN32_OWN_PROCESS" and "STATE : 4  RUNNING": the name is the last word.
            "TYPE" => svc.kind = last_word(value),
            "STATE" => svc.state = last_word(value),
            "PID" => svc.pid = value.parse::<u32>().ok().filter(|p| *p != 0),
            _ => {}
        }
    }
    out.extend(cur);
    out
}

fn last_word(value: &str) -> String {
    value.split_whitespace().last().unwrap_or("").to_string()
}

/// `sc.exe` arguments for `create` (note: `sc` wants `key= value` as two args).
pub fn install_args(spec: &WinServiceSpec) -> Vec<String> {
    let kind = match spec.kind {
        WinServiceKind::Own => "own",
        WinServiceKind::Share => "share",
        WinServiceKind::Driver => "kernel",
    };
    let start = match spec.start {
        WinServiceStart::Auto => "auto",
        WinServiceStart::Demand => "demand",
        WinServiceStart::Disabled => "disabled",
    };
    let bin = if spec.binary.contains(' ') { format!("\"{}\"", spec.binary) } else { spec.binary.clone() };
    vec![
        "create".into(),
        spec.name.clone(),
        "binPath=".into(),
        bin,
        "type=".into(),
        kind.into(),
        "start=".into(),
        start.into(),
        "DisplayName=".into(),
        spec.display_name.clone().unwrap_or_else(|| spec.name.clone()),
    ]
}

/// One or more `sc.exe` argument lists to run in order (Restart = stop, then start).
pub fn control_args(name: &str, action: WinServiceAction) -> Vec<Vec<String>> {
    let call = |verb: &str| vec![verb.to_string(), name.to_string()];
    match action {
        WinServiceAction::Start => vec![call("start")],
        WinServiceAction::Stop => vec![call("stop")],
        WinServiceAction::Restart => vec![call("stop"), call("start")],
        WinServiceAction::Delete => vec![call("delete")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "SERVICE_NAME: winehelper\r\n\
DISPLAY_NAME: Wine Helper Service\r\n\
        TYPE               : 10  WIN32_OWN_PROCESS\r\n\
        STATE              : 4  RUNNING\r\n\
                                (STOPPABLE, NOT_PAUSABLE, ACCEPTS_SHUTDOWN)\r\n\
        WIN32_EXIT_CODE    : 0  (0x0)\r\n\
        SERVICE_EXIT_CODE  : 0  (0x0)\r\n\
        CHECKPOINT         : 0x0\r\n\
        WAIT_HINT          : 0x0\r\n\
        PID                : 1234\r\n\
        FLAGS              :\r\n\
\r\n\
SERVICE_NAME: drv_net\r\n\
DISPLAY_NAME: Net Driver\r\n\
        TYPE               : 1  KERNEL_DRIVER\r\n\
        STATE              : 1  STOPPED\r\n\
        WIN32_EXIT_CODE    : 0  (0x0)\r\n\
        SERVICE_EXIT_CODE  : 0  (0x0)\r\n\
        CHECKPOINT         : 0x0\r\n\
        WAIT_HINT          : 0x0\r\n\
        PID                : 0\r\n\
        FLAGS              :\r\n";

    #[test]
    fn parses_queryex_fixture() {
        let svcs = parse_queryex(FIXTURE);
        assert_eq!(svcs.len(), 2);
        let a = &svcs[0];
        assert_eq!(a.name, "winehelper");
        assert_eq!(a.display_name, "Wine Helper Service");
        assert_eq!(a.kind, "WIN32_OWN_PROCESS");
        assert_eq!(a.state, "RUNNING");
        assert_eq!(a.pid, Some(1234));
        assert!(a.binary.is_none());
        let b = &svcs[1];
        assert_eq!(b.name, "drv_net");
        assert_eq!(b.kind, "KERNEL_DRIVER");
        assert_eq!(b.state, "STOPPED");
        assert_eq!(b.pid, None);
    }

    #[test]
    fn parses_lf_and_empty() {
        assert!(parse_queryex("").is_empty());
        let one = parse_queryex("SERVICE_NAME: x\nSTATE : 4 RUNNING\nPID : 7\n");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].pid, Some(7));
    }

    #[test]
    fn builds_sc_args() {
        assert_eq!(list_args(), vec!["queryex", "type=", "all", "state=", "all"]);
        let spec = WinServiceSpec {
            name: "svc1".into(),
            display_name: None,
            binary: "C:\\Program Files\\svc.exe".into(),
            kind: WinServiceKind::Own,
            start: WinServiceStart::Auto,
        };
        assert_eq!(
            install_args(&spec),
            vec![
                "create",
                "svc1",
                "binPath=",
                "\"C:\\Program Files\\svc.exe\"",
                "type=",
                "own",
                "start=",
                "auto",
                "DisplayName=",
                "svc1"
            ]
        );
        assert_eq!(control_args("svc1", WinServiceAction::Restart), vec![
            vec!["stop".to_string(), "svc1".to_string()],
            vec!["start".to_string(), "svc1".to_string()],
        ]);
    }
}
