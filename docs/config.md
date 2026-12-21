# Config file

Global settings are in `<KADEH_HOME>/config.toml` (default
`~/Library/Application Support/kadeh/config.toml`). The file is optional: keys you leave out take
the defaults. Unknown keys are errors.

## Precedence

For every key: **command-line flag > `KADEH_*` environment variable > config file > default.**

The environment variable for a key is `KADEH_` plus the dotted key with `.` as `_`, upper case:

```sh
KADEH_MEMORY_WARN_FREE_PERCENT=30 kadeh config get memory.warn_free_percent
```

`service.log_level` is read from `KADEH_LOG`. An empty variable counts as not set.

The service reads the file when it starts. After changing it, restart the service:
`kadeh service stop` (it starts again on the next command, or by launchd when installed).

## kadeh config

```sh
kadeh config path                 # print the file's path
kadeh config show                 # every setting, its value, and where it comes from
kadeh config get memory.warn_free_percent
kadeh config set memory.warn_free_percent 30
kadeh config unset memory.warn_free_percent   # back to the default
kadeh config edit                 # open in $EDITOR, then check it
kadeh config init [--force]       # write the commented default file; keeps default_runtime
kadeh config validate             # check the file and KADEH_* variables; exit 1 if invalid
```

`set` checks the value's type and the whole file before writing, and keeps your comments. Lists are
comma-separated (`kadeh config set sandbox.extra_read /Volumes/Games,/Volumes/More`). An empty
`default_runtime` clears it. `[profiles.*]` is edited in the file only.

## Keys

| Key | Default | Meaning |
| --- | --- | --- |
| `default_runtime` | unset | Runtime for new bottles. Unset: the most recently installed runtime. |
| `service.log_level` | `info` | Log level or directives, e.g. `info,kadeh_service=debug`. Env: `KADEH_LOG`. |
| `service.log_max_mb` | `20` | The service log rotates to `service.log.1` at start past this size. |
| `mcp.enabled` | `true` | Serve MCP over HTTP from the service. |
| `mcp.addr` | `127.0.0.1:7457` | Address of the MCP endpoint (`http://ADDR/mcp`). |
| `mcp.token_file` | empty | Bearer token file. Empty: `<home>/run/mcp.token`. Absolute or `~/` path. |
| `memory.warn_free_percent` | `25` | Free memory below this percent means pressure `warn`. |
| `memory.critical_free_percent` | `12` | Below this: `critical`; log buffers are trimmed and helpers killed. Must be below `warn_free_percent`. |
| `memory.sample_interval_secs` | `4` | Seconds between memory samples. |
| `memory.kill_helpers_per_pass` | `1` | Helper processes killed per monitor pass under pressure (`memory_policy=kill_helpers`). |
| `memory.critical_ring_lines` | `100` | Log lines kept per process when memory turns critical or the service gets SIGUSR1. |
| `watchdog.interval_secs` | `30` | Seconds between watchdog passes. Applied by `kadeh service install`. |
| `watchdog.ping_timeout_secs` | `3` | Seconds to wait for the service to answer a ping. |
| `watchdog.start_wait_secs` | `10` | Seconds to wait for the service after a restart. |
| `watchdog.kill_wait_secs` | `3` | Seconds to wait for a killed service to exit. |
| `watchdog.service_rss_limit_mb` | `512` | The watchdog restarts the service above this resident memory. |
| `processes.tree_interval_secs` | `2` | Seconds between process-tree refreshes. |
| `processes.ring_lines` | `1000` | Log lines kept per running process. |
| `processes.logs_default_tail` | `1000` | Lines printed by `kadeh logs` without `--tail`. |
| `processes.follow_backfill` | `100` | Backfill lines for `kadeh logs -f` without `--tail`. |
| `processes.top_processes` | `20` | Host processes listed by `kadeh mem`. |
| `processes.violations_default` | `200` | Sandbox violations returned without a limit. |
| `processes.restart_max` | `3` | Restarts allowed per window for `restart=on_failure`. |
| `processes.restart_window_secs` | `600` | Length of that window. |
| `processes.restart_delay_secs` | `1` | Delay before a restart. |
| `processes.term_grace_secs` | `5` | Seconds after SIGTERM before `wineserver -k`. |
| `processes.wineserver_grace_secs` | `3` | Seconds after `wineserver -k` before SIGKILL. |
| `processes.event_buffer` | `4096` | Event buffer per subscriber; slow subscribers miss events beyond it. |
| `processes.sc_timeout_secs` | `60` | Seconds to wait for a Windows service (`sc.exe`) command. |
| `sandbox.extra_read` | `[]` | Extra absolute host paths bottles may read. |
| `sandbox.extra_write` | `[]` | Extra absolute host paths bottles may write. |
| `sandbox.extra_exec` | `[]` | Extra absolute host paths bottles may execute from. |
| `sandbox.trace_by_default` | `false` | Record sandbox denials for every run (same as `--trace-sandbox`). |
| `runtime.gcenx_repo` | `Gcenx/macOS_Wine_builds` | GitHub `owner/repo` that publishes Wine builds. |
| `runtime.gptk_app` | `/Applications/Game Porting Toolkit.app` | App that provides D3DMetal. Env: `KADEH_RUNTIME_GPTK_APP`. |
| `runtime.download_timeout_secs` | `3600` | Seconds allowed for one runtime download. |
| `runtime.unpack_timeout_secs` | `1800` | Seconds allowed to unpack a runtime. |
| `runtime.template_timeout_secs` | `600` | Seconds allowed for `wineboot` when building a template prefix. |

Numeric time and size keys must be at least 1.

## Profile overrides

Change the defaults of a bottle profile for all new bottles. Any [bottle setting](bottle-settings.md)
works. Profiles: `default`, `game`, `steam`, `untrusted`.

```toml
[profiles.game]
memory_policy = "warn"
debug = "crash"
```
