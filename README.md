# kadeh

A small macOS CLI that runs Windows games and apps with Wine (devel) and Apple's Game Porting Toolkit (D3DMetal).

- **Bottles**: each app runs in its own isolated Wine prefix.
- **Sandbox**: each bottle runs inside a macOS Seatbelt profile. It can write only to its own folder and cannot reach your home directory or other bottles.
- **Service**: `kadeh service` supervises processes, handles low memory, and hosts an MCP endpoint for agents. A separate watchdog restarts it when it hangs.
- **Target**: Counter-Strike 2 with smooth frames and low-latency, precise mouse input.

Status: early work in progress.

kadeh does not ship Wine, D3DMetal or any Apple software. It downloads Wine builds and copies D3DMetal from your own Game Porting Toolkit install.

## Documentation

See [docs/README.md](docs/README.md): commands, bottle settings, environment variables, config, graphics and troubleshooting.

## License

[PolyForm Strict 1.0.0](LICENSE.md): you may use kadeh for noncommercial purposes. You may not distribute it, modify it, or build new works on it.
