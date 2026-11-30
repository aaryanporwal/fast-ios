#!/bin/bash
# Tests the plugin's PreToolUse hook (plugins/fast-ios/hooks/simctl-guard.sh)
# with sample PreToolUse JSON on stdin. Run: bash tests/simctl-guard-test.sh
cd "$(dirname "$0")/.."
hook=plugins/fast-ios/hooks/simctl-guard.sh
fails=0

json_string() {  # JSON-encode $1
  local s=$1
  s=${s//\\/\\\\}; s=${s//\"/\\\"}; s=${s//$'\n'/\\n}; s=${s//$'\t'/\\t}
  printf '"%s"' "$s"
}

payload() {
  printf '{"session_id":"t","transcript_path":"/tmp/t.jsonl","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":%s,"description":"start the simctl boot"}}' "$(json_string "$1")"
}

check() {  # check deny|allow <command> [env assignment]
  local want=$1 cmd=$2 out got
  out=$(payload "$cmd" | env ${3:+"$3"} "$hook")
  if [ $? -ne 0 ]; then echo "FAIL (exit code) $cmd"; fails=$((fails + 1)); return; fi
  if [ -z "$out" ]; then got=allow
  elif printf '%s' "$out" | /usr/bin/plutil -extract hookSpecificOutput.permissionDecision raw -o - - 2>/dev/null | grep -qx deny; then got=deny
  else got="bad output: $out"; fi
  if [ "$got" = "$want" ]; then echo "ok   $want  $cmd ${3:+($3)}"
  else echo "FAIL want $want, got $got: $cmd ${3:+($3)}"; fails=$((fails + 1)); fi
}

check deny  'xcrun simctl boot "iPhone 18 Pro"'
check deny  'xcrun simctl boot 414244D1-2A58-4AF3-8BEC-7DB59D5362A3'
check deny  'simctl boot booted'
check deny  '/usr/bin/xcrun simctl create agent com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro'
check deny  'xcrun simctl --set /tmp/set create t iPhone-18'
check deny  'cd ios && xcrun simctl boot X && open -a Simulator'
check deny  'UDID=$(xcrun simctl create a b c)'
check deny  'xcrun simctl list
xcrun simctl boot X'
check deny  'xcrun simctl boot X' 'FASTIOS_HOOK=on'
check allow 'xcrun simctl boot X' 'FASTIOS_HOOK=off'
check allow 'xcrun simctl list devices --json'
check allow 'xcrun simctl install booted MyApp.app'
check allow 'xcrun simctl launch booted com.example.app'
check allow 'xcrun simctl io booted screenshot /tmp/a.png'
check allow 'xcrun simctl shutdown X'
check allow 'xcrun simctl bootstatus X -b'
check allow 'xcrun simctl openurl booted myapp://boot'
check allow 'xcrun simctl list | grep boot'
check allow 'rg "simctl boot" docs'
check allow 'fast-ios run --json'
check allow 'fast-ios lease --device-type "iPhone 18" --json'
check allow 'git commit -m "create a simctl wrapper"'

# Input plutil cannot read: the raw text is checked instead.
out=$(printf 'not json xcrun simctl boot X' | "$hook")
case $out in *'"deny"'*) echo "ok   deny  unreadable input" ;; *) echo "FAIL unreadable input"; fails=$((fails + 1)) ;; esac

# The deny output is valid JSON with a reason.
reason=$(payload 'xcrun simctl boot X' | "$hook" | /usr/bin/plutil -extract hookSpecificOutput.permissionDecisionReason raw -o - -)
case $reason in *'fast-ios run'*'fast-ios lease'*) echo "ok   reason names run and lease" ;; *) echo "FAIL reason: $reason"; fails=$((fails + 1)) ;; esac

[ "$fails" -eq 0 ] && echo "all passed" || { echo "$fails failed"; exit 1; }
