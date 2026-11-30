# Privacy

Back to the [README](../README.md).

This covers fast-ios: the menu-bar app, the `fast-ios` command, and the
Claude Code plugins in `plugins/` (`fast-ios` and `fast-ios-skill`).

- **No data leaves your Mac.** fast-ios has no server, no account, no
  analytics and no telemetry. It sends nothing to the author or anyone else.
- **What it reads and writes on your Mac:** your iOS simulators' settings
  (which background services are off), its own state and log files in
  `~/Library/Application Support/fast-ios`, `~/Library/Caches/fast-ios` and
  `~/Library/Logs/fast-ios.log`, and screenshots that `fast-ios shot` saves
  where you or your agent ask. None of this is personal data.
- **The plugins** contain only instructions for Claude (a skill and a slash
  command), plus, in the full `fast-ios` plugin, the `fast-ios mcp` server
  and a check that runs on your Mac. They send nothing anywhere. What Claude
  does with a screenshot or command output is covered by Anthropic's own
  terms, not by fast-ios.
- **Network:** the one-line installer downloads the app from GitHub. The
  app and the command make no network requests of their own. The app's
  Connect Claude Code button asks the `claude` command to download the
  plugin from GitHub.

Questions: open an issue at https://github.com/aaryanporwal/fast-ios/issues.
