//! LaunchAgent plists for the service (`KeepAlive` on failure) and the watchdog
//! (`StartInterval` from `watchdog.interval_secs`). Installing runs `launchctl bootstrap gui/<uid>`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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

fn launchctl(args: &[&str]) -> std::io::Result<std::process::ExitStatus> {
    Command::new("/bin/launchctl").args(args).status()
}

fn gui_domain() -> String {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    format!("gui/{uid}")
}

/// Write both plists into `dir`; with `run_launchctl`, (re)bootstrap them into the GUI domain.
/// Returns the service plist path.
pub(crate) fn install_into(dir: &Path, exe: &Path, paths: &Paths, run_launchctl: bool) -> anyhow::Result<PathBuf> {
    let config = Config::load(paths)?;
    fs::create_dir_all(dir)?;
    fs::create_dir_all(paths.logs())?;
    let svc = service_plist_path(dir);
    let wd = watchdog_plist_path(dir);
    fs::write(&svc, service_plist(exe, paths))?;
    fs::write(&wd, watchdog_plist(exe, paths, config.watchdog.interval_secs))?;
    if run_launchctl {
        let domain = gui_domain();
        for label in [LAUNCHD_LABEL, WATCHDOG_LABEL] {
            let _ = launchctl(&["bootout", &format!("{domain}/{label}")]);
        }
        for plist in [&svc, &wd] {
            let status = launchctl(&["bootstrap", &domain, &plist.display().to_string()])?;
            anyhow::ensure!(status.success(), "launchctl bootstrap {} failed: {status}", plist.display());
        }
    }
    Ok(svc)
}

/// `launchctl bootout` both labels and delete both plists from `dir`.
pub(crate) fn uninstall_from(dir: &Path, run_launchctl: bool) -> anyhow::Result<()> {
    if run_launchctl {
        let domain = gui_domain();
        for label in [LAUNCHD_LABEL, WATCHDOG_LABEL] {
            let _ = launchctl(&["bootout", &format!("{domain}/{label}")]);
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
