#!/bin/bash
# PreToolUse hook for Bash. Denies `simctl boot` and `simctl create`, so the
# agent gets its simulator from fast-ios (light, shared pool, memory check)
# instead of starting a full one. Every other simctl subcommand (list,
# install, launch, io, ...) passes.
#
# Input: the PreToolUse JSON on stdin. Output: a deny decision as JSON on
# stdout, or nothing (allow). Needs only bash and /usr/bin/plutil, which are
# part of macOS.
#
# Turn it off: start Claude Code with FASTIOS_HOOK=off, or put
# "env": {"FASTIOS_HOOK": "off"} in ~/.claude/settings.json.

case "${FASTIOS_HOOK:-on}" in
  off|OFF|Off|0|false|no) exit 0 ;;
esac

input=$(cat)

# tool_input.command, decoded from JSON. If plutil cannot read it, fall back
# to the raw input: a false deny is better than a missed one, and the reason
# says how to turn the check off.
command=$(printf '%s' "$input" | /usr/bin/plutil -extract tool_input.command raw -o - - 2>/dev/null) ||
  command=$input

# One line, so a command on line 2 is checked like one after `;`.
command=${command//$'\n'/ ; }

# simctl at the start of a command (alone, after xcrun or a path), then any
# --set/--profiles options, then boot or create as a whole word. Text inside
# quotes, such as `rg "simctl boot"`, does not match.
start='(^|[;&|(`{[:space:]])'
simctl='([^[:space:];&|"'"'"']*/)?simctl'
opts='([[:space:]]+--(set|profiles)([[:space:]]+|=)[^[:space:];&|]+)*'
sub='[[:space:]]+(boot|create)([[:space:];&|)`]|$)'

if [[ $command =~ ${start}${simctl}${opts}${sub} ]]; then
  verb=${BASH_REMATCH[6]}
  reason="fast-ios blocked \`simctl ${verb}\`: do not start or create simulators yourself. A full simulator uses about 3 GB; fast-ios gives you a light one (about a third) from a shared pool and checks memory first. To run the app: \`fast-ios run --json\` (prints the UDID; add --app <path> or --build \\\"<build command>\\\"). To test with your own tools (xcodebuild test, simctl install, simctl launch): \`fast-ios lease --json\`. Both take --device-type and --runtime. When done: \`fast-ios release <udid>\`. Other simctl commands are allowed. If the user wants this check off, they set FASTIOS_HOOK=off before starting Claude Code."
  printf '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"%s"}}\n' "$reason"
fi
exit 0
