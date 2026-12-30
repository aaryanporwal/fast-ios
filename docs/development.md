# Development

Back to the [README](../README.md).

## Getting started

You need [Rust](https://rustup.rs) (`rust-toolchain.toml` pins the
toolchain, and rustup installs it on the first build) and, on a Mac, Xcode
with an iOS simulator runtime. Then, from the repository root, one command
runs every check:

```bash
cargo xtask check
```

It runs the plugin hook test, checks that both plugins carry the app's
version, checks the directory plugin's skill and that the website's app
checker is current (`cargo xtask wasm` remakes it), then `cargo fmt --check`,
`cargo clippy` with warnings as errors, and `cargo test`. On macOS it covers
the whole workspace, including the menu bar app (GPUI); on Linux it covers
the default members (everything but the menu bar app) and skips the steps
that need macOS tools. If it fails on formatting, `cargo fmt --all` fixes it.

Turn on the pre-push hook once per clone, so `cargo xtask check` runs before
every push:

```bash
git config core.hooksPath .githooks
```

Which crate holds what, and the rules every crate follows:
[architecture.md](architecture.md).

<details>
<summary><b>Tests</b>: unit, integration, conformance</summary>

## Tests

```bash
cargo test                                     # engine crates, no simulator; runs on Linux too
cargo xtask check                              # everything (see above)
scripts/integration.sh path/to/MyApp.app       # run, shot, heal, release, off on a throwaway simulator
```

The unit tests set `FASTIOS_STATE_DIR` to a temp folder and use the fake Mac
in `fios-fake`, so they never read or write your real fast-ios state and
never start a simulator.

### The menu bar app

`crates/fios-bar/src/self_test.rs` clicks the tiger, goes through onboarding,
uses the panel and quits. `cargo test` plays it without a screen on every
`cargo xtask check` (macOS), and `cargo xtask smoke` plays it in the built
app; run it before every release, and attach nothing until it passes. When you add a
button to a main path, wrap it in `mark("id", …)` and add a `click` to the
script.

`smoke` then does a real update: an older copy of the app clicks its own
Update button and must be replaced by the zip that is about to ship. Up to
1.2.0 the button left the old app running, and no test noticed.

GPUI aborts the app when code reads an entity that is being updated (the
1.1.0 crash). So follow entities with `crate::events`, which runs the
callback after the update; `clippy.toml` refuses `cx.observe`,
`cx.subscribe` and the like, which run it inside.

The panel's edge cuts off anything wider. Use `.tip()` and `.panel_menu()`
from `fit.rs`; `clippy.toml` refuses `.tooltip()` and `.dropdown_menu()`.

### The integration script

`scripts/integration.sh` creates a new set of simulators and state folder,
lets fast-ios create the only simulator in it, refuses to act on any UDID it
did not create, and deletes everything at the end. It uses
`target/debug/fast-ios` unless you pass another binary (`cargo build -p
fios-cli` first). Neither `cargo xtask check` nor CI runs it.

### The daemon by hand

To try the daemon without touching the one `fast-ios on` installed, give
it a state folder and a set of simulators of its own, and point the other
commands at the same state folder:

```bash
export FASTIOS_STATE_DIR=/tmp/fios-dev
cargo run -p fios-cli -- daemon --set /tmp/fios-dev/devices   # serves /tmp/fios-dev/fiosd.sock until Ctrl-C
cargo run -p fios-cli -- events --json                        # in another terminal, same FASTIOS_STATE_DIR
```

`FASTIOS_SOCKET` moves the socket instead (both commands read it), and
`fast-ios daemon --socket <path>` sets it for the daemon alone. The
daemon also serves MCP over HTTP on port 47823, which the installed
daemon already uses: give the second one `FASTIOS_MCP_PORT=<another port>`
or `FASTIOS_MCP_PORT=off`. With the same `FASTIOS_STATE_DIR`, the CLI's
tool commands and `fast-ios mcp` use this daemon; `FASTIOS_DAEMON=off`
makes them work without it.

### The conformance suite

`tests/conformance` (crate `fios-conformance`) runs any `fast-ios` binary
against golden files from the Swift 0.4.2 release in `tests/golden/swift/`:
every help page, exit codes, the JSON output by shape (same keys and types;
UDIDs, memory, paths and times normalised), MCP `initialize` and
`tools/list` over stdio, and the old state files in `state/`, which the new
binary must read. Commands run with an empty state folder and an empty
device set (`--set`), so they never touch your simulators.
`tests/golden/swift/CAPTURE-NOTES.txt` says how each file was made.

```bash
cargo xtask check --conformance                               # builds the CLI, runs the suite on it
FASTIOS_BIN=target/release/fast-ios cargo test -p fios-conformance
FASTIOS_BIN=/path/to/swift/fast-ios cargo test -p fios-conformance   # the Swift release passes too
```

Without `FASTIOS_BIN` the suite's tests return at once with a note, so plain
`cargo test` stays green on any machine.

[`tests/conformance/cases.txt`](../tests/conformance/cases.txt) gives the
command behind each JSON and text golden file and how it is compared:
exactly (catalog, completions, help, errors, version), by shape (status,
doctor, leases: the capture Mac's simulators and memory differ from yours),
or by exit code only. Every command runs with `FASTIOS_STATE_DIR` at a fresh
copy of `tests/golden/swift/state/app-support`, as in the capture. Two cases
need something from your Mac and are skipped without it:
`FASTIOS_CONFORMANCE_UDID=<a booted simulator>` for `measure`, and
`FASTIOS_CONFORMANCE_APP=<a built simulator .app>` for `profile`.

</details>

<details>
<summary><b>CI</b>: manual-only for now</summary>

## CI

`.github/workflows/ci.yml` has a Linux job (`cargo fmt`, `cargo clippy`,
`cargo test` on the default members) and a macOS job (`cargo xtask check`).
For now it runs only when started by hand (Actions tab, Run workflow), not
on pull requests or pushes, so `cargo xtask check` before each push (the
pre-push hook) is the check that counts.

</details>

<details>
<summary><b>Building the app and a release</b></summary>

## Building the app and a release

```bash
cargo build --release               # target/release/fast-ios, the command alone (no menu bar app)
cargo xtask bundle                  # target/bundle/fast-ios.app and dist/fast-ios-<version>.zip (universal)
cargo xtask bundle --arch native    # this Mac's architecture only, faster
cargo xtask smoke                   # open the bundled app, click through it, then update an older copy (takes the screen ~1 min)
cargo xtask appcast                 # dist/appcast.xml, the signed feed the app finds updates through
cargo xtask dmg                     # dist/fast-ios-<version>.dmg from the bundled app
cargo xtask version                 # the version, from Cargo.toml [workspace.package]
```

`bundle` builds `fios-cli` and `fios-bar` for `aarch64-apple-darwin` and
`x86_64-apple-darwin` (`rust-toolchain.toml` lists both targets, so rustup
adds them), joins each pair with `lipo`, and
assembles `fast-ios.app`: the menu bar app is `Contents/MacOS/FastIOSBar`
and the `fast-ios` command is `Contents/MacOS/fast-ios`. It signs the
command first, then the app. The zip holds `fast-ios.app` at its top level,
which is what `packaging/install.sh` downloads.

| Variable | What it does |
| --- | --- |
| `FASTIOS_BUILD` | The build number (`CFBundleVersion`). Default: the git commit count. Releases use a UTC time stamp. |
| `SIGN_IDENTITY` | The codesign identity, such as `Developer ID Application: ...`. Default: ad hoc (`-`), which runs on this Mac only. |
| `NOTARY_PROFILE` | A `notarytool` keychain profile. With it (or the next three), `bundle` notarizes and staples the app, and `dmg` the DMG. Needs `SIGN_IDENTITY`. |
| `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` | Notarization credentials, instead of a keychain profile. |
| `SPARKLE_KEY_FILE` | The private key that signs updates, for `smoke` and `appcast`. Default: `~/.fast-ios-signing/sparkle-ed25519-key`. The app holds the public half (`xtask/src/sparkle.rs`). |
| `ARCHS` | Old name for `--arch`, such as `arm64`. |

The menu bar app is `crates/fios-bar` (GPUI);
[its BUILDING.md](../crates/fios-bar/BUILDING.md) covers running it on its
own, with canned data or against a daemon. Building it compiles Metal
shaders with `xcrun metal`, so full Xcode must be selected, not only the
Command Line Tools.

The DMG window's background (`packaging/dmg/background.tiff`) and the app
icon (`packaging/app/AppIcon.icns`) are committed images. The window layout
is the committed `.DS_Store` file `packaging/dmg/DS_Store`, which `dmg`
copies into the image.

To release: set the version in `Cargo.toml` (`[workspace.package]`) and in
both `plugins/*/.claude-plugin/plugin.json` (`cargo xtask check` fails until
they match) and name the `## Unreleased` section of `CHANGELOG.md` after it. On
a Mac with the Developer ID certificate, and the `notarytool` login saved as `fast-ios`:

```bash
export SIGN_IDENTITY="Developer ID Application: Aaryan Porwal (6CSQCJ5RT4)"
export NOTARY_PROFILE=fast-ios FASTIOS_BUILD=$(date -u +%Y%m%d%H%M)
cargo xtask bundle && cargo xtask smoke && cargo xtask dmg && cargo xtask appcast
```

Apple's check can take from under a minute to most of an hour. Then merge,
push the tag `v<version>` and attach the zip, the DMG and `appcast.xml` from
`dist/` to its GitHub release (without `appcast.xml` the app finds no update); `scripts/release-notes.sh <version>` prints its text.
`.github/workflows/release.yml` does the same on GitHub, started by hand, once the repository secrets listed at the top of that file are set.

`packaging/homebrew/fast-ios.rb` is the draft formula for the tap
repository. It builds `fios-cli` and `fios-bar` with cargo on the user's Mac
(so nothing is quarantined), installs `bin/fast-ios`, and assembles
`fast-ios.app` in the formula's prefix with the same layout, Info.plist and
resources as `cargo xtask bundle`; an xtask test fails when the two drift
apart. `fast-ios` finds that app (`fios_ops::homebrew_app`) to remind the
user to open it, and `fast-ios update` upgrades it with the formula.

</details>

<details>
<summary><b>The demo recording</b></summary>

## The demo recording

The README's GIF and the site's video are recorded with
[vhs](https://github.com/charmbracelet/vhs) from
[`demo/demo.tape`](demo/demo.tape), in a separate set of simulators, with a
helper label of its own (`dev.fast-ios.demo`). The captions are in
[`demo/captions.txt`](demo/captions.txt); `caption-video.sh` burns them in,
makes the GIF, MP4, WebM and poster, and writes the same text as a WebVTT
track for the site. From the repository root:

```bash
docs/demo/prepare.sh && vhs docs/demo/demo.tape && docs/demo/teardown.sh
docs/demo/caption-video.sh
```

Check the caption times in `captions.txt` against the new recording
before running `caption-video.sh`: they follow the timing of each take.
[`demo/MyApp`](demo/MyApp) is a sample app for trying `run` and `shot` by
hand; the recording does not use it.

What the recording shows and why its numbers differ from the tables:
[benchmarks.md](benchmarks.md#the-demo-recording).

</details>
