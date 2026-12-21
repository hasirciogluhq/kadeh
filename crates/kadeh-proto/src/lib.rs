//! Wire protocol between `kadeh` clients (CLI, MCP) and the `kadeh service` daemon.
//!
//! Transport: a Unix domain socket (see `kadeh_core::paths::Paths::socket`).
//! Framing: one JSON object per line (newline-delimited JSON), UTF-8.
//!
//! Client → service: [`ClientFrame`]. Service → client: [`ServerFrame`].
//! A plain request gets exactly one `ServerFrame::Reply` with the same `id`.
//! A streaming request (`Logs { follow: true }`, `Events`) gets zero or more
//! `ServerFrame::Event` frames with the same `id`, then one `ServerFrame::End`.
//!
//! This crate is the contract between crates. Change it only on purpose, and keep it
//! backwards compatible within one `PROTOCOL_VERSION`.

pub mod backend;
pub mod client;

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use backend::Backend;
pub use client::Client;

pub const PROTOCOL_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientFrame {
    pub id: u64,
    pub request: Request,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ServerFrame {
    Reply { id: u64, result: Result<Reply, ApiError> },
    Event { id: u64, event: Event },
    End { id: u64 },
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Request {
    /// Health check. Reply: `Reply::Pong`.
    Ping,
    /// Stop the service gracefully (kills managed processes first). Reply: `Reply::Ok`.
    Shutdown,
    /// Environment checks. Reply: `Reply::Doctor`.
    Doctor,

    /// Reply: `Reply::Runtimes`.
    RuntimeList,
    /// Download or unpack a Wine runtime. Reply: `Reply::Runtime`.
    RuntimeInstall { source: RuntimeSource },
    /// Reply: `Reply::Ok`.
    RuntimeRemove { name: String },
    /// Make `name` the default runtime for new bottles. Reply: `Reply::Ok`.
    RuntimeUse { name: String },
    /// Clone runtime `base` into `<base>-d3dmetal` with Apple's D3DMetal from the Game
    /// Porting Toolkit app. Reply: `Reply::Runtime`.
    GptkImport { base: String, gptk_app: Option<PathBuf> },

    /// Reply: `Reply::Bottles`.
    BottleList,
    /// Create a bottle by cloning the runtime's template prefix. Reply: `Reply::Bottle`.
    BottleCreate { name: String, profile: Option<Profile>, runtime: Option<String> },
    /// Reply: `Reply::Ok`.
    BottleRemove { name: String },
    /// Reply: `Reply::Bottle`.
    BottleInfo { name: String },
    /// Set one config key (see `BottleConfig`), e.g. `graphics=d3dmetal`, `network=false`,
    /// `env.FOO=bar`. Reply: `Reply::Bottle`.
    BottleSet { name: String, key: String, value: String },
    /// Re-clone the prefix from the template, keeping `bottle.toml`. Reply: `Reply::Bottle`.
    BottleReset { name: String },

    /// Start a program in a bottle. `program` is a Windows path (`C:\...`), a Wine builtin
    /// (`winecfg`, `regedit`, `cmd`), or a host path that is copied into the bottle first.
    /// Reply: `Reply::Process` (or `Reply::Plan` when `dry_run`).
    Run { bottle: String, program: String, args: Vec<String>, debug: DebugOptions, dry_run: bool },
    /// Reply: `Reply::Processes`.
    ProcessList,
    /// Reply: `Reply::Process`.
    ProcessInfo { id: ProcessId },
    /// Reply: `Reply::Ok`.
    Kill { target: KillTarget },

    /// Log lines of a process. With `follow`, streams `Event::Log` until the process ends or
    /// the client disconnects. Without `follow`, Reply: `Reply::Logs`.
    Logs { id: ProcessId, stream: LogStreamSel, tail: Option<usize>, grep: Option<String>, follow: bool },
    /// Stream service events (`Event::Process`, `Event::Log` of every process, `Event::Sandbox`)
    /// until the client disconnects.
    Events { bottle: Option<String> },
    /// Sandbox denials recorded for a process or bottle. Reply: `Reply::SandboxViolations`.
    SandboxViolations { id: Option<ProcessId>, bottle: Option<String>, limit: Option<usize> },
    /// Write a self-contained debug bundle (logs, env, command, sandbox profile, violations,
    /// bottle.toml, doctor report, crash reports) and return its path. Reply: `Reply::Bundle`.
    DebugBundle { id: ProcessId },
    /// Analyse a process's logs for known failure patterns. Reply: `Reply::Diagnosis`.
    Diagnose { id: ProcessId },
    /// Service status and its own log path. Reply: `Reply::Status`.
    Status,

    /// System memory and the biggest managed processes. Reply: `Reply::Memory`.
    Memory,

    /// Windows services in a bottle (`sc queryex`). Reply: `Reply::WinServices`.
    WinServiceList { bottle: String },
    /// Register a Windows service or user-mode-hosted driver (`sc create`). Reply: `Reply::Ok`.
    WinServiceInstall { bottle: String, spec: WinServiceSpec },
    /// Reply: `Reply::Ok`.
    WinServiceControl { bottle: String, name: String, action: WinServiceAction },
    /// Keep the bottle's wineserver, services.exe and auto-start services running in the
    /// background (`true`), or let them exit (`false`). Reply: `Reply::Ok`.
    BottleKeepAlive { bottle: String, enabled: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WinServiceSpec {
    pub name: String,
    pub display_name: Option<String>,
    /// Windows path of the service exe or `.sys`/`.dll` driver inside the bottle.
    pub binary: String,
    pub kind: WinServiceKind,
    pub start: WinServiceStart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WinServiceKind {
    /// Win32 service process (`type= own`).
    Own,
    /// Shared svchost-style service (`type= share`).
    Share,
    /// Driver hosted by Wine's winedevice.exe in user mode (`type= kernel`).
    Driver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WinServiceStart {
    Auto,
    Demand,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WinServiceAction {
    Start,
    Stop,
    Restart,
    Delete,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WinService {
    pub name: String,
    pub display_name: String,
    /// `RUNNING`, `STOPPED`, `START_PENDING`...
    pub state: String,
    pub kind: String,
    pub start: String,
    pub binary: Option<String>,
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuntimeSource {
    /// Latest (or the given) release from github.com/Gcenx/macOS_Wine_builds.
    Gcenx { channel: WineChannel, version: Option<String> },
    /// A local `.tar.xz` in the Gcenx layout.
    Archive { path: PathBuf },
    /// An existing Wine install dir that holds `bin/` and `lib/` (copied with clonefile).
    Directory { path: PathBuf, name: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WineChannel {
    Devel,
    Staging,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum KillTarget {
    Process(ProcessId),
    /// Every process in the bottle (`wineserver -k`).
    Bottle(String),
    All,
}

pub type ProcessId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogStreamSel {
    Stdout,
    Stderr,
    #[default]
    Both,
}

// ---------------------------------------------------------------------------
// Debugging options
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DebugOptions {
    /// A named WINEDEBUG preset. Ignored when `winedebug` is set.
    pub preset: Option<DebugPreset>,
    /// Raw WINEDEBUG value, e.g. `+seh,+loaddll,-fixme`.
    pub winedebug: Option<String>,
    /// Show the Metal performance HUD (MTL_HUD_ENABLED=1).
    pub metal_hud: bool,
    /// Collect sandbox denials from the macOS unified log while the process runs.
    pub sandbox_trace: bool,
    /// Run without the Seatbelt sandbox (for telling sandbox problems from Wine problems).
    pub no_sandbox: bool,
    /// Extra environment for this run only.
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DebugPreset {
    /// `-all`: fastest, for playing.
    Off,
    /// `err+all,fixme-all`: default.
    Errors,
    /// `+seh,+loaddll,+module`: crashes and DLL loading.
    Crash,
    /// `+d3d,+dxgi,+vulkan,+wgl`: graphics stack.
    Graphics,
    /// `+rawinput,+cursor,+event,+macdrv`: mouse and keyboard.
    Input,
    /// `+sync,+server`: hangs and deadlocks (very slow).
    Sync,
    /// `+all`: everything (extremely slow).
    Full,
}

// ---------------------------------------------------------------------------
// Replies
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Reply {
    Ok,
    Pong { version: String, protocol: u32, pid: u32 },
    Doctor(DoctorReport),
    Runtimes(Vec<RuntimeInfo>),
    Runtime(RuntimeInfo),
    Bottles(Vec<BottleInfo>),
    Bottle(BottleInfo),
    Process(ProcessInfo),
    Processes(Vec<ProcessInfo>),
    Plan(LaunchPlanView),
    Logs(Vec<LogLine>),
    SandboxViolations(Vec<SandboxViolation>),
    Bundle { path: PathBuf },
    Diagnosis(Diagnosis),
    Status(ServiceStatus),
    Memory(MemoryStatus),
    WinServices(Vec<WinService>),
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryStatus {
    pub total_bytes: u64,
    /// `kern.memorystatus_level`: percent of memory the kernel counts as available.
    pub free_percent: u32,
    pub pressure: MemoryPressure,
    pub swap_used_bytes: u64,
    /// Managed host processes, biggest RSS first.
    pub top: Vec<HostProcess>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPressure {
    Normal,
    Warn,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HostProcess {
    pub pid: u32,
    pub ppid: u32,
    /// Executable name; for Wine processes the Windows exe, e.g. `steamwebhelper.exe`.
    pub name: String,
    pub rss_bytes: u64,
    pub process_id: Option<ProcessId>,
    pub bottle: Option<String>,
}

/// What the service does when memory runs low or a bottle passes `memory_limit_mb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPolicy {
    /// Only log and emit `Event::Health`.
    Warn,
    /// Kill processes listed in `kill_first` (biggest first), never the main program.
    KillHelpers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RestartPolicy {
    Never,
    /// Restart when it exits with a non-zero code or a signal (max 3 times in 10 minutes).
    OnFailure,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HealthEvent {
    pub ts: DateTime<Utc>,
    pub kind: HealthKind,
    pub message: String,
    pub process_id: Option<ProcessId>,
    pub bottle: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthKind {
    MemoryPressure,
    MemoryLimit,
    KilledForMemory,
    Crash,
    Restarted,
    Hang,
    ServiceRecovered,
}

#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error, JsonSchema)]
#[error("{code:?}: {message}")]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    /// What the user can do about it.
    pub hint: Option<String>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), hint: None }
    }
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    pub fn internal(err: impl std::fmt::Display) -> Self {
        Self::new(ErrorCode::Internal, format!("{err:#}"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    AlreadyExists,
    InvalidArgument,
    Unavailable,
    Protocol,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DoctorReport {
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Check {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RuntimeInfo {
    pub name: String,
    pub path: PathBuf,
    /// `wine --version` output, e.g. `wine-11.23`.
    pub wine_version: String,
    pub d3dmetal: bool,
    pub is_default: bool,
    pub has_template: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BottleInfo {
    pub name: String,
    pub path: PathBuf,
    pub config: BottleConfig,
    pub running: Vec<ProcessId>,
    pub size_bytes: Option<u64>,
}

/// Stored as `<bottle>/bottle.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct BottleConfig {
    pub runtime: String,
    pub profile: Option<Profile>,
    pub graphics: Graphics,
    /// D3D12 implementation (`dx12=runtime|d3dmetal|vkd3d-proton`).
    pub dx12: Dx12,
    /// Vulkan ICD for Vulkan-based backends and native Vulkan games (`vulkan=...`).
    pub vulkan: VulkanDriver,
    /// Allow TCP/UDP to the internet.
    pub network: bool,
    /// Run inside the Seatbelt sandbox.
    pub sandbox: bool,
    /// Expose AVX to x86 code (ROSETTA_ADVERTISE_AVX=1).
    pub avx: bool,
    /// Wine Mac driver RetinaMode.
    pub retina: bool,
    /// Default WINEDEBUG preset for runs in this bottle.
    pub debug: DebugPreset,
    /// Extra environment for every run.
    pub env: BTreeMap<String, String>,
    /// Extra WINEDLLOVERRIDES entries, e.g. `{"dxgi": "n,b"}`.
    pub dll_overrides: BTreeMap<String, String>,
    /// Soft RSS limit for all processes of the bottle together.
    pub memory_limit_mb: Option<u64>,
    pub memory_policy: MemoryPolicy,
    /// Windows exe names killed first under memory pressure, e.g. `steamwebhelper.exe`.
    pub kill_first: Vec<String>,
    pub restart: RestartPolicy,
    /// Keep wineserver and auto-start Windows services running between runs.
    pub keep_alive: bool,
    /// Host folders shown as Wine drives: drive letter (`d`, `e`, ...) to canonical host
    /// path. Each one is read/write in the sandbox; the rest of the host stays hidden.
    pub mounts: BTreeMap<String, PathBuf>,
}

impl Default for BottleConfig {
    fn default() -> Self {
        Self {
            runtime: String::new(),
            profile: None,
            graphics: Graphics::Wined3d,
            dx12: Dx12::Runtime,
            vulkan: VulkanDriver::MoltenvkBundled,
            network: true,
            sandbox: true,
            avx: false,
            retina: false,
            debug: DebugPreset::Errors,
            env: BTreeMap::new(),
            dll_overrides: BTreeMap::new(),
            memory_limit_mb: None,
            memory_policy: MemoryPolicy::Warn,
            kill_first: Vec::new(),
            restart: RestartPolicy::Never,
            keep_alive: false,
            mounts: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// Plain app: wined3d, sandbox on.
    Default,
    /// Games tuned for low latency: d3dmetal, avx, network on, debug off.
    /// `cs2` is the old name, still accepted in bottle.toml and config.toml.
    #[serde(alias = "cs2")]
    Game,
    /// Steam client and generic DX11/12 games: d3dmetal, avx, network on.
    Steam,
    /// Untrusted exe: sandbox on, network off.
    Untrusted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Graphics {
    /// Wine's built-in D3D→OpenGL.
    Wined3d,
    /// Apple D3DMetal (needs a `-d3dmetal` runtime).
    D3dmetal,
    /// DXVK → MoltenVK (Vulkan → Metal).
    Dxvk,
    /// DXMT (D3D10/11 → Metal, unix side in the runtime overlay).
    Dxmt,
    /// Gcenx DXVK-macOS 1.10.3 (D3D9-11 → MoltenVK).
    #[serde(rename = "dxvk-macos")]
    DxvkMacos,
}

/// D3D12 implementation of a bottle. Applies to `d3d12.dll` and `d3d12core.dll`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Dx12 {
    /// The d3d12.dll that ships with the bottle's runtime (D3DMetal in a `-d3dmetal`
    /// runtime, Wine's own otherwise).
    #[default]
    Runtime,
    /// Requires a `-d3dmetal` runtime.
    D3dmetal,
    /// vkd3d-proton 3.2 over the bottle's Vulkan ICD.
    #[serde(rename = "vkd3d-proton")]
    VkD3dProton,
}

/// Vulkan ICD used by winevulkan and by the Vulkan-based backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VulkanDriver {
    /// MoltenVK that ships with the runtime (`share/vulkan/icd.d/MoltenVK_icd.json`).
    #[default]
    #[serde(rename = "moltenvk-bundled")]
    MoltenvkBundled,
    /// MoltenVK 1.4.2 installed with `kadeh graphics install moltenvk`.
    Moltenvk,
    /// KosmicKrisp (Mesa Vulkan on Metal), installed from a local build.
    Kosmickrisp,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProcessInfo {
    pub id: ProcessId,
    pub bottle: String,
    pub program: String,
    pub args: Vec<String>,
    /// Host pid of the top-level process (sandbox-exec/wine).
    pub pid: Option<u32>,
    pub state: ProcessState,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    /// Session dir with logs, env, command and sandbox profile for this run.
    pub session_dir: PathBuf,
    pub winedebug: String,
    pub sandboxed: bool,
    /// RSS of the whole process tree, refreshed every few seconds.
    pub rss_bytes: Option<u64>,
    /// Host processes in the tree (wine-preloader, the Windows exes, wineserver excluded).
    pub children: Vec<HostProcess>,
    pub restarts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProcessState {
    Starting,
    Running,
    Exited { code: Option<i32>, signal: Option<i32> },
    Killed,
    FailedToStart { error: String },
}

/// What `Run { dry_run: true }` would execute.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LaunchPlanView {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub sandbox_profile: Option<String>,
    /// Host files copied into the bottle before launch: (host, inside-bottle).
    pub imports: Vec<(PathBuf, PathBuf)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LogLine {
    pub ts: DateTime<Utc>,
    pub stream: LogStreamSel,
    pub line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SandboxViolation {
    pub ts: DateTime<Utc>,
    pub pid: u32,
    pub process_name: String,
    /// e.g. `file-read-data`, `network-outbound`, `process-exec*`.
    pub operation: String,
    pub target: String,
    pub process_id: Option<ProcessId>,
    pub bottle: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Diagnosis {
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Finding {
    pub severity: CheckStatus,
    pub title: String,
    pub evidence: Vec<String>,
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ServiceStatus {
    pub version: String,
    pub pid: u32,
    pub started_at: DateTime<Utc>,
    pub socket: PathBuf,
    pub log_file: PathBuf,
    /// `http://127.0.0.1:<port>/mcp` when the MCP HTTP endpoint is up.
    pub mcp_url: Option<String>,
    pub processes_running: usize,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Event {
    Log { id: ProcessId, line: LogLine },
    Process(ProcessInfo),
    Sandbox(SandboxViolation),
    Health(HealthEvent),
    /// Progress text for long requests (runtime install, bottle create).
    Progress { message: String },
}
