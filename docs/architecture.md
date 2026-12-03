# Architecture

fast-ios is written in Rust. One daemon, `fiosd` (`fast-ios daemon`), owns
every simulator on the Mac: leases, the warm pool, slimming, repairs and the
event stream. The CLI, the MCP server and the menu bar app are clients of it.
Without the daemon (`fast-ios on` never ran), the CLI and the MCP server run
the same engine crates in-process ("direct mode"), exactly as before.

The only Swift left is the XCTest screen reader in
`crates/fios-shot/runner/`, which `xcodebuild` compiles on the user's Mac at
run time. Cargo never builds it.

## Crates

Dependencies point one way, top to bottom:

| Crate | What it holds |
| --- | --- |
| `fios-core` | Pure logic and formats: service catalog and capability map (`data/*.toml`), profiles, the `disabled.plist` merge, state and lease file formats, JSON output, the error type. No processes, no async. |
| `fios-host` | Host access: running tools with real cancellation, the process table, memory, paths, atomic files and locks, the clock. The only `unsafe` in the engine. |
| `fios-inspect` | Reads `.app` bundles in-process: Info.plist, Mach-O load commands, entitlements, app fingerprints. No `otool` or `codesign`. |
| `fios-sim` | simctl and launchctl clients, slimming and live slimming, measuring, the state file, simulator health. |
| `fios-lease` | The pool, leases, admission by memory, idle trimming. |
| `fios-cache` | The app build cache, keyed by fingerprint. |
| `fios-shot` | Screenshots, settle detection, the accessibility tree through the embedded XCTest runner. |
| `fios-ops` | Operations built on the above: run, heal, auto mode, doctor, bench, self-update. |
| `fios-proto` | The daemon's socket protocol. |
| `fios-fake` | A deterministic fake Mac for tests: scripted simctl, launchctl, xcodebuild, clock. |
| `fios-daemon` | `fiosd`: state in memory, socket server, event bus, MCP over HTTP. |
| `fios-mcp` | The MCP server (rmcp): 16 tools, stdio, and the handler the daemon serves over HTTP. |
| `fios-cli` | The `fast-ios` binary. |
| `fios-bar` | The menu bar app, drawn with GPUI. |
| `gpui-status-item` | A macOS menu bar status item for GPUI apps. |
| `xtask` | `cargo xtask bundle | dmg | check`. |
| `tests/conformance` | Black-box tests that run any `fast-ios` binary against golden files. |

## Rules

1. **stdout is sacred.** MCP dies if anything else prints. Only the CLI's
   output module writes to stdout (`clippy::print_stdout` is denied
   everywhere else); logs go to stderr through `tracing`.
2. **Every process goes through `fios_host::shell::run`.** It runs each tool
   in its own process group and kills the group when the future is dropped,
   so cancelling is cancelling. Tests swap in a fake with
   `fios_host::shell::with_spawner` and never spawn `xcrun`.
3. **JSON goes through `fios_core::json`.** It writes what the Swift
   versions wrote, byte for byte: sorted keys, unescaped slashes, Swift's
   pretty layout. Field names are a public interface: add fields freely,
   never rename or remove one without bumping `schemaVersion`.
4. **One error type.** `fios_core::FiosError` maps to the stable error codes
   (`usage`, `invalid_arguments`, `simulator`, `app`, `command_failed`,
   `memory_pressure`, `queue_timeout`, `cancelled`, `internal`) and carries a
   `nextStep` wherever there is one.
5. **tokio, current-thread.** fast-ios orchestrates processes; parallelism
   comes from `JoinSet` over child processes, not worker threads. The menu
   bar app runs GPUI on the main thread and talks to the daemon from a
   separate thread; it never blocks GPUI.
6. **Data, not code, for the catalog.** `data/catalog.toml` (from simslim,
   MIT, see `THIRD_PARTY_SIMSLIM_LICENSE`) and `data/capabilities.toml` are
   embedded with `include_str!`.
7. **Old state files keep working.** Readers accept every format a Swift
   release wrote (ISO 8601 dates with or without milliseconds, and Swift's
   default seconds-since-2001 numbers); writers write ISO 8601.

## Checks

```sh
cargo test                  # engine crates; runs on Linux too
cargo xtask check           # everything, including the GPUI crates (macOS)
FASTIOS_BIN=target/release/fast-ios cargo test -p fios-conformance
```
