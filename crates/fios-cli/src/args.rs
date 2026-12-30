//! The command line, parsed by clap.
//!
//! clap reads every command line: the command, its options and values,
//! `--help`, the "did you mean" tips and the shell completions. The
//! interface is written down once, in the command table (`spec`, `hidden`)
//! and the MCP tools' arguments (`tools`); [`cli`] builds the clap command
//! from them, so a new option in either shows up everywhere.

use clap::builder::{PossibleValue, PossibleValuesParser, StyledStr, Styles, ValueHint};
use clap::error::ErrorKind;
use clap::{Arg, ArgAction, ArgMatches, ColorChoice, Command};

use fios_core::FiosError;

use crate::spec::{self, CommandSpec};
use crate::{hidden, style, tools};

/// The program name in usage lines and completion scripts.
pub const BIN: &str = "fast-ios";

/// Listed first in `fast-ios help`.
pub const EVERYDAY: [&str; 7] = ["lane", "on", "off", "status", "run", "shot", "doctor"];

/// Other names that run a command, as `(command, alias)`. Kept out of the
/// help: they catch habits from other tools.
const ALIASES: [(&str, &str); 2] = [("update", "upgrade"), ("shot", "screenshot")];

/// Options every command takes. `--help` comes from clap.
const GLOBAL: [&str; 4] = ["--set", "--json", "--verbose", "--no-color"];

/// The words of `fast-ios lane <subcommand>`.
pub const LANE_SUBCOMMANDS: [&str; 7] = ["start", "list", "shot", "tree", "tap", "type", "stop"];

/// The tool-only options (the `--json` path maps them onto MCP tool
/// arguments) that the help table does not describe.
fn tool_only_help(flag: &str) -> Option<&'static str> {
    Some(match flag {
        "--full" => "Turn off every catalog service when no app is given.",
        "--owner" => "Free-text owner id, shown by `fast-ios leases`.",
        "--pid" => "The lease ends when this process exits. Default: the caller.",
        "--need-mb" => "Memory one more simulator needs, in MB. Default 1500.",
        "--reserve-mb" => "Memory that must stay free, in MB. Default 2048.",
        "--allow-existing" => "Also lease shut-down simulators fast-ios did not create.",
        _ => return None,
    })
}

/// Colours of the help and errors: the tiger's orange for commands and
/// options, red for the error, as in the rest of the output (the same
/// codes as `style`, at the depth the terminal takes).
fn styles() -> Styles {
    use anstyle::{Ansi256Color, AnsiColor, Color, Style};
    let basic = style::out().depth != style::Depth::Palette256 && style::err().depth != style::Depth::Palette256;
    let (accent, bad) = if basic {
        (Color::Ansi(AnsiColor::Yellow), Color::Ansi(AnsiColor::Red))
    } else {
        (Color::Ansi256(Ansi256Color(166)), Color::Ansi256(Ansi256Color(160)))
    };
    let accent = Style::new().fg_color(Some(accent));
    let bad = Style::new().fg_color(Some(bad)).bold();
    Styles::styled()
        .header(Style::new().bold())
        .usage(Style::new().bold())
        .literal(accent.bold())
        .placeholder(accent)
        .valid(accent)
        .invalid(bad)
        .error(bad)
}

fn value_hint(value_name: &str) -> ValueHint {
    if value_name.contains("app") || value_name.contains("path") || value_name == "file" {
        ValueHint::AnyPath
    } else if value_name.contains("folder") || value_name == "dir" {
        ValueHint::DirPath
    } else {
        ValueHint::Other
    }
}

fn global_args() -> Vec<Arg> {
    let args = vec![
        Arg::new("set")
            .long("set")
            .value_name("path")
            .value_hint(ValueHint::DirPath)
            .global(true)
            .help("Use a custom CoreSimulator device set."),
        Arg::new("json")
            .long("json")
            .action(ArgAction::SetTrue)
            .global(true)
            .help("Print JSON on stdout (errors too)."),
        Arg::new("verbose")
            .long("verbose")
            .action(ArgAction::SetTrue)
            .global(true)
            .help("Say more: file paths, counts, the light set, the helper's log."),
        Arg::new("no-color")
            .long("no-color")
            .action(ArgAction::SetTrue)
            .global(true)
            .help("Plain text, no colour (also NO_COLOR=1)."),
    ];
    args.into_iter().map(|a| a.help_heading("Global options")).collect()
}

/// A command's positional arguments, in order: `(id, arg)`. Ids start with
/// `@` so they never clash with an option of the same name.
fn positionals(name: &str) -> Vec<Arg> {
    let one = |id: &'static str, value: &'static str| {
        Arg::new(id).value_name(value).value_hint(value_hint(value)).action(ArgAction::Set).help(match value {
            "simulator" => spec::SIMULATOR_NOTE,
            "app|folder" => "Built .app, DerivedData folder, Build/Products or project folder.",
            "udid" => "The leased simulator's UDID (`fast-ios leases` lists them).",
            "action" if name == "apps" => "list (default), why <project>, add <app>, or clear [<fingerprint>].",
            "action" => "on, off, or status (default).",
            "position" => "How far to fold it. Leave out to only see how it is folded now.",
            "target" => "why: the project folder. add: the built .app. clear: one fingerprint (default all).",
            "shell" => "The shell to print the script for.",
            "command" => "The command to explain.",
            _ => "",
        })
    };
    let choices = |id: &'static str, value: &'static str, words: &[&'static str]| {
        one(id, value).value_parser(PossibleValuesParser::new(words.iter().copied()))
    };
    match name {
        "lane" => vec![
            choices("@subcommand", "subcommand", &LANE_SUBCOMMANDS).help("What to do with the lanes."),
            Arg::new("@args")
                .value_name("args")
                .num_args(1..)
                .action(ArgAction::Append)
                .help("start: <app.app | bundle id>. tap: <x> <y> in points. type: the text."),
        ],
        "slim" | "off" | "measure" | "heal" => vec![one("@simulator", "simulator")],
        "fold" => {
            vec![one("@simulator", "simulator"), choices("@position", "position", &["closed", "half-open", "open"])]
        }
        "profile" => vec![one("@app", "app|folder")],
        "release" => vec![one("@udid", "udid")],
        "apps" => vec![choices("@action", "action", &["list", "why", "add", "clear"]), one("@target", "target")],
        "analytics" => vec![choices("@action", "action", &["on", "off", "status"])],
        "completions" => vec![choices("@shell", "shell", &["zsh", "fish", "bash"]).required(true)],
        "help" => vec![one("@command", "command").value_parser(PossibleValuesParser::new(help_targets()))],
        _ => vec![],
    }
}

/// What `fast-ios help <command>` accepts: every command, aliases hidden.
fn help_targets() -> Vec<PossibleValue> {
    let mut out: Vec<PossibleValue> = spec::commands().iter().map(|c| PossibleValue::new(c.name)).collect();
    out.extend(hidden::commands().iter().map(|c| PossibleValue::new(c.name).hide(true)));
    out.extend(ALIASES.iter().map(|(_, alias)| PossibleValue::new(*alias).hide(true)));
    out
}

/// One option as clap sees it.
fn option_arg(flag: &str, value: Option<&str>, help: Option<String>, repeatable: bool) -> Arg {
    let id = flag.trim_start_matches('-').to_string();
    let arg = Arg::new(id.clone()).long(id);
    let arg = match value {
        Some(v) => {
            let arg = arg.value_name(v.to_string()).value_hint(value_hint(v));
            if repeatable { arg.action(ArgAction::Append) } else { arg.action(ArgAction::Set) }
        }
        None => arg.action(ArgAction::SetTrue),
    };
    match help {
        Some(h) => arg.help(h),
        None => arg.hide(true),
    }
}

/// Every option of `name`: its help entry's, then the arguments of its MCP
/// tool that the entry leaves out (the `--json` path reads them).
fn option_args(name: &str, c: &CommandSpec) -> Vec<Arg> {
    let tool = tools::named(name);
    let repeatable = |flag: &str| {
        tool.and_then(|t| t.arg(&tools::camel_case(&flag[2..]))) == Some(tools::ArgType::Array)
            || matches!(flag, "--keep" | "--grant" | "--tap" | "--swipe" | "--hold")
    };
    let mut out: Vec<Arg> = Vec::new();
    let mut seen: Vec<String> = GLOBAL.iter().map(|g| g.to_string()).collect();
    for o in &c.options {
        if seen.iter().any(|s| s == o.flag) {
            continue;
        }
        seen.push(o.flag.to_string());
        out.push(option_arg(o.flag, o.value, Some(o.help.clone()), repeatable(o.flag)));
    }
    if let Some(t) = tool {
        for (arg, kind) in &t.args {
            let flag = format!("--{}", tools::kebab(arg));
            if t.positional.contains(arg) || seen.contains(&flag) {
                continue;
            }
            seen.push(flag.clone());
            let value = (*kind != tools::ArgType::Boolean).then(|| match *arg {
                "owner" => "id".to_string(),
                "needMb" | "reserveMb" => "MB".to_string(),
                other => tools::kebab(other),
            });
            let help = tool_only_help(&flag).map(String::from);
            out.push(option_arg(&flag, value.as_deref(), help, *kind == tools::ArgType::Array));
        }
    }
    out
}

/// `  $ fast-ios …` lines under an "Examples:" header, after the details
/// when `long` (`--help`; `-h` leaves them out).
fn after_help(c: &CommandSpec, long: bool) -> StyledStr {
    let header = styles().get_header().render();
    let reset = styles().get_header().render_reset();
    let mut text = String::new();
    if long && !c.details.is_empty() {
        text += &format!("{header}Details:{reset}\n{}\n\n", wrap(&c.details, 100));
    }
    if !c.examples.is_empty() {
        text += &format!("{header}Examples:{reset}");
        for e in &c.examples {
            text += &format!("\n  $ {e}");
        }
    }
    StyledStr::from(text.trim_end().to_string())
}

/// Word wrap at `width` columns (clap leaves after-help text as written).
fn wrap(text: &str, width: usize) -> String {
    let width = style::terminal_width().unwrap_or(width).clamp(40, width);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        if !line.is_empty() && line.chars().count() + word.chars().count() + 1 > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    lines.push(line);
    lines.join("\n")
}

fn subcommand(c: &CommandSpec, order: usize, hide: bool) -> Command {
    let mut cmd = Command::new(c.name)
        .about(c.summary)
        .override_usage(c.synopsis)
        .display_order(order)
        .hide(hide)
        .args_override_self(true)
        .args(option_args(c.name, c))
        .args(positionals(c.name));
    if !c.examples.is_empty() || !c.details.is_empty() {
        cmd = cmd.after_help(after_help(c, false)).after_long_help(after_help(c, true));
    }
    for (command, alias) in ALIASES {
        if command == c.name {
            cmd = cmd.alias(alias);
        }
    }
    cmd
}

/// The whole command line interface.
pub fn cli() -> Command {
    // Colour is decided by `style` (NO_COLOR, --no-color, FORCE_COLOR, …):
    // app.rs prints clap's styled text with or without escape codes.
    let mut root = Command::new(BIN)
        .about(format!("{BIN} {}: light iOS simulators.", crate::VERSION))
        .after_help(
            "`fast-ios <command> --help` explains one command. `fast-ios` alone shows where you are.\n\
             <simulator> is a UDID, a unique simulator name, or \"booted\".\n\
             Exit codes: 0 ok, 1 failed, 2 no simulator started (memory short or queue), 64 bad arguments.",
        )
        .disable_help_subcommand(true)
        .disable_version_flag(true)
        .styles(styles())
        .color(ColorChoice::Never)
        .max_term_width(100)
        .args(global_args())
        .arg(Arg::new("version").long("version").short('V').action(ArgAction::SetTrue).help("Print the version."));
    let mut order = 0;
    let mut next = || {
        order += 1;
        order
    };
    for name in EVERYDAY {
        if let Some(c) = spec::find(name) {
            root = root.subcommand(subcommand(c, next(), false));
        }
    }
    for c in spec::commands().iter().filter(|c| !EVERYDAY.contains(&c.name)) {
        root = root.subcommand(subcommand(c, next(), false));
    }
    root =
        root.subcommand(Command::new("version").about("Print the fast-ios version.").display_order(next())).subcommand(
            Command::new("help")
                .about("Show help for fast-ios or one command (--json: the long usage, for agents).")
                .display_order(next())
                .args(positionals("help")),
        );
    for c in hidden::commands() {
        root = root.subcommand(subcommand(c, next(), true));
    }
    root
}

/// The command `word` names (an alias names its command), if any.
pub fn canonical(word: &str) -> Option<String> {
    cli().find_subcommand(word).map(|c| c.get_name().to_string())
}

/// The long help of one command (`fast-ios <command> --help`), or of
/// fast-ios itself.
pub fn long_help(command: Option<&str>) -> StyledStr {
    let mut root = cli();
    root.build();
    match command.and_then(|w| root.find_subcommand_mut(w)) {
        Some(sub) => sub.render_long_help(),
        None => root.render_long_help(),
    }
}

/// A clap error in one line, for `--json` errors: no "error:" prefix, no
/// usage block, the tip kept.
pub fn one_line(e: &clap::Error) -> String {
    let text = e.render().to_string();
    let parts: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Usage:") && !l.starts_with("For more information"))
        .collect();
    let joined = parts.join(" ");
    joined.strip_prefix("error: ").unwrap_or(&joined).to_string()
}

/// Whether a clap "error" is really help or a version to print.
pub fn is_display(e: &clap::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    )
}

/// Parses the words after the program name.
pub fn parse(argv: &[String]) -> Result<ArgMatches, clap::Error> {
    cli().try_get_matches_from(std::iter::once(BIN.to_string()).chain(argv.iter().cloned()))
}

/// Typed access to one command's options and positional arguments.
#[derive(Debug, Clone)]
pub struct Parsed {
    m: ArgMatches,
    positional_ids: Vec<String>,
}

impl Parsed {
    /// The matches of `command` (or of fast-ios itself when None).
    pub fn new(command: Option<&str>, m: ArgMatches) -> Self {
        let positional_ids =
            command.map(|c| positionals(c).iter().map(|a| a.get_id().to_string()).collect()).unwrap_or_default();
        Self { m, positional_ids }
    }

    /// Parses `fast-ios <command> <words…>` and returns that command's
    /// options (for tests and callers that build a command line).
    pub fn of(command: &str, words: &[String]) -> Result<Self, FiosError> {
        let argv: Vec<String> = std::iter::once(command.to_string()).chain(words.iter().cloned()).collect();
        let m = parse(&argv).map_err(|e| FiosError::usage(one_line(&e)))?;
        let (name, sub) = m.subcommand().ok_or_else(|| FiosError::usage(format!("no command {command}")))?;
        Ok(Self::new(Some(name), sub.clone()))
    }

    /// The last value given for `flag` (`--app`).
    pub fn value(&self, flag: &str) -> Option<String> {
        self.values(flag).pop()
    }

    /// Every value given for `flag`, in order (`--keep a --keep b`).
    pub fn values(&self, flag: &str) -> Vec<String> {
        let id = flag.trim_start_matches('-');
        match self.m.try_get_occurrences::<String>(id) {
            Ok(Some(occ)) => occ.flat_map(|o| o.cloned().collect::<Vec<_>>()).collect(),
            _ => Vec::new(),
        }
    }

    /// `shot`'s taps, swipes and holds as `(flag, value)`, in the order
    /// written.
    pub fn shot_steps(&self) -> Vec<(&'static str, String)> {
        let mut out: Vec<(usize, &'static str, String)> = Vec::new();
        for flag in ["--tap", "--swipe", "--hold", "--steps"] {
            if self.has(flag)
                && let Some(at) = self.m.indices_of(flag.trim_start_matches('-'))
            {
                out.extend(at.zip(self.values(flag)).map(|(i, v)| (i, flag, v)));
            }
        }
        out.sort_by_key(|(i, ..)| *i);
        out.into_iter().map(|(_, flag, v)| (flag, v)).collect()
    }

    /// `flag` was given on the command line.
    pub fn has(&self, flag: &str) -> bool {
        let id = flag.trim_start_matches('-');
        self.m.try_contains_id(id).unwrap_or(false)
            && self.m.value_source(id) == Some(clap::parser::ValueSource::CommandLine)
    }

    /// The positional arguments, in order.
    pub fn positional(&self) -> Vec<String> {
        self.positional_ids.iter().flat_map(|id| self.values(id)).collect()
    }

    pub fn first_positional(&self) -> Option<String> {
        self.positional().into_iter().next()
    }
}

/// `--swipe up` as the step it is: `swipe up`. `--steps` has whole steps.
pub fn step_text(flag: &str, value: &str) -> String {
    match flag {
        "--steps" => value.to_string(),
        _ => format!("{} {value}", flag.trim_start_matches('-')),
    }
}

/// `90s`, `30m`, `2h`, or a bare number of minutes, in seconds.
pub fn parse_duration(s: &str) -> Option<f64> {
    let last = s.chars().last()?;
    let unit = match last {
        's' => Some(1.0),
        'm' => Some(60.0),
        'h' => Some(3600.0),
        _ => None,
    };
    if let Some(unit) = unit
        && let Some(n) = tools::parse_double(&s[..s.len() - 1])
    {
        return Some(n * unit);
    }
    tools::parse_double(s).map(|n| n * 60.0)
}

/// `fast-ios completions <shell>`: clap_complete's script for that shell.
pub fn completions(shell: &str) -> Result<String, FiosError> {
    use clap_complete::Shell;
    let shell = match shell {
        "zsh" => Shell::Zsh,
        "fish" => Shell::Fish,
        "bash" => Shell::Bash,
        _ => return Err(FiosError::usage(format!("completions needs zsh, fish or bash; got \"{shell}\"."))),
    };
    let mut out: Vec<u8> = Vec::new();
    clap_complete::generate(shell, &mut cli(), BIN, &mut out);
    String::from_utf8(out).map_err(|e| FiosError::internal(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(words: &[&str]) -> Vec<String> {
        words.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_command_line_interface_is_valid() {
        cli().debug_assert();
    }

    #[test]
    fn options_and_positionals() {
        let p = Parsed::of("slim", &w(&["booted", "--app", "x.app", "--keep", "a", "--keep", "b", "--boot"])).unwrap();
        assert_eq!(p.value("--app").as_deref(), Some("x.app"));
        assert_eq!(p.values("--keep"), vec!["a", "b"]);
        assert!(p.has("--boot") && !p.has("--full"));
        assert_eq!(p.first_positional().as_deref(), Some("booted"));
        // `--flag=value` works too, and a repeated option keeps the last value.
        let p = Parsed::of("run", &w(&["--ttl=5m", "--ttl", "10m", "--headless"])).unwrap();
        assert_eq!(p.value("--ttl").as_deref(), Some("10m"));
        assert!(p.has("--headless"));
        // Global options are seen by the command.
        assert!(Parsed::of("status", &w(&["--verbose"])).unwrap().has("--verbose"));
    }

    #[test]
    fn lane_words_around_options() {
        let p = Parsed::of("lane", &w(&["type", "hello", "--lane", "l-1", "world"])).unwrap();
        assert_eq!(p.positional(), vec!["type", "hello", "world"]);
        assert_eq!(p.value("--lane").as_deref(), Some("l-1"));
    }

    #[test]
    fn mistakes_get_a_tip() {
        let e = parse(&w(&["updte"])).unwrap_err();
        assert!(one_line(&e).contains("'update'"), "{}", one_line(&e));
        let e = parse(&w(&["on", "--dryrun"])).unwrap_err();
        assert!(one_line(&e).contains("--dry-run"), "{}", one_line(&e));
        let e = parse(&w(&["lane", "strat"])).unwrap_err();
        assert!(one_line(&e).contains("'start'"), "{}", one_line(&e));
        assert!(!one_line(&e).contains("Usage:"));
    }

    #[test]
    fn aliases_name_their_command() {
        assert_eq!(canonical("upgrade").as_deref(), Some("update"));
        assert_eq!(canonical("screenshot").as_deref(), Some("shot"));
        assert_eq!(canonical("status").as_deref(), Some("status"));
        assert_eq!(canonical("nope"), None);
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90s"), Some(90.0));
        assert_eq!(parse_duration("30m"), Some(1800.0));
        assert_eq!(parse_duration("2h"), Some(7200.0));
        assert_eq!(parse_duration("5"), Some(300.0));
        assert_eq!(parse_duration("x"), None);
        assert_eq!(parse_duration(""), None);
    }
}
