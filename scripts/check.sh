#!/bin/bash
# The checks that once ran in GitHub Actions CI, run on this Mac instead so
# they cost no Actions minutes: the Claude Code plugin's simctl check, a build
# with warnings as errors, and the unit tests. The pre-push hook
# (.githooks/pre-push) runs this before every push. Takes about 20 s when the
# build is up to date.
#
#   scripts/check.sh
set -euo pipefail
cd "$(dirname "$0")/.."

echo "check: plugin hook (simctl boot and create refused)"
bash tests/simctl-guard-test.sh >/dev/null

echo "check: plugin version matches the app version"
app_version=$(scripts/version.sh)
plugin_version=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' plugins/fast-ios/.claude-plugin/plugin.json | head -1)
[ "$app_version" = "$plugin_version" ] || { echo "plugins/fast-ios/.claude-plugin/plugin.json has version $plugin_version; the app is $app_version. Change it to $app_version."; exit 1; }
skill_version=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' plugins/fast-ios-skill/.claude-plugin/plugin.json | head -1)
[ "$app_version" = "$skill_version" ] || { echo "plugins/fast-ios-skill/.claude-plugin/plugin.json has version $skill_version; the app is $app_version. Change it to $app_version."; exit 1; }

echo "check: the directory plugin's skill is the same as the full plugin's"
cmp -s plugins/fast-ios/skills/fast-ios/SKILL.md plugins/fast-ios-skill/skills/fast-ios/SKILL.md \
  || { echo "plugins/fast-ios-skill/skills/fast-ios/SKILL.md differs from plugins/fast-ios/skills/fast-ios/SKILL.md. Copy the full plugin's file over it."; exit 1; }

echo "check: build, warnings are errors"
swift build -Xswiftc -warnings-as-errors 2>&1 | tail -1

echo "check: unit tests"
out=$(swift test -Xswiftc -warnings-as-errors 2>&1) || {
  mkdir -p .build && printf '%s\n' "$out" > .build/check-failed.log
  echo "$out" | grep -E "recorded an issue|failed after" | head -20
  echo "check: tests failed; full output in .build/check-failed.log"
  exit 1
}
echo "$out" | grep -E "Test run with" | tail -1
