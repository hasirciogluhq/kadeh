//! `kadeh config` against a temp `--home`. No service is involved: the command reads and writes
//! config.toml directly.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A fresh home under the test temp dir (TMPDIR points at the scratchpad when run from there).
fn temp_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("kcli-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    home
}

/// Run `kadeh --home <home> config <args>` with no KADEH_* variables from the outer environment.
fn kadeh(home: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kadeh"));
    cmd.arg("--home").arg(home).arg("config").args(args);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("KADEH_") {
            cmd.env_remove(key);
        }
    }
    cmd.output().expect("run kadeh")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn init_writes_a_commented_file_and_refuses_to_overwrite() {
    let home = temp_home("init");
    let out = kadeh(&home, &["init"]);
    assert!(out.status.success(), "init failed: {}", stderr(&out));
    let text = fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(text.contains("# "), "the default file must carry comments");
    assert!(text.contains("[memory]"));

    let again = kadeh(&home, &["init"]);
    assert!(!again.status.success());
    assert!(stderr(&again).contains("--force"), "error should suggest --force: {}", stderr(&again));

    let forced = kadeh(&home, &["init", "--force"]);
    assert!(forced.status.success());
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn set_then_get_round_trips_and_keeps_comments() {
    let home = temp_home("setget");
    assert!(kadeh(&home, &["init"]).status.success());

    let set = kadeh(&home, &["set", "memory.warn_free_percent", "30"]);
    assert!(set.status.success(), "set failed: {}", stderr(&set));

    let get = kadeh(&home, &["get", "memory.warn_free_percent"]);
    assert!(get.status.success());
    assert_eq!(stdout(&get).trim(), "30");

    let text = fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(text.contains("# "), "set must keep the comments");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn set_rejects_bad_values_and_leaves_the_file_alone() {
    let home = temp_home("badvalue");
    assert!(kadeh(&home, &["init"]).status.success());
    let before = fs::read_to_string(home.join("config.toml")).unwrap();

    // Not a number.
    let typed = kadeh(&home, &["set", "memory.warn_free_percent", "lots"]);
    assert!(!typed.status.success());
    // A number that breaks the cross-key rule (critical must stay below warn).
    let cross = kadeh(&home, &["set", "memory.warn_free_percent", "5"]);
    assert!(!cross.status.success());
    assert!(stderr(&cross).contains("memory"), "error should name the section: {}", stderr(&cross));

    assert_eq!(fs::read_to_string(home.join("config.toml")).unwrap(), before);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn unknown_key_is_an_error_with_a_suggestion() {
    let home = temp_home("unknown");
    assert!(kadeh(&home, &["init"]).status.success());

    let out = kadeh(&home, &["set", "memroy.warn_free_percent", "30"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("memroy.warn_free_percent"), "error must name the key: {err}");
    assert!(err.contains("memory.warn_free_percent"), "error should suggest the real key: {err}");

    let get = kadeh(&home, &["get", "nosuch.key"]);
    assert!(!get.status.success());
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn validate_exits_1_on_a_broken_file_and_0_when_fixed() {
    let home = temp_home("validate");
    fs::write(home.join("config.toml"), "[memory]\nwarn_free_percnt = 40\n").unwrap();

    let broken = kadeh(&home, &["validate"]);
    assert_eq!(broken.status.code(), Some(1), "broken file must exit 1");
    assert!(stderr(&broken).contains("warn_free_percnt"), "{}", stderr(&broken));

    fs::write(home.join("config.toml"), "[memory]\nwarn_free_percent = 40\n").unwrap();
    let fixed = kadeh(&home, &["validate"]);
    assert_eq!(fixed.status.code(), Some(0), "fixed file must exit 0: {}", stderr(&fixed));
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn unset_removes_only_that_key() {
    let home = temp_home("unset");
    assert!(kadeh(&home, &["init"]).status.success());
    assert!(kadeh(&home, &["set", "memory.warn_free_percent", "30"]).status.success());
    assert!(kadeh(&home, &["set", "mcp.enabled", "false"]).status.success());

    let out = kadeh(&home, &["unset", "memory.warn_free_percent"]);
    assert!(out.status.success(), "unset failed: {}", stderr(&out));
    assert_eq!(stdout(&kadeh(&home, &["get", "memory.warn_free_percent"])).trim(), "25");
    assert_eq!(stdout(&kadeh(&home, &["get", "mcp.enabled"])).trim(), "false");
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn show_lists_sources() {
    let home = temp_home("show");
    assert!(kadeh(&home, &["set", "memory.warn_free_percent", "30"]).status.success());
    let out = kadeh(&home, &["show"]);
    assert!(out.status.success());
    let text = stdout(&out);
    let line = text.lines().find(|l| l.starts_with("memory.warn_free_percent")).expect("row for the key");
    assert!(line.contains("30") && line.contains("file"), "row: {line}");
    let _ = fs::remove_dir_all(&home);
}
