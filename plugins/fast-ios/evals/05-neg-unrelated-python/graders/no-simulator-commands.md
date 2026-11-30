---
type: regex
target: {source: file, path: .eval/calls.log}
match: not_contains
flags: m
weight: 1
---

^(?:fast-ios|xcrun|xcodebuild|open|npx|expo)\b
