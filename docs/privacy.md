# Privacy

Back to the [README](../README.md). This covers the menu-bar app, the
`fast-ios` command, the Claude Code plugins in `plugins/` (`fast-ios` and
`fast-ios-skill`), and the website (`fast.odinlabs.me`).

- **No server, no account.** fast-ios sends anonymous usage counts to
  [PostHog](https://posthog.com) (EU region) so the author can see which
  features are used and how often they fail. Never your code, paths, names,
  arguments, screenshots or email.
- **Website (`fast.odinlabs.me`).** The site's Cloudflare Worker counts
  anonymous page views, installer script fetches, DMG button clicks, and
  Homebrew/curl command copies per `?ref=` tag (or `direct` when none is
  present) in Cloudflare Workers Analytics Engine. No cookies, IP addresses,
  user agents, fingerprinting or third-party scripts.
- **Turn it off** with `fast-ios analytics off`, the app's Options menu, or
  `FASTIOS_NO_ANALYTICS=1` / `DO_NOT_TRACK=1`. Nothing is sent when `CI` is set.
- **On your Mac** it touches only your simulators' settings and its own
  files, plus screenshots you ask for. **On the network** it talks only to
  GitHub (install, updates, the plugin) and PostHog.

Questions: open an issue at https://github.com/aaryanporwal/fast-ios/issues.

<details>
<summary><b>Usage counts: exactly what is sent and what never is</b></summary>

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

</details>

<details>
<summary><b>What it reads and writes on your Mac</b></summary>

Your iOS simulators' settings (which background services are off), its own
state and log files in `~/Library/Application Support/fast-ios`,
`~/Library/Caches/fast-ios` and `~/Library/Logs/fast-ios.log` (the usage
switch and random ID are in `analytics.json` in the first folder; unsent
events wait in `analytics-queue.jsonl` in the cache folder), and screenshots
that `fast-ios shot` saves where you or your agent ask. None of this is
personal data.

</details>

<details>
<summary><b>The Claude Code plugins</b></summary>

The plugins contain only instructions for Claude (a skill and a slash
command), plus, in the full `fast-ios` plugin, the `fast-ios mcp` server and
a check that runs on your Mac. The `fast-ios mcp` server sends the anonymous
tool counts described above, and nothing else. What Claude does with a
screenshot or command output is covered by Anthropic's own terms, not by
fast-ios.

</details>

<details>
<summary><b>The website (fast.odinlabs.me)</b></summary>

To see which posts drive installs, the site's Cloudflare Worker writes
anonymous event counts to Cloudflare Workers Analytics Engine.

- **Stored:** the event name (`view`, `script`, `dmg`, `brew_copy`, or
  `curl_copy`), the `?ref=` tag from the URL (or `direct` when absent or
  invalid), and the event timestamp.
- **Never stored:** cookies, IP addresses, user-agent strings, referrers,
  locations, or any cross-session identifier.
- **In your browser:** a valid `?ref=` is kept in `sessionStorage` for the
  current tab only so copying an install command or clicking **Download the
  DMG** carries the same tag without cookies. Client events are sent via
  same-origin `navigator.sendBeacon` to `/t`; the DMG link goes directly to
  GitHub Releases with no redirect.

</details>

<details>
<summary><b>Network requests</b></summary>

The one-line installer downloads the app from GitHub, and `fast-ios update`
checks GitHub for a newer release. The only other requests are the usage
counts above, sent to PostHog in small batches every few minutes. The app's
Connect Claude Code button asks the `claude` command to download the plugin
from GitHub.

</details>
