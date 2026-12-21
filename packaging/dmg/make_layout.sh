#!/bin/bash
# Regenerates packaging/dmg/DS_Store (the DMG window layout) with dmgbuild.
# Run on a Mac after changing layout.py or the art size:
#   packaging/dmg/make_layout.sh [title-bar-height]
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'hdiutil detach -quiet "$work/mnt" 2>/dev/null || true; rm -rf "$work"' EXIT

python3 -m venv "$work/venv"
"$work/venv/bin/pip" install -q dmgbuild
mkdir -p "$work/fast-ios.app"
tiffutil -cathidpicheck "$here/background.png" "$here/background@2x.png" -out "$work/background.tiff" >/dev/null
"$work/venv/bin/dmgbuild" -s "$here/layout.py" \
  -D app="$work/fast-ios.app" -D background="$work/background.tiff" -D title_bar="${1:-32}" \
  fast-ios "$work/layout.dmg"
mkdir "$work/mnt"
hdiutil attach -quiet -nobrowse -mountpoint "$work/mnt" "$work/layout.dmg"
cp "$work/mnt/.DS_Store" "$here/DS_Store"
echo "wrote $here/DS_Store"
