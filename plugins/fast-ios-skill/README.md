# fast-ios (skill only)

This is the fast-ios plugin listed in Anthropic's directory. It has the
fast-ios skill and the `/fast-ios-skill:run` command, and nothing that runs
on its own.

It needs a Mac with the `fast-ios` command installed: see the Install
section of https://github.com/aaryanporwal/fast-ios. It does nothing on
claude.ai or in Cowork, which have no iOS simulator.

The skill here is made from `plugins/fast-ios/skills/fast-ios/SKILL.md` by
`scripts/directory-skill.sh`; `cargo xtask check` fails if it is out of date.
