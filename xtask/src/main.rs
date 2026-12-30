//! Build tasks for fast-ios, run as `cargo xtask <task>`:
//!
//! - `bundle`: release binaries for Apple silicon and Intel, joined with
//!   `lipo`, assembled into `fast-ios.app`, signed, optionally notarized,
//!   and zipped as `dist/fast-ios-<version>.zip`.
//! - `dmg`: `dist/fast-ios-<version>.dmg` from the bundled app.
//! - `appcast`: `dist/appcast.xml`, the signed feed Sparkle updates from.
//! - `smoke`: open the bundled app, click through it, and update an older copy.
//! - `check`: every check that runs before a push.
//! - `wasm`: the website's app checker, `site/src/checker/fios.wasm`.
//! - `version`: print the workspace version.
#![allow(clippy::print_stdout)]

mod bundle;
mod check;
mod dmg;
mod smoke;
mod smoke_update;
mod sparkle;
mod util;
mod wasm;

use std::process::ExitCode;

const USAGE: &str = "\
cargo xtask <task> [options]

TASKS
  bundle [--arch universal|arm64|x86_64|native]
      Build fast-ios.app (target/bundle/fast-ios.app) and
      dist/fast-ios-<version>.zip. Default: universal.
  dmg [--build]
      Build dist/fast-ios-<version>.dmg from target/bundle/fast-ios.app,
      with the window layout from packaging/dmg/DS_Store. --build runs
      `bundle` first.
  appcast
      Write dist/appcast.xml for the bundled app and its zip. Attach it to
      the GitHub release: the app finds updates through it.
  smoke [--bin <path>] [--no-update]
      Open the bundled app, click through onboarding and the panel, and quit;
      then update an older copy of it with its own Update button. Fails when
      it crashes, hangs, or the old copy keeps running. Takes the screen for
      about a minute. --bin tests another FastIOSBar. --no-update leaves the
      update out: it needs the Sparkle key.
  check [--conformance]
      Plugin hook test, plugin versions, directory skill, cargo fmt, clippy
      with warnings as errors, cargo test, and the conformance suite when
      FASTIOS_BIN is set. --conformance builds the CLI and runs the suite
      against it.
  wasm
      Compile crates/fios-wasm to site/src/checker/fios.wasm, the website's
      app checker. Run it after changing the app reading or the rules.
  version
      Print the version from Cargo.toml [workspace.package].

ENVIRONMENT
  FASTIOS_BUILD        build number, the app's CFBundleVersion (default:
                       the git commit count)
  SIGN_IDENTITY        codesign identity (default: ad hoc, \"-\")
  SPARKLE_KEY_FILE     the private key that signs updates (default:
                       ~/.fast-ios-signing/sparkle-ed25519-key)
  NOTARY_PROFILE       notarytool keychain profile, or all three of:
  APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD
                       notarize the app and the DMG with these credentials
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((task, rest)) = args.split_first() else {
        eprint!("{USAGE}");
        return ExitCode::from(64);
    };
    let result = match task.as_str() {
        "bundle" => bundle::run(rest),
        "dmg" => dmg::run(rest),
        "appcast" => sparkle::run(rest),
        "smoke" => smoke::run(rest),
        "check" => check::run(rest),
        "wasm" => wasm::run(rest),
        "version" => util::workspace_version().map(|v| println!("{v}")),
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(())
        }
        other => Err(util::usage(format!("no task `{other}`"))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {}", e.message);
            ExitCode::from(e.code)
        }
    }
}
