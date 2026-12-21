# Environment variables

Three groups: variables kadeh reads, variables kadeh sets for Wine, and variables you can add.

## 1. Variables kadeh reads

| Variable | Used by | Meaning |
| --- | --- | --- |
| `KADEH_HOME` | all commands, the service | kadeh home directory. Default: `~/Library/Application Support/kadeh`. `--home PATH` sets it for one command. Keep the path short: macOS limits unix socket paths to 104 bytes and the service socket lives in `<home>/run/`. |
| `KADEH_LOG` | client, service | Log level or directives, e.g. `info` or `info,kadeh_service=debug`. For the service it is the same as `service.log_level` in the config. For the client, `-v` sets a default and `KADEH_LOG` overrides it. |
| `KADEH_<SECTION>_<KEY>` | all commands | Overrides one config.toml key, e.g. `KADEH_MEMORY_WARN_FREE_PERCENT=30`. See [config.md](config.md). |
| `KADEH_PROBE` | `kadeh debug input` | Path of `kadeh-probe.exe`. `--probe` wins. |
| `KADEH_GFXPROBE` | `kadeh graphics test` | Path of `kadeh-gfxprobe.exe`. `--probe` wins. |
| `EDITOR` | `kadeh config edit` | Editor to open config.toml in. |
| `SHELL`, `ZDOTDIR`, `HOME` | `kadeh completions install` | Pick the shell and its rc file. |
| `NO_COLOR` | all commands | Turns off colored output. |

## 2. Variables kadeh sets for Wine

kadeh clears the inherited environment and starts Wine with only the variables below plus your own.
Run `kadeh run --dry-run BOTTLE PROGRAM` to see the exact list for a bottle.

| Variable | Value | Why |
| --- | --- | --- |
| `WINEPREFIX` | `<home>/bottles/<name>/prefix` | The bottle's Wine prefix. |
| `WINEDEBUG` | From the `debug` setting, `--debug` or `--winedebug` | Wine debug channels. Default preset `errors` is `err+all,fixme-all`. |
| `WINEDLLOVERRIDES` | Backend overrides plus the bottle's `dll.*` entries, `;`-separated | Makes Wine load DXMT, DXVK or vkd3d-proton DLLs. Not set when empty. |
| `PATH` | `/usr/bin:/bin:/usr/sbin:/sbin:<runtime>/bin` | Finds the runtime's tools. |
| `DYLD_FALLBACK_LIBRARY_PATH` | `<runtime>/lib/external:<runtime>/lib:<runtime>/lib64` | Lets Wine find its bundled libraries (gnutls, freetype, MoltenVK...). With the sandbox on, kadeh passes it through `/usr/bin/env` because `sandbox-exec` strips `DYLD_*` variables. |
| `HOME` | `<home>/bottles/<name>/home` | Keeps the program out of your real home directory. |
| `TMPDIR` | A temp directory next to the prefix | Wine's temp files. |
| `LANG` | `en_US.UTF-8` | Fixed locale. |
| `CX_ROOT` | The runtime directory | Only for runtimes that ship `bin/wineloader`: tells that Wine build where its support files are. |
| `VK_DRIVER_FILES` | Path of the Vulkan ICD json | Chosen by the `vulkan` setting. |
| `WINEDLLPATH_PREPEND` | `<runtime>/lib64/apple_gptk/wine` | Only with D3DMetal on (`graphics=d3dmetal` or `dx12=d3dmetal`). Our Wine searches this directory before its own DLLs, so D3DMetal's DLLs are used. |
| `WINEDLLPATH_PREPEND_EXCLUDE` | `steamwebhelper.exe` | With D3DMetal on: programs that keep Wine's own d3d DLLs. Steam's web view crashes its GPU process on D3DMetal. Override with `env.WINEDLLPATH_PREPEND_EXCLUDE=...` (colon-separated file names). |
| `CX_GRAPHICS_BACKEND` | `d3dmetal` | With D3DMetal on: the vendor Wine selects its backend from this. |
| `CX_APPLEGPTK_LIBD3DSHARED_PATH` | `<runtime>/lib64/apple_gptk/external/libd3dshared.dylib` | Set whenever the runtime has `lib64/apple_gptk`. Both our Wine and the vendor Wine read libd3dshared from it. |
| `WINE_APPEND_CMDLINE` | `steamwebhelper.exe=--no-sandbox --in-process-gpu --disable-gpu` | The kadeh Wine build appends these arguments to the matching program's command line. Rules are `file.exe=args`, separated by `\|`. Fixes the black Steam window. See [graphics.md](graphics.md#steam). |
| `ROSETTA_ADVERTISE_AVX` | `1` | Only when `avx=true`. Rosetta then reports AVX support to x86 code. |
| `MTL_HUD_ENABLED` | `1` | Only with `kadeh run --hud`. Shows the Metal performance HUD. |

Order, last wins: kadeh's variables, then the bottle's `env.*`, then `kadeh run -e`.

## 3. Variables you can add

Add them to a bottle (every run) or to one run:

```sh
kadeh bottle set cs2 env.MTL_HUD_ENABLED=1     # every run in this bottle
kadeh run -e MTL_HUD_ENABLED=1 cs2 winecfg     # this run only
```

| Variable | Effect |
| --- | --- |
| `MTL_HUD_ENABLED=1` | Apple's Metal performance HUD: an FPS and GPU overlay on Metal windows. `kadeh run --hud` sets the same thing. Programs started from Steam inherit Steam's environment, so set it before Steam starts, or restart Steam after setting it. |
| `MTL_HUD_LOG_ENABLED=1` | Apple's Metal HUD logging variable. Uncertain: it is a public Apple variable that writes HUD metrics to a log, but kadeh does not use it and where the log goes is not verified. Use with `MTL_HUD_ENABLED=1`. |
| `WINEDEBUG=...` | Wine debug channels, e.g. `-all` for speed or `+seh,+loaddll`. Prefer the `debug` setting or `kadeh run --winedebug`, which also work with `kadeh debug diagnose`. A bottle `env.WINEDEBUG` overrides them. |
| `DXVK_HUD=fps` | DXVK's overlay (`fps`, `frametimes`, `full`, ...). Only has an effect when `graphics=dxvk` or `dxvk-macos`. |
| `ROSETTA_ADVERTISE_AVX=1` | Same as `avx=true`. Prefer the setting. |
| `WINEDLLPATH_PREPEND_EXCLUDE=a.exe:b.exe` | Programs that keep Wine's own d3d DLLs when D3DMetal is on. Replaces kadeh's default (`steamwebhelper.exe`). |
| `WINE_APPEND_CMDLINE='x.exe=--flag\|y.exe=--other'` | Extra command-line arguments for matching programs. Replaces kadeh's default rule, so repeat the Steam rule if you still need it. |
