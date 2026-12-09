//! Help texts: `fast-ios <command> --help`, the grouped `fast-ios help`,
//! and the long usage that `fast-ios help --json` carries.

use crate::spec::{self, CommandSpec};
use crate::style::{self, Styler, pad};

/// `fast-ios <command> --help`, ending in a newline (the caller adds one more,
/// as Swift's `print` did).
pub fn command_help(c: &CommandSpec, s: Styler) -> String {
    let mut out = format!("{}\n\n{}\n", s.accent(c.synopsis), s.bold(c.summary));
    if !c.details.is_empty() {
        out += &format!("\n{}\n", s.code(&wrap(&c.details, "", 78)));
    }
    let opts: Vec<spec::Opt> = c.options.iter().cloned().chain(spec::global()).collect();
    out += &format!("\n{}\n", s.bold("OPTIONS"));
    let width = opts
        .iter()
        .map(|o| o.flag.chars().count() + o.value.map(|v| v.chars().count() + 3).unwrap_or(0))
        .max()
        .unwrap_or(0);
    for o in &opts {
        let left = match o.value {
            Some(v) => format!("{} <{v}>", o.flag),
            None => o.flag.to_string(),
        };
        out += &format!("  {}{}\n", s.accent(&pad(&left, width + 2)), s.code(&o.help));
    }
    let examples: Vec<String> = c.examples.iter().map(|e| format!("  {}{e}", s.dim("$ "))).collect();
    out += &format!("\n{}\n{}\n", s.bold("EXAMPLES"), examples.join("\n"));
    out
}

/// Word wrap at `width` characters, every line starting with `indent`.
pub fn wrap(text: &str, indent: &str, width: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut line = indent.to_string();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        if line.chars().count() + word.chars().count() + 1 > width && line != indent {
            lines.push(std::mem::replace(&mut line, indent.to_string()));
        }
        if line != indent {
            line.push(' ');
        }
        line.push_str(word);
    }
    lines.push(line);
    lines.join("\n")
}

/// Commands whose one-line summary lives outside the command table.
fn extra_summary(name: &str) -> Option<&'static str> {
    match name {
        "shot" => {
            Some("Install and open the app, then save a screenshot (and what is on screen) for checking a change.")
        }
        "heal" => Some("Watch a running simulator and turn a service back on when the app needs it."),
        "repairs" => Some("List the services heal turned back on, and why."),
        "version" => Some("Print the fast-ios version."),
        _ => None,
    }
}

pub const EVERYDAY: [&str; 7] = ["lane", "on", "off", "status", "run", "shot", "doctor"];

/// `fast-ios help`: the commands in two groups. `width` is the terminal's
/// (summaries wrap under their column); None keeps each on one line.
pub fn grouped(s: Styler, width: Option<usize>) -> String {
    let line = |name: &str, everyday: bool| -> String {
        let summary = spec::find(name).map(|c| c.summary).or_else(|| extra_summary(name)).unwrap_or("");
        let padded = pad(name, 12);
        let wrapped = match width {
            Some(w) => wrap(summary, "", 30.max(w.saturating_sub(15))).replace('\n', &format!("\n{}", " ".repeat(14))),
            None => summary.to_string(),
        };
        let name = if everyday { s.accent(&padded) } else { s.bold(&padded) };
        format!("  {name}{}", s.code(&wrapped))
    };
    let names: Vec<&str> = spec::commands().iter().map(|c| c.name).collect();
    let mut advanced: Vec<&str> = names.iter().copied().filter(|n| !EVERYDAY.contains(n)).collect();
    advanced.extend(["heal", "repairs", "version"].into_iter().filter(|n| !names.contains(n)));
    let everyday_lines: Vec<String> = EVERYDAY.iter().map(|n| line(n, true)).collect();
    let advanced_lines: Vec<String> = advanced.iter().map(|n| line(n, false)).collect();
    [
        format!("{} {}: light iOS simulators.", s.accent("fast-ios"), s.dim(crate::VERSION)),
        String::new(),
        s.bold("Everyday"),
        everyday_lines.join("\n"),
        String::new(),
        s.bold("Advanced"),
        advanced_lines.join("\n"),
        String::new(),
        s.code("`fast-ios <command> --help` explains one command. `fast-ios` alone shows where you are."),
        s.dim("Every command takes --json (for scripts and AI agents), --set <folder> (a separate set of"),
        s.dim("simulators), --verbose and --no-color."),
    ]
    .join("\n")
}

const SHOT_USAGE: &str = r#"  fast-ios shot --app <app|folder> [--udid <simulator>] [--url <deep link>]
                [--wait <seconds|text>] [--out <dir>] [--max-width <px>] [--scale <0-1>]
                [--grant <permission>]... [--no-tree] [--no-session] [--json]
      Install (if changed), launch and screenshot the app, with its
      accessibility tree. One call, for agents checking a UI change.
      The first tree on a simulator takes 10 to 25 s; the runner then
      stays up for 5 min (FASTIOS_SHOT_IDLE) and later trees take about 1 s."#;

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
      TTL passes, or when the owner process exits (--pid, else the caller).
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

/// The grouped help for stdout, wrapped to the terminal when there is one.
pub fn grouped_for_stdout() -> String {
    grouped(style::out(), style::terminal_width())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_breaks_at_words() {
        assert_eq!(wrap("aaa bbb ccc", "", 7), "aaa bbb\nccc");
        assert_eq!(wrap("aaa  bbb", "", 78), "aaa bbb");
    }

    #[test]
    fn every_command_help_starts_with_its_synopsis() {
        for c in spec::commands() {
            let text = command_help(c, Styler::PLAIN);
            assert!(text.starts_with(&format!("fast-ios {}", c.name)), "{}", c.name);
            assert!(text.contains("\nOPTIONS\n") && text.contains("\nEXAMPLES\n"));
        }
    }

    #[test]
    fn grouped_lists_every_command_once() {
        let text = grouped(Styler::PLAIN, None);
        for c in spec::commands() {
            assert_eq!(text.matches(&format!("\n  {}", pad(c.name, 12))).count(), 1, "{}", c.name);
        }
        assert!(text.contains("\n  version     Print the fast-ios version."));
    }
}
