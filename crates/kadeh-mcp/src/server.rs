//! The MCP tools. Each tool maps to one `kadeh_proto::Request` sent through the backend.
//! Results are JSON text (the `Reply` as `{"type": ..., "data": ...}`). Errors from the
//! service are tool errors (`isError: true`) with the message and the hint.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use kadeh_proto::{
    ApiError, Backend, DebugOptions, DebugPreset, ErrorCode, Event, KillTarget, LogStreamSel, Profile, Reply, Request,
    RuntimeSource, WineChannel, WinServiceAction, WinServiceKind, WinServiceSpec, WinServiceStart,
};
use regex::Regex;
use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::sync::mpsc;

/// Longest tool result text returned, in bytes. Longer output is cut with a note.
const MAX_RESULT_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct KadehServer {
    backend: Arc<dyn Backend>,
    tool_router: ToolRouter<Self>,
}

impl KadehServer {
    pub fn new(backend: Arc<dyn Backend>) -> Self {
        Self { backend, tool_router: Self::tool_router() }
    }

    async fn send(&self, request: Request) -> CallToolResult {
        match self.backend.call(request, None).await {
            Ok(reply) => ok_json(&reply),
            Err(e) => api_error(&e),
        }
    }
}

// ---------------------------------------------------------------------------
// Parameter types
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RuntimeInstallParams {
    /// Where to get the runtime from: `gcenx` (default, download), `archive` (local .tar.xz) or `directory`.
    #[serde(default)]
    pub source: Option<String>,
    /// For `gcenx`: `devel` (default) or `staging`.
    #[serde(default)]
    pub channel: Option<String>,
    /// For `gcenx`: release version, e.g. `11.23`. Default: latest.
    #[serde(default)]
    pub version: Option<String>,
    /// For `archive` and `directory`: the host path.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NameParams {
    /// Name of the runtime or bottle.
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GptkImportParams {
    /// Runtime to clone. Default: the default runtime.
    #[serde(default)]
    pub base: Option<String>,
    /// Path to the Game Porting Toolkit app. Default: the standard location.
    #[serde(default)]
    pub gptk_app: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BottleCreateParams {
    /// New bottle name.
    pub name: String,
    /// Profile: `default`, `game`, `steam` or `untrusted`.
    #[serde(default)]
    pub profile: Option<String>,
    /// Runtime to clone the template from. Default: the default runtime.
    #[serde(default)]
    pub runtime: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BottleSetParams {
    /// Bottle name.
    pub name: String,
    /// Settings to change, as key to value. Keys: graphics (wined3d|d3dmetal|dxvk), network, sandbox,
    /// avx, retina, debug (preset), runtime, profile, memory_limit_mb, memory_policy (warn|kill_helpers),
    /// kill_first (comma-separated exe names), restart (never|on_failure), keep_alive, env.NAME, dll.NAME.
    /// Booleans are `true` or `false`.
    pub settings: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BottleKeepAliveParams {
    /// Bottle name.
    pub name: String,
    /// Keep wineserver and auto-start services running between runs.
    pub enabled: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BottleRemoveParams {
    /// Bottle name.
    pub name: String,
    /// Must be `true`. Deleting a bottle removes its prefix for good.
    pub confirm: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RunParams {
    /// Bottle name.
    pub bottle: String,
    /// Program: a Windows path (`C:\\...`), a Wine builtin (`winecfg`, `regedit`, `cmd`) or a host path.
    pub program: String,
    /// Command-line arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// WINEDEBUG preset: `off`, `errors`, `crash`, `graphics`, `input`, `sync` or `full`.
    #[serde(default)]
    pub debug: Option<String>,
    /// Raw WINEDEBUG value, e.g. `+seh,+loaddll`. Overrides `debug`.
    #[serde(default)]
    pub winedebug: Option<String>,
    /// Show the Metal performance HUD.
    #[serde(default)]
    pub metal_hud: bool,
    /// Collect sandbox denials while it runs.
    #[serde(default)]
    pub sandbox_trace: bool,
    /// Run without the Seatbelt sandbox.
    #[serde(default)]
    pub no_sandbox: bool,
    /// Extra environment for this run, key to value.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Only return what would run, without starting it.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProcessIdParams {
    /// Process id, from `run` or `process_list`.
    pub id: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct KillParams {
    /// Kill this process. Give exactly one of `id`, `bottle` or `all`.
    #[serde(default)]
    pub id: Option<u64>,
    /// Kill every process in this bottle.
    #[serde(default)]
    pub bottle: Option<String>,
    /// Kill every process of every bottle.
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LogsParams {
    /// Process id.
    pub id: u64,
    /// Only the last N lines. Default 200, at most 1000.
    #[serde(default)]
    pub tail: Option<usize>,
    /// Only lines matching this regular expression.
    #[serde(default)]
    pub grep: Option<String>,
    /// `out`, `err` or `both` (default).
    #[serde(default)]
    pub stream: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SandboxParams {
    /// Only denials of this process.
    #[serde(default)]
    pub id: Option<u64>,
    /// Only denials in this bottle.
    #[serde(default)]
    pub bottle: Option<String>,
    /// At most this many (default 100).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PlanParams {
    /// Bottle name.
    pub bottle: String,
    /// Program, as for `run`.
    pub program: String,
    /// Command-line arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// WINEDEBUG preset, as for `run`.
    #[serde(default)]
    pub debug: Option<String>,
    /// Run without the Seatbelt sandbox.
    #[serde(default)]
    pub no_sandbox: bool,
    /// Extra environment, key to value.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WaitForLogParams {
    /// Process id.
    pub id: u64,
    /// Regular expression to wait for, matched against each log line.
    pub pattern: String,
    /// Seconds to wait. Default 30, at most 300.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WinServiceListParams {
    /// Bottle name.
    pub bottle: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WinServiceInstallParams {
    /// Bottle name.
    pub bottle: String,
    /// Service name, no spaces.
    pub name: String,
    /// Windows path of the exe or driver inside the bottle, e.g. `C:\\svc\\svc.exe`.
    pub binary: String,
    /// `own` (default), `share` or `driver`.
    #[serde(default)]
    pub kind: Option<String>,
    /// `auto` (default), `demand` or `disabled`.
    #[serde(default)]
    pub start: Option<String>,
    /// Display name.
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WinServiceControlParams {
    /// Bottle name.
    pub bottle: String,
    /// Service name.
    pub name: String,
    /// `start`, `stop`, `restart` or `delete`.
    pub action: String,
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

#[tool_router]
impl KadehServer {
    #[tool(description = "Check the host (macOS version, Rosetta, runtimes, D3DMetal, sandbox). Run this first when something does not start.")]
    async fn doctor(&self) -> CallToolResult {
        self.send(Request::Doctor).await
    }

    #[tool(description = "List the Wine runtimes installed under kadeh, with their Wine version and whether they have D3DMetal.")]
    async fn runtime_list(&self) -> CallToolResult {
        self.send(Request::RuntimeList).await
    }

    #[tool(description = "Install a Wine runtime: download a Gcenx build (default), or use a local archive or directory. Slow (minutes).")]
    async fn runtime_install(&self, Parameters(p): Parameters<RuntimeInstallParams>) -> CallToolResult {
        match runtime_source(&p) {
            Ok(source) => self.send(Request::RuntimeInstall { source }).await,
            Err(e) => api_error(&e),
        }
    }

    #[tool(description = "Make a runtime the default for new bottles.")]
    async fn runtime_use(&self, Parameters(p): Parameters<NameParams>) -> CallToolResult {
        self.send(Request::RuntimeUse { name: p.name }).await
    }

    #[tool(description = "Create a runtime with Apple's D3DMetal by cloning a base runtime and copying D3DMetal from the Game Porting Toolkit app.")]
    async fn gptk_import(&self, Parameters(p): Parameters<GptkImportParams>) -> CallToolResult {
        let base = match p.base {
            Some(base) => base,
            None => match self.default_runtime().await {
                Ok(name) => name,
                Err(e) => return api_error(&e),
            },
        };
        let gptk_app = p.gptk_app.map(Into::into);
        self.send(Request::GptkImport { base, gptk_app }).await
    }

    #[tool(description = "List bottles (sandboxed Wine prefixes) with their configuration and running process ids.")]
    async fn bottle_list(&self) -> CallToolResult {
        self.send(Request::BottleList).await
    }

    #[tool(description = "Create a bottle from a runtime's clean template prefix. Pick a profile: game for games tuned for low latency, steam for the Steam client, untrusted for unknown executables.")]
    async fn bottle_create(&self, Parameters(p): Parameters<BottleCreateParams>) -> CallToolResult {
        let profile = match p.profile.as_deref().map(parse_profile).transpose() {
            Ok(profile) => profile,
            Err(e) => return api_error(&e),
        };
        self.send(Request::BottleCreate { name: p.name, profile, runtime: p.runtime }).await
    }

    #[tool(description = "Show one bottle's full configuration.")]
    async fn bottle_info(&self, Parameters(p): Parameters<NameParams>) -> CallToolResult {
        self.send(Request::BottleInfo { name: p.name }).await
    }

    #[tool(description = "Change bottle settings (several keys at once). Returns the bottle's configuration after the change.")]
    async fn bottle_set(&self, Parameters(p): Parameters<BottleSetParams>) -> CallToolResult {
        let mut last = None;
        for (key, value) in p.settings {
            let request = Request::BottleSet { name: p.name.clone(), key: key.clone(), value };
            match self.backend.call(request, None).await {
                Ok(reply) => last = Some(reply),
                Err(e) => return api_error(&e),
            }
        }
        match last {
            Some(reply) => ok_json(&reply),
            None => tool_text("no settings given"),
        }
    }

    #[tool(description = "Re-clone a bottle's prefix from the runtime template. Keeps bottle.toml and the bottle name.")]
    async fn bottle_reset(&self, Parameters(p): Parameters<NameParams>) -> CallToolResult {
        self.send(Request::BottleReset { name: p.name }).await
    }

    #[tool(description = "Delete a bottle and its prefix. Irreversible: needs confirm=true.")]
    async fn bottle_remove(&self, Parameters(p): Parameters<BottleRemoveParams>) -> CallToolResult {
        if !p.confirm {
            return tool_text("not deleted: set confirm=true to delete the bottle and its prefix");
        }
        self.send(Request::BottleRemove { name: p.name }).await
    }

    #[tool(description = "Keep a bottle's wineserver and auto-start Windows services running between runs (true) or let them exit (false).")]
    async fn bottle_keepalive(&self, Parameters(p): Parameters<BottleKeepAliveParams>) -> CallToolResult {
        self.send(Request::BottleKeepAlive { bottle: p.name, enabled: p.enabled }).await
    }

    #[tool(description = "Start a program in a bottle. Returns at once with the process record (id, pid, state, session_dir). It never waits for the program: use logs, wait_for_log and process_info to follow it. With dry_run=true it returns the plan instead.")]
    async fn run(&self, Parameters(p): Parameters<RunParams>) -> CallToolResult {
        let debug = match debug_options(p.debug.as_deref(), p.winedebug, p.metal_hud, p.sandbox_trace, p.no_sandbox, p.env) {
            Ok(d) => d,
            Err(e) => return api_error(&e),
        };
        self.send(Request::Run { bottle: p.bottle, program: p.program, args: p.args, debug, dry_run: p.dry_run }).await
    }

    #[tool(description = "Show what `run` would execute (command, env, cwd, sandbox profile) without starting anything.")]
    async fn plan(&self, Parameters(p): Parameters<PlanParams>) -> CallToolResult {
        let debug = match debug_options(p.debug.as_deref(), None, false, false, p.no_sandbox, p.env) {
            Ok(d) => d,
            Err(e) => return api_error(&e),
        };
        self.send(Request::Run { bottle: p.bottle, program: p.program, args: p.args, debug, dry_run: true }).await
    }

    #[tool(description = "List processes started by kadeh (running ones by default) with state, pid and RSS.")]
    async fn process_list(&self) -> CallToolResult {
        self.send(Request::ProcessList).await
    }

    #[tool(description = "Details of one process: state, exit code, children, restarts, session directory with logs.")]
    async fn process_info(&self, Parameters(p): Parameters<ProcessIdParams>) -> CallToolResult {
        self.send(Request::ProcessInfo { id: p.id }).await
    }

    #[tool(description = "Stop processes: one by id, every process of a bottle, or all of them.")]
    async fn kill(&self, Parameters(p): Parameters<KillParams>) -> CallToolResult {
        let target = match (p.id, p.bottle, p.all) {
            (Some(id), _, _) => KillTarget::Process(id),
            (None, Some(bottle), _) => KillTarget::Bottle(bottle),
            (None, None, true) => KillTarget::All,
            (None, None, false) => {
                return tool_text("nothing killed: give id, bottle or all=true");
            }
        };
        self.send(Request::Kill { target }).await
    }

    #[tool(description = "Recent log lines of a process (stdout, stderr or both), optionally filtered by a regular expression. Output is capped.")]
    async fn logs(&self, Parameters(p): Parameters<LogsParams>) -> CallToolResult {
        let stream = match p.stream.as_deref() {
            None | Some("both") => LogStreamSel::Both,
            Some("out") => LogStreamSel::Stdout,
            Some("err") => LogStreamSel::Stderr,
            Some(other) => return tool_text(format!("unknown stream `{other}`: use out, err or both")),
        };
        let tail = Some(p.tail.unwrap_or(200).min(1000));
        self.send(Request::Logs { id: p.id, stream, tail, grep: p.grep, follow: false }).await
    }

    #[tool(description = "Wait until a log line of a process matches a regular expression, or the timeout passes. Use it to detect a game's ready message (for example a Steam login prompt). Returns the matching line, or a reason when none matched.")]
    async fn wait_for_log(&self, Parameters(p): Parameters<WaitForLogParams>) -> CallToolResult {
        let re = match Regex::new(&p.pattern) {
            Ok(re) => re,
            Err(e) => return tool_text(format!("invalid regular expression: {e}")),
        };
        let timeout = Duration::from_secs(p.timeout_secs.unwrap_or(30).clamp(1, 300));
        let (tx, mut rx) = mpsc::channel::<Event>(256);
        let backend = self.backend.clone();
        let request = Request::Logs { id: p.id, stream: LogStreamSel::Both, tail: None, grep: None, follow: true };
        let stream = tokio::spawn(async move { backend.stream(request, tx).await });

        let waited = tokio::time::timeout(timeout, async {
            while let Some(event) = rx.recv().await {
                if let Event::Log { line, .. } = event
                    && re.is_match(&line.line)
                {
                    return Some(line.line);
                }
            }
            None
        })
        .await;
        stream.abort();
        let body = match waited {
            Ok(Some(line)) => serde_json::json!({ "matched": true, "line": line }),
            Ok(None) => serde_json::json!({ "matched": false, "reason": "the process ended without a matching line" }),
            Err(_) => serde_json::json!({ "matched": false, "reason": "timeout" }),
        };
        tool_text(body.to_string())
    }

    #[tool(description = "Find known failure patterns in a process's logs (missing DLLs, sandbox denials, crashes, Steam login problems) with suggestions.")]
    async fn diagnose(&self, Parameters(p): Parameters<ProcessIdParams>) -> CallToolResult {
        self.send(Request::Diagnose { id: p.id }).await
    }

    #[tool(description = "Write a debug bundle for a process (logs, env, command, sandbox profile, violations, bottle config, doctor report). Returns its directory path.")]
    async fn debug_bundle(&self, Parameters(p): Parameters<ProcessIdParams>) -> CallToolResult {
        self.send(Request::DebugBundle { id: p.id }).await
    }

    #[tool(description = "Sandbox denials (operations the Seatbelt sandbox blocked), for a process, a bottle or all. Use them when a game fails to read a file or connect.")]
    async fn sandbox_violations(&self, Parameters(p): Parameters<SandboxParams>) -> CallToolResult {
        self.send(Request::SandboxViolations { id: p.id, bottle: p.bottle, limit: Some(p.limit.unwrap_or(100)) }).await
    }

    #[tool(description = "System memory: free percent, pressure, swap, and the biggest managed processes.")]
    async fn memory(&self) -> CallToolResult {
        self.send(Request::Memory).await
    }

    #[tool(description = "Status of the kadeh service: version, pid, socket, log file, MCP URL and running processes.")]
    async fn service_status(&self) -> CallToolResult {
        self.send(Request::Status).await
    }

    #[tool(description = "List the Windows services registered in a bottle with their state.")]
    async fn win_service_list(&self, Parameters(p): Parameters<WinServiceListParams>) -> CallToolResult {
        self.send(Request::WinServiceList { bottle: p.bottle }).await
    }

    #[tool(description = "Register a Windows service (or a user-mode driver) in a bottle.")]
    async fn win_service_install(&self, Parameters(p): Parameters<WinServiceInstallParams>) -> CallToolResult {
        let kind = match p.kind.as_deref().unwrap_or("own") {
            "own" => WinServiceKind::Own,
            "share" => WinServiceKind::Share,
            "driver" => WinServiceKind::Driver,
            other => return tool_text(format!("unknown kind `{other}`: use own, share or driver")),
        };
        let start = match p.start.as_deref().unwrap_or("auto") {
            "auto" => WinServiceStart::Auto,
            "demand" => WinServiceStart::Demand,
            "disabled" => WinServiceStart::Disabled,
            other => return tool_text(format!("unknown start `{other}`: use auto, demand or disabled")),
        };
        let spec = WinServiceSpec { name: p.name, display_name: p.display_name, binary: p.binary, kind, start };
        self.send(Request::WinServiceInstall { bottle: p.bottle, spec }).await
    }

    #[tool(description = "Start, stop, restart or delete a Windows service in a bottle.")]
    async fn win_service_control(&self, Parameters(p): Parameters<WinServiceControlParams>) -> CallToolResult {
        let action = match p.action.as_str() {
            "start" => WinServiceAction::Start,
            "stop" => WinServiceAction::Stop,
            "restart" => WinServiceAction::Restart,
            "delete" => WinServiceAction::Delete,
            other => return tool_text(format!("unknown action `{other}`: use start, stop, restart or delete")),
        };
        self.send(Request::WinServiceControl { bottle: p.bottle, name: p.name, action }).await
    }
}

impl KadehServer {
    /// The default runtime's name, from the runtime list.
    async fn default_runtime(&self) -> Result<String, ApiError> {
        match self.backend.call(Request::RuntimeList, None).await? {
            Reply::Runtimes(list) => list
                .into_iter()
                .find(|r| r.is_default)
                .map(|r| r.name)
                .ok_or_else(|| {
                    ApiError::new(ErrorCode::InvalidArgument, "no default runtime is set")
                        .with_hint("pass `base` with the runtime name")
                }),
            other => Err(ApiError::internal(format!("unexpected reply: {other:?}"))),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for KadehServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("kadeh", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

const INSTRUCTIONS: &str = "kadeh runs Windows programs and games on macOS with Wine in sandboxed bottles. \
Typical flow: doctor, then bottle_create with a profile, then run, then logs or wait_for_log to watch it, \
and diagnose or sandbox_violations when it fails. run never blocks on the program.";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A successful result: the reply as JSON text.
fn ok_json(reply: &Reply) -> CallToolResult {
    let text = serde_json::to_string(reply).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
    tool_text(text)
}

/// Plain text result.
fn tool_text(text: impl Into<String>) -> CallToolResult {
    let mut text: String = text.into();
    if text.len() > MAX_RESULT_BYTES {
        let mut cut = MAX_RESULT_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n[output truncated; ask for fewer lines with tail or grep]");
    }
    CallToolResult::success(vec![ContentBlock::text(text)])
}

/// A service error as a tool error: the message, then the hint.
fn api_error(e: &ApiError) -> CallToolResult {
    let mut text = format!("{:?}: {}", e.code, e.message);
    if let Some(hint) = &e.hint {
        text.push_str(&format!("\nhint: {hint}"));
    }
    CallToolResult::error(vec![ContentBlock::text(text)])
}

fn parse_profile(s: &str) -> Result<Profile, ApiError> {
    match s {
        "default" => Ok(Profile::Default),
        // `cs2` is the old name of `game`.
        "game" | "cs2" => Ok(Profile::Game),
        "steam" => Ok(Profile::Steam),
        "untrusted" => Ok(Profile::Untrusted),
        other => Err(ApiError::new(ErrorCode::InvalidArgument, format!("unknown profile `{other}`"))
            .with_hint("use default, game, steam or untrusted")),
    }
}

fn parse_preset(s: &str) -> Result<DebugPreset, ApiError> {
    match s {
        "off" => Ok(DebugPreset::Off),
        "errors" => Ok(DebugPreset::Errors),
        "crash" => Ok(DebugPreset::Crash),
        "graphics" => Ok(DebugPreset::Graphics),
        "input" => Ok(DebugPreset::Input),
        "sync" => Ok(DebugPreset::Sync),
        "full" => Ok(DebugPreset::Full),
        other => Err(ApiError::new(ErrorCode::InvalidArgument, format!("unknown debug preset `{other}`"))
            .with_hint("use off, errors, crash, graphics, input, sync or full")),
    }
}

fn debug_options(
    preset: Option<&str>,
    winedebug: Option<String>,
    metal_hud: bool,
    sandbox_trace: bool,
    no_sandbox: bool,
    env: BTreeMap<String, String>,
) -> Result<DebugOptions, ApiError> {
    let preset = preset.map(parse_preset).transpose()?;
    Ok(DebugOptions { preset, winedebug, metal_hud, sandbox_trace, no_sandbox, env })
}

fn runtime_source(p: &RuntimeInstallParams) -> Result<RuntimeSource, ApiError> {
    let path = || p.path.clone().map(Into::into);
    match p.source.as_deref().unwrap_or("gcenx") {
        "gcenx" => {
            let channel = match p.channel.as_deref().unwrap_or("devel") {
                "devel" => WineChannel::Devel,
                "staging" => WineChannel::Staging,
                other => {
                    return Err(ApiError::new(ErrorCode::InvalidArgument, format!("unknown channel `{other}`"))
                        .with_hint("use devel or staging"));
                }
            };
            Ok(RuntimeSource::Gcenx { channel, version: p.version.clone() })
        }
        "archive" => match path() {
            Some(path) => Ok(RuntimeSource::Archive { path }),
            None => Err(ApiError::new(ErrorCode::InvalidArgument, "`path` is required for an archive")),
        },
        "directory" => match path() {
            Some(path) => Ok(RuntimeSource::Directory { path, name: None }),
            None => Err(ApiError::new(ErrorCode::InvalidArgument, "`path` is required for a directory")),
        },
        other => Err(ApiError::new(ErrorCode::InvalidArgument, format!("unknown source `{other}`"))
            .with_hint("use gcenx, archive or directory")),
    }
}
