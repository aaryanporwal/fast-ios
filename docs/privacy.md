# Privacy

Back to the [README](../README.md).

This covers fast-ios: the menu-bar app, the `fast-ios` command, and the
Claude Code plugins in `plugins/` (`fast-ios` and `fast-ios-skill`).

- **Anonymous usage counts, which you can turn off.** fast-ios has no
  server and no account. It sends anonymous usage counts to
  [PostHog](https://posthog.com) (EU region), so the author can see which
  features are used and how often they fail.
  - **Sent:** which command, menu bar action or MCP tool ran; whether it
    worked (with a fixed error code such as `simulator` when it did not);
    how long it took; the fast-ios and macOS versions and the CPU type; for
    the MCP server, the agent's name and version (such as `claude-code`).
    Each Mac gets a random ID made on the Mac, so repeat use can be counted.
  - **Never sent:** your code, file paths, project, app or simulator names,
    command or tool arguments and results, error messages, screenshots,
    your name or email. PostHog makes no person profile for these events and
    does not look up a location from the IP address.
  - **Turn it off** in any of these places: the checkbox on the menu bar
    app's setup page, Options (the gear) > Share Anonymous Usage Data,
    `fast-ios analytics off`, or `FASTIOS_NO_ANALYTICS=1` or
    `DO_NOT_TRACK=1` in the environment. One switch covers the app, the
    command and the MCP server, and turning it off deletes events not yet
    sent. `fast-ios analytics` shows the current state. Nothing is sent when
    `CI` is set.
- **What it reads and writes on your Mac:** your iOS simulators' settings
  (which background services are off), its own state and log files in
  `~/Library/Application Support/fast-ios`, `~/Library/Caches/fast-ios` and
  `~/Library/Logs/fast-ios.log` (the usage switch and random ID are in
  `analytics.json` in the first folder; unsent events wait in
  `analytics-queue.jsonl` in the cache folder), and screenshots that `fast-ios shot` saves
  where you or your agent ask. None of this is personal data.
- **The plugins** contain only instructions for Claude (a skill and a slash
  command), plus, in the full `fast-ios` plugin, the `fast-ios mcp` server
  and a check that runs on your Mac. The `fast-ios mcp` server sends the
  anonymous tool counts described above, and nothing else. What Claude
  does with a screenshot or command output is covered by Anthropic's own
  terms, not by fast-ios.
- **Network:** the one-line installer downloads the app from GitHub, and
  `fast-ios update` checks GitHub for a newer release. The only other
  requests are the usage counts above, sent to PostHog in small batches
  every few minutes. The app's
  Connect Claude Code button asks the `claude` command to download the
  plugin from GitHub.

Questions: open an issue at https://github.com/aaryanporwal/fast-ios/issues.
