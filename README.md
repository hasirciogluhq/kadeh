# kadeh

A small macOS CLI that runs Windows games and apps with Wine (devel) and Apple's Game Porting Toolkit (D3DMetal).

- **Bottles**: each app runs in its own isolated Wine prefix.
- **Sandbox**: each bottle runs inside a macOS Seatbelt profile. It can write only to its own folder and cannot reach your home directory or other bottles.
- **Target**: Counter-Strike 2 with smooth frames and low-latency, precise mouse input.

Status: early work in progress.
