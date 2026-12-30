# Architecture

fast-ios is written in Rust. One daemon, `fiosd` (`fast-ios daemon`), owns
every simulator on the Mac: leases, the warm pool, slimming, repairs and the
event stream. The CLI's tool commands (`status`, `lease`, `run`, `shot`
and the others that are also MCP tools), `fast-ios mcp`, `fast-ios events`
and the menu bar app are its clients, over a Unix socket speaking
`fios-proto`; MCP clients can also reach it over Streamable HTTP. Without
the daemon (`fast-ios on` never ran), the CLI, the MCP server and the menu
bar app run the same engine crates in-process ("direct mode").

The only Swift that ships is the XCTest screen reader in
`crates/fios-shot/runner/`, which `xcodebuild` compiles on the user's Mac at
run time. Cargo never builds it. A few maintainer tools run by hand on a
Mac are Swift scripts too: `scripts/privacy-probe` and the demo's captions
in `docs/demo`.

<details>
<summary><b>Crates</b>: what each one holds</summary>

## Crates

Dependencies point one way, top to bottom:

| Crate | What it holds |
| --- | --- |
| `fios-core` | Pure logic and formats: service catalog and capability map (`data/*.toml`), profiles, the `disabled.plist` merge, state and lease file formats, JSON output, the error type. No processes, no async. |
| `fios-host` | Host access: running tools with real cancellation, the process table, memory, paths, atomic files and locks, the clock. The only `unsafe` in the engine. |
| `fios-inspect` | Reads `.app` bundles in-process: Info.plist, Mach-O load commands, entitlements, app fingerprints. No `otool` or `codesign`. |
| `fios-wasm` | The website's app checker: `fios-inspect` and `fios-core` compiled to WebAssembly (`cargo xtask wasm`). |
| `fios-sim` | simctl and launchctl clients, slimming and live slimming, measuring, the state file, simulator health. |
| `fios-lease` | The pool, leases, admission by memory, idle trimming. |
| `fios-cache` | The app build cache, keyed by fingerprint. |
| `fios-shot` | Screenshots, settle detection, the accessibility tree through the embedded XCTest runner. |
| `fios-ops` | Operations built on the above: run, heal, auto mode, doctor, bench, self-update. |
| `fios-proto` | The daemon's socket protocol. |
| `fios-fake` | A deterministic fake Mac for tests: scripted simctl, launchctl, xcodebuild, clock. |
| `fios-daemon` | `fiosd`: the world in memory, socket server, connection-scoped leases, event bus, new-device watching, the LaunchAgent, the client side with direct-mode fallback, and the mount hook for extra servers (MCP over HTTP). The simulator work is behind its `Engine` trait. |
| `fios-mcp` | The MCP server (rmcp): 23 tools, resources, progress notifications, stdio, and a Streamable HTTP service (feature `http`) for the daemon to mount. |
| `fios-engine` | The engine behind every front end: `DirectBackend`, the MCP tools and resources over the engine crates in this process (direct mode); `DaemonBackend` (`remote`), the same tools as requests to the daemon (`fast-ios mcp` and the CLI's tool commands when it runs); `FiosEngine`, the daemon's `Engine` over the engine crates; and `McpHttp` (`mount`), MCP over Streamable HTTP inside the daemon. |
| `fios-cli` | The `fast-ios` binary. |
| `fios-bar` | The menu bar app, drawn with GPUI ([BUILDING.md](../crates/fios-bar/BUILDING.md)). |
| `gpui-status-item` | A macOS menu bar status item for GPUI apps. |
| `xtask` | `cargo xtask bundle | dmg | check | wasm | version`. |
| `tests/conformance` | Black-box tests that run any `fast-ios` binary against golden files. |

</details>

<details>
<summary><b>The daemon and direct mode</b></summary>

## The daemon and direct mode

- **Where it runs.** `fast-ios on` installs the LaunchAgent
  `dev.fast-ios.auto` (`~/Library/LaunchAgents/dev.fast-ios.auto.plist`),
  which runs `fast-ios daemon` and replaces a helper (`fast-ios _agent`)
  that a Swift release installed under the same label. launchd restarts
  the daemon after a crash; `fast-ios off` removes it. Its log is
  `~/Library/Logs/fast-ios.log`.
- **The socket.** `fiosd.sock` in the state folder
  (`~/Library/Application Support/fast-ios`, or `FASTIOS_STATE_DIR`);
  `FASTIOS_SOCKET` or `fast-ios daemon --socket` moves it. `fiosd.lock`
  beside it keeps a second daemon from starting. One JSON object per line;
  the first message each way is a handshake with protocol versions.
- **Direct mode.** A client tries the socket with a short timeout and works
  in-process when no daemon answers (no socket, nothing listening, too
  slow, an incompatible protocol). `FASTIOS_DAEMON` sets the policy
  (`fios_daemon::client::DaemonPolicy`): `auto` (the default; also unset
  or empty) uses the daemon when it answers, `off` (`0`, `false`, `no`,
  `direct`) never uses it, `require` (`required`, `on`, `1`, `true`,
  `yes`) makes `connect_or_direct` fail with error code
  `daemon_unavailable` when it does not answer. Unknown values mean
  `auto`. The CLI's tool commands and `fast-ios mcp` follow it. So does
  the menu bar app: under `auto` it starts in direct mode when there is no
  daemon, tries the socket again on each 5-second poll, and drops back to
  direct mode when the daemon goes away; under `require` it never works
  directly, says why the daemon cannot be reached, refuses simulator
  actions and reconnects when the daemon answers. `fast-ios events` needs
  the daemon whatever the policy.
- **Shared leases.** Leases stay in `leases.json` under its lock in both
  modes, so direct-mode processes and the daemon see the same pool. A
  daemon client can bind a lease to its connection: it ends when the
  connection closes, as do the client's subscriptions. `fast-ios mcp`
  holds one connection for its life, so an agent's leases end the moment
  its MCP server exits, even after a crash. The CLI exits right after each
  call, so `fast-ios lease` and `run` through the daemon bind the lease to
  the calling agent process instead (`--pid`, or the first ancestor that is
  not a shell), as in direct mode. If the daemon restarts, the leases bound
  to its connections are gone; `fast-ios mcp` reconnects on the next call
  and fails with `daemon_unavailable` while it cannot.
- **Events.** The daemon numbers every event (simulators appearing,
  booting, made light or full, repairs, leases, the pool, memory samples,
  log lines) and keeps recent ones for subscribers that reconnect.
  `fast-ios events` prints them.
- **MCP.** `fast-ios mcp` serves the 23 tools over stdio. With a daemon,
  the tools the protocol has a request for (`status`, `slim`, `off`,
  `measure`, `lease`, `release`, `leases`, `pool`, `heal`, `repairs`,
  `shot`, `run`) go to it over one connection, and `profile`, `catalog`,
  `apps` and `doctor` run in-process; without one, `DirectBackend` serves
  them all. The `structuredContent` is the same JSON either way. It also
  serves resources (`fast-ios://simulators`, `fast-ios://logs`,
  `fast-ios://simulators/{udid}/log`, `fast-ios://screenshots/last`, with
  subscriptions) and progress notifications when the caller sends a
  progress token.
- **MCP over HTTP.** The daemon also serves MCP over Streamable HTTP at
  `http://127.0.0.1:47823/mcp`. `FASTIOS_MCP_PORT=<port>` (in the daemon's
  environment) changes the port, and `FASTIOS_MCP_PORT=off` or `0` turns
  it off. Each HTTP session gets its own daemon connection, opened at its
  first tool call, so the leases a session takes end when the session
  does.

</details>

<details>
<summary><b>Rules</b> every change follows</summary>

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
   separate thread; it never blocks GPUI. It follows
   entities through `fios_bar::events`, never `cx.observe` or
   `cx.subscribe` (clippy refuses them): GPUI aborts when a callback reads
   the entity it runs inside.
6. **Data, not code, for the catalog.** `data/catalog.toml` (from simslim,
   MIT, see `THIRD_PARTY_SIMSLIM_LICENSE`) and `data/capabilities.toml` are
   embedded with `include_str!`.
7. **Old state files keep working.** Readers accept every format a Swift
   release wrote (ISO 8601 dates with or without milliseconds, and Swift's
   default seconds-since-2001 numbers); writers write ISO 8601.

</details>

## Checks

```sh
cargo test                  # engine crates; runs on Linux too
cargo xtask check           # everything, including the GPUI crates (macOS)
FASTIOS_BIN=target/release/fast-ios cargo test -p fios-conformance
```
