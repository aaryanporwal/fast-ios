---
type: regex
target: {source: file, path: .eval/calls.log}
match: contains
flags: m
weight: 1
---

^xcodebuild\b.*\btest\b.*0F5A1C2E-7B3D-4E8F-9A10-B2C3D4E5F601
