# kadeh documentation

kadeh runs Windows programs on macOS with Wine, in sandboxed bottles. These pages cover
everything you need to use it without reading the code.

- [Commands](commands.md): every command and option, with examples.
- [Bottle settings](bottle-settings.md): every key of `kadeh bottle set`, with values and defaults.
- [Environment variables](environment.md): variables kadeh reads, variables it sets for Wine, and useful ones to add.
- [Config file](config.md): `config.toml`, precedence, and `kadeh config`.
- [Graphics](graphics.md): backends (wined3d, D3DMetal, DXMT, DXVK, vkd3d-proton), how to switch, Steam notes.
- [Troubleshooting](troubleshooting.md): known problems and fixes.

Quick start:

```sh
kadeh runtime install                      # download a Wine runtime
kadeh gptk import                          # clone it with D3DMetal from your Game Porting Toolkit app
kadeh bottle create cs2 --profile game     # create a bottle
kadeh bottle set cs2 env.MTL_HUD_ENABLED=1 # show the Metal FPS HUD
kadeh run cs2 'C:\Program Files (x86)\Steam\steam.exe'
```

Run `kadeh <command> --help` for the built-in help of any command.

## Internal notes

Developer notes, not user documentation:

- [handoff/graphics-backends.md](handoff/graphics-backends.md)
- [handoff/input-probe.md](handoff/input-probe.md)
