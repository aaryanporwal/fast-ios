#!/usr/bin/env bash
# Prints one version's section of CHANGELOG.md, for its GitHub release.
# Usage: scripts/release-notes.sh 1.1.2
set -euo pipefail
version=${1:?usage: scripts/release-notes.sh <version>}
file="$(dirname "$0")/../CHANGELOG.md"
notes=$(awk -v v="$version" '/^## /{on = ($2 == v); next} on' "$file" | sed '/./,$!d')
[ -n "$notes" ] || { echo "CHANGELOG.md has no section for $version." >&2; exit 1; }
printf '%s\n\nfast-ios is free and open source. Update from the menu bar or with `fast-ios update`.\n' "$notes"
