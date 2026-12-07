<div align="center">

<img src=".github/tiger.png" width="140" alt="The fast-ios tiger logo">

# fast-ios

**iOS simulators that boot in seconds and use a third of the memory.**<br>
Built for Xcode, Expo and a fleet of coding agents.

[![License: PolyForm Noncommercial](https://img.shields.io/badge/license-PolyForm_Noncommercial-blue)](LICENSE)
[![Downloads](https://img.shields.io/github/downloads/aaryanporwal/fast-ios/total)](https://github.com/aaryanporwal/fast-ios/releases)
[![macOS 15+](https://img.shields.io/badge/macOS-15%2B-black?logo=apple)](docs/install.md)
[![Claude Code plugin](https://img.shields.io/badge/Claude_Code-plugin-D97757)](docs/agents.md)
[![Sponsor](https://img.shields.io/badge/sponsor-♥-ea4aaa?logo=githubsponsors&logoColor=white)](https://github.com/sponsors/aaryanporwal)

<img src="docs/demo/fast-ios-demo.gif" width="880" alt="Terminal: an iPhone 18 Pro simulator running full uses 3,108 MB; fast-ios on; the same simulator light uses 748 MB.">

<img src=".github/full-vs-light.svg" width="880" alt="One iPhone 18 Pro simulator, full vs light: memory 2,845 MB to 829 MB (3.4x less), background processes 277 to 93, app running the first time 36.2 s to 12.1 s (3x faster).">

</div>

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh | bash
fast-ios on    # every simulator light from now on
```

Homebrew, the DMG and updates: [docs/install.md](docs/install.md).

## What you get

- 🪶 **Light simulators.** fast-ios reads your app's `Info.plist`, entitlements and linked frameworks, and turns off every service it never touches (widgets, Siri, iCloud, Maps). Need one later? It comes back on in seconds. [How](docs/how-it-works.md)
- ⚡ **3 s boots.** New simulators are copy-on-write clones of a pre-booted template, so they boot in about 3 s instead of 14–19 s. [Numbers](docs/benchmarks.md)
- 📦 **Skip the compile.** Built apps are fingerprinted and stored once as APFS clones (no extra disk). An Expo agent that only touched JavaScript gets its app in 0.9 s instead of a 254 s build. [App cache](docs/app-cache.md)
- 🛣️ **Lanes.** Many copies of one app in one simulator, about 37 MB each, with 0.09 s screenshots. [Lanes](docs/lanes.md)
- 🤝 **Leases for parallel agents.** One shared pool of light simulators; each agent leases one and gives it back. [Agents](docs/agents.md)
- 🤖 **Claude Code plugin and MCP server.** `--json` everywhere, and agents get `run`, `shot`, `lease` and `lane_*` as tools.
- 🐯 **Menu bar app.** One switch keeps every simulator light, with one-click updates.

No workflow change: keep using Xcode, Expo, `simctl` or your agent.

<div align="center">
<img src="site/public/app-popover.webp" width="380" alt="The fast-ios menu-bar app: a Keep simulators light switch and a list of light simulators.">
</div>

## For coding agents

```bash
claude plugin marketplace add aaryanporwal/fast-ios
claude plugin install fast-ios@fast-ios
```

Codex, `AGENTS.md`, leases and lanes: [docs/agents.md](docs/agents.md).

## Docs

[Commands](docs/commands.md) · [Agents](docs/agents.md) · [Lanes](docs/lanes.md) · [How it works](docs/how-it-works.md) · [Benchmarks](docs/benchmarks.md) · [App cache](docs/app-cache.md) · [JSON output](docs/json-output.md) · [Install](docs/install.md) · [Uninstall](docs/uninstall.md) · [Development](docs/development.md) · [Architecture](docs/architecture.md)

## Free and open source

fast-ios is free and open source under [PolyForm Noncommercial 1.0.0](LICENSE); commercial use needs a license from [Aaryan Porwal](https://github.com/aaryanporwal). The DMG isn't notarized yet (that costs money and will come with more users), so macOS says **“fast-ios” Not Opened** the first time ([what to click](docs/install.md)). The one-line install shows no warning.

If fast-ios saves you time, ⭐ star the repo or [sponsor Aaryan on GitHub](https://github.com/sponsors/aaryanporwal).

<sub>The `gpui-status-item` crate keeps its own MIT OR Apache-2.0 license. Builds on [simslim](https://github.com/MobAI-App/simslim) (MIT, Copyright (c) 2026 Interlap); its service catalog is copied from commit `7e374b3` ([license](THIRD_PARTY_SIMSLIM_LICENSE)). Tiger from [page-mascot](https://github.com/nilbuild/page-mascot) by Kamran Ahmed ([notices](THIRD_PARTY_NOTICES.md)).</sub>
