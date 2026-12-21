//! Seatbelt (sandbox-exec) profiles for bottles.
//!
//! Verified on macOS 27.0.1: the last matching rule wins; `(deny process-exec*)` then
//! allowing listed paths works; `(deny network-outbound (remote ip))` blocks TCP/UDP but
//! keeps unix sockets (wineserver needs them).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use kadeh_proto::BottleConfig;

use crate::config::SandboxConfig;
use crate::runtime::Runtime;
use crate::Paths;

pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Directories the bottle may execute binaries from besides the runtime: system tools only.
const SYSTEM_EXEC_DIRS: [&str; 4] = ["/bin", "/sbin", "/usr/bin", "/usr/sbin"];

/// Profile for one bottle:
/// - `(allow default)` as the base (light protection, keeps Metal/IOKit/WindowServer working);
/// - deny reads and writes under `/Users` and `/Volumes`, then allow the bottle dir (rw),
///   the runtime dir (ro), the session dir (rw) and the parent dirs Wine stats (literal, ro);
/// - deny writes everywhere except the bottle, the session dir, the temp dirs and `/dev`;
/// - deny process-exec except the runtime dir and the system tool dirs;
/// - each bottle mount (`mounts`, a Wine drive) read/write, after the denies;
/// - `[sandbox]` extras from config.toml (`extra`), after the rules above so they win;
/// - when `config.network` is false, deny `network-outbound (remote ip)` and inbound ip.
pub fn profile(
    paths: &Paths,
    bottle: &str,
    config: &BottleConfig,
    runtime: &Runtime,
    session_dir: &Path,
    extra: &SandboxConfig,
) -> String {
    let bottle_dir = canon(&paths.bottle(bottle));
    let session = canon(session_dir);
    let runtime_root = canon(&runtime.root);
    // Graphics components (ICD manifests, MoltenVK, KosmicKrisp) are read-only inputs.
    let components = canon(&paths.components());

    // Parents of every allowed dir, so Wine can stat its way down. Literal rules only:
    // the directory's own entries stay hidden.
    let mounts: Vec<PathBuf> = config.mounts.values().map(|p| canon(p)).collect();
    let mut ancestors = BTreeSet::new();
    for dir in [&bottle_dir, &session, &runtime_root, &components].into_iter().chain(&mounts) {
        for a in dir.ancestors() {
            if a != Path::new("/") && !a.as_os_str().is_empty() {
                ancestors.insert(a.to_path_buf());
            }
        }
    }

    let mut s = String::new();
    s.push_str("(version 1)\n(allow default)\n\n");
    s.push_str(";; The macOS user's files and external volumes are not visible.\n");
    s.push_str("(deny file-read* file-write* (subpath \"/Users\") (subpath \"/Volumes\"))\n\n");
    s.push_str(";; Writes are denied everywhere, then re-allowed below.\n(deny file-write*)\n\n");
    s.push_str(";; Parents of allowed dirs, metadata and listing only.\n");
    s.push_str("(allow file-read* ");
    for a in &ancestors {
        s.push_str(&format!("(literal {}) ", sbpl(a)));
    }
    s.push_str(")\n\n");
    s.push_str(";; The bottle and the session dir are read/write; the runtime is read-only.\n");
    s.push_str(&format!("(allow file-read* file-write* (subpath {}))\n", sbpl(&bottle_dir)));
    s.push_str(&format!("(allow file-read* file-write* (subpath {}))\n", sbpl(&session)));
    s.push_str(&format!("(allow file-read* (subpath {}))\n", sbpl(&runtime_root)));
    s.push_str(&format!("(allow file-read* (subpath {}))\n\n", sbpl(&components)));
    if !mounts.is_empty() {
        s.push_str(";; Host folders mounted as Wine drives (bottle.toml mounts) are read/write.\n");
        for m in &mounts {
            s.push_str(&format!("(allow file-read* file-write* (subpath {}))\n", sbpl(m)));
        }
        s.push('\n');
    }
    s.push_str(";; Temp dirs (wineserver socket, shader caches) and device nodes.\n");
    s.push_str("(allow file-write* (subpath \"/private/tmp\") (subpath \"/private/var/folders\") (subpath \"/dev\"))\n\n");
    if !extra.extra_read.is_empty() || !extra.extra_write.is_empty() {
        s.push_str(";; Extra paths from config.toml [sandbox].\n");
        for p in &extra.extra_read {
            s.push_str(&format!("(allow file-read* (subpath {}))\n", sbpl(&canon(p))));
        }
        for p in &extra.extra_write {
            s.push_str(&format!("(allow file-read* file-write* (subpath {}))\n", sbpl(&canon(p))));
        }
        s.push('\n');
    }
    s.push_str(";; Only the runtime and system tools may be executed.\n(deny process-exec*)\n");
    s.push_str(&format!("(allow process-exec* (subpath {})", sbpl(&runtime_root)));
    for d in SYSTEM_EXEC_DIRS {
        s.push_str(&format!(" (subpath {})", sbpl(Path::new(d))));
    }
    s.push_str(")\n");
    for p in &extra.extra_exec {
        s.push_str(&format!("(allow process-exec* (subpath {}))\n", sbpl(&canon(p))));
    }

    if !config.network {
        s.push_str("\n;; No network: unix sockets stay open for wineserver.\n");
        s.push_str("(deny network-outbound (remote ip))\n(deny network-inbound (local ip))\n");
    }
    s
}

/// Resolve symlinks when possible: Seatbelt matches the real path.
fn canon(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// A quoted SBPL string literal.
fn sbpl(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{s}\"")
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::process::Command;

    use kadeh_proto::BottleConfig;

    /// A scratch dir under $HOME (not under the temp dir, which the profile does not hide).
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let home = std::env::var_os("HOME").map(PathBuf::from).expect("HOME");
            let dir = home.join(format!(".kadeh-sandbox-test-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn run_sandboxed(profile_path: &Path, args: &[&str]) -> std::process::Output {
        Command::new(SANDBOX_EXEC).arg("-f").arg(profile_path).args(args).output().expect("sandbox-exec runs")
    }

    #[test]
    fn sandbox_exec_allows_bottle_and_denies_home() {
        let scratch = Scratch::new("home");
        let root = scratch.0.join("kadeh");
        let bottle = root.join("bottles/test");
        let secret = scratch.0.join("secret");
        let session = root.join("sessions/1");
        let rt_root = root.join("runtimes/fake");
        for d in [&bottle, &secret, &session, &rt_root.join("bin")] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(secret.join("key.txt"), "hidden").unwrap();
        fs::write(bottle.join("visible.txt"), "ok").unwrap();

        let runtime = Runtime {
            name: "fake".into(),
            root: rt_root.clone(),
            wine: rt_root.join("bin/wine"),
            wineserver: rt_root.join("bin/wineserver"),
            d3dmetal: false,
        };
        let config = BottleConfig::default();
        let text = profile(&Paths::at(&root), "test", &config, &runtime, &session, &SandboxConfig::default());
        let sb = scratch.0.join("profile.sb");
        fs::write(&sb, &text).unwrap();

        let ok = run_sandboxed(&sb, &["/bin/ls", bottle.to_str().unwrap()]);
        assert!(ok.status.success(), "ls of bottle failed: {}", String::from_utf8_lossy(&ok.stderr));
        assert!(String::from_utf8_lossy(&ok.stdout).contains("visible.txt"));

        let denied = run_sandboxed(&sb, &["/bin/ls", secret.to_str().unwrap()]);
        let err = String::from_utf8_lossy(&denied.stderr).to_string();
        assert!(!denied.status.success(), "ls of denied dir succeeded");
        assert!(err.contains("Operation not permitted") || err.contains("Permission denied"), "stderr: {err}");

        let write_denied = run_sandboxed(&sb, &["/usr/bin/touch", secret.join("new").to_str().unwrap()]);
        assert!(!write_denied.status.success(), "write into denied dir succeeded");
        assert!(!secret.join("new").exists());

        let write_ok = run_sandboxed(&sb, &["/usr/bin/touch", bottle.join("new").to_str().unwrap()]);
        assert!(write_ok.status.success(), "write into bottle failed");

        // Executing a binary from a denied dir is refused.
        let exe = secret.join("true");
        fs::copy("/usr/bin/true", &exe).unwrap();
        let exec_denied = run_sandboxed(&sb, &[exe.to_str().unwrap()]);
        assert!(!exec_denied.status.success(), "exec from denied dir succeeded");
    }

    #[test]
    fn sandbox_exec_allows_a_mount_and_nothing_beside_it() {
        let scratch = Scratch::new("mount");
        let root = scratch.0.join("kadeh");
        let session = root.join("sessions/1");
        let rt_root = root.join("runtimes/fake");
        let library = scratch.0.join("library");
        let sibling = scratch.0.join("sibling");
        for d in [&root.join("bottles/test"), &session, &rt_root, &library, &sibling] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(library.join("game.txt"), "ok").unwrap();
        fs::write(sibling.join("key.txt"), "hidden").unwrap();
        let runtime = Runtime {
            name: "fake".into(),
            root: rt_root.clone(),
            wine: rt_root.join("bin/wine"),
            wineserver: rt_root.join("bin/wineserver"),
            d3dmetal: false,
        };
        let mut config = BottleConfig::default();
        config.mounts.insert("d".into(), library.clone());
        let text = profile(&Paths::at(&root), "test", &config, &runtime, &session, &SandboxConfig::default());
        let sb = scratch.0.join("profile.sb");
        fs::write(&sb, &text).unwrap();

        let read = run_sandboxed(&sb, &["/bin/cat", library.join("game.txt").to_str().unwrap()]);
        assert!(read.status.success(), "mount not readable: {}", String::from_utf8_lossy(&read.stderr));
        let write = run_sandboxed(&sb, &["/usr/bin/touch", library.join("new").to_str().unwrap()]);
        assert!(write.status.success(), "mount not writable");
        let denied = run_sandboxed(&sb, &["/bin/cat", sibling.join("key.txt").to_str().unwrap()]);
        assert!(!denied.status.success(), "sibling of the mount is readable");
    }

    #[test]
    fn network_off_adds_ip_denials() {
        let config = BottleConfig { network: false, ..BottleConfig::default() };
        let runtime = Runtime {
            name: "x".into(),
            root: PathBuf::from("/tmp/x"),
            wine: PathBuf::from("/tmp/x/bin/wine"),
            wineserver: PathBuf::from("/tmp/x/bin/wineserver"),
            d3dmetal: false,
        };
        let text = profile(
            &Paths::at("/tmp/kroot"),
            "b",
            &config,
            &runtime,
            Path::new("/tmp/kroot/sessions/1"),
            &SandboxConfig::default(),
        );
        assert!(text.contains("(deny network-outbound (remote ip))"));
    }

    #[test]
    fn extra_paths_follow_the_denies_so_they_win() {
        let config = BottleConfig::default();
        let runtime = Runtime {
            name: "x".into(),
            root: PathBuf::from("/tmp/x"),
            wine: PathBuf::from("/tmp/x/bin/wine"),
            wineserver: PathBuf::from("/tmp/x/bin/wineserver"),
            d3dmetal: false,
        };
        let extra = SandboxConfig {
            extra_read: vec![PathBuf::from("/opt/readable")],
            extra_write: vec![PathBuf::from("/opt/writable")],
            extra_exec: vec![PathBuf::from("/opt/bin")],
            trace_by_default: false,
        };
        let text = profile(&Paths::at("/tmp/kroot"), "b", &config, &runtime, Path::new("/tmp/kroot/sessions/1"), &extra);
        let users_deny = text.find("(subpath \"/Users\")").unwrap();
        let read = text.find("(allow file-read* (subpath \"/opt/readable\"))").expect("extra read");
        let write = text.find("(allow file-read* file-write* (subpath \"/opt/writable\"))").expect("extra write");
        let exec_deny = text.find("(deny process-exec*)").unwrap();
        let exec = text.find("(allow process-exec* (subpath \"/opt/bin\"))").expect("extra exec");
        assert!(users_deny < read && read < exec_deny, "read must come after the /Users deny");
        assert!(exec_deny < exec, "exec must come after the exec deny");
        assert!(text.find("(deny file-write*)").unwrap() < write);
    }
}
