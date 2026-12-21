//! The settings file `<KADEH_HOME>/config.toml`: every knob of the service, the watchdog,
//! the runtimes and the sandbox.
//!
//! Precedence for each key: command-line flag > `KADEH_*` environment variable > this file >
//! built-in default. Unknown keys are errors that name the key. Keys left out take the default.
//! [`set_in_file`] and [`unset_in_file`] edit the file in place, so its comments survive.
//!
//! Environment names: `KADEH_` + the dotted key with `.` as `_`, upper case
//! (`memory.warn_free_percent` -> `KADEH_MEMORY_WARN_FREE_PERCENT`). `service.log_level` is
//! also read from `KADEH_LOG`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use kadeh_proto::{BottleConfig, MemoryPressure, Profile};
use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, Item, TableLike};

use crate::runtime::GPTK_APP;
use crate::{bottle, util, Error, Paths, Result};

const DEFAULT_TEMPLATE: &str = include_str!("config_default.toml");
const COMMENTED_RUNTIME_LINE: &str = "# default_runtime = \"<name>\"";

/// Every setting. Missing keys take the `Default` values; unknown keys are errors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Runtime for new bottles. `None`: the most recently installed runtime.
    pub default_runtime: Option<String>,
    pub service: ServiceConfig,
    pub mcp: McpConfig,
    pub memory: MemoryConfig,
    pub watchdog: WatchdogConfig,
    pub processes: ProcessesConfig,
    pub sandbox: SandboxConfig,
    pub runtime: RuntimeConfig,
    /// `[profiles.<name>]`: overrides of the built-in profile defaults, any bottle setting.
    pub profiles: BTreeMap<String, toml::Table>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServiceConfig {
    pub log_level: String,
    pub log_max_mb: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    pub enabled: bool,
    pub addr: SocketAddr,
    pub token_file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryConfig {
    pub warn_free_percent: u32,
    pub critical_free_percent: u32,
    pub sample_interval_secs: u64,
    pub kill_helpers_per_pass: usize,
    pub critical_ring_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WatchdogConfig {
    pub interval_secs: u32,
    pub ping_timeout_secs: u64,
    pub start_wait_secs: u64,
    pub kill_wait_secs: u64,
    pub service_rss_limit_mb: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProcessesConfig {
    pub tree_interval_secs: u64,
    pub ring_lines: usize,
    pub logs_default_tail: usize,
    pub follow_backfill: usize,
    pub top_processes: usize,
    pub violations_default: usize,
    pub restart_max: usize,
    pub restart_window_secs: u64,
    pub restart_delay_secs: u64,
    pub term_grace_secs: u64,
    pub wineserver_grace_secs: u64,
    pub event_buffer: usize,
    pub sc_timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SandboxConfig {
    pub extra_read: Vec<PathBuf>,
    pub extra_write: Vec<PathBuf>,
    pub extra_exec: Vec<PathBuf>,
    pub trace_by_default: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuntimeConfig {
    pub gcenx_repo: String,
    pub gptk_app: PathBuf,
    pub download_timeout_secs: u64,
    pub unpack_timeout_secs: u64,
    pub template_timeout_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_runtime: None,
            service: ServiceConfig::default(),
            mcp: McpConfig::default(),
            memory: MemoryConfig::default(),
            watchdog: WatchdogConfig::default(),
            processes: ProcessesConfig::default(),
            sandbox: SandboxConfig::default(),
            runtime: RuntimeConfig::default(),
            profiles: BTreeMap::new(),
        }
    }
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self { log_level: "info".into(), log_max_mb: 20 }
    }
}

impl Default for McpConfig {
    fn default() -> Self {
        Self { enabled: true, addr: SocketAddr::from(([127, 0, 0, 1], 7457)), token_file: String::new() }
    }
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            warn_free_percent: 25,
            critical_free_percent: 12,
            sample_interval_secs: 4,
            kill_helpers_per_pass: 1,
            critical_ring_lines: 100,
        }
    }
}

impl MemoryConfig {
    /// Pressure level for a "free" percentage: below critical, below warn, or normal.
    pub fn pressure_for(&self, free_percent: u32) -> MemoryPressure {
        if free_percent < self.critical_free_percent {
            MemoryPressure::Critical
        } else if free_percent < self.warn_free_percent {
            MemoryPressure::Warn
        } else {
            MemoryPressure::Normal
        }
    }
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            interval_secs: 30,
            ping_timeout_secs: 3,
            start_wait_secs: 10,
            kill_wait_secs: 3,
            service_rss_limit_mb: 512,
        }
    }
}

impl Default for ProcessesConfig {
    fn default() -> Self {
        Self {
            tree_interval_secs: 2,
            ring_lines: 1000,
            logs_default_tail: 1000,
            follow_backfill: 100,
            top_processes: 20,
            violations_default: 200,
            restart_max: 3,
            restart_window_secs: 600,
            restart_delay_secs: 1,
            term_grace_secs: 5,
            wineserver_grace_secs: 3,
            event_buffer: 4096,
            sc_timeout_secs: 60,
        }
    }
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self { extra_read: Vec::new(), extra_write: Vec::new(), extra_exec: Vec::new(), trace_by_default: false }
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            gcenx_repo: "Gcenx/macOS_Wine_builds".into(),
            gptk_app: PathBuf::from(GPTK_APP),
            download_timeout_secs: 3600,
            unpack_timeout_secs: 1800,
            template_timeout_secs: 600,
        }
    }
}

impl Config {
    /// The effective configuration: the file, then the `KADEH_*` environment variables, then defaults.
    pub fn load(paths: &Paths) -> Result<Config> {
        Self::load_with_env(paths, |name| std::env::var(name).ok())
    }

    /// [`Config::load`] with an explicit environment, for tests.
    pub fn load_with_env(paths: &Paths, env: impl Fn(&str) -> Option<String>) -> Result<Config> {
        let mut doc = read_doc(paths)?;
        for info in KEYS {
            let name = env_name(info.key);
            if let Some(raw) = env(&name).filter(|v| !v.is_empty()) {
                apply(&mut doc, info, Some(&raw), &name)?;
            }
        }
        parse_config(&doc.to_string()).map_err(|e| Error::Other(anyhow::anyhow!("{}: {e}", paths.config_file().display())))
    }

    /// The file alone, without environment overrides.
    pub fn read_file(paths: &Paths) -> Result<Config> {
        let doc = read_doc(paths)?;
        parse_config(&doc.to_string()).map_err(|e| Error::Other(anyhow::anyhow!("{}: {e}", paths.config_file().display())))
    }

    /// Settings of one built-in profile with the `[profiles.<name>]` overrides applied.
    pub fn profile_config(&self, profile: Profile) -> Result<BottleConfig> {
        let base = bottle::profile_config(profile);
        let name = profile_name(profile);
        let Some(overrides) = self.profiles.get(name) else { return Ok(base) };
        let mut table = toml::Table::try_from(&base).map_err(|e| Error::Other(e.into()))?;
        for (key, value) in overrides {
            table.insert(key.clone(), value.clone());
        }
        toml::Value::Table(table)
            .try_into::<BottleConfig>()
            .map_err(|e| config_error(format!("profiles.{name}: {e}")))
    }

    /// Where the MCP bearer token lives: `mcp.token_file`, or `<root>/run/mcp.token` when empty.
    pub fn mcp_token_file(&self, paths: &Paths) -> PathBuf {
        if self.mcp.token_file.is_empty() {
            return paths.run_dir().join("mcp.token");
        }
        expand_home(&self.mcp.token_file)
    }

    /// Checks that involve more than one key or a path. Types and ranges are checked while parsing.
    pub fn validate(&self) -> std::result::Result<(), String> {
        let m = &self.memory;
        if m.critical_free_percent >= m.warn_free_percent || m.warn_free_percent > 100 {
            return Err("memory: need critical_free_percent < warn_free_percent <= 100".into());
        }
        check_level(&self.service.log_level)?;
        let positive: [(&str, u64); 18] = [
            ("service.log_max_mb", self.service.log_max_mb),
            ("memory.sample_interval_secs", m.sample_interval_secs),
            ("watchdog.interval_secs", u64::from(self.watchdog.interval_secs)),
            ("watchdog.ping_timeout_secs", self.watchdog.ping_timeout_secs),
            ("watchdog.start_wait_secs", self.watchdog.start_wait_secs),
            ("watchdog.kill_wait_secs", self.watchdog.kill_wait_secs),
            ("watchdog.service_rss_limit_mb", self.watchdog.service_rss_limit_mb),
            ("processes.tree_interval_secs", self.processes.tree_interval_secs),
            ("processes.ring_lines", self.processes.ring_lines as u64),
            ("processes.logs_default_tail", self.processes.logs_default_tail as u64),
            ("processes.top_processes", self.processes.top_processes as u64),
            ("processes.violations_default", self.processes.violations_default as u64),
            ("processes.restart_window_secs", self.processes.restart_window_secs),
            ("processes.event_buffer", self.processes.event_buffer as u64),
            ("processes.sc_timeout_secs", self.processes.sc_timeout_secs),
            ("runtime.download_timeout_secs", self.runtime.download_timeout_secs),
            ("runtime.unpack_timeout_secs", self.runtime.unpack_timeout_secs),
            ("runtime.template_timeout_secs", self.runtime.template_timeout_secs),
        ];
        for (key, value) in positive {
            if value == 0 {
                return Err(format!("{key} must be at least 1"));
            }
        }
        let repo = self.runtime.gcenx_repo.split('/').collect::<Vec<_>>();
        if repo.len() != 2 || repo.iter().any(|p| p.is_empty()) {
            return Err(format!("runtime.gcenx_repo must be owner/repo, got {:?}", self.runtime.gcenx_repo));
        }
        for (list, paths) in [
            ("extra_read", &self.sandbox.extra_read),
            ("extra_write", &self.sandbox.extra_write),
            ("extra_exec", &self.sandbox.extra_exec),
        ] {
            if let Some(p) = paths.iter().find(|p| !p.is_absolute()) {
                return Err(format!("sandbox.{list}: {} is not an absolute path", p.display()));
            }
        }
        let token = &self.mcp.token_file;
        if !token.is_empty() && !(token.starts_with('/') || token.starts_with("~/")) {
            return Err(format!("mcp.token_file must be an absolute or ~/ path, got {token:?}"));
        }
        for (name, overrides) in &self.profiles {
            let profile = profile_from_name(name)
                .ok_or_else(|| format!("profiles.{name}: unknown profile (use default, cs2, steam or untrusted)"))?;
            let base = toml::Table::try_from(bottle::profile_config(profile)).map_err(|e| e.to_string())?;
            if let Some(key) = overrides.keys().find(|k| !base.contains_key(*k)) {
                return Err(format!("profiles.{name}.{key}: not a bottle setting"));
            }
            self.profile_config(profile).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// One setting: its dotted key, how its value is written, and a one-line description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInfo {
    pub key: &'static str,
    pub kind: Kind,
    pub help: &'static str,
}

/// How a setting's text value is turned into TOML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Str,
    /// A string where the empty value means "unset" (the key is removed).
    OptStr,
    Path,
    /// Comma-separated absolute paths.
    PathList,
    /// A log level or comma-separated `target=level` directives.
    Level,
}

/// Every key that `kadeh config` knows. `profiles.*` is edited in the file only.
pub const KEYS: &[KeyInfo] = &[
    KeyInfo { key: "default_runtime", kind: Kind::OptStr, help: "runtime for new bottles; empty: most recent" },
    KeyInfo { key: "service.log_level", kind: Kind::Level, help: "service log level or directives (env: KADEH_LOG)" },
    KeyInfo { key: "service.log_max_mb", kind: Kind::Int, help: "rotate service.log to service.log.1 past this size, MB" },
    KeyInfo { key: "mcp.enabled", kind: Kind::Bool, help: "serve MCP over HTTP from the service" },
    KeyInfo { key: "mcp.addr", kind: Kind::Str, help: "MCP HTTP address, host:port" },
    KeyInfo { key: "mcp.token_file", kind: Kind::Path, help: "bearer token file; empty: <root>/run/mcp.token" },
    KeyInfo { key: "memory.warn_free_percent", kind: Kind::Int, help: "free memory % below which pressure is warn" },
    KeyInfo { key: "memory.critical_free_percent", kind: Kind::Int, help: "free memory % below which pressure is critical" },
    KeyInfo { key: "memory.sample_interval_secs", kind: Kind::Int, help: "seconds between memory samples" },
    KeyInfo { key: "memory.kill_helpers_per_pass", kind: Kind::Int, help: "helper processes killed per pass under pressure" },
    KeyInfo { key: "memory.critical_ring_lines", kind: Kind::Int, help: "log lines kept per process when memory is critical" },
    KeyInfo { key: "watchdog.interval_secs", kind: Kind::Int, help: "seconds between watchdog passes (kadeh service install)" },
    KeyInfo { key: "watchdog.ping_timeout_secs", kind: Kind::Int, help: "seconds to wait for a ping reply" },
    KeyInfo { key: "watchdog.start_wait_secs", kind: Kind::Int, help: "seconds to wait for the service after a restart" },
    KeyInfo { key: "watchdog.kill_wait_secs", kind: Kind::Int, help: "seconds to wait for a killed service to exit" },
    KeyInfo { key: "watchdog.service_rss_limit_mb", kind: Kind::Int, help: "restart the service above this RSS, MB" },
    KeyInfo { key: "processes.tree_interval_secs", kind: Kind::Int, help: "seconds between process-tree refreshes" },
    KeyInfo { key: "processes.ring_lines", kind: Kind::Int, help: "log lines kept per running process" },
    KeyInfo { key: "processes.logs_default_tail", kind: Kind::Int, help: "lines printed by kadeh logs without --tail" },
    KeyInfo { key: "processes.follow_backfill", kind: Kind::Int, help: "backfill lines for kadeh logs -f without --tail" },
    KeyInfo { key: "processes.top_processes", kind: Kind::Int, help: "host processes listed by kadeh mem" },
    KeyInfo { key: "processes.violations_default", kind: Kind::Int, help: "sandbox violations returned without a limit" },
    KeyInfo { key: "processes.restart_max", kind: Kind::Int, help: "restarts allowed per window for restart = on_failure" },
    KeyInfo { key: "processes.restart_window_secs", kind: Kind::Int, help: "length of the restart window, seconds" },
    KeyInfo { key: "processes.restart_delay_secs", kind: Kind::Int, help: "delay before a restart, seconds" },
    KeyInfo { key: "processes.term_grace_secs", kind: Kind::Int, help: "seconds after SIGTERM before wineserver -k" },
    KeyInfo { key: "processes.wineserver_grace_secs", kind: Kind::Int, help: "seconds after wineserver -k before SIGKILL" },
    KeyInfo { key: "processes.event_buffer", kind: Kind::Int, help: "event buffer size per subscriber" },
    KeyInfo { key: "processes.sc_timeout_secs", kind: Kind::Int, help: "seconds to wait for a Windows service command" },
    KeyInfo { key: "sandbox.extra_read", kind: Kind::PathList, help: "extra host paths bottles may read" },
    KeyInfo { key: "sandbox.extra_write", kind: Kind::PathList, help: "extra host paths bottles may write" },
    KeyInfo { key: "sandbox.extra_exec", kind: Kind::PathList, help: "extra host paths bottles may execute from" },
    KeyInfo { key: "sandbox.trace_by_default", kind: Kind::Bool, help: "record sandbox denials for every run" },
    KeyInfo { key: "runtime.gcenx_repo", kind: Kind::Str, help: "GitHub owner/repo that publishes Gcenx builds" },
    KeyInfo { key: "runtime.gptk_app", kind: Kind::Path, help: "Game Porting Toolkit app that provides D3DMetal" },
    KeyInfo { key: "runtime.download_timeout_secs", kind: Kind::Int, help: "seconds allowed for one runtime download" },
    KeyInfo { key: "runtime.unpack_timeout_secs", kind: Kind::Int, help: "seconds allowed to unpack a runtime" },
    KeyInfo { key: "runtime.template_timeout_secs", kind: Kind::Int, help: "seconds allowed for wineboot of a template" },
];

/// Where a key's effective value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Default,
    File,
    /// The name of the environment variable.
    Env(String),
}

impl Source {
    pub fn label(&self) -> String {
        match self {
            Source::Default => "default".into(),
            Source::File => "file".into(),
            Source::Env(name) => name.clone(),
        }
    }
}

/// Look up a registry entry by its dotted key.
pub fn find_key(key: &str) -> Result<&'static KeyInfo> {
    if let Some(info) = KEYS.iter().find(|k| k.key == key) {
        return Ok(info);
    }
    let hint = if key.starts_with("profiles.") {
        "; edit [profiles.<name>] in the file (`kadeh config edit`)".to_string()
    } else {
        match KEYS.iter().map(|k| (distance(key, k.key), k.key)).min() {
            Some((d, best)) if d <= 3 => format!("; did you mean {best}?"),
            _ => "; `kadeh config show` lists the keys".to_string(),
        }
    };
    Err(config_error(format!("unknown config key {key:?}{hint}")))
}

/// Environment variable that overrides a key: `KADEH_` + key with `.` as `_`, upper case.
pub fn env_name(key: &str) -> String {
    if key == "service.log_level" {
        return "KADEH_LOG".into();
    }
    format!("KADEH_{}", key.replace('.', "_").to_ascii_uppercase())
}

/// Each registry key with its source. Reads the environment of this process.
pub fn sources(paths: &Paths) -> Result<Vec<(&'static KeyInfo, Source)>> {
    let doc = read_doc(paths)?;
    Ok(KEYS
        .iter()
        .map(|info| {
            let name = env_name(info.key);
            let source = if std::env::var(&name).is_ok_and(|v| !v.is_empty()) {
                Source::Env(name)
            } else if present(&doc, info.key) {
                Source::File
            } else {
                Source::Default
            };
            (info, source)
        })
        .collect())
}

/// The value of one key in `cfg`, as text. `None` when the key is unset.
pub fn value_of(cfg: &Config, key: &str) -> Result<Option<String>> {
    find_key(key)?;
    let table = toml::Table::try_from(cfg).map_err(|e| Error::Other(e.into()))?;
    let mut value = toml::Value::Table(table);
    for part in key.split('.') {
        value = match value {
            toml::Value::Table(mut t) => match t.remove(part) {
                Some(v) => v,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
    }
    Ok(Some(match value {
        toml::Value::String(s) => s,
        other => other.to_string(),
    }))
}

/// Set one key in `config.toml`. The value is type-checked and the whole file is validated
/// before anything is written. Comments and other keys are kept.
pub fn set_in_file(paths: &Paths, key: &str, raw: &str) -> Result<()> {
    let info = find_key(key)?;
    let mut doc = read_doc(paths)?;
    apply(&mut doc, info, Some(raw), key)?;
    write_doc(paths, &doc)
}

/// Remove one key from `config.toml`, so its default applies. A missing key is not an error.
pub fn unset_in_file(paths: &Paths, key: &str) -> Result<()> {
    let info = find_key(key)?;
    let mut doc = read_doc(paths)?;
    apply(&mut doc, info, None, key)?;
    write_doc(paths, &doc)
}

/// Write the commented default file. Refuses to overwrite unless `force`; with `force`, an
/// existing `default_runtime` is kept.
pub fn init(paths: &Paths, force: bool) -> Result<PathBuf> {
    let file = paths.config_file();
    let existed = file.exists();
    if existed && !force {
        return Err(config_error(format!("{} exists; use --force to overwrite it", file.display())));
    }
    let carried = if existed { Config::read_file(paths).ok().and_then(|c| c.default_runtime) } else { None };
    util::write_atomic(&file, &default_toml(carried.as_deref()))?;
    Ok(file)
}

/// The commented default file. With `default_runtime`, that line is written uncommented.
pub fn default_toml(default_runtime: Option<&str>) -> String {
    match default_runtime {
        Some(name) => DEFAULT_TEMPLATE.replace(COMMENTED_RUNTIME_LINE, &format!("default_runtime = {}", quote(name))),
        None => DEFAULT_TEMPLATE.to_string(),
    }
}

/// A user-facing config error. The message is printed as it is, without an error-kind prefix.
fn config_error(message: String) -> Error {
    Error::Other(anyhow::anyhow!(message))
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn read_doc(paths: &Paths) -> Result<DocumentMut> {
    let file = paths.config_file();
    match std::fs::read_to_string(&file) {
        Ok(text) => text.parse::<DocumentMut>().map_err(|e| Error::Other(anyhow::anyhow!("{}: {e}", file.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(e) => Err(e.into()),
    }
}

fn write_doc(paths: &Paths, doc: &DocumentMut) -> Result<()> {
    util::write_atomic(&paths.config_file(), &doc.to_string())
}

/// Parse and validate the text of a whole file.
fn parse_config(text: &str) -> std::result::Result<Config, String> {
    let cfg: Config = toml::from_str(text).map_err(|e| e.to_string())?;
    cfg.validate()?;
    Ok(cfg)
}

/// Write `value` (or remove the key for `None`) into `doc`. The result is checked as a whole
/// config before `doc` changes. `label` names the key or environment variable in errors.
fn apply(doc: &mut DocumentMut, info: &KeyInfo, value: Option<&str>, label: &str) -> Result<()> {
    let mut next = doc.clone();
    match value {
        None => remove_key(&mut next, info.key),
        Some("") if info.kind == Kind::OptStr => remove_key(&mut next, info.key),
        Some(raw) => {
            let item = item_for(info.kind, raw).map_err(|why| config_error(format!("{label}: {why}")))?;
            set_key(&mut next, info.key, item).map_err(|why| config_error(format!("{label}: {why}")))?;
        }
    }
    parse_config(&next.to_string()).map_err(|why| config_error(format!("{label}: {why}")))?;
    *doc = next;
    Ok(())
}

fn item_for(kind: Kind, raw: &str) -> std::result::Result<Item, String> {
    Ok(match kind {
        Kind::Bool => toml_edit::value(parse_bool(raw)?),
        Kind::Int => {
            toml_edit::value(raw.trim().parse::<i64>().map_err(|_| format!("{raw:?} is not a whole number"))?)
        }
        Kind::PathList => {
            let mut array = Array::new();
            for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                array.push(part);
            }
            toml_edit::value(array)
        }
        Kind::Str | Kind::OptStr | Kind::Path | Kind::Level => toml_edit::value(raw),
    })
}

fn parse_bool(raw: &str) -> std::result::Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => Err(format!("{raw:?} is not true or false")),
    }
}

fn table_of<'a>(doc: &'a mut DocumentMut, section: &str) -> std::result::Result<&'a mut dyn TableLike, String> {
    doc.as_table_mut()
        .entry(section)
        .or_insert(toml_edit::table())
        .as_table_like_mut()
        .ok_or_else(|| format!("[{section}] is not a table in config.toml"))
}

fn set_key(doc: &mut DocumentMut, key: &str, item: Item) -> std::result::Result<(), String> {
    match key.split_once('.') {
        None => {
            set_value(doc.as_table_mut(), key, item);
            Ok(())
        }
        Some((section, field)) => {
            set_value(table_of(doc, section)?, field, item);
            Ok(())
        }
    }
}

/// Replace the value of `field`, keeping the comments around it. Only the value is swapped, so
/// the key and the comment lines above it stay as they are.
fn set_value(table: &mut dyn TableLike, field: &str, item: Item) {
    let Item::Value(mut new) = item else {
        table.insert(field, item);
        return;
    };
    if let Some(existing) = table.get_mut(field) {
        let decor = existing.as_value().map(|old| old.decor().clone());
        if let Some(decor) = decor {
            *new.decor_mut() = decor;
            *existing = Item::Value(new);
            return;
        }
    }
    table.insert(field, Item::Value(new));
}

fn remove_key(doc: &mut DocumentMut, key: &str) {
    match key.split_once('.') {
        None => {
            doc.as_table_mut().remove(key);
        }
        Some((section, field)) => {
            if let Some(table) = doc.get_mut(section).and_then(|i| i.as_table_like_mut()) {
                table.remove(field);
            }
        }
    }
}

fn present(doc: &DocumentMut, key: &str) -> bool {
    match key.split_once('.') {
        None => doc.contains_key(key),
        Some((section, field)) => doc.get(section).and_then(|i| i.as_table_like()).is_some_and(|t| t.contains_key(field)),
    }
}

fn check_level(spec: &str) -> std::result::Result<(), String> {
    const LEVELS: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];
    if spec.trim().is_empty() {
        return Err("service.log_level must not be empty".into());
    }
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let level = part.rsplit_once('=').map_or(part, |(_, l)| l);
        if !LEVELS.contains(&level.to_ascii_lowercase().as_str()) {
            return Err(format!("service.log_level: {level:?} is not a level (off, error, warn, info, debug, trace)"));
        }
    }
    Ok(())
}

fn profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Default => "default",
        Profile::Cs2 => "cs2",
        Profile::Steam => "steam",
        Profile::Untrusted => "untrusted",
    }
}

fn profile_from_name(name: &str) -> Option<Profile> {
    match name {
        "default" => Some(Profile::Default),
        "cs2" => Some(Profile::Cs2),
        "steam" => Some(Profile::Steam),
        "untrusted" => Some(Profile::Untrusted),
        _ => None,
    }
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => crate::paths::home_dir().join(rest),
        None => Path::new(path).to_path_buf(),
    }
}

/// Edit distance, for "did you mean" hints.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let subst = prev[j] + usize::from(ca != *cb);
            cur.push(subst.min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(name: &str) -> Paths {
        let root = std::env::temp_dir().join(format!("kadeh-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Paths::at(root)
    }

    fn write_file(paths: &Paths, text: &str) {
        std::fs::create_dir_all(paths.root()).unwrap();
        std::fs::write(paths.config_file(), text).unwrap();
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn default_template_matches_the_built_in_defaults() {
        let parsed = parse_config(&default_toml(None)).expect("template parses");
        assert_eq!(parsed, Config::default());
        let carried = parse_config(&default_toml(Some("wine-devel-1"))).unwrap();
        assert_eq!(carried.default_runtime.as_deref(), Some("wine-devel-1"));
    }

    #[test]
    fn registry_lists_every_default_key() {
        let table = toml::Table::try_from(Config::default()).unwrap();
        let mut leaves = Vec::new();
        collect_leaves("", &toml::Value::Table(table), &mut leaves);
        for leaf in &leaves {
            assert!(KEYS.iter().any(|k| k.key == leaf), "{leaf} is missing from KEYS");
        }
        for info in KEYS {
            if info.key != "default_runtime" {
                assert!(leaves.iter().any(|l| l == info.key), "{} is not a Config field", info.key);
            }
        }
    }

    fn collect_leaves(prefix: &str, value: &toml::Value, out: &mut Vec<String>) {
        match value {
            toml::Value::Table(t) => {
                for (k, v) in t {
                    let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                    if key == "profiles" {
                        continue;
                    }
                    collect_leaves(&key, v, out);
                }
            }
            _ => out.push(prefix.to_string()),
        }
    }

    #[test]
    fn unknown_keys_are_errors_that_name_the_key() {
        let err = parse_config("[memory]\nwarn_free_pct = 30\n").unwrap_err();
        assert!(err.contains("warn_free_pct"), "{err}");
        let err = parse_config("[memroy]\nwarn_free_percent = 30\n").unwrap_err();
        assert!(err.contains("memroy"), "{err}");
        let err = parse_config("bogus = 1\n").unwrap_err();
        assert!(err.contains("bogus"), "{err}");
    }

    #[test]
    fn typed_values_are_checked_while_parsing() {
        assert!(parse_config("[memory]\nwarn_free_percent = \"high\"\n").is_err());
        assert!(parse_config("[memory]\nsample_interval_secs = -1\n").is_err());
        assert!(parse_config("[mcp]\naddr = \"not an address\"\n").is_err());
    }

    #[test]
    fn cross_key_rules_are_checked() {
        let err = parse_config("[memory]\nwarn_free_percent = 10\ncritical_free_percent = 12\n").unwrap_err();
        assert!(err.contains("critical_free_percent"), "{err}");
        assert!(parse_config("[service]\nlog_level = \"loud\"\n").unwrap_err().contains("loud"));
        assert!(parse_config("[sandbox]\nextra_read = [\"relative/path\"]\n").unwrap_err().contains("relative/path"));
        assert!(parse_config("[profiles.nope]\nnetwork = true\n").unwrap_err().contains("nope"));
        assert!(parse_config("[profiles.cs2]\nnetwrk = true\n").unwrap_err().contains("netwrk"));
        assert!(parse_config("[profiles.cs2]\nnetwork = \"yes\"\n").is_err());
    }

    #[test]
    fn dotted_get_and_set_round_trip() {
        let paths = temp_paths("set");
        set_in_file(&paths, "memory.warn_free_percent", "30").unwrap();
        set_in_file(&paths, "sandbox.extra_read", "/Volumes/Games, /opt/x").unwrap();
        set_in_file(&paths, "mcp.enabled", "off").unwrap();
        let cfg = Config::read_file(&paths).unwrap();
        assert_eq!(cfg.memory.warn_free_percent, 30);
        assert_eq!(cfg.sandbox.extra_read, vec![PathBuf::from("/Volumes/Games"), PathBuf::from("/opt/x")]);
        assert!(!cfg.mcp.enabled);
        assert_eq!(value_of(&cfg, "memory.warn_free_percent").unwrap().as_deref(), Some("30"));
        assert_eq!(value_of(&cfg, "mcp.addr").unwrap().as_deref(), Some("127.0.0.1:7457"));
        assert_eq!(value_of(&cfg, "default_runtime").unwrap(), None);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn set_rejects_bad_values_and_keeps_the_file() {
        let paths = temp_paths("reject");
        write_file(&paths, "# keep me\n[memory]\nwarn_free_percent = 25\n");
        let before = std::fs::read_to_string(paths.config_file()).unwrap();
        assert!(set_in_file(&paths, "memory.warn_free_percent", "lots").is_err());
        assert!(set_in_file(&paths, "memory.warn_free_percent", "5").is_err(), "below critical");
        assert!(set_in_file(&paths, "processes.ring_lines", "0").is_err());
        assert_eq!(std::fs::read_to_string(paths.config_file()).unwrap(), before);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn unknown_key_in_set_gets_a_suggestion() {
        let paths = temp_paths("typo");
        let err = set_in_file(&paths, "memroy.warn_free_percent", "30").unwrap_err().to_string();
        assert!(err.contains("memroy.warn_free_percent"), "{err}");
        assert!(err.contains("memory.warn_free_percent"), "{err}");
        let err = set_in_file(&paths, "profiles.cs2.network", "true").unwrap_err().to_string();
        assert!(err.contains("profiles"), "{err}");
    }

    #[test]
    fn set_keeps_comments_and_unset_removes_only_the_key() {
        let paths = temp_paths("comments");
        write_file(
            &paths,
            "# my header\ndefault_runtime = \"wine-a\" # keep this comment\n\n[memory]\n# warn comment\nwarn_free_percent = 25\n",
        );
        set_in_file(&paths, "memory.warn_free_percent", "40").unwrap();
        set_in_file(&paths, "mcp.enabled", "false").unwrap();
        let text = std::fs::read_to_string(paths.config_file()).unwrap();
        assert!(text.contains("# my header"), "{text}");
        assert!(text.contains("# keep this comment"), "{text}");
        assert!(text.contains("# warn comment"), "{text}");
        assert!(text.contains("warn_free_percent = 40"), "{text}");
        assert!(text.contains("[mcp]"), "{text}");
        unset_in_file(&paths, "memory.warn_free_percent").unwrap();
        let cfg = Config::read_file(&paths).unwrap();
        assert_eq!(cfg.memory.warn_free_percent, 25);
        assert_eq!(cfg.default_runtime.as_deref(), Some("wine-a"));
        assert!(!cfg.mcp.enabled);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn empty_value_clears_an_optional_string() {
        let paths = temp_paths("optstr");
        write_file(&paths, "default_runtime = \"wine-a\"\n");
        set_in_file(&paths, "default_runtime", "").unwrap();
        assert_eq!(Config::read_file(&paths).unwrap().default_runtime, None);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn precedence_is_env_then_file_then_default() {
        let paths = temp_paths("precedence");
        write_file(&paths, "[memory]\nwarn_free_percent = 30\n[service]\nlog_level = \"debug\"\n");
        // Default: nothing set.
        let fresh = temp_paths("precedence-default");
        assert_eq!(Config::load_with_env(&fresh, no_env).unwrap().memory.warn_free_percent, 25);
        // File beats default.
        assert_eq!(Config::load_with_env(&paths, no_env).unwrap().memory.warn_free_percent, 30);
        // Env beats file.
        let env = |name: &str| match name {
            "KADEH_MEMORY_WARN_FREE_PERCENT" => Some("45".to_string()),
            "KADEH_LOG" => Some("warn".to_string()),
            _ => None,
        };
        let cfg = Config::load_with_env(&paths, env).unwrap();
        assert_eq!(cfg.memory.warn_free_percent, 45);
        assert_eq!(cfg.service.log_level, "warn");
        // A bad env value is an error that names the variable.
        let bad = |name: &str| (name == "KADEH_MEMORY_WARN_FREE_PERCENT").then(|| "loud".to_string());
        let err = Config::load_with_env(&paths, bad).unwrap_err().to_string();
        assert!(err.contains("KADEH_MEMORY_WARN_FREE_PERCENT"), "{err}");
        // Sources report where each value came from.
        assert_eq!(env_name("service.log_level"), "KADEH_LOG");
        assert_eq!(env_name("runtime.gptk_app"), "KADEH_RUNTIME_GPTK_APP");
        let _ = std::fs::remove_dir_all(paths.root());
        let _ = std::fs::remove_dir_all(fresh.root());
    }

    #[test]
    fn old_file_with_only_default_runtime_still_works() {
        let paths = temp_paths("migrate");
        write_file(&paths, "default_runtime = \"wine-devel-11.23-d3dmetal\"\n");
        let cfg = Config::load_with_env(&paths, no_env).unwrap();
        assert_eq!(cfg.default_runtime.as_deref(), Some("wine-devel-11.23-d3dmetal"));
        assert_eq!(cfg.memory, MemoryConfig::default());
        set_in_file(&paths, "memory.sample_interval_secs", "7").unwrap();
        let text = std::fs::read_to_string(paths.config_file()).unwrap();
        assert!(text.starts_with("default_runtime = \"wine-devel-11.23-d3dmetal\""), "{text}");
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn init_refuses_to_overwrite_unless_forced_and_keeps_default_runtime() {
        let paths = temp_paths("init");
        write_file(&paths, "default_runtime = \"wine-x\"\n");
        assert!(init(&paths, false).is_err());
        init(&paths, true).unwrap();
        let cfg = Config::read_file(&paths).unwrap();
        assert_eq!(cfg.default_runtime.as_deref(), Some("wine-x"));
        assert!(std::fs::read_to_string(paths.config_file()).unwrap().contains("# kadeh configuration."));
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn profile_overrides_apply_to_the_built_in_profile() {
        let paths = temp_paths("profiles");
        write_file(&paths, "[profiles.cs2]\nmemory_policy = \"warn\"\nkill_first = []\n");
        let cfg = Config::read_file(&paths).unwrap();
        let cs2 = cfg.profile_config(Profile::Cs2).unwrap();
        assert_eq!(cs2.memory_policy, kadeh_proto::MemoryPolicy::Warn);
        assert!(cs2.kill_first.is_empty());
        assert!(cs2.avx, "untouched fields keep the built-in value");
        assert_eq!(Config::default().profile_config(Profile::Cs2).unwrap(), bottle::profile_config(Profile::Cs2));
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn sources_tell_file_from_default() {
        let paths = temp_paths("sources");
        write_file(&paths, "[memory]\nwarn_free_percent = 30\n");
        let sources = sources(&paths).unwrap();
        let warn = sources.iter().find(|(k, _)| k.key == "memory.warn_free_percent").unwrap();
        assert_eq!(warn.1, Source::File);
        let crit = sources.iter().find(|(k, _)| k.key == "memory.critical_free_percent").unwrap();
        assert_eq!(crit.1, Source::Default);
        let _ = std::fs::remove_dir_all(paths.root());
    }

    #[test]
    fn mcp_token_file_defaults_under_the_root() {
        let paths = Paths::at("/Users/example/kadeh-root");
        assert_eq!(Config::default().mcp_token_file(&paths), PathBuf::from("/Users/example/kadeh-root/run/mcp.token"));
        let mut cfg = Config::default();
        cfg.mcp.token_file = "/opt/kadeh/token".into();
        assert_eq!(cfg.mcp_token_file(&paths), PathBuf::from("/opt/kadeh/token"));
    }

    #[test]
    fn pressure_follows_the_configured_thresholds() {
        let mut m = MemoryConfig::default();
        assert_eq!(m.pressure_for(60), MemoryPressure::Normal);
        assert_eq!(m.pressure_for(24), MemoryPressure::Warn);
        assert_eq!(m.pressure_for(11), MemoryPressure::Critical);
        m.warn_free_percent = 50;
        m.critical_free_percent = 30;
        assert_eq!(m.pressure_for(40), MemoryPressure::Warn);
        assert_eq!(m.pressure_for(29), MemoryPressure::Critical);
    }

    #[test]
    fn distance_finds_typos() {
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("memroy.warn", "memory.warn"), 2);
    }
}
