//! The long usage that `fast-ios help --json` carries for agents. Help
//! for people (`fast-ios help`, `fast-ios <command> --help`) is clap's,
//! built in `args`.

use crate::spec;

const SHOT_USAGE: &str = r#"  fast-ios shot --app <app|folder> [--udid <simulator>] [--url <deep link>]
                [--wait <seconds|text>] [--out <dir>] [--max-width <px>] [--scale <0-1>]
                [--grant <permission>]... [--no-tree] [--no-session] [--json]
      Install (if changed), launch and screenshot the app, with its
      accessibility tree. One call, for agents checking a UI change.
      The first tree on a simulator takes 10 to 25 s; the runner then
      stays up for 5 min (FASTIOS_SHOT_IDLE) and later trees take about 1 s.
  fast-ios fold <simulator> [closed|half-open|open] [--angle <0-180>] [--orientation <orientation>]
      Fold, unfold or turn an iPhone Duo simulator; alone, say how it is folded."#;

const USAGE_HEAD: &str = r#"fast-ios: lighter iOS simulators, with the services your app needs and nothing else.

USAGE
  fast-ios lane start <app|bundle id> [--count N] [--sim <udid>]
  fast-ios lane shot|tree|tap|type|stop [--lane <id>] ...
      Run copies of the app inside one shared simulator, each with its own
      screen, state and input; then screenshot, read, tap and type in each.
      The first choice for agents. Lease a whole simulator for alerts,
      push, URL opens, extensions, the keyboard, Metal or gestures.
  fast-ios run [--app <app|folder>] [--url <url>] [--headless]
      Get a light simulator, install and open the app, show the Simulator
      window, print the UDID. With no --app, uses the newest simulator build
      of the project in this folder.
  fast-ios template [--build | --remove]
      Light templates that new pool simulators are copied from (skips first start).
  fast-ios pool --size N [--app <app|folder>]
      Keep N light simulators running and free, so the next run skips the start.
  fast-ios doctor
      Check Xcode, runtimes, memory and conflicting tools; a fix for each problem.
  fast-ios bench [--only full,fast-ios,simslim]
      Measure full vs fast-ios vs simslim on throwaway simulators.
  fast-ios profile <app|folder> [--keep <category|label>]... [--json]
      Show which services the app needs, and why. <folder> may be DerivedData,
      Build/Products, or your project folder (newest simulator .app wins).
  fast-ios slim <simulator> [--app <app|folder>] [--keep <category|label>]... [--full] [--boot]
      Make one simulator light for an app. A running one is made light in
      place (restarted only if a service must come back on); a stopped one
      starts light next time. Without --app, uses the last app's
      light set, or --full (every service fast-ios knows off).
  fast-ios off [<simulator>] [--boot]
      Make simulators full again: remove every change fast-ios made.
  fast-ios update [--check]
      Update fast-ios to the newest release, the way it was installed.
  fast-ios uninstall [--dry-run]
      Remove every trace of fast-ios from this Mac.
  fast-ios status [--verbose]
      List simulators: running or not, light or full, memory, who holds each,
      and agents waiting for one (and why, when memory is low).
  fast-ios measure <simulator>
      Process count and summed `footprint` memory of a running simulator.
  fast-ios watch [--app <app|folder>] [--full]
      Make each new simulator light before its first start. Runs until Ctrl-C.
  fast-ios catalog
      Every service fast-ios may disable, by category, with what breaks."#;

const USAGE_TAIL: &str = r#"  fast-ios mcp
      MCP server over stdio, for AI coding agents. Tools = the commands above.
  fast-ios completions <zsh|fish|bash>
      Print a shell completion script.

<simulator> is a UDID, a unique simulator name, or "booted".
Every command takes --set <path> for a custom CoreSimulator device set,
--json for machine-readable output (errors too), and --help.
Exit codes: 0 ok, 1 failed, 2 no simulator started (memory short or queue), 64 bad arguments."#;

const LEASE_USAGE: &str = r#"  fast-ios lease [--app <app|folder>] [--runtime <id|"iOS 27.0">] [--device-type <id|name>]
                 [--udid <simulator>] [--env <name>] [--ttl 30m] [--owner <id>] [--pid <pid>]
                 [--wait-for-memory 5m] [--need-mb 1500] [--reserve-mb 2048]
                 [--max-pressure normal|warning] [--allow-existing] [--json]
      Get a light, running simulator. Reuses a free running one, starts a
      stopped one, or creates one, in that order. The lease ends at release, when the
      TTL passes, when the owner process exits (--pid, else the caller), or
      once the simulator has been off for 10 minutes.
      When the Mac is short of memory it frees what it can (idle simulators,
      Metro and xcodebuild left by agents that exited) and waits in a
      first-come line, up to 5 min (--wait-for-memory; 0 stops at once with
      exit code 2), saying why about every 20 s. --udid waits for that one
      simulator; --env staging prefers one already signed in to staging.
  fast-ios release <udid> [--shutdown] [--json]
  fast-ios leases [--json]"#;

const HEAL_USAGE: &str = r#"  fast-ios heal <simulator> --app <bundle id|.app> [--seconds N] [--cooldown 30] [--max-repairs 10] [--json]
      Follow the simulator's log; when the app fails to reach a service fast-ios
      turned off, turn it on live (no reboot) and save it to the app's profile.
      Runs until Ctrl-C unless --seconds. --json prints one event per line.
  fast-ios repairs [--udid <udid>] [--bundle-id <id>] [--json]
      Services heal turned on, and what each app learned.
  fast-ios slim … --strict
      Keep only what the app declares, not what its libraries link; pair with heal.
  fast-ios watch --heal <bundle id|.app>
      Also heal every running simulator in the set that fast-ios made light."#;

/// The long usage: every command with its main options.
pub fn full_usage() -> String {
    format!("{USAGE_HEAD}\n{SHOT_USAGE}\n{USAGE_TAIL}\n{LEASE_USAGE}\n{HEAL_USAGE}")
}

/// `fast-ios help --json`.
pub fn help_json() -> serde_json::Value {
    // The lane tools are the subcommands of `lane`.
    let mut json_commands: Vec<String> =
        crate::tools::names().iter().filter(|s| !s.starts_with("lane_")).map(|s| s.to_string()).collect();
    json_commands.extend(["lane", "watch", "help", "bench", "update"].map(String::from));
    serde_json::json!({
        "schemaVersion": fios_core::SCHEMA_VERSION,
        "usage": full_usage(),
        "jsonCommands": json_commands,
        "helpCommands": spec::commands().iter().map(|c| c.name).collect::<Vec<_>>(),
    })
}
