#!/bin/bash
# Starts the fast-ios MCP server for Claude Code. Claude Code opened from the
# Dock or Finder gets a PATH of /usr/bin:/bin:/usr/sbin:/sbin, which has none
# of the folders the installer links `fast-ios` into, so a bare `fast-ios`
# would fail without a word. Look on PATH first, then where the installer,
# Homebrew and the app put it.
candidates=(
  "$(command -v fast-ios 2>/dev/null)"
  /opt/homebrew/bin/fast-ios
  /usr/local/bin/fast-ios
  "$HOME/.local/bin/fast-ios"
  /Applications/fast-ios.app/Contents/MacOS/fast-ios
  "$HOME/Applications/fast-ios.app/Contents/MacOS/fast-ios"
  /opt/homebrew/opt/fast-ios/bin/fast-ios
  /usr/local/opt/fast-ios/bin/fast-ios
)
for c in "${candidates[@]}"; do
  [ -n "$c" ] && [ -x "$c" ] && exec "$c" mcp "$@"
done
echo "fast-ios is not installed. Install it with: curl -fsSL https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh | bash" >&2
exit 127
