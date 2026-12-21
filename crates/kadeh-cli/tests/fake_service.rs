//! Runs the real `kadeh` binary against a fake NDJSON service on a Unix socket in a temp home.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use kadeh_proto::{
    ApiError, BottleConfig, BottleInfo, Check, CheckStatus, ClientFrame, DoctorReport, ErrorCode, Graphics, Profile,
    PROTOCOL_VERSION, Reply, Request, ServerFrame,
};

fn bottle(name: &str) -> BottleInfo {
    BottleInfo {
        name: name.to_owned(),
        path: PathBuf::from("/fake/bottles").join(name),
        config: BottleConfig {
            runtime: "devel-11".into(),
            profile: Some(Profile::Game),
            graphics: Graphics::D3dmetal,
            ..Default::default()
        },
        running: vec![],
        size_bytes: Some(2048),
    }
}

fn handle(request: Request) -> Result<Reply, ApiError> {
    match request {
        Request::Ping => Ok(Reply::Pong { version: "test".into(), protocol: PROTOCOL_VERSION, pid: 1 }),
        Request::BottleList => Ok(Reply::Bottles(vec![bottle("alpha")])),
        Request::BottleInfo { name } if name == "alpha" => Ok(Reply::Bottle(bottle("alpha"))),
        Request::BottleInfo { name } => Err(ApiError::new(ErrorCode::NotFound, format!("no bottle named {name}"))
            .with_hint("create it with `kadeh bottle create`")),
        Request::ProcessList => Ok(Reply::Processes(vec![])),
        Request::Doctor => Ok(Reply::Doctor(DoctorReport {
            checks: vec![Check {
                name: "macos".into(),
                status: CheckStatus::Fail,
                detail: "macOS 13 or newer is required".into(),
                hint: Some("upgrade macOS".into()),
            }],
        })),
        _ => Err(ApiError::new(ErrorCode::Internal, "not handled by the fake service")),
    }
}

/// Answer one request per connection, like the real socket protocol.
fn serve(socket: &Path) {
    let listener = UnixListener::bind(socket).expect("bind fake socket");
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut stream) = conn else { continue };
            let mut line = String::new();
            if BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let frame: ClientFrame = serde_json::from_str(&line).expect("client frame");
            let reply = ServerFrame::Reply { id: frame.id, result: handle(frame.request) };
            let mut out = serde_json::to_string(&reply).unwrap();
            out.push('\n');
            stream.write_all(out.as_bytes()).unwrap();
        }
    });
}

struct Home {
    root: PathBuf,
}

impl Home {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("kadeh-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("run")).unwrap();
        serve(&root.join("run/kadeh.sock"));
        Self { root }
    }

    fn kadeh(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_kadeh"))
            .arg("--home")
            .arg(&self.root)
            .arg("--no-autostart")
            .args(args)
            .env("NO_COLOR", "1")
            .output()
            .expect("run kadeh")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn bottle_list_table_and_json() {
    let home = Home::new("list");
    let out = home.kadeh(&["bottle", "list"]);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("NAME") && text.contains("alpha") && text.contains("d3dmetal"), "{text}");

    let out = home.kadeh(&["--json", "bottle", "list"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json reply");
    assert_eq!(v["type"], "bottles");
    assert_eq!(v["data"][0]["name"], "alpha");
}

#[test]
fn error_prints_message_and_hint_and_exits_1() {
    let home = Home::new("err");
    let out = home.kadeh(&["bottle", "info", "missing"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no bottle named missing"), "{err}");
    assert!(err.contains("hint: create it with `kadeh bottle create`"), "{err}");
}

#[test]
fn doctor_failure_sets_exit_code() {
    let home = Home::new("doctor");
    let out = home.kadeh(&["doctor"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("macOS 13 or newer is required") && text.contains("upgrade macOS"), "{text}");
}

#[test]
fn ps_empty_message() {
    let home = Home::new("ps");
    let out = home.kadeh(&["ps"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("no processes running"));
}

#[test]
fn no_autostart_without_service_fails_with_hint() {
    let root = std::env::temp_dir().join(format!("kadeh-cli-down-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_kadeh"))
        .arg("--home")
        .arg(&root)
        .args(["--no-autostart", "ps"])
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not running") && err.contains("hint:"), "{err}");
}
