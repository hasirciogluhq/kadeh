# Bottle settings

Settings live in `<KADEH_HOME>/bottles/<name>/bottle.toml`. Change them with:

```sh
kadeh bottle set NAME KEY=VALUE [KEY=VALUE ...]
kadeh bottle info NAME          # show the current settings
```

Examples:

```sh
kadeh bottle set cs2 graphics=d3dmetal avx=true
kadeh bottle set cs2 env.MTL_HUD_ENABLED=1
kadeh bottle set cs2 env.MTL_HUD_ENABLED=       # empty value removes it
kadeh bottle set cs2 dll.dxgi=n,b
kadeh bottle set cs2 mount.D=/Volumes/Games
kadeh bottle set cs2 runtime=wine-devel-11.23
```

A setting applies to the next `kadeh run`. Already running programs keep their old environment.

Booleans accept `true`/`false`, `on`/`off`, `yes`/`no`, `1`/`0`. Unknown keys are an error that lists
the valid ones.

## Defaults and profiles

A bottle created without `--profile` gets the defaults in the table below. Profiles change some of
them (`kadeh bottle create NAME --profile P`):

| Profile | Differences from the defaults |
| --- | --- |
| `default` | None: wined3d, sandbox on. |
| `game` (old name `cs2`) | `graphics=d3dmetal`, `avx=true`, `debug=off`, `memory_policy=kill_helpers`, `kill_first=steamwebhelper.exe`. |
| `steam` | Same as `game`. |
| `untrusted` | `network=false`. |

Profile defaults can be overridden for all new bottles in `[profiles.<name>]` in [config.toml](config.md).

## Settings

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `runtime` | A runtime name (`kadeh runtime list`) | The runtime chosen at creation | Wine runtime the bottle runs with. The name must exist. Changing it does not rebuild the prefix; use `kadeh bottle reset` if the prefix should match the new runtime's template. |
| `profile` | `default`, `game`, `steam`, `untrusted`, or `none`/empty | Set at creation | Label only. Setting it does not change other keys. |
| `graphics` | `wined3d`, `d3dmetal`, `dxvk`, `dxmt`, `dxvk-macos` | `wined3d` | Direct3D 9/10/11 backend. `d3dmetal` needs a runtime with D3DMetal (`kadeh gptk import`). `dxvk`, `dxmt`, `dxvk-macos` need `kadeh graphics install`. See [graphics.md](graphics.md). |
| `dx12` | `runtime`, `d3dmetal`, `vkd3d-proton` | `runtime` | Direct3D 12 implementation. `runtime` uses the runtime's own `d3d12.dll`. `d3dmetal` needs a D3DMetal runtime. `vkd3d-proton` needs `kadeh graphics install vkd3d-proton`. |
| `vulkan` | `moltenvk-bundled`, `moltenvk`, `kosmickrisp` | `moltenvk-bundled` | Vulkan driver (ICD) for Vulkan games and for DXVK/vkd3d-proton. `moltenvk-bundled` is the one in the runtime. `moltenvk` is the installed component. `kosmickrisp` needs a local install. kadeh sets `VK_DRIVER_FILES` to the chosen driver. |
| `network` | boolean | `true` | Allow TCP/UDP to the internet. `false` makes the sandbox deny network traffic (only effective while `sandbox` is on). |
| `sandbox` | boolean | `true` | Run inside the macOS Seatbelt sandbox: no access to your home directory or other bottles. `kadeh run --no-sandbox` turns it off for one run. |
| `avx` | boolean | `false` | Tell x86 code that AVX is available (`ROSETTA_ADVERTISE_AVX=1`). Needed by some games under Rosetta. |
| `retina` | boolean | `false` | Stored as the Wine Mac driver RetinaMode flag. The launch code does not use it yet (uncertain: check `kadeh run --dry-run` before relying on it). |
| `debug` | `off`, `errors`, `crash`, `graphics`, `input`, `sync`, `full` | `errors` | Default WINEDEBUG preset for runs. `kadeh run --debug` or `--winedebug` overrides it per run. Presets are listed in [commands.md](commands.md#debug). |
| `env.NAME` | Any text | None | Extra environment variable for every run in this bottle. Empty value removes it. See [environment.md](environment.md). |
| `dll.NAME` | A Wine DLL override mode such as `n,b`, `b,n`, `n`, `b`, or empty to disable | None | Adds `NAME=MODE` to `WINEDLLOVERRIDES`. Empty value removes it. If a backend sets the same DLL, the bottle's entry wins. |
| `mount.D` | An absolute host directory | None | Show that folder as a Wine drive. Letters `D` to `Y` (`C` and `Z` are reserved). Read/write inside the sandbox; the rest of the host stays hidden. Empty value unmounts. Same as `kadeh bottle mount`. |
| `memory_limit_mb` | A number, or empty | None | Soft limit on the total memory of all the bottle's processes. When it is passed, the service acts according to `memory_policy`. Empty removes the limit. |
| `memory_policy` | `warn`, `kill_helpers` | `warn` | What the service does under memory pressure or above `memory_limit_mb`. `warn` only logs and emits an event. `kill_helpers` kills processes named in `kill_first` (biggest first), never the main program. |
| `kill_first` | Comma-separated exe names | Empty (`steamwebhelper.exe` in `game`/`steam`) | Windows programs that may be killed first under memory pressure with `kill_helpers`. Example: `kill_first=steamwebhelper.exe,GameOverlayUI.exe`. |
| `restart` | `never`, `on_failure` | `never` | `on_failure` restarts a program that exits with a non-zero code or a signal, up to `processes.restart_max` times per `processes.restart_window_secs` (3 times in 10 minutes by default). |
| `keep_alive` | boolean | `false` | Keep the wineserver and auto-start Windows services running between runs. Same as `kadeh bottle keepalive NAME on`. |

## Notes

- `env.NAME=VALUE` splits at the first `=`, so values may contain `=`: `env.FOO=a=b`.
- Values with spaces need shell quoting: `kadeh bottle set cs2 'env.FOO=a b'`.
- Variables set with `env.` win over the variables kadeh sets itself (for example `WINEDEBUG`,
  `WINE_APPEND_CMDLINE`, `ROSETTA_ADVERTISE_AVX`). `kadeh run -e` wins over `env.`.
