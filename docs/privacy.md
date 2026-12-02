# Privacy

Back to the [README](../README.md).

This covers fast-ios: the menu-bar app, the `fast-ios` command, and the
Claude Code plugins in `plugins/` (`fast-ios` and `fast-ios-skill`).

- **Anonymous usage analytics, on unless you turn it off.** fast-ios has no
  server and no account. It sends anonymous usage counts to
  [PostHog](https://posthog.com) so the author can see which commands, app
  actions and MCP tools are used, and how often they fail.
  - **Sent:** the command, app action or MCP tool name; whether it worked
    (and a fixed error code such as `simulator` when it did not); how long
    it took; the fast-ios version, macOS version and CPU type; for the MCP
    server, the agent's name and version (for example `claude-code 2.1`).
    Each Mac gets a random ID, made on the Mac, so repeat use can be counted.
  - **Never sent:** your name or email, file paths, project, app or
    simulator names, command arguments, tool arguments or results, error
    messages, screenshots, or anything an agent typed. PostHog makes no
    person profile for these events and is told not to look up a location
    from the connection's IP address.
  - **Turn it off** with any of: `fast-ios analytics off`; Options (the gear)
    > Share Anonymous Usage Data in the menu-bar app; or
    `FASTIOS_NO_ANALYTICS=1` or `DO_NOT_TRACK=1` in the environment. One
    switch covers the app, the command and the MCP server. Turning it off
    deletes events not yet sent. `fast-ios analytics` shows the current state.
    Nothing is sent when `CI` is set.
- **What it reads and writes on your Mac:** your iOS simulators' settings
  (which background services are off), its own state and log files in
  `~/Library/Application Support/fast-ios`, `~/Library/Caches/fast-ios` and
  `~/Library/Logs/fast-ios.log` (the analytics switch and random ID are in
  `analytics.json` in the first folder; unsent events wait in
  `analytics-queue.jsonl` in the cache folder), and screenshots that `fast-ios shot` saves
  where you or your agent ask. None of this is personal data.
- **The plugins** contain only instructions for Claude (a skill and a slash
  command), plus, in the full `fast-ios` plugin, the `fast-ios mcp` server
  and a check that runs on your Mac. The `fast-ios mcp` server sends the
  anonymous tool-call counts described above, and nothing else. What Claude
  does with a screenshot or command output is covered by Anthropic's own
  terms, not by fast-ios.
- **Network:** the one-line installer downloads the app from GitHub. The
  only other requests the app and the command make are the analytics above,
  to PostHog, sent in batches every few minutes. The app's
  Connect Claude Code button asks the `claude` command to download the
  plugin from GitHub.

Questions: open an issue at https://github.com/aaryanporwal/fast-ios/issues.
