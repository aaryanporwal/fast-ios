# fast-ios plugin for Claude Code

Light iOS simulators (about a third of the memory) for Claude Code.

Install fast-ios first:
[README](https://github.com/aaryanporwal/fast-ios#install). Then:

```bash
claude plugin marketplace add aaryanporwal/fast-ios
claude plugin install fast-ios@fast-ios
```

Start a new Claude Code session. The plugin adds:

- **MCP server** `fast-ios` (`fast-ios mcp`): `run`, `lease`, `shot` and the
  other commands as tools.
- **Skill** `fast-ios`: when to use fast-ios and the safety rules:
  [`skills/fast-ios/SKILL.md`](skills/fast-ios/SKILL.md).
- **`/fast-ios:run`**: opens your app on a light simulator, building it
  first if needed, and shows a screenshot.
- **A check on Bash commands**: `xcrun simctl boot` and `simctl create` are
  refused, with a message that tells the agent to use `fast-ios run` or
  `fast-ios lease`. Other `simctl` commands pass. To turn it off, start
  Claude Code with `FASTIOS_HOOK=off`, or add
  `"env": {"FASTIOS_HOOK": "off"}` to `~/.claude/settings.json`.

Remove it: `claude plugin uninstall fast-ios@fast-ios`.
