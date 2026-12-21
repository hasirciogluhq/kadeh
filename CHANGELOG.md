# Changelog

## [0.3.0](https://github.com/hasirciogluhq/kadeh/compare/v0.2.0...v0.3.0) (2026-12-21)


### Features

* **graphics:** keep steamwebhelper.exe off D3DMetal ([f0c5068](https://github.com/hasirciogluhq/kadeh/commit/f0c5068cc38b10aa3759078c07c8ed4bfd25432c))
* **graphics:** turn on D3DMetal from a runtime's lib64/apple_gptk ([2144350](https://github.com/hasirciogluhq/kadeh/commit/2144350e9877c4dff4be27066bcbfb93ae316524))
* **launch:** pass Steam web view flags through WINE_APPEND_CMDLINE ([d0071bc](https://github.com/hasirciogluhq/kadeh/commit/d0071bc902e2bcfe6284d01f2d3a034a78042b98))


### Bug Fixes

* **launch:** pass DYLD_* to Wine through /usr/bin/env under sandbox-exec ([caabe1c](https://github.com/hasirciogluhq/kadeh/commit/caabe1c1fc876ca34da82177cdada7d919a349f9))


### Documentation

* commands, bottle settings, env vars, config, graphics, troubleshooting ([10667b9](https://github.com/hasirciogluhq/kadeh/commit/10667b92e41b220e977565179d31b75337f5d8be))
* Steam loading user data fixed by GCC-built kadeh-wine ([3794297](https://github.com/hasirciogluhq/kadeh/commit/379429762002f5659980dfef2daae6f195eb1e0a))

## [0.2.0](https://github.com/hasirciogluhq/kadeh/compare/v0.1.0...v0.2.0) (2026-12-21)


### Features

* add config.toml with kadeh config commands ([aa28160](https://github.com/hasirciogluhq/kadeh/commit/aa2816071feb0d09147bf4b892a1243ccfa7816b))
* add graphics backend components and kadeh graphics ([d65180c](https://github.com/hasirciogluhq/kadeh/commit/d65180c5da39f59cb25d5b95ef9a8e158007b09d))
* add kadeh bottle mount for host folders as Wine drives ([3b909b6](https://github.com/hasirciogluhq/kadeh/commit/3b909b6f8473ddc597af0f389e3ba69f9d6fd515))
* add kadeh debug input mouse probe ([6886564](https://github.com/hasirciogluhq/kadeh/commit/6886564520fa2749e10871df52ea88b432c5f5e8))
* **runtime:** support vendor Wine trees as a runtime ([4676ddb](https://github.com/hasirciogluhq/kadeh/commit/4676ddbeee4886325f7702771c0757aeb23bb421))
* start MCP by default, add kadeh mcp --http/--info, PolyForm Strict license ([ad6ce8c](https://github.com/hasirciogluhq/kadeh/commit/ad6ce8c9fa7ddfaa450a0490c9184d148687d92d))


### Bug Fixes

* clear clippy lints and drop unused tracing dependency ([a0c63b3](https://github.com/hasirciogluhq/kadeh/commit/a0c63b3430c8216f876e0f68b577bc978b029486))
* **service:** attribute orphaned Wine processes to their bottle by cwd ([fcc1c05](https://github.com/hasirciogluhq/kadeh/commit/fcc1c0539ecc10e02fdf66413d02a2b4408e98bb))
* **service:** let launchd own the single service instance ([9b558b0](https://github.com/hasirciogluhq/kadeh/commit/9b558b0232b14c553a3c12f01e96a813fe51474e))
* **service:** re-adopt running processes after a restart ([aa8711a](https://github.com/hasirciogluhq/kadeh/commit/aa8711aed95397b203f4a4700086dee2182d4f53))


### Refactoring

* rename the cs2 profile to game and drop game-specific text ([6396bfe](https://github.com/hasirciogluhq/kadeh/commit/6396bfe8ca7720f9252dd478214f0aeb05e0efdc))


### Documentation

* park input and graphics handoffs, record D3DMetal ABI mismatch ([442d25b](https://github.com/hasirciogluhq/kadeh/commit/442d25b18f1cd8f1341b2778096713c1362c428d))
