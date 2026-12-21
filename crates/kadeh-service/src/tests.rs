//! End-to-end tests: a real socket server over a temp KADEH_HOME, real `/bin/sh` processes,
//! real `sandbox-exec`, and the watchdog against a SIGSTOPped service. None of these call
//! `kadeh_core` functions that are still `todo!()`: processes are hand-built plans.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kadeh_core::launch::LaunchPlan;
use kadeh_core::Paths;
use kadeh_proto::{
    Backend, BottleConfig, Client, DebugOptions, DebugPreset, Event, KillTarget, LogLine, LogStreamSel, ProcessId,
    ProcessInfo, ProcessState, Reply, Request, RestartPolicy, PROTOCOL_VERSION,
};
use tokio::net::UnixListener;
use tokio::task::JoinHandle;

use crate::dispatch::Dispatcher;
use crate::server;
use crate::{session, util, watchdog_once};

/// Short root: unix socket paths are limited to 104 bytes on macOS.
fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("kt-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn plan(root: &Path, program: &str, args: &[&str]) -> LaunchPlan {
    let mut env = BTreeMap::new();
    env.insert("PATH".to_string(), "/usr/bin:/bin:/usr/sbin:/sbin".to_string());
    LaunchPlan {
        program: PathBuf::from(program),
        args: args.iter().map(|a| a.to_string()).collect(),
        env,
        cwd: root.to_path_buf(),
        sandbox_profile: None,
        imports: Vec::new(),
        winedebug: "-all".into(),
        wineserver: PathBuf::from("/usr/bin/true"),
        prefix: root.join("prefix"),
    }
}

struct Svc {
    dispatcher: Dispatcher,
    client: Client,
    paths: Paths,
    accept: JoinHandle<()>,
}

/// The same socket server `serve` runs, without signal handling.
async fn start_svc(root: &Path) -> Svc {
    let paths = Paths::at(root);
    for d in [paths.run_dir(), paths.logs(), paths.sessions()] {
        fs::create_dir_all(d).unwrap();
    }
    let dispatcher = Dispatcher::new(paths.clone());
    dispatcher.start().await;
    let listener = UnixListener::bind(paths.socket()).unwrap();
    fs::set_permissions(paths.socket(), fs::Permissions::from_mode(0o600)).unwrap();
    let accept = tokio::spawn(server::accept_loop(listener, dispatcher.clone(), dispatcher.inner.shutdown.subscribe()));
    let client = Client::new(paths.socket());
    Svc { dispatcher, client, paths, accept }
}

async fn call(client: &Client, req: Request) -> Reply {
    client.call(req, None).await.unwrap_or_else(|e| panic!("request failed: {e}"))
}

async fn process(client: &Client, id: ProcessId) -> ProcessInfo {
    match call(client, Request::ProcessInfo { id }).await {
        Reply::Process(p) => p,
        other => panic!("unexpected reply {other:?}"),
    }
}

/// Poll until the process state satisfies `done`, or fail after `secs`.
async fn wait_state(client: &Client, id: ProcessId, secs: u64, done: impl Fn(&ProcessState) -> bool) -> ProcessInfo {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let info = process(client, id).await;
        if done(&info.state) {
            return info;
        }
        assert!(Instant::now() < deadline, "timed out; last state {:?}", info.state);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn is_terminal(s: &ProcessState) -> bool {
    matches!(s, ProcessState::Exited { .. } | ProcessState::Killed | ProcessState::FailedToStart { .. })
}

async fn logs(client: &Client, id: ProcessId, stream: LogStreamSel) -> Vec<LogLine> {
    match call(client, Request::Logs { id, stream, tail: None, grep: None, follow: false }).await {
        Reply::Logs(lines) => lines,
        other => panic!("unexpected reply {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn socket_ping_status_and_shutdown() {
    let root = temp_root("ping");
    let svc = start_svc(&root).await;
    match call(&svc.client, Request::Ping).await {
        Reply::Pong { protocol, pid, .. } => {
            assert_eq!(protocol, PROTOCOL_VERSION);
            assert_eq!(pid, std::process::id());
        }
        other => panic!("unexpected reply {other:?}"),
    }
    match call(&svc.client, Request::Status).await {
        Reply::Status(st) => {
            assert_eq!(st.socket, svc.paths.socket());
            assert_eq!(st.log_file, svc.paths.service_log());
            assert!(st.mcp_url.is_none());
            assert_eq!(st.processes_running, 0);
        }
        other => panic!("unexpected reply {other:?}"),
    }
    assert!(matches!(call(&svc.client, Request::Shutdown).await, Reply::Ok));
    tokio::time::timeout(Duration::from_secs(5), svc.accept).await.expect("accept loop stops").unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn process_output_and_exit_state_are_recorded() {
    let root = temp_root("exit");
    let svc = start_svc(&root).await;
    let p = plan(&root, "/bin/sh", &["-c", "echo hi; echo err >&2; exit 3"]);
    let started = svc.dispatcher.start_plan_for_tests("t", p, BottleConfig::default()).await.unwrap();
    let info = wait_state(&svc.client, started.id, 10, is_terminal).await;
    assert_eq!(info.state, ProcessState::Exited { code: Some(3), signal: None });
    assert!(info.ended_at.is_some());

    let all = logs(&svc.client, started.id, LogStreamSel::Both).await;
    assert!(all.iter().any(|l| l.stream == LogStreamSel::Stdout && l.line == "hi"), "{all:?}");
    assert!(all.iter().any(|l| l.stream == LogStreamSel::Stderr && l.line == "err"), "{all:?}");
    let err_only = logs(&svc.client, started.id, LogStreamSel::Stderr).await;
    assert_eq!(err_only.iter().map(|l| l.line.as_str()).collect::<Vec<_>>(), ["err"]);
    let grepped = match call(
        &svc.client,
        Request::Logs { id: started.id, stream: LogStreamSel::Both, tail: Some(10), grep: Some("HI".into()), follow: false },
    )
    .await
    {
        Reply::Logs(l) => l,
        other => panic!("unexpected reply {other:?}"),
    };
    assert_eq!(grepped.len(), 1);
    assert!(root.join("sessions").join(started.id.to_string()).join("stdout.log").exists());

    // meta.json follows the state
    let meta = session::read_meta(&started.session_dir).unwrap();
    assert_eq!(meta.process.state, ProcessState::Exited { code: Some(3), signal: None });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn follow_streams_live_lines_then_ends_with_the_process() {
    let root = temp_root("follow");
    let svc = start_svc(&root).await;
    let p = plan(&root, "/bin/sh", &["-c", "echo one; sleep 1; echo two"]);
    let started = svc.dispatcher.start_plan_for_tests("t", p, BottleConfig::default()).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Event>(64);
    let client = Client::new(svc.paths.socket());
    let id = started.id;
    let follower = tokio::spawn(async move {
        client.stream(Request::Logs { id, stream: LogStreamSel::Stdout, tail: None, grep: None, follow: true }, tx).await
    });
    let mut lines = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let Event::Log { line, .. } = ev {
            lines.push(line.line);
        }
    }
    follower.await.unwrap().unwrap();
    assert_eq!(lines, ["one", "two"]);
    assert!(is_terminal(&process(&svc.client, started.id).await.state));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kill_takes_the_whole_process_group() {
    let root = temp_root("kill");
    let svc = start_svc(&root).await;
    let p = plan(&root, "/bin/sh", &["-c", "sleep 60 & sleep 60"]);
    let started = svc.dispatcher.start_plan_for_tests("t", p, BottleConfig::default()).await.unwrap();
    let pgid = started.pid.expect("pid") as i32;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t0 = Instant::now();
    assert!(matches!(call(&svc.client, Request::Kill { target: KillTarget::Process(started.id) }).await, Reply::Ok));
    assert!(t0.elapsed() < Duration::from_secs(10), "kill took {:?}", t0.elapsed());
    let info = wait_state(&svc.client, started.id, 10, is_terminal).await;
    assert_eq!(info.state, ProcessState::Killed);
    // No member of the group is left (kill(-pgid, 0) fails with ESRCH).
    assert!(!util::signal(-pgid, 0), "process group {pgid} still has members");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diagnose_names_missing_dll_and_exit_code() {
    let root = temp_root("diag");
    let svc = start_svc(&root).await;
    let script = "echo 'err:module:import_dll Library foo.dll (which is needed by L\"x.exe\") not found' >&2; \
                  echo 'err:seh:RtlpRaiseException' >&2; exit 3";
    let p = plan(&root, "/bin/sh", &["-c", script]);
    let started = svc.dispatcher.start_plan_for_tests("t", p, BottleConfig::default()).await.unwrap();
    wait_state(&svc.client, started.id, 10, is_terminal).await;
    let d = match call(&svc.client, Request::Diagnose { id: started.id }).await {
        Reply::Diagnosis(d) => d,
        other => panic!("unexpected reply {other:?}"),
    };
    let titles: Vec<&str> = d.findings.iter().map(|f| f.title.as_str()).collect();
    assert!(titles.contains(&"missing DLL: foo.dll"), "{titles:?}");
    assert!(titles.contains(&"exited with code 3"), "{titles:?}");
    assert!(titles.iter().any(|t| t.contains("err:seh")), "{titles:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn debug_bundle_is_a_tarball_with_the_session() {
    let root = temp_root("bundle");
    let svc = start_svc(&root).await;
    let p = plan(&root, "/bin/sh", &["-c", "echo bundled"]);
    let started = svc.dispatcher.start_plan_for_tests("t", p, BottleConfig::default()).await.unwrap();
    wait_state(&svc.client, started.id, 10, is_terminal).await;
    let path = match call(&svc.client, Request::DebugBundle { id: started.id }).await {
        Reply::Bundle { path } => path,
        other => panic!("unexpected reply {other:?}"),
    };
    assert!(path.is_file(), "{}", path.display());
    let listing = Command::new("/usr/bin/tar").arg("-tzf").arg(&path).output().unwrap();
    let names = String::from_utf8_lossy(&listing.stdout).to_string();
    let base = format!("kadeh-debug-{}", started.id);
    for f in ["meta.json", "stdout.log", "combined.log", "doctor.txt", "service.log.tail"] {
        assert!(names.contains(&format!("{base}/{f}")), "missing {f} in {names}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn memory_status_lists_the_process_tree() {
    let root = temp_root("mem");
    let svc = start_svc(&root).await;
    let p = plan(&root, "/bin/sh", &["-c", "sleep 30 & sleep 30"]);
    let started = svc.dispatcher.start_plan_for_tests("mem", p, BottleConfig::default()).await.unwrap();
    // The monitor refreshes the tree every 2 s.
    let info = {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let info = process(&svc.client, started.id).await;
            if !info.children.is_empty() && info.rss_bytes.is_some() {
                break info;
            }
            assert!(Instant::now() < deadline, "no children seen");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    assert!(info.children.iter().any(|c| c.name == "sleep"), "{:?}", info.children);
    let mem = match call(&svc.client, Request::Memory).await {
        Reply::Memory(m) => m,
        other => panic!("unexpected reply {other:?}"),
    };
    assert!(mem.total_bytes > 1 << 30);
    assert!(mem.free_percent <= 100);
    assert!(mem.top.iter().any(|h| h.process_id == Some(started.id)), "{:?}", mem.top);
    assert!(matches!(call(&svc.client, Request::Kill { target: KillTarget::Process(started.id) }).await, Reply::Ok));
}

/// Wine detaches services.exe & co. to ppid 1 and rewrites their argv to a Windows path.
/// They must still count for the bottle, found by their cwd inside the prefix.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn orphaned_wine_process_is_attributed_by_prefix_cwd() {
    let root = temp_root("orphan");
    let svc = start_svc(&root).await;
    let drive_c = root.join("prefix/drive_c");
    fs::create_dir_all(&drive_c).unwrap();
    let p = plan(&root, "/bin/sh", &["-c", "sleep 30"]);
    let started = svc.dispatcher.start_plan_for_tests("orph", p, BottleConfig::default()).await.unwrap();

    // Double fork so the orphan's parent is launchd, like Wine's daemons.
    let status = Command::new("/bin/bash")
        .arg("-c")
        .arg(r#"cd "$1" && (exec -a 'C:\windows\system32\orphan.exe' sleep 30 &)"#)
        .arg("bash")
        .arg(&drive_c)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());

    let deadline = Instant::now() + Duration::from_secs(10);
    let orphan = loop {
        let info = process(&svc.client, started.id).await;
        if let Some(c) = info.children.iter().find(|c| c.name == "orphan.exe") {
            break c.clone();
        }
        assert!(Instant::now() < deadline, "orphan not attributed: {:?}", info.children);
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(orphan.ppid, 1);
    assert_eq!(orphan.bottle.as_deref(), Some("orph"));
    util::signal(orphan.pid as i32, libc::SIGKILL);
    assert!(matches!(call(&svc.client, Request::Kill { target: KillTarget::Process(started.id) }).await, Reply::Ok));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sandbox_denial_is_recorded_and_served() {
    let root = temp_root("sbx");
    let svc = start_svc(&root).await;
    let secret = root.join("secret.txt");
    fs::write(&secret, "classified").unwrap();
    // Seatbelt matches resolved paths: /var is /private/var on macOS.
    let secret = fs::canonicalize(&secret).unwrap();
    let profile = format!(
        "(version 1)\n(allow default)\n(deny file-read-data (subpath \"{}\"))\n",
        secret.display()
    );
    let profile_path = root.join("p.sb");
    fs::write(&profile_path, &profile).unwrap();
    // A long-lived sandboxed process that keeps trying the denied read, like a Wine process.
    let script = format!(
        "import time\nwhile True:\n    try:\n        open({:?}).read()\n    except OSError:\n        pass\n    time.sleep(0.3)\n",
        secret.display().to_string()
    );
    let mut p = plan(&root, "/usr/bin/sandbox-exec", &["-f", profile_path.to_str().unwrap(), "/usr/bin/python3", "-c", &script]);
    p.sandbox_profile = Some(profile);
    let started = svc.dispatcher.start_plan_for_tests("sbx", p, BottleConfig::default()).await.unwrap();
    assert!(started.sandboxed);

    let deadline = Instant::now() + Duration::from_secs(15);
    let found = loop {
        let v = match call(
            &svc.client,
            Request::SandboxViolations { id: Some(started.id), bottle: None, limit: None },
        )
        .await
        {
            Reply::SandboxViolations(v) => v,
            other => panic!("unexpected reply {other:?}"),
        };
        if v.iter().any(|x| x.operation == "file-read-data") {
            break v;
        }
        assert!(Instant::now() < deadline, "no sandbox denial recorded");
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    let hit = found.iter().find(|x| x.operation == "file-read-data").unwrap();
    assert_eq!(hit.process_id, Some(started.id));
    assert_eq!(hit.bottle.as_deref(), Some("sbx"));
    assert!(hit.target.contains("secret.txt"), "{hit:?}");
    // The denial is also in the bottle-scoped query.
    match call(&svc.client, Request::SandboxViolations { id: None, bottle: Some("sbx".into()), limit: Some(50) }).await {
        Reply::SandboxViolations(v) => assert!(!v.is_empty()),
        other => panic!("unexpected reply {other:?}"),
    }
    let d = match call(&svc.client, Request::Diagnose { id: started.id }).await {
        Reply::Diagnosis(d) => d,
        other => panic!("unexpected reply {other:?}"),
    };
    assert!(d.findings.iter().any(|f| f.title.contains("sandbox denial")));
    assert!(matches!(call(&svc.client, Request::Kill { target: KillTarget::Process(started.id) }).await, Reply::Ok));
    wait_state(&svc.client, started.id, 10, is_terminal).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_ids_survive_a_restart() {
    let root = temp_root("ids");
    let first = Dispatcher::new(Paths::at(&root));
    fs::create_dir_all(root.join("sessions")).unwrap();
    let a = first.inner.alloc_id().unwrap();
    let b = first.inner.alloc_id().unwrap();
    drop(first);
    let second = Dispatcher::new(Paths::at(&root));
    let c = second.inner.alloc_id().unwrap();
    assert!(a < b && b < c, "{a} {b} {c}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_process_is_readopted_by_a_new_service_run() {
    let root = temp_root("adopt");
    // A program whose path contains "wine" passes the re-adoption check.
    let fake_wine = root.join("fake-wine");
    fs::write(&fake_wine, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&fake_wine, fs::Permissions::from_mode(0o755)).unwrap();
    let svc = start_svc(&root).await;
    let p = plan(&root, fake_wine.to_str().unwrap(), &[]);
    let started = svc.dispatcher.start_plan_for_tests("adopt", p, BottleConfig::default()).await.unwrap();
    let pid = started.pid.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    // A new service run on the same root (the old one "crashed" but its child keeps running).
    let second = Dispatcher::new(Paths::at(&root));
    let adopted = second.start().await;
    assert_eq!(adopted, 1);
    let info = second.inner.state_lock().procs.get(&started.id).unwrap().info.clone();
    assert_eq!(info.state, ProcessState::Running);
    assert!(util::pid_alive(pid));

    // Killing through the new service works on the adopted process.
    assert!(matches!(
        second.call(Request::Kill { target: KillTarget::Process(started.id) }, None).await.unwrap(),
        Reply::Ok
    ));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let state = second.inner.state_lock().procs.get(&started.id).unwrap().info.state.clone();
        if state == ProcessState::Killed {
            break;
        }
        assert!(Instant::now() < deadline, "adopted process not marked Killed: {state:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!util::pid_alive(pid));
    svc.accept.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn process_gone_while_service_was_down_is_marked_ended() {
    let root = temp_root("gone");
    let paths = Paths::at(&root);
    let dir = paths.session(7);
    fs::create_dir_all(&dir).unwrap();
    let meta = session::SessionMeta {
        process: ProcessInfo {
            id: 7,
            bottle: "b".into(),
            program: "x".into(),
            args: vec![],
            pid: Some(999_999),
            state: ProcessState::Running,
            started_at: chrono::Utc::now(),
            ended_at: None,
            session_dir: dir.clone(),
            winedebug: String::new(),
            sandboxed: false,
            rss_bytes: None,
            children: vec![],
            restarts: 0,
        },
        config: BottleConfig::default(),
        keepalive: false,
        trace: false,
        pgid: None,
        wineserver: PathBuf::new(),
        prefix: PathBuf::new(),
        env: BTreeMap::new(),
        external: false,
    };
    session::write_meta(&dir, &meta).unwrap();
    let d = Dispatcher::new(paths);
    assert_eq!(d.start().await, 0);
    let back = session::read_meta(&dir).unwrap();
    assert_eq!(back.process.state, ProcessState::Exited { code: None, signal: None });
}

/// Start `sleep` detached to ppid 1 with a Wine-style argv (`C:\...exe`) and the given cwd,
/// like Steam relaunching itself through start.exe. Returns its pid.
fn spawn_detached_wine(cwd: &Path, exe: &str, pid_file: &Path) -> u32 {
    let status = Command::new("/bin/bash")
        .arg("-c")
        .arg(r#"cd "$1" && (exec -a "$2" sleep 60 >/dev/null 2>&1 & echo $! > "$3")"#)
        .arg("bash")
        .arg(cwd)
        .arg(exe)
        .arg(pid_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(text) = fs::read_to_string(pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "no pid written");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A bottle with a prefix whose drive_c exists, as `kadeh bottle create` leaves it.
fn make_bottle(paths: &Paths, name: &str) -> PathBuf {
    kadeh_core::bottle::save_config(paths, name, &BottleConfig::default()).unwrap();
    let drive_c = paths.bottle_prefix(name).join("drive_c");
    fs::create_dir_all(&drive_c).unwrap();
    fs::canonicalize(&drive_c).unwrap()
}

async fn process_list(client: &Client) -> Vec<ProcessInfo> {
    match call(client, Request::ProcessList).await {
        Reply::Processes(p) => p,
        other => panic!("unexpected reply {other:?}"),
    }
}

/// Steam exits with code 42 after an update and starts a fresh steam.exe detached to ppid 1.
/// The root kadeh launched is gone, nothing else is managed, and the new steam.exe must still
/// be listed under its bottle (found by its cwd in the prefix), with `mem` and `kill` working.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wine_process_without_a_record_is_listed_as_external() {
    let root = temp_root("ext");
    let svc = start_svc(&root).await;
    let drive_c = make_bottle(&svc.paths, "ext");
    let pid = spawn_detached_wine(&drive_c, r"C:\Program Files (x86)\Steam\steam.exe", &root.join("pid"));

    let deadline = Instant::now() + Duration::from_secs(10);
    let entry = loop {
        let list = process_list(&svc.client).await;
        if let Some(p) = list.iter().find(|p| p.pid == Some(pid)) {
            break p.clone();
        }
        assert!(Instant::now() < deadline, "no entry for the unowned steam.exe: {list:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(entry.bottle, "ext");
    assert_eq!(entry.program, "steam.exe (external)");
    assert_eq!(entry.state, ProcessState::Running);

    // `mem` sees it.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mem = match call(&svc.client, Request::Memory).await {
            Reply::Memory(m) => m,
            other => panic!("unexpected reply {other:?}"),
        };
        if mem.top.iter().any(|h| h.pid == pid && h.bottle.as_deref() == Some("ext")) {
            break;
        }
        assert!(Instant::now() < deadline, "not in memory top: {:?}", mem.top);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // `kill` stops it and ends the entry.
    assert!(matches!(call(&svc.client, Request::Kill { target: KillTarget::Process(entry.id) }).await, Reply::Ok));
    let info = wait_state(&svc.client, entry.id, 10, is_terminal).await;
    assert_eq!(info.state, ProcessState::Killed);
    assert!(!util::pid_running(pid));
    svc.accept.abort();
}

/// Wine programs outside every known prefix, and idle prefixes (only Wine's own helpers), get
/// no entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unrelated_and_helper_only_processes_get_no_entry() {
    let root = temp_root("noext");
    let svc = start_svc(&root).await;
    let drive_c = make_bottle(&svc.paths, "idle");
    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let a = spawn_detached_wine(&drive_c, r"C:\windows\system32\services.exe", &root.join("pid-a"));
    let b = spawn_detached_wine(&elsewhere, r"C:\Games\game.exe", &root.join("pid-b"));
    tokio::time::sleep(Duration::from_millis(4500)).await;
    let list = process_list(&svc.client).await;
    assert!(list.is_empty(), "{list:?}");
    util::signal(a as i32, libc::SIGKILL);
    util::signal(b as i32, libc::SIGKILL);
    svc.accept.abort();
}

/// An external entry survives a service restart: the new run re-adopts it from `meta.json`,
/// and it never signals the (unrelated) process group of the pid.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn external_entry_is_readopted_after_a_restart() {
    let root = temp_root("extre");
    let svc = start_svc(&root).await;
    let drive_c = make_bottle(&svc.paths, "extre");
    let pid = spawn_detached_wine(&drive_c, r"C:\Program Files (x86)\Steam\steam.exe", &root.join("pid"));
    let deadline = Instant::now() + Duration::from_secs(10);
    let id = loop {
        if let Some(p) = process_list(&svc.client).await.iter().find(|p| p.pid == Some(pid)) {
            break p.id;
        }
        assert!(Instant::now() < deadline, "no external entry");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    svc.accept.abort();

    let second = Dispatcher::new(Paths::at(&root));
    assert_eq!(second.start().await, 1);
    {
        let st = second.inner.state_lock();
        let m = st.procs.get(&id).unwrap();
        assert!(m.external);
        assert_eq!(m.pgid, None);
        assert_eq!(m.info.state, ProcessState::Running);
    }
    util::signal(pid as i32, libc::SIGKILL);
}

/// Wine rewrites argv to a bare Windows path, which has no "wine" in it. A managed process
/// recorded in `meta.json` must still be recognized and re-adopted after a service restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn windows_style_argv_is_readopted_by_a_new_service_run() {
    let root = temp_root("winargv");
    let paths = Paths::at(&root);
    let drive_c = make_bottle(&paths, "wa");
    let pid = spawn_detached_wine(&drive_c, r"C:\Program Files (x86)\Steam\steam.exe", &root.join("pid"));
    let dir = paths.session(4);
    fs::create_dir_all(&dir).unwrap();
    let meta = session::SessionMeta {
        process: ProcessInfo {
            id: 4,
            bottle: "wa".into(),
            program: r"C:\Program Files (x86)\Steam\steam.exe".into(),
            args: vec![],
            pid: Some(pid),
            state: ProcessState::Running,
            started_at: chrono::Utc::now(),
            ended_at: None,
            session_dir: dir.clone(),
            winedebug: String::new(),
            sandboxed: false,
            rss_bytes: None,
            children: vec![],
            restarts: 0,
        },
        config: BottleConfig::default(),
        keepalive: false,
        trace: false,
        pgid: None,
        wineserver: PathBuf::new(),
        prefix: paths.bottle_prefix("wa"),
        env: BTreeMap::new(),
        external: false,
    };
    session::write_meta(&dir, &meta).unwrap();
    let d = Dispatcher::new(paths);
    assert_eq!(d.start().await, 1);
    assert_eq!(d.inner.state_lock().procs.get(&4).unwrap().info.state, ProcessState::Running);
    util::signal(pid as i32, libc::SIGKILL);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bottle_config_defaults_are_sane() {
    // Pure data checks that the policy defaults used by the service match the proto docs.
    let cfg = BottleConfig::default();
    assert_eq!(cfg.restart, RestartPolicy::Never);
    assert_eq!(cfg.debug, DebugPreset::Errors);
    let opts = DebugOptions::default();
    assert!(!opts.sandbox_trace);
}

/// The service binary for the watchdog test: `target/<profile>/examples/svc`, found from the
/// test executable's location (the nearest `debug` or `release` ancestor).
fn svc_example() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile_dir = exe
        .ancestors()
        .find(|p| matches!(p.file_name().and_then(|n| n.to_str()), Some("debug" | "release")))
        .expect("test executable is not under target/<profile>");
    profile_dir.join("examples").join("svc")
}

#[test]
fn watchdog_restarts_a_hung_service() {
    let exe = svc_example();
    assert!(exe.is_file(), "build the example first: {}", exe.display());
    let root = temp_root("wd");
    let paths = Paths::at(&root);
    fs::create_dir_all(paths.run_dir()).unwrap();
    let mut svc = Command::new(&exe)
        .env("KADEH_HOME", &root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let client = Client::new(paths.socket());
    let deadline = Instant::now() + Duration::from_secs(20);
    let old_pid = loop {
        if let Ok(Reply::Pong { pid, .. }) = rt.block_on(client.call(Request::Ping, None)) {
            break pid;
        }
        assert!(Instant::now() < deadline, "service did not start");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(old_pid, svc.id());

    // Hang it: a stopped process cannot answer the ping.
    unsafe { libc::kill(old_pid as i32, libc::SIGSTOP) };
    let report = watchdog_once(&exe, &paths).unwrap();
    assert!(
        report.actions.iter().any(|a| a.starts_with(&format!("SIGKILL service pid {old_pid}"))),
        "{:?}",
        report.actions
    );
    assert!(report.actions.iter().any(|a| a.contains("service answers again")), "{:?}", report.actions);
    assert!(report.service_alive);

    // The restarted service is a different process and answers.
    let new_pid = match rt.block_on(client.call(Request::Ping, None)).unwrap() {
        Reply::Pong { pid, .. } => pid,
        other => panic!("unexpected reply {other:?}"),
    };
    assert_ne!(new_pid, old_pid);
    let log = fs::read_to_string(paths.logs().join("watchdog.log")).unwrap();
    assert!(log.contains("SIGKILL service pid"), "{log}");

    // Killed outright: no answer and no live pid, so the watchdog starts a fresh service.
    unsafe { libc::kill(new_pid as i32, libc::SIGKILL) };
    std::thread::sleep(Duration::from_millis(300));
    let second = watchdog_once(&exe, &paths).unwrap();
    assert!(second.actions.iter().any(|a| a.contains("no live service process")), "{:?}", second.actions);
    assert!(second.actions.iter().any(|a| a.contains("service answers again")), "{:?}", second.actions);
    let third_pid = match rt.block_on(client.call(Request::Ping, None)).unwrap() {
        Reply::Pong { pid, .. } => pid,
        other => panic!("unexpected reply {other:?}"),
    };
    assert_ne!(third_pid, new_pid);

    let _ = rt.block_on(client.call(Request::Shutdown, None));
    let _ = svc.wait();
    let _ = fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bottle_kill_and_shutdown_stop_managed_processes() {
    let root = temp_root("bkill");
    let svc = start_svc(&root).await;
    let a = svc
        .dispatcher
        .start_plan_for_tests("ba", plan(&root, "/bin/sh", &["-c", "sleep 60"]), BottleConfig::default())
        .await
        .unwrap();
    let b = svc
        .dispatcher
        .start_plan_for_tests("bb", plan(&root, "/bin/sh", &["-c", "sleep 60"]), BottleConfig::default())
        .await
        .unwrap();
    assert!(matches!(
        call(&svc.client, Request::Kill { target: KillTarget::Bottle("ba".into()) }).await,
        Reply::Ok
    ));
    wait_state(&svc.client, a.id, 15, is_terminal).await;
    assert_eq!(process(&svc.client, a.id).await.state, ProcessState::Killed);
    assert!(process(&svc.client, b.id).await.state == ProcessState::Running, "other bottle must keep running");

    // Shutdown kills everything that is left. The socket stops accepting afterwards, so the
    // final state is read in-process.
    assert!(matches!(call(&svc.client, Request::Shutdown).await, Reply::Ok));
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let state = svc.dispatcher.inner.state_lock().procs.get(&b.id).unwrap().info.state.clone();
        if state == ProcessState::Killed {
            break;
        }
        assert!(Instant::now() < deadline, "shutdown left the process in {state:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), svc.accept).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_failure_does_not_stop_the_service() {
    // kadeh_mcp::serve_http may still be unimplemented; the service must survive it either way.
    let root = temp_root("mcp");
    let svc = start_svc(&root).await;
    crate::start_mcp(&svc.dispatcher, "127.0.0.1:0".parse().unwrap(), root.join("mcp.token"));
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(matches!(call(&svc.client, Request::Ping).await, Reply::Pong { .. }));
    svc.accept.abort();
}

#[test]
fn config_file_memory_thresholds_reach_the_dispatcher() {
    use kadeh_proto::MemoryPressure;

    let root = temp_root("cfg-mem");
    let paths = Paths::at(&root);
    fs::create_dir_all(paths.root()).unwrap();
    fs::write(paths.config_file(), "[memory]\nwarn_free_percent = 40\ncritical_free_percent = 20\n").unwrap();

    let dispatcher = Dispatcher::new(paths);
    let mem = &dispatcher.config().memory;
    // The defaults would call 30 % free "normal"; the file makes it a warning.
    assert_eq!(mem.pressure_for(30), MemoryPressure::Warn);
    assert_eq!(mem.pressure_for(15), MemoryPressure::Critical);
    assert_eq!(mem.pressure_for(45), MemoryPressure::Normal);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn invalid_config_file_falls_back_to_defaults_in_the_dispatcher() {
    let root = temp_root("cfg-bad");
    let paths = Paths::at(&root);
    fs::create_dir_all(paths.root()).unwrap();
    fs::write(paths.config_file(), "[memory]\nwarn_free_percnt = 40\n").unwrap();

    let dispatcher = Dispatcher::new(paths);
    assert_eq!(dispatcher.config().memory.warn_free_percent, 25);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_address_follows_flag_then_config() {
    use std::net::SocketAddr;

    use kadeh_core::config::Config;

    let mut config = Config::default();
    let flag: SocketAddr = "127.0.0.1:9999".parse().unwrap();
    let configured: SocketAddr = "127.0.0.1:7457".parse().unwrap();

    // Default: enabled on the configured address.
    assert_eq!(crate::resolve_mcp_addr(&config, None, false), Some(configured));
    // The flag overrides the configured address.
    assert_eq!(crate::resolve_mcp_addr(&config, Some(flag), false), Some(flag));
    // --no-mcp wins over everything.
    assert_eq!(crate::resolve_mcp_addr(&config, Some(flag), true), None);
    // [mcp] enabled = false turns the endpoint off unless a flag asks for it.
    config.mcp.enabled = false;
    assert_eq!(crate::resolve_mcp_addr(&config, None, false), None);
    assert_eq!(crate::resolve_mcp_addr(&config, Some(flag), false), Some(flag));
}

/// SIGHUP is how `service install` and the watchdog replace an instance: it leaves, removes
/// its socket and pid file, and (unlike SIGTERM) does not kill managed processes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sighup_stops_the_service_cleanly() {
    let root = temp_root("hup");
    let paths = Paths::at(&root);
    let opts = crate::ServiceOptions { paths: paths.clone(), mcp_addr: None, log_to_stderr: false };
    let handle = tokio::spawn(crate::serve(opts));
    let client = Client::new(paths.socket());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.is_up().await {
        assert!(Instant::now() < deadline, "service did not start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // SAFETY: the service task has installed its SIGHUP handler (it answers), so the signal
    // is delivered to it and does not terminate the test process.
    unsafe { libc::kill(std::process::id() as libc::pid_t, libc::SIGHUP) };
    let res = tokio::time::timeout(Duration::from_secs(10), handle).await.expect("serve returns").unwrap();
    assert!(res.is_ok(), "{res:?}");
    assert!(!paths.socket().exists());
    assert!(!paths.pid_file().exists());
}

/// A second `service run` fails loudly by hand, but under launchd it exits 0 so that
/// `KeepAlive/SuccessfulExit=false` does not respawn it in a loop.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_instance_steps_aside_under_launchd_and_fails_by_hand() {
    let root = temp_root("twice");
    let svc = start_svc(&root).await;
    let opts = || crate::ServiceOptions { paths: svc.paths.clone(), mcp_addr: None, log_to_stderr: false };
    let by_hand = crate::serve(opts()).await;
    assert!(by_hand.is_err_and(|e| e.to_string().contains("already answers")));
    // SAFETY: only this test sets the variable; other tests do not read it.
    unsafe { std::env::set_var("XPC_SERVICE_NAME", crate::LAUNCHD_LABEL) };
    let under_launchd = crate::serve(opts()).await;
    unsafe { std::env::remove_var("XPC_SERVICE_NAME") };
    assert!(under_launchd.is_ok(), "{under_launchd:?}");
    // The first instance is untouched.
    assert!(svc.client.is_up().await);
    svc.accept.abort();
}

#[test]
fn serve_refuses_an_unknown_config_key_before_binding() {
    let root = temp_root("cfg-serve");
    let paths = Paths::at(&root);
    fs::create_dir_all(paths.root()).unwrap();
    fs::write(paths.config_file(), "[memory]\nwarn_free_percnt = 40\n").unwrap();

    let opts = crate::ServiceOptions { paths: paths.clone(), mcp_addr: None, log_to_stderr: false };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let err = runtime.block_on(crate::serve(opts)).expect_err("serve must refuse the file");
    let text = format!("{err:#}");
    assert!(text.contains("warn_free_percnt"), "error should name the key: {text}");
    assert!(!paths.socket().exists(), "no socket may be bound for a broken config");
    let _ = fs::remove_dir_all(&root);
}
