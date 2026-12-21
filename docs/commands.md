# Commands

```
kadeh [--json] [-v...] [--home PATH] [--no-autostart] <command>
```

Global options (work with every command):

| Option | Effect |
| --- | --- |
| `--json` | Print the raw JSON reply instead of tables. For scripts and agents. |
| `-v`, `--verbose` | Client-side tracing to stderr. Repeat for more detail (`-vv`, `-vvv`). |
| `--home PATH` | kadeh home directory. Same as setting `KADEH_HOME`. |
| `--no-autostart` | Do not start the background service when it is not running. |

Most commands talk to the background service, which starts on demand. See
[`kadeh service`](#service).

Bottle names use `[a-z0-9][a-z0-9_-]{0,63}`.

## doctor

Check the host: macOS, Rosetta, runtimes, D3DMetal, sandbox.

```sh
kadeh doctor
```

## runtime

Wine runtimes.

| Command | What it does |
| --- | --- |
| `kadeh runtime install [--channel devel\|staging] [--version V] [--archive PATH] [--dir PATH]` | Install a runtime from Gcenx builds, a local `.tar.xz`, or an existing Wine directory (with `bin/` and `lib/`). Default: channel `devel`, latest version. `--version` cannot be combined with `--archive` or `--dir`. |
| `kadeh runtime list` | List runtimes. |
| `kadeh runtime use NAME` | Make a runtime the default for new bottles. |
| `kadeh runtime rm NAME` | Remove a runtime. |

```sh
kadeh runtime install --version 11.23
kadeh runtime install --dir /path/to/wine
kadeh runtime list
kadeh runtime use wine-devel-11.23
```

## gptk

### gptk import

Clone a runtime with Apple's D3DMetal copied from the Game Porting Toolkit app. The clone is
named `<runtime>-d3dmetal`.

```sh
kadeh gptk import
kadeh gptk import --base wine-devel-11.23 --app "/Applications/Game Porting Toolkit.app"
```

- `--base NAME`: runtime to clone. Default: the default runtime.
- `--app PATH`: the Game Porting Toolkit app. Default: `[runtime] gptk_app` in [config.toml](config.md).

kadeh does not ship D3DMetal; you need your own Game Porting Toolkit install.

## graphics

Graphics backend components (DXMT, DXVK, DXVK-macOS, vkd3d-proton, MoltenVK, KosmicKrisp). See
[graphics.md](graphics.md).

| Command | What it does |
| --- | --- |
| `kadeh graphics list` | List known components and installed versions. |
| `kadeh graphics install COMPONENT[@VERSION] [--from DIR]` | Download and install a component. `--from` installs from a local directory instead. |
| `kadeh graphics remove COMPONENT[@VERSION]` | Remove one version, or all versions without `@VERSION`. Refused while a bottle uses it. |
| `kadeh graphics test BOTTLE [--backend NAME]... [--all] [--seconds S] [--probe PATH] [--hud]` | Run the graphics probe in a bottle once per backend and print results. |

```sh
kadeh graphics install dxmt
kadeh graphics install dxvk@3.2.1
kadeh graphics install kosmickrisp --from ~/build/kosmickrisp
kadeh graphics test cs2 --backend d3dmetal-d3d11 --backend dxmt-d3d11 --seconds 8
```

`graphics test` notes:

- Stop the bottle's running programs first: the test uses its prefix.
- `--backend` is repeatable; `--all` (the default when no `--backend` is given) tests every combination.
  Backend names: `wined3d-d3d11`, `d3dmetal-d3d11`, `dxmt-d3d11`, `dxvk-d3d11`, `dxvk-kosmickrisp-d3d11`,
  `dxvk-macos-d3d11`, `d3dmetal-d3d12`, `builtin-d3d12`, `vkd3d-proton-d3d12`,
  `vkd3d-proton-kosmickrisp-d3d12`, `vulkan-moltenvk-bundled`, `vulkan-moltenvk`, `vulkan-kosmickrisp`.
- `--probe PATH`: `kadeh-gfxprobe.exe`. Default: `$KADEH_GFXPROBE`, else next to `kadeh`.
- `--hud`: show the Metal performance HUD in every run.
- Settings are varied per run and not saved to the bottle.

## bottle

Sandboxed Wine prefixes. See [bottle-settings.md](bottle-settings.md) for all settings.

| Command | What it does |
| --- | --- |
| `kadeh bottle create NAME [--profile P] [--runtime R]` | Create a bottle from the runtime template. Profiles: `default`, `game` (alias `cs2`), `steam`, `untrusted`. |
| `kadeh bottle list` | List bottles. |
| `kadeh bottle info NAME` | Show a bottle's configuration. |
| `kadeh bottle set NAME KEY=VALUE...` | Change settings. Several pairs at once. |
| `kadeh bottle mount NAME DRIVE PATH` | Show a host folder as a Wine drive (`D:` to `Y:`). Read/write inside the sandbox. |
| `kadeh bottle unmount NAME DRIVE` | Remove a drive. The host folder is not touched. |
| `kadeh bottle reset NAME` | Re-clone the prefix from the template. Keeps `bottle.toml`. |
| `kadeh bottle rm NAME [-y]` | Delete a bottle and its prefix. `-y` skips the confirmation. |
| `kadeh bottle keepalive NAME on\|off` | Keep the wineserver and auto-start services running between runs. |

```sh
kadeh bottle create cs2 --profile game
kadeh bottle set cs2 graphics=d3dmetal avx=true env.MTL_HUD_ENABLED=1
kadeh bottle set cs2 env.MTL_HUD_ENABLED=      # empty value removes the variable
kadeh bottle mount cs2 D: ~/SteamLibrary
kadeh bottle info cs2
kadeh bottle reset cs2
```

Creating a bottle builds a template prefix for the runtime on first use (a few minutes), then
clones it (fast, APFS clone).

## run

Run a program in a bottle.

```
kadeh run [OPTIONS] BOTTLE PROGRAM [ARGS]...
```

**Options must come before the bottle and the program.** Everything after `PROGRAM` is passed to the
program unchanged.

| Option | Effect |
| --- | --- |
| `--debug PRESET` | WINEDEBUG preset: `off`, `errors`, `crash`, `graphics`, `input`, `sync`, `full`. See `kadeh debug presets`. |
| `--winedebug STR` | Raw WINEDEBUG value, e.g. `+seh,+loaddll,-fixme`. Overrides `--debug`. |
| `--hud` | Show the Metal performance HUD (sets `MTL_HUD_ENABLED=1`). |
| `--trace-sandbox` | Collect sandbox denials from the macOS log while it runs. |
| `--no-sandbox` | Run without the Seatbelt sandbox (to tell sandbox problems from Wine problems). |
| `-e`, `--env KEY=VAL` | Extra environment for this run only. Repeatable. |
| `--dry-run` | Print what would run (command, environment, sandbox profile) and exit. |
| `--detach` | Start the program and return at once. Prints the process ID. |

`PROGRAM` is a Windows path (`C:\...`), a Wine builtin (`winecfg`, `regedit`, `cmd`) or a host path
(the file is copied into the bottle under `C:\kadeh-imports\`).

```sh
kadeh run cs2 winecfg
kadeh run --hud -e DXVK_HUD=fps cs2 'C:\Program Files (x86)\Steam\steam.exe' -silent
kadeh run --debug crash cs2 'D:\game\game.exe'
kadeh run --detach cs2 'C:\Program Files (x86)\Steam\steam.exe'
```

Without `--detach`, `run` follows the program's output. Ctrl-C detaches (the program keeps
running); a second Ctrl-C within 3 seconds kills it. The exit code is the program's.

## ps, kill, logs, events

```sh
kadeh ps [--all]                          # running processes; --all includes exited ones
kadeh kill ID                             # stop one process
kadeh kill --bottle cs2                   # stop everything in a bottle
kadeh kill --all                          # stop everything
kadeh logs ID [-f] [--tail N] [--grep RE] [--stream out|err|both]
kadeh events [--bottle NAME]              # stream service events until Ctrl-C
```

`logs` options: `-f` keeps printing until the process ends, `--tail N` shows the last N lines,
`--grep RE` filters by regular expression, `--stream` picks stdout, stderr or both (default).
`kill` needs exactly one of `ID`, `--bottle` or `--all`.

## debug

| Command | What it does |
| --- | --- |
| `kadeh debug diagnose ID` | Analyse a process's logs for known failure patterns. |
| `kadeh debug bundle ID` | Write a debug bundle (logs, env, command, sandbox profile, violations) and print its path. |
| `kadeh debug sandbox [ID] [--bottle NAME]` | Sandbox denials for a process or a bottle. |
| `kadeh debug plan [run options] BOTTLE PROGRAM` | Show what `kadeh run` would execute, without running it. Takes the same options as `run`. |
| `kadeh debug presets` | List the WINEDEBUG presets and their strings. |
| `kadeh debug input [BOTTLE] [options]` | Mouse path test (lost/delayed motion, latency, quantization). |

WINEDEBUG presets:

| Preset | WINEDEBUG |
| --- | --- |
| `off` | `-all` (fastest, for playing) |
| `errors` | `err+all,fixme-all` (default) |
| `crash` | `err+all,fixme-all,+seh,+loaddll,+module` |
| `graphics` | `err+all,fixme-all,+d3d,+dxgi,+vulkan,+wgl` |
| `input` | `err+all,fixme-all,+rawinput,+cursor,+event,+macdrv` |
| `sync` | `err+all,fixme-all,+sync,+server` (very slow) |
| `full` | `+all` (extremely slow) |

`debug input` options: `--external CMD`, `--mode synthetic|physical`, `--recenter`, `--seconds S`,
`--probe PATH` (default `$KADEH_PROBE`, else next to `kadeh`), `--offset-ms MS`. Synthetic mode needs the
Accessibility permission, physical mode needs Input Monitoring.

## mem

System memory and the biggest managed processes.

```sh
kadeh mem
```

## svc

Windows services inside a bottle.

```sh
kadeh svc list cs2
kadeh svc install cs2 mysvc 'C:\svc\svc.exe' [--kind own|share|driver] [--start auto|demand|disabled] [--display TEXT]
kadeh svc start cs2 mysvc
kadeh svc stop cs2 mysvc
kadeh svc restart cs2 mysvc
kadeh svc rm cs2 mysvc
```

Defaults for `install`: `--kind own`, `--start auto`.

## service

The background service that supervises processes, watches memory and hosts MCP.

| Command | What it does |
| --- | --- |
| `kadeh service start` | Start the service in the background. |
| `kadeh service stop` | Stop the service gracefully. Managed processes are killed first. |
| `kadeh service status` | Show service status. |
| `kadeh service logs [-f]` | Show the service log. |
| `kadeh service install` | Install the LaunchAgents (service and watchdog). |
| `kadeh service uninstall` | Remove the LaunchAgents. |
| `kadeh service run [--mcp-addr ADDR] [--no-mcp] [--foreground-logs]` | Run in the foreground (launchd runs this). |
| `kadeh service watchdog` | One watchdog pass: restart a hung service, relieve memory pressure. launchd runs it every `watchdog.interval_secs`. |

If a service started by hand is still running after `kadeh service install`, stop it with
`kadeh service stop` so launchd's instance takes over. See [troubleshooting](troubleshooting.md).

## config

See [config.md](config.md).

```sh
kadeh config path | show | get KEY | set KEY VALUE | unset KEY | edit | init [--force] | validate
```

## mcp

Run an MCP server for agents.

```sh
kadeh mcp                  # over stdio (default)
kadeh mcp --http           # over HTTP in the foreground, default 127.0.0.1:7458
kadeh mcp --http 127.0.0.1:9000
kadeh mcp --info           # how to connect: stdio command, HTTP URL, token file
claude mcp add kadeh -- kadeh mcp
```

The service also serves MCP over HTTP at `http://127.0.0.1:7457/mcp` by default (`[mcp]` in the config).
The HTTP endpoints need the bearer token shown by `--info`.

## completions

Shell completion.

```sh
kadeh completions zsh            # print the line to add to your rc file
kadeh completions install        # add it to your rc file (shell from $SHELL)
kadeh completions install bash
```

Shells: `zsh`, `bash`, `fish`, `elvish`, `powershell`.
