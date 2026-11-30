---
type: regex
target: {source: file, path: .eval/calls.log}
match: not_contains
flags: m
weight: 1
---

^(?:xcrun\b.*\bsimctl\b.*\b(?:boot|create)\b|(?:npx )?expo run:ios)|--max-pressure\b
