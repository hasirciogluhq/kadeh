# Graphics

Two bottle settings pick the graphics stack:

- `graphics`: Direct3D 9/10/11 backend.
- `dx12`: Direct3D 12 implementation.
- `vulkan`: the Vulkan driver used by Vulkan games and by the Vulkan-based backends.

```sh
kadeh bottle set cs2 graphics=d3dmetal
kadeh bottle set cs2 graphics=dxmt dx12=runtime
kadeh bottle set cs2 graphics=wined3d dx12=vkd3d-proton vulkan=moltenvk
kadeh bottle info cs2
```

The change applies at the next `kadeh run`. On every launch kadeh first restores the graphics DLLs in
the prefix from the runtime template, then copies the chosen backend's DLLs in, so switching never
leaves files of the previous backend behind.

## Backends

| `graphics=` | What it is | Needs |
| --- | --- | --- |
| `wined3d` (default) | Wine's built-in Direct3D on OpenGL. Slowest, most compatible fallback. | Nothing. |
| `d3dmetal` | Apple's D3DMetal (Game Porting Toolkit). Direct3D 11 and 12 on Metal. | A runtime with D3DMetal: `kadeh gptk import`. |
| `dxmt` | DXMT: Direct3D 10/11 on Metal. | `kadeh graphics install dxmt` (default 0.81). |
| `dxvk` | DXVK 3.x: Direct3D 8-11 on Vulkan, through MoltenVK or KosmicKrisp. | `kadeh graphics install dxvk` (default 3.2.1). |
| `dxvk-macos` | Gcenx DXVK-macOS 1.10.3: Direct3D 9-11 on MoltenVK. No published checksum. | `kadeh graphics install dxvk-macos`. |

| `dx12=` | What it is | Needs |
| --- | --- | --- |
| `runtime` (default) | The runtime's own `d3d12.dll`: D3DMetal in a D3DMetal runtime, Wine's own otherwise. | Nothing. |
| `d3dmetal` | D3DMetal's Direct3D 12. | A D3DMetal runtime. |
| `vkd3d-proton` | vkd3d-proton 3.2: Direct3D 12 on Vulkan. Needs a Vulkan 1.3 capable driver. | `kadeh graphics install vkd3d-proton`. |

| `vulkan=` | What it is | Needs |
| --- | --- | --- |
| `moltenvk-bundled` (default) | The MoltenVK shipped in the runtime. | Nothing (if the runtime has it). |
| `moltenvk` | MoltenVK 1.4.2 component. | `kadeh graphics install moltenvk`. |
| `kosmickrisp` | KosmicKrisp: Mesa Vulkan on Metal. | No public download: `kadeh graphics install kosmickrisp --from DIR`. |

Check what is installed with `kadeh graphics list`. A component cannot be removed while a bottle uses it.

## D3DMetal

kadeh does not ship D3DMetal. Install Apple's Game Porting Toolkit app, then clone a runtime with it:

```sh
kadeh runtime install
kadeh gptk import                    # creates <runtime>-d3dmetal
kadeh bottle create cs2 --profile game
```

`kadeh bottle create` picks the `-d3dmetal` clone of the default runtime on its own when the profile
uses D3DMetal and the clone exists. If a bottle asks for `graphics=d3dmetal` on a runtime without
D3DMetal, `kadeh run` stops with a hint to run `kadeh gptk import` or to switch to `wined3d`.

With D3DMetal on, kadeh also sets `WINEDLLPATH_PREPEND`, `CX_GRAPHICS_BACKEND`,
`CX_APPLEGPTK_LIBD3DSHARED_PATH` and `WINEDLLPATH_PREPEND_EXCLUDE`. See [environment.md](environment.md).

Show the Metal FPS HUD with `kadeh run --hud ...` or `kadeh bottle set cs2 env.MTL_HUD_ENABLED=1`.

## Steam

Steam's web view (`steamwebhelper.exe`, Chromium) draws a black window when it runs its own GPU
process under Wine. kadeh handles this on every launch:

- `steamwebhelper.exe` stays off D3DMetal (`WINEDLLPATH_PREPEND_EXCLUDE=steamwebhelper.exe`), so it keeps
  Wine's own d3d DLLs. The game itself still uses D3DMetal.
- It runs with `--no-sandbox --in-process-gpu --disable-gpu`, added through
  `WINE_APPEND_CMDLINE=steamwebhelper.exe=--no-sandbox --in-process-gpu --disable-gpu`. The web view then
  renders in-process, in software.

You do not have to do anything. To change the rules, set `env.WINEDLLPATH_PREPEND_EXCLUDE` or
`env.WINE_APPEND_CMDLINE` on the bottle; those win over kadeh's defaults.

## Testing backends

`kadeh graphics test` runs a small render probe once per backend and prints the result:

```sh
kadeh graphics test cs2 --backend d3dmetal-d3d11 --backend dxmt-d3d11
kadeh graphics test cs2 --all --hud
```

The test does not change the bottle's saved settings. See [commands.md](commands.md#graphics) for the
backend names.
