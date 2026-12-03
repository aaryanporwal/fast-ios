<div align="center">

<img src=".github/tiger.png" width="120" alt="The fast-ios tiger">

# fast-ios

**iOS simulators that need a third of the memory.**

[![License: MIT](https://img.shields.io/github/license/aaryanporwal/fast-ios)](LICENSE)
[![macOS 15+](https://img.shields.io/badge/macOS-15%2B-black?logo=apple)](#requirements)
[![Claude Code: install the plugin](https://img.shields.io/badge/Claude_Code-install_the_plugin-D97757)](#for-coding-agents)

[Install](#install) · [Quick start](#quick-start) · [For agents](#for-coding-agents) · [Docs](#documentation)

<img src="docs/demo/fast-ios-demo.gif" width="880" alt="Terminal: an iPhone 18 Pro simulator running full uses 3,108 MB; fast-ios on; after a restart the same simulator is light and uses 748 MB.">

</div>

fast-ios turns off the simulator services your app never touches (widgets,
Siri, iCloud, Maps) before the simulator starts. If your app needs one, it
comes back on in seconds. [How it works](docs/how-it-works.md).

## Features

- **Light simulators:** about 830 MB instead of 2.8 GB, and 93 processes instead of 277
- **Zero workflow change:** keep using Xcode, Expo, `simctl` or your agent
- **Self-repair:** a service your app calls is turned back on for that app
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

To move to a newer release later, run `fast-ios update` (`--check` only
says whether one is out). It updates the same way you installed: the
install script for the app, `brew upgrade` for Homebrew.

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

Several agents, one simulator: `fast-ios lane start MyApp.app --count 4` runs
four copies of the app at once, each with its own screen, state, taps and
typing, for about 28 MB per copy (4 copies added 111 MB to the simulator) instead
of a simulator each. No app changes.
Caveats first: [docs/lanes.md](docs/lanes.md).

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

MIT. Builds on [simslim](https://github.com/MobAI-App/simslim) (MIT, Copyright (c) 2026 Interlap); its service catalog is copied from commit `7e374b3` ([license](THIRD_PARTY_SIMSLIM_LICENSE)). Tiger from [page-mascot](https://github.com/nilbuild/page-mascot) by Kamran Ahmed ([notices](THIRD_PARTY_NOTICES.md)).
