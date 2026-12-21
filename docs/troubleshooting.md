# Troubleshooting

First steps for any problem:

```sh
kadeh doctor                       # check the host
kadeh ps --all                     # find the process ID
kadeh logs ID --tail 200           # program output
kadeh debug diagnose ID            # known failure patterns
kadeh debug bundle ID              # logs, env, command, sandbox profile in one folder
kadeh run --dry-run BOTTLE PROG    # see the exact command and environment
```

## Steam window is black

Steam's web view renders black under Wine when it uses its own GPU process. kadeh already starts
`steamwebhelper.exe` with `--no-sandbox --in-process-gpu --disable-gpu` and keeps it off D3DMetal.
If you still see a black window:

- Check that the variables are present: `kadeh run --dry-run BOTTLE 'C:\Program Files (x86)\Steam\steam.exe'`
  should list `WINE_APPEND_CMDLINE` and `WINEDLLPATH_PREPEND_EXCLUDE`.
- Make sure the bottle does not override them with `env.WINE_APPEND_CMDLINE` or
  `env.WINEDLLPATH_PREPEND_EXCLUDE` (`kadeh bottle info BOTTLE`).
- Kill leftover Steam processes and start again: `kadeh kill --bottle BOTTLE`. Variables are read when
  Steam starts, so a Steam that was already running keeps the old ones.
- Details: [graphics.md](graphics.md#steam).

## Steam stuck at "loading user data" (kadeh-wine runtime)

Fixed in kadeh-wine 8f0a225. A runtime whose Windows-side DLLs were built with clang (llvm-mingw) hangs
here: `GetLogicalDrives` never returns, so Steam never finishes loading its library folders. Rebuild the
runtime with kadeh-wine's `scripts/build.sh`, which now compiles the Windows side with mingw-w64 GCC.

- Look at the Steam log inside the bottle:
  `<home>/bottles/<name>/prefix/drive_c/Program Files (x86)/Steam/logs/steamui_login.txt`
  (`<home>` is `~/Library/Application Support/kadeh` unless `KADEH_HOME` is set).
  A good start ends with `SetLoginState: Success` and `I=0`.
- Until the runtime is rebuilt, use another runtime for that bottle:

```sh
kadeh runtime list
kadeh bottle set BOTTLE runtime=NAME
kadeh kill --bottle BOTTLE
kadeh run BOTTLE 'C:\Program Files (x86)\Steam\steam.exe'
```

If the prefix was built for a different runtime and misbehaves, `kadeh bottle reset BOTTLE` re-clones it
from the new runtime's template (this removes everything inside the prefix, including installed
programs on C:; mounted drives are not touched).

## Sandbox denials

Each bottle runs inside a macOS Seatbelt sandbox. A program that needs a path outside its bottle fails
with "permission denied" style errors. To see what was denied:

```sh
kadeh run --trace-sandbox BOTTLE PROGRAM     # collect denials during the run
kadeh debug sandbox ID                       # denials for one process
kadeh debug sandbox --bottle BOTTLE          # denials for a bottle
kadeh events --bottle BOTTLE                 # live, shown as "sandbox denied ..."
```

To tell a sandbox problem from a Wine problem, run once with `--no-sandbox`. If that works:

- Give the bottle the folder as a drive: `kadeh bottle mount BOTTLE D: /path/to/folder` (read/write).
- Or allow host paths for all bottles: `kadeh config set sandbox.extra_read /path` (also `extra_write`,
  `extra_exec`).
- Set `sandbox.trace_by_default` to `true` to collect denials on every run.

Very short-lived processes that are denied cannot always be matched to a process ID.

## Service does not answer after reinstall

After `kadeh service install`, a service you started by hand can keep running and block launchd's
instance. Stop it:

```sh
kadeh service stop
kadeh service status
```

The next command starts the service again (launchd's instance when installed). Use `--no-autostart` to
see the state without starting it. The service log is `kadeh service logs` (`<home>/logs/service.log`).

## Settings do not take effect

- Bottle settings apply to the next `kadeh run`; restart the program (and Steam, for games started
  from it).
- config.toml is read when the service starts: `kadeh service stop` (this kills managed processes
  first), then run any command.
- `kadeh config validate` reports invalid keys or values.
