# Contributing to fast-ios

Thanks for helping. fast-ios is a Rust workspace; the crate map and the rules
every crate follows (stdout is only for output, every process goes through
`fios_host::shell::run`, one error type, JSON field names are a public
interface) are in [docs/architecture.md](docs/architecture.md).

## Set up

1. Install Rust with [rustup](https://rustup.rs); `rust-toolchain.toml`
   pins the version and rustup installs it on the first build. On a Mac,
   install Xcode with an iOS simulator runtime as well.
2. Turn on the pre-push hook once per clone:

   ```bash
   git config core.hooksPath .githooks
   ```

## Check your change

One command runs every check, the same one the pre-push hook runs:

```bash
cargo xtask check
```

It must pass before a pull request is merged. On Linux it checks everything
except the menu bar app, which needs a Mac. CI runs only when started by
hand, so run the check yourself. `cargo fmt --all` fixes
formatting failures. More on the tests, the conformance suite and building
the app: [docs/development.md](docs/development.md).

<details>
<summary><b>Pull requests</b>: one change each, tests, and the JSON and MCP contract</summary>

## Pull requests

- Keep each pull request to one change, with tests for new behaviour. Tests
  never touch real simulators or your fast-ios state: use `fios-fake` and a
  temp `FASTIOS_STATE_DIR`.
- JSON output and MCP tool schemas are a contract with scripts and agents.
  Add fields freely; never rename or remove one without bumping
  `schemaVersion`. The conformance suite (`tests/conformance`) catches
  changes to help pages, exit codes and JSON shapes.
- New dependencies go in `[workspace.dependencies]` in the root
  `Cargo.toml` with an explicit version.
- A change users would notice gets one short line at the top of
  [CHANGELOG.md](CHANGELOG.md), under `## Unreleased`.

</details>

## Reporting a bug

Open an issue with what you ran, what you expected, what happened, and the
output of `fast-ios doctor`.

## License of contributions

fast-ios is licensed under
[PolyForm Noncommercial 1.0.0](LICENSE), and Aaryan Porwal sells commercial
licenses separately. By opening a pull request you agree that your
contribution is licensed under those same terms, and that Aaryan Porwal may
also license it to others commercially.
