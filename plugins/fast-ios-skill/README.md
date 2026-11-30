# fast-ios (skill only)

This is the version of the fast-ios plugin listed in Anthropic's directory.
It has the fast-ios skill and the `/fast-ios-skill:run` command, and nothing
that runs on its own.

It needs a Mac with fast-ios installed: see the Install section of
https://github.com/aaryanporwal/fast-ios. It does nothing on claude.ai or in
Cowork, which have no iOS simulator.

The full plugin adds the fast-ios MCP server and a check that stops the agent
from starting its own full simulators. Install it from fast-ios's own
marketplace instead, with the two commands in that README. Use one of the
two plugins, not both.

The skill here is a copy of `plugins/fast-ios/skills/fast-ios/SKILL.md`;
`scripts/check.sh` fails if the two differ.
