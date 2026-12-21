//! Command line definitions (clap derive). Doc comments are the help texts and the
//! descriptions shown next to completion candidates.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use clap_complete::{ArgValueCandidates, ArgValueCompleter, Shell};
use kadeh_proto::{DebugPreset, LogStreamSel, Profile, WinServiceKind, WinServiceStart, WineChannel};

use crate::complete;

/// Run Windows games on macOS with Wine and D3DMetal, in sandboxed bottles.
#[derive(Debug, Parser)]
#[command(
    name = "kadeh",
    version,
    about,
    after_help = "Docs: docs/README.md\n\
                  Settings and env vars: docs/bottle-settings.md, docs/environment.md\n\
                  Example: kadeh bottle set cs2 env.MTL_HUD_ENABLED=1",
    disable_help_subcommand = true,
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// Print the raw JSON reply instead of tables (for scripts and agents).
    #[arg(long, global = true)]
    pub json: bool,

    /// Client-side tracing to stderr. Repeat for more detail.
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Kadeh home directory. Same as setting KADEH_HOME.
    #[arg(long, global = true, value_name = "PATH")]
    pub home: Option<PathBuf>,

    /// Do not start the service when it is not running.
    #[arg(long, global = true)]
    pub no_autostart: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Check the host: macOS, Rosetta, runtimes, D3DMetal, sandbox.
    Doctor,

    /// Wine runtimes.
    #[command(subcommand)]
    Runtime(RuntimeCmd),

    /// Apple Game Porting Toolkit (D3DMetal).
    #[command(subcommand)]
    Gptk(GptkCmd),

    /// Graphics backends: components (DXMT, DXVK, vkd3d-proton, MoltenVK, KosmicKrisp) and tests.
    #[command(subcommand)]
    Graphics(GraphicsCmd),

    /// Bottles: sandboxed Wine prefixes.
    #[command(subcommand)]
    Bottle(BottleCmd),

    /// Run a program in a bottle. Options go before PROGRAM; everything after it is passed to the program.
    Run(RunArgs),

    /// List processes.
    Ps(PsArgs),

    /// Stop processes.
    Kill(KillArgs),

    /// Show the log of a process.
    Logs(LogsArgs),

    /// Stream service events until Ctrl-C.
    Events(EventsArgs),

    /// Debugging helpers: diagnosis, bundles, sandbox denials, plans.
    #[command(subcommand)]
    Debug(DebugCmd),

    /// System memory and the biggest managed processes.
    Mem,

    /// Windows services inside a bottle.
    #[command(subcommand)]
    Svc(SvcCmd),

    /// The background service (`kadeh service run`, launchd, watchdog).
    #[command(subcommand)]
    Service(ServiceCmd),

    /// Settings in config.toml: show, get, set, unset, edit, init, validate.
    #[command(subcommand)]
    Config(ConfigCmd),

    /// Run an MCP server for agents: over stdio (default) or over HTTP with `--http`.
    ///
    /// The service also hosts MCP over HTTP at http://127.0.0.1:7457/mcp by default.
    /// Register the stdio server with Claude Code: `claude mcp add kadeh -- kadeh mcp`.
    Mcp(McpArgs),

    /// Shell completion: print the registration line or install it.
    Completions(CompletionsArgs),
}

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Serve MCP over stdin/stdout (the default).
    #[arg(long, conflicts_with_all = ["http", "info"])]
    pub stdio: bool,

    /// Serve MCP over HTTP at http://ADDR/mcp in the foreground (default ADDR 127.0.0.1:7458,
    /// next to the service's own endpoint on 7457). Needs the bearer token from `--info`.
    #[arg(long, value_name = "ADDR", num_args = 0..=1, default_missing_value = "127.0.0.1:7458")]
    pub http: Option<SocketAddr>,

    /// Print how to connect: the stdio command, the service's HTTP URL and the token file.
    #[arg(long, conflicts_with = "http")]
    pub info: bool,
}

// ---------------------------------------------------------------------------
// Runtimes and GPTK
// ---------------------------------------------------------------------------

#[derive(Debug, Subcommand)]
pub enum RuntimeCmd {
    /// Install a Wine runtime from Gcenx, a local archive or a directory.
    Install(RuntimeInstallArgs),
    /// List runtimes.
    List,
    /// Make a runtime the default for new bottles.
    Use {
        /// Runtime name.
        #[arg(add = ArgValueCandidates::new(complete::runtime_names))]
        name: String,
    },
    /// Remove a runtime.
    Rm {
        /// Runtime name.
        #[arg(add = ArgValueCandidates::new(complete::runtime_names))]
        name: String,
    },
}

#[derive(Debug, Args)]
pub struct RuntimeInstallArgs {
    /// Build channel to download from Gcenx (ignored with --archive or --dir).
    #[arg(long, value_enum, default_value_t = ChannelArg::Devel)]
    pub channel: ChannelArg,
    /// Release version, e.g. 11.23. Default: latest.
    #[arg(long, conflicts_with_all = ["archive", "dir"])]
    pub version: Option<String>,
    /// Local .tar.xz archive in the Gcenx layout.
    #[arg(long, value_name = "PATH", conflicts_with = "dir")]
    pub archive: Option<PathBuf>,
    /// Existing Wine install directory that holds bin/ and lib/.
    #[arg(long, value_name = "PATH")]
    pub dir: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum GptkCmd {
    /// Clone a runtime with Apple's D3DMetal from the Game Porting Toolkit app.
    Import(GptkImportArgs),
}

#[derive(Debug, Args)]
pub struct GptkImportArgs {
    /// Runtime to clone. Default: the default runtime.
    #[arg(long, add = ArgValueCandidates::new(complete::runtime_names))]
    pub base: Option<String>,
    /// Path to the Game Porting Toolkit app. Default: [runtime] gptk_app in config.toml.
    #[arg(long, value_name = "PATH")]
    pub app: Option<PathBuf>,
}

// ---------------------------------------------------------------------------
// Graphics
// ---------------------------------------------------------------------------

#[derive(Debug, Subcommand)]
pub enum GraphicsCmd {
    /// List the components kadeh knows, and the installed versions.
    List,
    /// Download and install a component, e.g. `dxvk@3.2.1`. Use --from for a local build.
    Install(GraphicsInstallArgs),
    /// Remove an installed version (all versions without @VERSION). Refused while a bottle uses it.
    Remove {
        /// Component, e.g. `dxvk` or `dxvk@3.2.1`.
        #[arg(value_name = "COMPONENT", add = ArgValueCandidates::new(complete::component_names))]
        component: String,
    },
    /// Run the graphics probe in a bottle once per backend and print the results.
    Test(GraphicsTestArgs),
}

#[derive(Debug, Args)]
pub struct GraphicsInstallArgs {
    /// Component, optionally with a version: `dxmt`, `dxvk@3.2.1`, `kosmickrisp@local`.
    #[arg(value_name = "COMPONENT", add = ArgValueCandidates::new(complete::component_names))]
    pub component: String,
    /// Install from this directory (a local build or an extracted artifact) instead of downloading.
    #[arg(long, value_name = "DIR")]
    pub from: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct GraphicsTestArgs {
    /// Bottle to test in. Stop its running programs first: the test uses its prefix.
    #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
    pub bottle: String,
    /// Backend to test, repeatable. Names: see `kadeh graphics test --help`.
    #[arg(long = "backend", value_name = "NAME", add = ArgValueCompleter::new(complete::GraphicsCase))]
    pub backend: Vec<String>,
    /// Test every backend combination (the default when no --backend is given).
    #[arg(long, conflicts_with = "backend")]
    pub all: bool,
    /// Seconds of rendering per run.
    #[arg(long, value_name = "S", default_value_t = 8)]
    pub seconds: u64,
    /// kadeh-gfxprobe.exe. Default: $KADEH_GFXPROBE, else next to kadeh.
    #[arg(long, value_name = "PATH")]
    pub probe: Option<PathBuf>,
    /// Show the Metal performance HUD in every run.
    #[arg(long)]
    pub hud: bool,
}

// ---------------------------------------------------------------------------
// Bottles
// ---------------------------------------------------------------------------

#[derive(Debug, Subcommand)]
pub enum BottleCmd {
    /// Create a bottle from the runtime template.
    Create(BottleCreateArgs),
    /// List bottles.
    List,
    /// Show the configuration of a bottle.
    Info {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        name: String,
    },
    /// Set configuration keys, e.g. `graphics=d3dmetal network=false env.FOO=bar`.
    #[command(after_help = "Settings and env vars: docs/bottle-settings.md, docs/environment.md\n\
                            Example: kadeh bottle set cs2 env.MTL_HUD_ENABLED=1")]
    Set {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        name: String,
        /// KEY=VALUE pairs.
        #[arg(
            required = true,
            num_args = 1..,
            value_name = "KEY=VALUE",
            add = ArgValueCompleter::new(complete::BottleSetKey)
        )]
        pairs: Vec<String>,
    },
    /// Show a host folder as a Wine drive, e.g. `kadeh bottle mount games D: ~/SteamLibrary`.
    /// Only that folder becomes visible (read/write) to the sandboxed bottle.
    Mount {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        name: String,
        /// Drive letter, D: to Y:.
        #[arg(add = ArgValueCandidates::new(complete::drive_letters))]
        drive: String,
        /// Host directory.
        #[arg(value_hint = clap::ValueHint::DirPath)]
        path: PathBuf,
    },
    /// Remove a drive added with `bottle mount`. The host folder is not touched.
    Unmount {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        name: String,
        /// Drive letter.
        #[arg(add = ArgValueCandidates::new(complete::drive_letters))]
        drive: String,
    },
    /// Re-clone the prefix from the template. Keeps bottle.toml.
    Reset {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        name: String,
    },
    /// Delete a bottle and its prefix.
    Rm {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        name: String,
        /// Do not ask for confirmation.
        #[arg(short = 'y', long)]
        yes: bool,
    },
    /// Keep the wineserver and auto-start services running between runs.
    Keepalive {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        name: String,
        /// on or off.
        #[arg(value_enum)]
        state: OnOff,
    },
}

#[derive(Debug, Args)]
pub struct BottleCreateArgs {
    /// Bottle name.
    pub name: String,
    /// Configuration profile.
    #[arg(long, value_enum)]
    pub profile: Option<ProfileArg>,
    /// Runtime to clone the template from. Default: the default runtime.
    #[arg(long, add = ArgValueCandidates::new(complete::runtime_names))]
    pub runtime: Option<String>,
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Bottle name.
    #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
    pub bottle: String,

    /// PROGRAM [ARGS]... A Windows path (C:\...), a Wine builtin (winecfg, regedit, cmd) or a host path.
    #[arg(
        required = true,
        num_args = 1..,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "PROGRAM"
    )]
    pub cmd: Vec<String>,

    /// WINEDEBUG preset.
    #[arg(long, value_enum)]
    pub debug: Option<PresetArg>,

    /// Raw WINEDEBUG value, e.g. `+seh,+loaddll,-fixme`. Overrides --debug.
    #[arg(long, value_name = "STR")]
    pub winedebug: Option<String>,

    /// Show the Metal performance HUD.
    #[arg(long)]
    pub hud: bool,

    /// Collect sandbox denials from the macOS unified log while it runs.
    #[arg(long)]
    pub trace_sandbox: bool,

    /// Run without the Seatbelt sandbox.
    #[arg(long)]
    pub no_sandbox: bool,

    /// Extra environment for this run only, KEY=VAL. Repeatable.
    #[arg(short = 'e', long = "env", value_name = "KEY=VAL")]
    pub env: Vec<String>,

    /// Print what would run (command, env, sandbox profile) and exit.
    #[arg(long)]
    pub dry_run: bool,

    /// Start the program and return at once. Do not follow its logs.
    #[arg(long)]
    pub detach: bool,
}

#[derive(Debug, Args)]
pub struct PsArgs {
    /// Include exited and killed processes.
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("target").required(true).args(["id", "bottle", "all"])))]
pub struct KillArgs {
    /// Process id (see `kadeh ps`).
    #[arg(value_name = "ID", add = ArgValueCandidates::new(complete::process_ids))]
    pub id: Option<u64>,
    /// Kill every process in a bottle.
    #[arg(long, value_name = "NAME", add = ArgValueCandidates::new(complete::bottle_names))]
    pub bottle: Option<String>,
    /// Kill every process of every bottle.
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Process id (see `kadeh ps`).
    #[arg(value_name = "ID", add = ArgValueCandidates::new(complete::process_ids))]
    pub id: u64,
    /// Keep printing new lines until the process ends.
    #[arg(short = 'f', long)]
    pub follow: bool,
    /// Only the last N lines.
    #[arg(long, value_name = "N")]
    pub tail: Option<usize>,
    /// Only lines matching this regular expression.
    #[arg(long, value_name = "RE")]
    pub grep: Option<String>,
    /// Which stream to show.
    #[arg(long, value_enum, default_value_t = StreamArg::Both)]
    pub stream: StreamArg,
}

#[derive(Debug, Args)]
pub struct EventsArgs {
    /// Only events of this bottle.
    #[arg(long, add = ArgValueCandidates::new(complete::bottle_names))]
    pub bottle: Option<String>,
}

// ---------------------------------------------------------------------------
// Debugging
// ---------------------------------------------------------------------------

#[derive(Debug, Subcommand)]
pub enum DebugCmd {
    /// Analyse a process's logs for known failure patterns.
    Diagnose {
        /// Process id.
        #[arg(value_name = "ID", add = ArgValueCandidates::new(complete::process_ids))]
        id: u64,
    },
    /// Write a debug bundle (logs, env, command, sandbox profile, violations) and print its path.
    Bundle {
        /// Process id.
        #[arg(value_name = "ID", add = ArgValueCandidates::new(complete::process_ids))]
        id: u64,
    },
    /// Sandbox denials for a process or a bottle.
    Sandbox {
        /// Process id.
        #[arg(value_name = "ID", add = ArgValueCandidates::new(complete::process_ids))]
        id: Option<u64>,
        /// Bottle name.
        #[arg(long, add = ArgValueCandidates::new(complete::bottle_names))]
        bottle: Option<String>,
    },
    /// Show what `kadeh run` would execute, without running it.
    Plan(RunArgs),
    /// List the WINEDEBUG presets and their strings.
    Presets,
    /// Mouse path test: lost and delayed motion, zero-motion ratio, latency, quantization.
    Input(InputArgs),
}

#[derive(Debug, Args)]
pub struct InputArgs {
    /// Bottle to run kadeh-probe in. Not with --external.
    #[arg(value_name = "BOTTLE", add = ArgValueCandidates::new(complete::bottle_names))]
    pub bottle: Option<String>,
    /// Run the probe through this command instead of a bottle, e.g. "<launcher> --bottle mybottle".
    /// The probe's Z: path is appended.
    #[arg(long, value_name = "CMD")]
    pub external: Option<String>,
    /// synthetic: post known mouse moves. physical: read the real mouse for the run.
    #[arg(long, value_enum, default_value_t = InputModeArg::Synthetic)]
    pub mode: InputModeArg,
    /// Move the cursor back to the window centre every loop turn, as FPS games do (SetCursorPos).
    #[arg(long)]
    pub recenter: bool,
    /// Probe duration in seconds. Default: the synthetic suite plus 3 s, or 20 s for physical.
    #[arg(long, value_name = "S")]
    pub seconds: Option<f64>,
    /// kadeh-probe.exe. Default: $KADEH_PROBE, next to kadeh, or target/x86_64-pc-windows-gnu.
    #[arg(long, value_name = "PATH")]
    pub probe: Option<PathBuf>,
    /// Clock offset in ms, probe minus sender. Default: estimated from the probe's ready file (about 1 ms).
    #[arg(long, value_name = "MS", allow_hyphen_values = true)]
    pub offset_ms: Option<f64>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum InputModeArg {
    /// Post known mouse moves with CGEvent. Needs Accessibility.
    Synthetic,
    /// Read the real mouse with IOHIDManager. Needs Input Monitoring.
    Physical,
}

// ---------------------------------------------------------------------------
// Windows services
// ---------------------------------------------------------------------------

#[derive(Debug, Subcommand)]
pub enum SvcCmd {
    /// List Windows services in a bottle.
    List {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        bottle: String,
    },
    /// Register a Windows service or a user-mode driver.
    Install(SvcInstallArgs),
    /// Start a service.
    Start {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        bottle: String,
        /// Service name.
        name: String,
    },
    /// Stop a service.
    Stop {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        bottle: String,
        /// Service name.
        name: String,
    },
    /// Restart a service.
    Restart {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        bottle: String,
        /// Service name.
        name: String,
    },
    /// Delete a service registration.
    Rm {
        /// Bottle name.
        #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
        bottle: String,
        /// Service name.
        name: String,
    },
}

#[derive(Debug, Args)]
pub struct SvcInstallArgs {
    /// Bottle name.
    #[arg(add = ArgValueCandidates::new(complete::bottle_names))]
    pub bottle: String,
    /// Service name (no spaces).
    pub name: String,
    /// Windows path of the exe or driver inside the bottle, e.g. C:\\svc\\svc.exe.
    pub binary: String,
    /// Service type.
    #[arg(long, value_enum, default_value_t = SvcKindArg::Own)]
    pub kind: SvcKindArg,
    /// Start type.
    #[arg(long, value_enum, default_value_t = SvcStartArg::Auto)]
    pub start: SvcStartArg,
    /// Display name.
    #[arg(long)]
    pub display: Option<String>,
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

#[derive(Debug, Subcommand)]
pub enum ServiceCmd {
    /// Run the service in the foreground (launchd runs this).
    Run(ServiceRunArgs),
    /// Start the service in the background.
    Start,
    /// Stop the service gracefully.
    Stop,
    /// Show service status.
    Status,
    /// Show the service log.
    Logs {
        /// Keep printing new lines.
        #[arg(short = 'f', long)]
        follow: bool,
    },
    /// Install the LaunchAgent (service and watchdog).
    Install,
    /// Remove the LaunchAgents.
    Uninstall,
    /// One watchdog pass: restart a hung service, relieve memory pressure. Run by launchd every
    /// `watchdog.interval_secs`.
    Watchdog,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    /// Print the path of config.toml.
    Path,
    /// List every setting with its value and where it comes from.
    Show,
    /// Print the effective value of one setting.
    Get {
        /// Setting, e.g. memory.warn_free_percent.
        #[arg(value_name = "KEY", add = ArgValueCandidates::new(complete::config_keys))]
        key: String,
    },
    /// Write one setting into config.toml. Comments in the file are kept.
    Set {
        /// Setting, e.g. memory.warn_free_percent.
        #[arg(value_name = "KEY", add = ArgValueCandidates::new(complete::config_keys))]
        key: String,
        /// New value. Lists are comma-separated; an empty default_runtime clears it.
        #[arg(value_name = "VALUE", add = ArgValueCompleter::new(complete::ConfigValue))]
        value: String,
    },
    /// Remove one setting from config.toml, so its default applies.
    Unset {
        /// Setting, e.g. memory.warn_free_percent.
        #[arg(value_name = "KEY", add = ArgValueCandidates::new(complete::config_keys))]
        key: String,
    },
    /// Open config.toml in $EDITOR, then check it.
    Edit,
    /// Write the commented default config.toml. Keeps default_runtime.
    Init {
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
    },
    /// Check config.toml and the KADEH_* variables. Exits 1 when a value is invalid.
    Validate,
}

#[derive(Debug, Args)]
pub struct ServiceRunArgs {
    /// Address of the MCP HTTP endpoint. Default: [mcp] addr in config.toml (127.0.0.1:7457).
    #[arg(long, value_name = "ADDR", conflicts_with = "no_mcp")]
    pub mcp_addr: Option<SocketAddr>,
    /// Do not start the MCP HTTP endpoint (overrides [mcp] enabled).
    #[arg(long)]
    pub no_mcp: bool,
    /// Also log to stderr.
    #[arg(long)]
    pub foreground_logs: bool,
}

#[derive(Debug, Args)]
pub struct CompletionsArgs {
    #[command(subcommand)]
    pub action: Option<CompletionsAction>,
    /// Shell: zsh, bash, fish, elvish or powershell. Prints the line to add to your shell rc file.
    #[arg(value_enum)]
    pub shell: Option<Shell>,
}

#[derive(Debug, Subcommand)]
pub enum CompletionsAction {
    /// Add the completion setup to your shell rc file. Replaces an earlier install in place.
    Install {
        /// Shell. Default: from $SHELL.
        #[arg(value_enum)]
        shell: Option<Shell>,
    },
}

// ---------------------------------------------------------------------------
// Value enums (mirror kadeh_proto enums, with CLI names)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ChannelArg {
    /// Gcenx development builds (newest features).
    Devel,
    /// Gcenx staging builds.
    Staging,
}

impl From<ChannelArg> for WineChannel {
    fn from(c: ChannelArg) -> Self {
        match c {
            ChannelArg::Devel => WineChannel::Devel,
            ChannelArg::Staging => WineChannel::Staging,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ProfileArg {
    /// Plain app: wined3d, sandbox on.
    Default,
    /// Games tuned for low latency: d3dmetal, avx, network on, debug off.
    #[value(alias = "cs2")]
    Game,
    /// Steam client and generic DX11/12 games: d3dmetal, avx, network on.
    Steam,
    /// Untrusted exe: sandbox on, network off.
    Untrusted,
}

impl From<ProfileArg> for Profile {
    fn from(p: ProfileArg) -> Self {
        match p {
            ProfileArg::Default => Profile::Default,
            ProfileArg::Game => Profile::Game,
            ProfileArg::Steam => Profile::Steam,
            ProfileArg::Untrusted => Profile::Untrusted,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum PresetArg {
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

impl From<PresetArg> for DebugPreset {
    fn from(p: PresetArg) -> Self {
        match p {
            PresetArg::Off => DebugPreset::Off,
            PresetArg::Errors => DebugPreset::Errors,
            PresetArg::Crash => DebugPreset::Crash,
            PresetArg::Graphics => DebugPreset::Graphics,
            PresetArg::Input => DebugPreset::Input,
            PresetArg::Sync => DebugPreset::Sync,
            PresetArg::Full => DebugPreset::Full,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

impl OnOff {
    pub fn enabled(self) -> bool {
        matches!(self, OnOff::On)
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum StreamArg {
    /// Standard output only.
    Out,
    /// Standard error only.
    Err,
    /// Both streams.
    Both,
}

impl From<StreamArg> for LogStreamSel {
    fn from(s: StreamArg) -> Self {
        match s {
            StreamArg::Out => LogStreamSel::Stdout,
            StreamArg::Err => LogStreamSel::Stderr,
            StreamArg::Both => LogStreamSel::Both,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SvcKindArg {
    /// Win32 service process.
    Own,
    /// Shared svchost-style service.
    Share,
    /// Driver hosted by winedevice.exe in user mode.
    Driver,
}

impl From<SvcKindArg> for WinServiceKind {
    fn from(k: SvcKindArg) -> Self {
        match k {
            SvcKindArg::Own => WinServiceKind::Own,
            SvcKindArg::Share => WinServiceKind::Share,
            SvcKindArg::Driver => WinServiceKind::Driver,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SvcStartArg {
    /// Start with the bottle.
    Auto,
    /// Start on request.
    Demand,
    /// Do not start.
    Disabled,
}

impl From<SvcStartArg> for WinServiceStart {
    fn from(s: SvcStartArg) -> Self {
        match s {
            SvcStartArg::Auto => WinServiceStart::Auto,
            SvcStartArg::Demand => WinServiceStart::Demand,
            SvcStartArg::Disabled => WinServiceStart::Disabled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("kadeh").chain(args.iter().copied())).expect("parse")
    }

    #[test]
    fn command_tree_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn run_passes_program_args_verbatim() {
        let cli = parse(&["run", "alpha", "C:\\Steam\\steam.exe", "-silent", "--", "-x"]);
        let Command::Run(args) = cli.command else { panic!("not run") };
        assert_eq!(args.bottle, "alpha");
        assert_eq!(args.cmd, vec!["C:\\Steam\\steam.exe", "-silent", "--", "-x"]);
        assert!(!args.hud);
    }

    #[test]
    fn run_kadeh_options_go_before_the_program() {
        let cli = parse(&["run", "--hud", "-e", "A=1", "--debug", "crash", "alpha", "game.exe", "--hud-like"]);
        let Command::Run(args) = cli.command else { panic!("not run") };
        assert!(args.hud);
        assert_eq!(args.env, vec!["A=1"]);
        assert!(matches!(args.debug, Some(PresetArg::Crash)));
        assert_eq!(args.cmd, vec!["game.exe", "--hud-like"]);
    }

    #[test]
    fn bottle_set_takes_several_pairs() {
        let cli = parse(&["bottle", "set", "alpha", "graphics=d3dmetal", "env.FOO=a=b"]);
        let Command::Bottle(BottleCmd::Set { name, pairs }) = cli.command else { panic!("not set") };
        assert_eq!(name, "alpha");
        assert_eq!(pairs, vec!["graphics=d3dmetal", "env.FOO=a=b"]);
    }

    #[test]
    fn kill_needs_one_target() {
        assert!(Cli::try_parse_from(["kadeh", "kill"]).is_err());
        assert!(Cli::try_parse_from(["kadeh", "kill", "3", "--all"]).is_err());
        assert!(Cli::try_parse_from(["kadeh", "kill", "--bottle", "alpha"]).is_ok());
    }

    #[test]
    fn completions_shell_and_install() {
        let cli = parse(&["completions", "zsh"]);
        let Command::Completions(args) = cli.command else { panic!("not completions") };
        assert!(matches!(args.shell, Some(Shell::Zsh)));
        let cli = parse(&["completions", "install", "bash"]);
        let Command::Completions(args) = cli.command else { panic!("not completions") };
        assert!(matches!(args.action, Some(CompletionsAction::Install { shell: Some(Shell::Bash) })));
    }
}
