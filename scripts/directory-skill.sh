#!/bin/bash
# Prints the skill for the plugin in Anthropic's directory
# (plugins/fast-ios-skill) from the full plugin's skill
# (plugins/fast-ios/skills/fast-ios/SKILL.md). The directory refuses text
# that adds an MCP server the plugin does not declare, and it accepts no
# local MCP server from an organization that is not Verified, so every MCP
# mention and the install section are taken out.
#
#   scripts/directory-skill.sh > plugins/fast-ios-skill/skills/fast-ios/SKILL.md
#
# `cargo xtask check` fails when the committed copy differs from this output.
set -euo pipefail
cd "$(dirname "$0")/.."

out=$(perl -0pe '
  s/Prefer the CLI with `--json`; the same commands are MCP tools when the\n`fast-ios` MCP server is connected\. Errors are JSON too/Use the CLI with `--json`. Errors are JSON too/ or die "intro not found\n";
  s/; MCP `heal`\n   with `simulator`, `app` and `seconds`\./\./ or die "heal not found\n";
  s/; `run` takes it too;\n   the MCP `slim` tool takes `keep: \[\.\.\.\]`\)\./; `run` takes it too)./ or die "keep not found\n";
  s/ \(MCP: `deviceSet`\)// or die "deviceSet not found\n";
  s/The same are MCP tools: `lane_start`.*?`lane_stop`\.\n//s or die "lane tools not found\n";
  s/## Install this skill and the MCP server\n.*\z/## Install fast-ios\n\nThis skill needs the `fast-ios` command on the Mac. If `command -v fast-ios`\nprints nothing, tell the user to install fast-ios from the Install section\nof https:\/\/github.com\/aaryanporwal\/fast-ios, then try again.\n/s or die "install section not found\n";
' plugins/fast-ios/skills/fast-ios/SKILL.md)

if printf '%s\n' "$out" | grep -qi "mcp"; then
  echo "directory-skill.sh: an MCP mention is left; update the patterns above." >&2
  exit 1
fi
printf '%s\n' "$out"
