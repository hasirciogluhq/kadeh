//! End-to-end run of kadeh-core on a real Mac: install a runtime from a local archive, import
//! D3DMetal from the GPTK app, create a `cs2` bottle, run Wine commands through the sandbox
//! and check what they can reach.
//!
//! Usage (KADEH_HOME selects the root, KADEH_E2E_ARCHIVE the runtime tarball):
//!   KADEH_HOME=<dir> KADEH_E2E_ARCHIVE=<tar.xz> cargo run -p kadeh-core --example e2e

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kadeh_core::{bottle, doctor, launch, runtime, Paths};
use kadeh_proto::{DebugOptions, Profile, RuntimeSource};

const RUN_TIMEOUT: Duration = Duration::from_secs(300);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let progress = move |msg: &str| println!("[{:>7.1}s] {msg}", started.elapsed().as_secs_f64());

    let paths = Paths::discover();
    println!("root: {}", paths.root.display());
    paths.ensure()?;
    let archive = PathBuf::from(std::env::var("KADEH_E2E_ARCHIVE")?);

    let t = Instant::now();
    let rt = runtime::install(&paths, &RuntimeSource::Archive { path: archive }, &progress)?;
    println!("RUNTIME {} wine={} template={} in {:.1}s", rt.name, rt.wine_version, rt.has_template, t.elapsed().as_secs_f64());

    let t = Instant::now();
    let gp = runtime::import_gptk(&paths, &rt.name, None, &progress)?;
    println!("GPTK {} d3dmetal={} in {:.1}s", gp.name, gp.d3dmetal, t.elapsed().as_secs_f64());

    let t = Instant::now();
    let b = bottle::create(&paths, "cs2", Some(Profile::Game), None, &progress)?;
    println!(
        "BOTTLE {} runtime={} graphics={:?} size={:?} create in {:.1}s",
        b.name,
        b.config.runtime,
        b.config.graphics,
        b.size_bytes,
        t.elapsed().as_secs_f64()
    );

    // 1. The Wine command itself.
    let ver = run(&paths, 1, &["/c", "ver"])?;
    println!("--- cmd /c ver (sandboxed, exit {:?}, {:.1}s)\n{}", ver.code, ver.secs, ver.stdout.trim_end());

    // 2. Z: is not mapped, so the host root is not reachable by drive letter.
    let z = run(&paths, 2, &["/c", "dir", "Z:\\"])?;
    println!("--- cmd /c dir Z:\\ (exit {:?})\n{}{}", z.code, z.stdout.trim_end(), z.stderr.trim_end());

    // 3. The user folders inside the bottle are empty, not links into the host home.
    let users = paths.bottle_prefix("cs2").join("drive_c/users");
    for entry in fs::read_dir(&users)?.flatten() {
        let user = entry.file_name().to_string_lossy().into_owned();
        if user == "Public" {
            continue;
        }
        let docs = format!("C:\\users\\{user}\\Documents");
        let r = run(&paths, 3, &["/c", "dir", &docs])?;
        println!("--- cmd /c dir {docs} (exit {:?})\n{}{}", r.code, r.stdout.trim_end(), r.stderr.trim_end());
    }

    // 4. Host-level check with the same Seatbelt profile: host secrets stay unreadable.
    let home = std::env::var("HOME")?;
    let sb = paths.session(1).join("sandbox.sb");
    for target in [format!("{home}/.ssh"), format!("{home}/Documents")] {
        let out = Command::new("/usr/bin/sandbox-exec").arg("-f").arg(&sb).args(["/bin/ls", &target]).output()?;
        println!(
            "--- sandbox-exec /bin/ls {target}: exit {:?}, stderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    println!("--- doctor");
    for c in doctor::run(&paths).checks {
        println!("{:<20} {:?} {}", c.name, c.status, c.detail);
    }
    println!("--- list");
    for r in runtime::list(&paths)? {
        println!("runtime {} default={} template={}", r.name, r.is_default, r.has_template);
    }
    for b in bottle::list(&paths)? {
        println!("bottle {} profile={:?}", b.name, b.config.profile);
    }
    println!("total {:.1}s", started.elapsed().as_secs_f64());
    Ok(())
}

struct RunResult {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    secs: f64,
}

/// Build a plan for `cmd <args>` in the `cs2` bottle and run it with the plan's environment.
fn run(paths: &Paths, session_id: u64, args: &[&str]) -> Result<RunResult, Box<dyn std::error::Error>> {
    let session = paths.session(session_id);
    fs::create_dir_all(&session)?;
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let plan = launch::plan(paths, "cs2", "cmd", &args, &DebugOptions::default(), &session)?;
    launch::apply_imports(&plan)?;
    if session_id == 1 {
        println!("PLAN program={} args={:?}", plan.program.display(), plan.args);
        println!("PLAN env={:?}", plan.env);
    }
    let out = File::create(session.join("stdout.txt"))?;
    let err = File::create(session.join("stderr.txt"))?;
    let started = Instant::now();
    let mut child = Command::new(&plan.program)
        .args(&plan.args)
        .env_clear()
        .envs(&plan.env)
        .current_dir(&plan.cwd)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn()?;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if started.elapsed() > RUN_TIMEOUT {
            child.kill()?;
            return Err("run timed out".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let secs = started.elapsed().as_secs_f64();
    Ok(RunResult {
        code: status.code(),
        stdout: read_text(&session.join("stdout.txt")),
        stderr: read_text(&session.join("stderr.txt")),
        secs,
    })
}

fn read_text(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_default()
}
