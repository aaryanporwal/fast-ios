<div align="center">

<img src=".github/tiger.png" width="140" alt="The fast-ios tiger logo">

# fast-ios

**iOS simulators that need a third of the memory.**

Free and open source (PolyForm Noncommercial).

[![License: PolyForm Noncommercial](https://img.shields.io/badge/license-PolyForm_Noncommercial-blue)](LICENSE)
[![Downloads](https://img.shields.io/github/downloads/aaryanporwal/fast-ios/total)](https://github.com/aaryanporwal/fast-ios/releases)
[![macOS 15+](https://img.shields.io/badge/macOS-15%2B-black?logo=apple)](#requirements)
[![Claude Code: install the plugin](https://img.shields.io/badge/Claude_Code-install_the_plugin-D97757)](#for-coding-agents)

[Lanes](#lanes-your-app-without-a-simulator-each) · [Install](#install) · [Quick start](#quick-start) · [For agents](#for-coding-agents) · [Docs](#documentation)

<img src="docs/demo/fast-ios-demo.gif" width="880" alt="Terminal: an iPhone 18 Pro simulator running full uses 3,108 MB; fast-ios on; after a restart the same simulator is light and uses 748 MB.">

</div>

fast-ios turns off the simulator services your app never touches (widgets,
Siri, iCloud, Maps) before the simulator starts. If your app needs one, it
comes back on in seconds. [How it works](docs/how-it-works.md).

## Lanes: your app, without a simulator each

```bash
fast-ios lane start build/MyApp.app --count 4   # 4 copies of the app in one shared simulator
fast-ios lane tap --lane <id> --id loginButton
fast-ios lane shot --lane <id> --out screen.png
fast-ios lane stop --all
```

A lane is a copy of your app inside one shared simulator, with its own
screen, state, taps and typing. The first `lane start` leases that
simulator; later ones reuse it. No app changes. Agents get the same as MCP
tools (`lane_start`, `lane_tap`, …), and fast-ios tells them to try a lane
before a simulator.

Per agent, a lane uses 20x to 80x less memory than a lease, is ready 1.3x
to 7.5x sooner than a lease that must start a simulator, and takes a
screenshot 19x faster.

| | A lane | A fast-ios lease | Improvement |
|---|---|---|---|
| Memory | **~37 MB** per copy: 28 MB in the simulator (4 lanes took a settled simulator from 2,961 to 3,072 MB) and 9 MB for its `simctl spawn` process on the Mac | 732–2,961 MB per simulator, idle | **20x to 80x less** (732 MB / 37 MB to 2,961 MB / 37 MB) |
| Ready | **3.3–5.6 s** to first window (SwiftUI app), 1.7–2.8 s (UIKit apps), on a running simulator | 1.0 s from a booted pool simulator; 7.5–42 s when one must start | **1.3x to 7.5x sooner** than a lease that must start a simulator (7.5 s / 5.6 s, 42 s / 5.6 s); a lease from a booted pool simulator is faster (1.0 s) |
| Screenshot | **0.09 s** | 7.3 s repeat `fast-ios shot`; 1.7 s `simctl io screenshot` (iPad) | **19x faster** than `simctl io screenshot` (1.7 s / 0.09 s), **81x faster** than a repeat `fast-ios shot` (7.3 s / 0.09 s) |

Apple M5, iOS 27.0, one SwiftUI app and two UIKit apps (scene delegate,
app delegate only). [Raw output](docs/bench/2026-12-04-lanes.md).

**Lease a whole simulator instead** (`fast-ios lease`, then `fast-ios shot`)
for: system alerts and permission prompts, push, URL opens, extensions and
widgets, the software keyboard, Metal or video content, gestures beyond a
tap, a separate Keychain or data container per copy (lanes share them), and
Flutter, React Native or Unity apps (not tested in a lane). Lanes use
private UIKit API and turn on app accessibility in the simulator while they
run. All caveats: [docs/lanes.md](docs/lanes.md).

## Features

- **Light simulators:** about 830 MB instead of 2.8 GB, and 93 processes instead of 277
- **Zero workflow change:** keep using Xcode, Expo, `simctl` or your agent
- **Self-repair:** a service your app calls is turned back on for that app
- **Lanes:** copies of your app in one shared simulator, about 37 MB each
- **Built for agents:** a shared simulator pool, `--json` everywhere, MCP server and Claude Code plugin
- **Menu-bar app:** one switch to keep every simulator light

<div align="center">
<img src="site/public/app-popover.webp" width="420" alt="The fast-ios menu-bar app: a Keep simulators light switch and a list of light simulators.">
</div>

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh | bash
```

Or `brew install aaryanporwal/fast-ios/fast-ios` (the command and the
menu-bar app, built on your Mac), or the DMG. No password needed.
[More](docs/install.md).

fast-ios is free and open source. Notarizing with Apple costs money, so
the DMG isn't notarized yet; that will come once fast-ios has enough
users. Until then macOS says **“fast-ios” Not Opened** the first time you
open the DMG's app ([what to click](docs/install.md)).
The one-line install above shows no warning.

Updates come to the menu bar: when a newer release is out, an **Update to
x.y.z** button appears next to Quit, and one click installs it and reopens
the app. From Terminal, `fast-ios update` does the same (`--check` only says
whether one is out). Either way it updates the way you installed (the
install script for the app, `brew upgrade` for Homebrew) and brings the
Claude Code plugin to the same release.

## Quick start

```bash
fast-ios on     # every simulator light from now on
fast-ios        # status and what you save
fast-ios run    # open your app on a light simulator
fast-ios off    # back to full
```

## For coding agents

```bash
fast-ios run --app MyApp.app               # light simulator from the shared pool
fast-ios shot --app MyApp.app --udid <ID>  # screenshot and what is on screen
fast-ios release <ID>                      # give it back
```

Claude Code plugin (or click the gear, then Connect Claude Code, in the menu-bar app):

```bash
claude plugin marketplace add aaryanporwal/fast-ios
claude plugin install fast-ios@fast-ios
```

Several agents, one simulator: start with [lanes](#lanes-your-app-without-a-simulator-each).

Codex, `AGENTS.md` and leases: [docs/agents.md](docs/agents.md).

## Measured

| iPhone 18 Pro, iOS 27.0 | Full | Light |
|---|---|---|
| Memory | 2,845 MB | 829 MB |
| Background processes | 277 | 93 |
| App running, first time | 36.2 s | 12.1 s |
| App running, next time | | 2.3 s |

Apple M5, Xcode 27.2, a real Expo app. [Method and every run](docs/benchmarks.md).

## Requirements

macOS 15+ with Xcode, and an iOS 18.5+ simulator runtime. Rust to build from
source (the toolchain is pinned in [`rust-toolchain.toml`](rust-toolchain.toml);
[development](docs/development.md)).

## Documentation

[Commands](docs/commands.md) ·
[Agents](docs/agents.md) ·
[Lanes](docs/lanes.md) ·
[How it works](docs/how-it-works.md) ·
[Benchmarks](docs/benchmarks.md) ·
[App cache](docs/app-cache.md) ·
[JSON output](docs/json-output.md) ·
[Install](docs/install.md) ·
[Uninstall](docs/uninstall.md) ·
[Development](docs/development.md) ·
[Architecture](docs/architecture.md)

## License and credits

[PolyForm Noncommercial 1.0.0](LICENSE). Commercial use needs a license from [Aaryan Porwal](https://github.com/aaryanporwal). The `gpui-status-item` crate keeps its own MIT OR Apache-2.0 license.

Builds on [simslim](https://github.com/MobAI-App/simslim) (MIT, Copyright (c) 2026 Interlap); its service catalog is copied from commit `7e374b3` ([license](THIRD_PARTY_SIMSLIM_LICENSE)). Tiger from [page-mascot](https://github.com/nilbuild/page-mascot) by Kamran Ahmed ([notices](THIRD_PARTY_NOTICES.md)).
