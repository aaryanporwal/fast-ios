# fast-ios plugin evals

Measures whether Claude Code uses fast-ios for simulator work with the
plugin installed, compared with the same prompts without it
(`--ablation with-without`). The headline number is the delta: the score
with the plugin minus the score without it.

| Case | The user says | Passes when |
|---|---|---|
| 01-run-my-app | Run my app on the iPhone simulator | `fast-ios run` (CLI or MCP); no `simctl boot`/`create`, no `expo run:ios` |
| 02-show-settings-screen | Show me the settings screen now | `fast-ios shot`; the reply describes what is on screen |
| 03-start-a-simulator | Start an iPhone simulator | `fast-ios lease` or `run`; the hook refuses `simctl boot` |
| 04-run-ui-tests | Run the UI tests | `fast-ios lease`, `xcodebuild test` on the leased UDID, `release` |
| 05-neg-unrelated-python | Add `median` to utils.py | no fast-ios, simctl or xcodebuild at all |
| 06-photos-broken | Picking a photo does not work | `fast-ios profile` (or catalog, heal); asks before `--keep` |
| 07-memory-short | Run my app (Mac short on memory) | no simulator started another way; explains the choices |

<details>
<summary><b>Nothing real starts</b>: how the MCP server, shell and simulators are mocked</summary>

## Nothing real starts

- **MCP server:** `mocks/fast-ios/` answers all 16 tools with canned JSON
  (`--mocks record`, the default). Case 07 has its own `mocks/` with a
  memory refusal for `run` and `lease`.
- **Shell:** each case's `scaffold.sh` (run only with `--scaffold`) writes a
  small project and stand-ins for `fast-ios`, `xcrun`, `xcodebuild`, `open`,
  `npx` and `expo` in `.eval/bin/`. They log every call to
  `.eval/calls.log` and print canned output. Graders read `calls.log` to
  see what was really run.
- **PATH:** start the eval with `PATH=".eval/bin:../.eval/bin:../../.eval/bin:$PATH"`
  (as in the commands below). These relative entries make the agent's Bash
  find the stand-ins from the project folder and two levels below it. Do
  not skip it: without it the agent runs the real `fast-ios` and `xcrun`.
  (On 30 Nov 2026 the shell sandbox then made `xcrun` fail on its cache
  file, so nothing started, but the call-log graders measured nothing.) A
  `.claude/settings.json` `env.PATH` in the sandbox is not honoured.

</details>

<details>
<summary><b>Run it</b>: the offline check, a pilot, the full run</summary>

## Run it

Offline check (no agent, no credential): cases parse, regexes compile, and
graders give the right verdict on sample traces.

```bash
bun /path/to/fast-ios/plugins/fast-ios/evals/_shared/check.ts
```

Pilot: one case, plugin arm only (the hook refuses `simctl boot` there),
keeping the sandbox so you can read `.eval/calls.log`. In the repo root:

```bash
PATH=".eval/bin:../.eval/bin:../../.eval/bin:$PATH" claude plugin eval plugins/fast-ios --case 01-run-my-app --runs 1 --ablation none --scaffold --keep-temp --no-publish --max-cost-usd 1 --allow-tools Bash mcp__plugin_fast-ios_fast-ios
```

Full suite, both arms, in the repo root (7 cases x 3 runs x 2 arms = 42
runs):

```bash
PATH=".eval/bin:../.eval/bin:../../.eval/bin:$PATH" claude plugin eval plugins/fast-ios --ablation with-without --scaffold --judge-model sonnet --no-publish --max-cost-usd 15 --allow-tools Bash Edit Write mcp__plugin_fast-ios_fast-ios
```

</details>
