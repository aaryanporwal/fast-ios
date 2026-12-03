#!/bin/bash
# Prints fast-ios's version, read from the one place it is set: `version` in
# the [workspace.package] table of Cargo.toml. (`cargo xtask version` prints
# the same.)
cd "$(dirname "$0")/.."
awk '
  /^\[/ { in_pkg = ($0 ~ /^\[workspace\.package\][[:space:]]*$/); next }
  in_pkg && /^[[:space:]]*version[[:space:]]*=/ {
    sub(/^[^"]*"/, ""); sub(/".*$/, ""); print; exit
  }
' Cargo.toml
