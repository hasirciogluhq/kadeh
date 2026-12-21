//! LaunchAgent plists for the service (`KeepAlive` on failure) and the watchdog
//! (`StartInterval` from `watchdog.interval_secs`). Installing runs `launchctl bootstrap gui/<uid>`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use kadeh_core::config::Config;
use kadeh_core::Paths;

use crate::{LAUNCHD_LABEL, WATCHDOG_LABEL};

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn string_array(items: &[&str]) -> String {
    items.iter().map(|i| format!("    <string>{}</string>\n", xml_escape(i))).collect()
}

/// Service plist: `<exe> service run`, started at login, restarted unless it exits cleanly.
pub fn service_plist(exe: &Path, paths: &Paths) -> String {
    let exe = exe.display().to_string();
    let root = paths.root().display().to_string();
    let logs = paths.logs().join("launchd-service.log").display().to_string();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{args}  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>KADEH_HOME</key>
    <string>{root}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>ThrottleInterval</key>
  <integer>10</integer>
  <key>ProcessType</key>
  <string>Interactive</string>
  <key>StandardOutPath</key>
  <string>{logs}</string>
  <key>StandardErrorPath</key>
  <string>{logs}</string>
</dict>
</plist>
"#,
        args = string_array(&[&exe, "service", "run"]),
        LAUNCHD_LABEL = xml_escape(LAUNCHD_LABEL),
        root = xml_escape(&root),
        logs = xml_escape(&logs),
    )
}

/// Watchdog plist: `<exe> service watchdog` every `interval_secs`.
pub fn watchdog_plist(exe: &Path, paths: &Paths, interval_secs: u32) -> String {
    let exe = exe.display().to_string();
    let root = paths.root().display().to_string();
    let logs = paths.logs().join("launchd-watchdog.log").display().to_string();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{WATCHDOG_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{args}  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>KADEH_HOME</key>
    <string>{root}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>StartInterval</key>
  <integer>{interval_secs}</integer>
  <key>ProcessType</key>
  <string>Background</string>
  <key>StandardOutPath</key>
  <string>{logs}</string>
  <key>StandardErrorPath</key>
  <string>{logs}</string>
</dict>
</plist>
"#,
        args = string_array(&[&exe, "service", "watchdog"]),
        WATCHDOG_LABEL = xml_escape(WATCHDOG_LABEL),
        root = xml_escape(&root),
        logs = xml_escape(&logs),
    )
}

pub fn agents_dir() -> anyhow::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME is not set"))?;
    Ok(PathBuf::from(home).join("Library/LaunchAgents"))
}

pub fn service_plist_path(dir: &Path) -> PathBuf {
    dir.join(format!("{LAUNCHD_LABEL}.plist"))
}

pub fn watchdog_plist_path(dir: &Path) -> PathBuf {
    dir.join(format!("{WATCHDOG_LABEL}.plist"))
}

/// The result of one `launchctl` call.
pub(crate) struct CtlOut {
    pub success: bool,
    pub stdout: String,
}

/// `launchctl` behind a trait, so the calls can be checked in tests without touching launchd.
pub(crate) trait Launchctl {
    fn run(&self, args: &[String]) -> std::io::Result<CtlOut>;
}

pub(crate) struct SystemLaunchctl;

impl Launchctl for SystemLaunchctl {
    fn run(&self, args: &[String]) -> std::io::Result<CtlOut> {
        let out = Command::new("/bin/launchctl").args(args).stderr(std::process::Stdio::null()).output()?;
        Ok(CtlOut { success: out.status.success(), stdout: String::from_utf8_lossy(&out.stdout).into_owned() })
    }
}

fn gui_domain() -> String {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    format!("gui/{uid}")
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// `launchctl print gui/<uid>/<label>`
pub(crate) fn print_args(domain: &str, label: &str) -> Vec<String> {
    args(&["print", &format!("{domain}/{label}")])
}

/// `launchctl kickstart gui/<uid>/<label>`. No `-k`: that would SIGTERM a running instance,
/// and the service kills its managed Wine processes on SIGTERM.
pub(crate) fn kickstart_args(domain: &str, label: &str) -> Vec<String> {
    args(&["kickstart", &format!("{domain}/{label}")])
}

pub(crate) fn bootout_args(domain: &str, label: &str) -> Vec<String> {
    args(&["bootout", &format!("{domain}/{label}")])
}

pub(crate) fn bootstrap_args(domain: &str, plist: &Path) -> Vec<String> {
    args(&["bootstrap", domain, &plist.display().to_string()])
}

/// What `launchctl print` says about the service job.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct JobInfo {
    pub state: Option<String>,
    /// Pid of the running instance, when there is one.
    pub pid: Option<u32>,
    /// `KADEH_HOME` of the job's environment.
    pub home: Option<String>,
}

pub(crate) fn parse_print(text: &str) -> JobInfo {
    let mut info = JobInfo::default();
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("state = ") {
            info.state.get_or_insert_with(|| v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("pid = ") {
            if info.pid.is_none() {
                info.pid = v.trim().parse().ok();
            }
        } else if let Some(v) = line.strip_prefix("KADEH_HOME => ") {
            info.home.get_or_insert_with(|| v.trim().to_string());
        }
    }
    info
}

/// True when the installed service plist in `dir` belongs to this kadeh home.
pub(crate) fn plist_belongs_to(dir: &Path, paths: &Paths) -> bool {
    let root = xml_escape(&paths.root().display().to_string());
    fs::read_to_string(service_plist_path(dir)).is_ok_and(|text| text.contains(&format!("<string>{root}</string>")))
}

/// The loaded service job of this home. `None` when no LaunchAgent of this home is installed
/// (launchctl is not even called then, so a test home never reaches the real jobs) or loaded.
pub(crate) fn job_info(ctl: &dyn Launchctl, dir: &Path, paths: &Paths) -> Option<JobInfo> {
    if !plist_belongs_to(dir, paths) {
        return None;
    }
    let out = ctl.run(&print_args(&gui_domain(), LAUNCHD_LABEL)).ok()?;
    out.success.then(|| parse_print(&out.stdout))
}

/// Start the launchd job unless it already runs. `Ok(false)`: no LaunchAgent, the caller
/// starts the service itself.
pub(crate) fn start_job(ctl: &dyn Launchctl, dir: &Path, paths: &Paths) -> anyhow::Result<bool> {
    let Some(job) = job_info(ctl, dir, paths) else { return Ok(false) };
    if job.pid.is_some() {
        return Ok(true);
    }
    let out = ctl.run(&kickstart_args(&gui_domain(), LAUNCHD_LABEL))?;
    anyhow::ensure!(out.success, "launchctl kickstart {LAUNCHD_LABEL} failed");
    Ok(true)
}

/// How a running service relates to launchd.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaunchdSummary {
    /// The service plist of this home is installed.
    pub installed: bool,
    pub loaded: bool,
    pub job_pid: Option<u32>,
    /// The answering service is launchd's instance.
    pub managed: bool,
}

impl LaunchdSummary {
    pub fn describe(&self, service_pid: Option<u32>) -> String {
        if !self.installed {
            "no LaunchAgent installed (the service was started directly; `kadeh service install` adds one)".into()
        } else if !self.loaded {
            "LaunchAgent installed but not loaded; run `kadeh service install`".into()
        } else if self.managed {
            format!("managed by launchd ({LAUNCHD_LABEL}, pid {})", self.job_pid.unwrap_or_default())
        } else if let Some(pid) = service_pid {
            format!(
                "NOT managed by launchd: pid {pid} is a stray instance; the watchdog hands it back within one \
                 interval, or run `kadeh service install`"
            )
        } else {
            format!("launchd job {LAUNCHD_LABEL} is loaded and waiting to start")
        }
    }
}

pub(crate) fn summary_with(ctl: &dyn Launchctl, dir: &Path, paths: &Paths, service_pid: Option<u32>) -> LaunchdSummary {
    let installed = plist_belongs_to(dir, paths);
    let job = job_info(ctl, dir, paths);
    let job_pid = job.as_ref().and_then(|j| j.pid);
    LaunchdSummary {
        installed,
        loaded: job.is_some(),
        job_pid,
        managed: service_pid.is_some() && job_pid == service_pid,
    }
}

pub fn summary(paths: &Paths, service_pid: Option<u32>) -> LaunchdSummary {
    match agents_dir() {
        Ok(dir) => summary_with(&SystemLaunchctl, &dir, paths, service_pid),
        Err(_) => LaunchdSummary { installed: false, loaded: false, job_pid: None, managed: false },
    }
}

/// Start the launchd job of this home when it is installed. `Ok(false)`: not installed.
pub fn start(paths: &Paths) -> anyhow::Result<bool> {
    start_job(&SystemLaunchctl, &agents_dir()?, paths)
}

/// Write both plists into `dir`; with `run_launchctl`, (re)bootstrap them into the GUI domain.
/// Returns the service plist path.
pub(crate) fn install_into(dir: &Path, exe: &Path, paths: &Paths, run_launchctl: bool) -> anyhow::Result<PathBuf> {
    if run_launchctl {
        let wait = Duration::from_secs(Config::load(paths)?.watchdog.start_wait_secs.max(10));
        install_with(&SystemLaunchctl, dir, exe, paths, Some(wait))
    } else {
        write_plists(dir, exe, paths)
    }
}

fn write_plists(dir: &Path, exe: &Path, paths: &Paths) -> anyhow::Result<PathBuf> {
    let config = Config::load(paths)?;
    fs::create_dir_all(dir)?;
    fs::create_dir_all(paths.logs())?;
    let svc = service_plist_path(dir);
    fs::write(&svc, service_plist(exe, paths))?;
    fs::write(watchdog_plist_path(dir), watchdog_plist(exe, paths, config.watchdog.interval_secs))?;
    Ok(svc)
}

/// Install so that launchd owns the one service:
/// 1. the watchdog job goes first, so it cannot start a stray instance meanwhile;
/// 2. any running instance (launchd's or not) is stopped with SIGHUP, which leaves managed
///    Wine processes alone; `bootout` would SIGTERM it and the service kills them on SIGTERM;
/// 3. the service job is bootstrapped and, with `wait`, we wait until launchd's own instance
///    answers on the socket;
/// 4. the watchdog job is bootstrapped.
pub(crate) fn install_with(
    ctl: &dyn Launchctl,
    dir: &Path,
    exe: &Path,
    paths: &Paths,
    wait: Option<Duration>,
) -> anyhow::Result<PathBuf> {
    let svc = write_plists(dir, exe, paths)?;
    let wd = watchdog_plist_path(dir);
    let domain = gui_domain();
    let kill_wait = Duration::from_secs(Config::load(paths)?.watchdog.kill_wait_secs);
    let _ = ctl.run(&bootout_args(&domain, WATCHDOG_LABEL));
    if wait.is_some() {
        let mut old: Vec<u32> = Vec::new();
        if let Ok((pid, _)) = crate::watchdog::ping(&paths.socket(), Duration::from_secs(3)) {
            old.push(pid);
        }
        if let Some(pid) = job_info(ctl, dir, paths).and_then(|j| j.pid) {
            old.push(pid);
        }
        old.sort_unstable();
        old.dedup();
        for pid in old {
            crate::watchdog::stop_keeping_children(pid, kill_wait);
        }
    }
    let _ = ctl.run(&bootout_args(&domain, LAUNCHD_LABEL));
    let out = ctl.run(&bootstrap_args(&domain, &svc))?;
    anyhow::ensure!(out.success, "launchctl bootstrap {} failed", svc.display());
    if let Some(wait) = wait {
        wait_for_job(ctl, dir, paths, wait)?;
    }
    let out = ctl.run(&bootstrap_args(&domain, &wd))?;
    anyhow::ensure!(out.success, "launchctl bootstrap {} failed", wd.display());
    Ok(svc)
}

/// Wait until the service that answers on the socket is the launchd job's own process.
fn wait_for_job(ctl: &dyn Launchctl, dir: &Path, paths: &Paths, wait: Duration) -> anyhow::Result<()> {
    let deadline = Instant::now() + wait;
    loop {
        let job = job_info(ctl, dir, paths).and_then(|j| j.pid);
        if let (Some(job), Ok((pid, _))) = (job, crate::watchdog::ping(&paths.socket(), Duration::from_secs(2)))
            && job == pid
        {
            return Ok(());
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "launchd's service instance did not answer within {} s; see {}",
            wait.as_secs(),
            paths.logs().join("launchd-service.log").display()
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// `launchctl bootout` both labels and delete both plists from `dir`.
pub(crate) fn uninstall_from(dir: &Path, run_launchctl: bool) -> anyhow::Result<()> {
    if run_launchctl {
        let domain = gui_domain();
        for label in [LAUNCHD_LABEL, WATCHDOG_LABEL] {
            let _ = SystemLaunchctl.run(&bootout_args(&domain, label));
        }
    }
    for p in [service_plist_path(dir), watchdog_plist_path(dir)] {
        if p.exists() {
            fs::remove_file(&p)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plists_are_well_formed_and_escaped() {
        let paths = Paths::at("/tmp/kadeh & co");
        let exe = Path::new("/opt/kadeh/bin/kadeh");
        let svc = service_plist(exe, &paths);
        assert!(svc.contains("<string>dev.kadeh.service</string>"));
        assert!(svc.contains("<string>service</string>\n    <string>run</string>"));
        assert!(svc.contains("/tmp/kadeh &amp; co"));
        assert!(svc.contains("<key>SuccessfulExit</key>"));
        let wd = watchdog_plist(exe, &paths, 30);
        assert!(wd.contains("<string>dev.kadeh.watchdog</string>"));
        assert!(wd.contains("<integer>30</integer>"));
        assert!(watchdog_plist(exe, &paths, 45).contains("<integer>45</integer>"));
        assert!(wd.contains("<string>watchdog</string>"));
    }

    /// Records every call and answers `print` with a canned text.
    struct Fake {
        calls: std::cell::RefCell<Vec<Vec<String>>>,
        print: Option<String>,
    }

    impl Fake {
        fn new(print: Option<&str>) -> Self {
            Fake { calls: Default::default(), print: print.map(str::to_string) }
        }
        fn verbs(&self) -> Vec<String> {
            self.calls.borrow().iter().map(|c| c[0].clone()).collect()
        }
    }

    impl Launchctl for Fake {
        fn run(&self, args: &[String]) -> std::io::Result<CtlOut> {
            self.calls.borrow_mut().push(args.to_vec());
            if args[0] == "print" {
                return Ok(match &self.print {
                    Some(t) => CtlOut { success: true, stdout: t.clone() },
                    None => CtlOut { success: false, stdout: String::new() },
                });
            }
            Ok(CtlOut { success: true, stdout: String::new() })
        }
    }

    fn print_text(state: &str, pid: Option<u32>, home: &str) -> String {
        let pid = pid.map(|p| format!("\tpid = {p}\n")).unwrap_or_default();
        format!("gui/501/dev.kadeh.service = {{\n\tstate = {state}\n{pid}\tenvironment = {{\n\t\tKADEH_HOME => {home}\n\t}}\n}}\n")
    }

    fn installed_home(name: &str) -> (PathBuf, Paths) {
        let base = std::env::temp_dir().join(format!("kadeh-launchd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let agents = base.join("LaunchAgents");
        let paths = Paths::at(base.join("home"));
        install_into(&agents, Path::new("/opt/kadeh/bin/kadeh"), &paths, false).unwrap();
        (agents, paths)
    }

    #[test]
    fn print_output_is_parsed() {
        let info = parse_print(&print_text("running", Some(4242), "/h/kadeh"));
        assert_eq!(info, JobInfo { state: Some("running".into()), pid: Some(4242), home: Some("/h/kadeh".into()) });
        let idle = parse_print(&print_text("spawn scheduled", None, "/h"));
        assert_eq!(idle.pid, None);
        assert_eq!(idle.state.as_deref(), Some("spawn scheduled"));
    }

    #[test]
    fn command_lines_are_exact() {
        assert_eq!(kickstart_args("gui/501", LAUNCHD_LABEL), ["kickstart", "gui/501/dev.kadeh.service"]);
        assert!(!kickstart_args("gui/501", LAUNCHD_LABEL).contains(&"-k".to_string()));
        assert_eq!(print_args("gui/501", WATCHDOG_LABEL), ["print", "gui/501/dev.kadeh.watchdog"]);
        assert_eq!(bootout_args("gui/501", LAUNCHD_LABEL), ["bootout", "gui/501/dev.kadeh.service"]);
        assert_eq!(bootstrap_args("gui/501", Path::new("/a/b.plist")), ["bootstrap", "gui/501", "/a/b.plist"]);
    }

    #[test]
    fn without_a_launchagent_launchctl_is_never_called() {
        let base = std::env::temp_dir().join(format!("kadeh-launchd-none-{}", std::process::id()));
        let paths = Paths::at(base.join("home"));
        let fake = Fake::new(Some(&print_text("running", Some(1), "x")));
        assert!(!start_job(&fake, &base.join("LaunchAgents"), &paths).unwrap());
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn a_launchagent_of_another_home_is_ignored() {
        let (agents, _) = installed_home("other");
        let other = Paths::at("/somewhere/else");
        let fake = Fake::new(Some(&print_text("running", Some(1), "x")));
        assert!(!start_job(&fake, &agents, &other).unwrap());
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn start_kickstarts_an_idle_job_and_leaves_a_running_one() {
        let (agents, paths) = installed_home("start");
        let idle = Fake::new(Some(&print_text("spawn scheduled", None, "h")));
        assert!(start_job(&idle, &agents, &paths).unwrap());
        assert_eq!(idle.verbs(), ["print", "kickstart"]);
        let running = Fake::new(Some(&print_text("running", Some(77), "h")));
        assert!(start_job(&running, &agents, &paths).unwrap());
        assert_eq!(running.verbs(), ["print"]);
        // Installed but not loaded: the caller starts the service itself.
        let unloaded = Fake::new(None);
        assert!(!start_job(&unloaded, &agents, &paths).unwrap());
    }

    #[test]
    fn summary_tells_launchd_instances_from_strays() {
        let (agents, paths) = installed_home("summary");
        let fake = Fake::new(Some(&print_text("running", Some(10), "h")));
        let own = summary_with(&fake, &agents, &paths, Some(10));
        assert!(own.managed && own.installed && own.loaded);
        assert!(own.describe(Some(10)).contains("managed by launchd"));
        let stray = summary_with(&fake, &agents, &paths, Some(11));
        assert!(!stray.managed);
        assert!(stray.describe(Some(11)).contains("NOT managed by launchd"));
        let none = summary_with(&Fake::new(None), &agents, &paths, Some(11));
        assert!(none.installed && !none.loaded);
    }

    #[test]
    fn install_boots_the_watchdog_out_first_and_in_last() {
        let (agents, paths) = installed_home("install");
        let fake = Fake::new(None);
        install_with(&fake, &agents, Path::new("/opt/kadeh/bin/kadeh"), &paths, None).unwrap();
        let calls = fake.calls.borrow();
        assert_eq!(calls[0], bootout_args(&gui_domain(), WATCHDOG_LABEL));
        assert_eq!(calls[1], bootout_args(&gui_domain(), LAUNCHD_LABEL));
        assert_eq!(calls[2][0], "bootstrap");
        assert!(calls[2][2].ends_with("dev.kadeh.service.plist"));
        assert!(calls[3][2].ends_with("dev.kadeh.watchdog.plist"));
    }

    #[test]
    fn install_and_uninstall_write_to_a_temp_dir_only() {
        let base = std::env::temp_dir().join(format!("kadeh-launchd-test-{}", std::process::id()));
        let agents = base.join("LaunchAgents");
        let paths = Paths::at(base.join("home"));
        let exe = Path::new("/opt/kadeh/bin/kadeh");
        let svc = install_into(&agents, exe, &paths, false).unwrap();
        assert!(svc.exists());
        assert!(watchdog_plist_path(&agents).exists());
        uninstall_from(&agents, false).unwrap();
        assert!(!svc.exists());
        let _ = fs::remove_dir_all(&base);
    }
}
