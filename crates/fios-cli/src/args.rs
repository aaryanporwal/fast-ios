//! Command lines into typed values.
//!
//! The interface is defined once, in the command table (`spec`), the tools'
//! arguments (`tools`) and the global options; [`command`] builds the clap
//! command tree from them and clap does the typed extraction.
//!
//! In front of clap sits the word scanning the Swift fast-ios did, kept on
//! purpose: its error texts, its exit codes and its lenient edges (a valued
//! flag at the end of the line, a value that starts with `-`) are part of
//! the golden output. A scan produces canonical words (`--flag=value`,
//! `--flag`, `--`, positionals) that clap parses unambiguously.

use clap::{Arg, ArgAction, ArgMatches};

use fios_core::FiosError;

use crate::{hidden, spec, tools};

/// Every option `name` accepts, flag -> takes a value (see `optcheck`).
fn options_of(name: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut add = |flag: String, valued: bool| {
        if let Some(e) = out.iter_mut().find(|(f, _)| *f == flag) {
            e.1 |= valued;
        } else {
            out.push((flag, valued));
        }
    };
    if let Some(c) = spec::find(name).or_else(|| hidden::find(name)) {
        for o in &c.options {
            add(o.flag.to_string(), o.value.is_some());
        }
    }
    if let Some(t) = tools::named(name) {
        for (arg, kind) in &t.args {
            add(format!("--{}", tools::kebab(arg)), *kind != tools::ArgType::Boolean);
        }
    }
    for (flag, valued) in crate::optcheck::global() {
        if flag.starts_with("--") {
            add(flag, valued);
        }
    }
    out
}

fn id_of(flag: &str) -> &str {
    flag.trim_start_matches('-')
}

/// The clap command for `name`: every option of its help entry, its MCP
/// tool and the global ones, each repeatable, written `--flag=value` (or
/// bare `--flag`); then any positionals. Help and version are fast-ios's own.
pub fn command(name: &str) -> clap::Command {
    let mut cmd = clap::Command::new(name.to_string())
        .no_binary_name(true)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .dont_delimit_trailing_values(true);
    for (flag, valued) in options_of(name) {
        let id = id_of(&flag).to_string();
        let arg = Arg::new(id.clone()).long(id);
        let arg = if valued {
            // A valued option may also appear bare: the Swift scanners read
            // a valued flag at the end of the line as present without a value.
            arg.action(ArgAction::Append).num_args(0..=1).require_equals(true).allow_hyphen_values(true)
        } else {
            arg.action(ArgAction::Count)
        };
        cmd = cmd.arg(arg);
    }
    cmd.arg(Arg::new("positional").num_args(0..).action(ArgAction::Append).allow_hyphen_values(true).last(true))
}

/// What a scan found, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    pub options: Vec<(String, String)>,
    pub flags: Vec<String>,
    pub positional: Vec<String>,
}

impl Scan {
    fn canonical(&self) -> Vec<String> {
        let mut words: Vec<String> = Vec::new();
        for (k, v) in &self.options {
            words.push(format!("{k}={v}"));
        }
        words.extend(self.flags.iter().cloned());
        if !self.positional.is_empty() {
            words.push("--".into());
            words.extend(self.positional.iter().cloned());
        }
        words
    }
}

/// The scan of `main.swift`'s `Args`: only `--app`, `--keep` and `--heal`
/// take a value (when one follows); any other `--word` is a flag; the rest
/// are positionals.
pub fn scan_simple(words: &[String]) -> Scan {
    const VALUED: [&str; 3] = ["--app", "--keep", "--heal"];
    let mut s = Scan::default();
    let mut i = 0;
    while i < words.len() {
        let a = &words[i];
        if VALUED.contains(&a.as_str()) && i + 1 < words.len() {
            s.options.push((a.clone(), words[i + 1].clone()));
            i += 2;
        } else if a.starts_with("--") {
            s.flags.push(a.clone());
            i += 1;
        } else {
            s.positional.push(a.clone());
            i += 1;
        }
    }
    s
}

/// The scan of `Flags` (run, bench, pool, apps, template): an option that
/// takes a value reads the word after it, whatever it is. Run
/// [`check_flags`] first so that every value is really there.
pub fn scan_valued(command: &str, words: &[String]) -> Scan {
    let valued: Vec<String> = options_of(command).into_iter().filter(|(_, v)| *v).map(|(f, _)| f).collect();
    let mut s = Scan::default();
    let mut i = 0;
    while i < words.len() {
        let a = &words[i];
        if valued.contains(a) {
            match words.get(i + 1) {
                Some(v) => {
                    s.options.push((a.clone(), v.clone()));
                    i += 2;
                }
                None => {
                    s.flags.push(a.clone());
                    i += 1;
                }
            }
        } else if a.starts_with("--") {
            s.flags.push(a.clone());
            i += 1;
        } else {
            s.positional.push(a.clone());
            i += 1;
        }
    }
    s
}

/// `Flags.check`: refuses options the command's help does not list, and
/// options missing their value.
pub fn check_flags(command: &str, words: &[String]) -> Result<(), FiosError> {
    let Some(spec) = spec::find(command) else { return Ok(()) };
    let options: Vec<spec::Opt> = spec.options.iter().cloned().chain(spec::global()).collect();
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        i += 1;
        if !w.starts_with("--") {
            continue;
        }
        let Some(o) = options.iter().find(|o| o.flag == w) else {
            return Err(FiosError::usage(format!("{command} has no option {w}. See `fast-ios {command} --help`.")));
        };
        if let Some(v) = o.value {
            if i >= words.len() || words[i].starts_with("--") {
                return Err(FiosError::usage(format!("{w} needs a value (<{v}>). See `fast-ios {command} --help`.")));
            }
            i += 1;
        }
    }
    Ok(())
}

/// Typed access to one command's options.
#[derive(Debug, Clone)]
pub struct Parsed {
    m: ArgMatches,
}

impl Parsed {
    /// The last value given for `flag` (`--app`).
    pub fn value(&self, flag: &str) -> Option<String> {
        self.values(flag).pop()
    }

    /// Every value given for `flag`, in order (`--keep a --keep b`).
    pub fn values(&self, flag: &str) -> Vec<String> {
        let id = id_of(flag);
        match self.m.try_get_occurrences::<String>(id) {
            Ok(Some(occ)) => occ.flat_map(|o| o.cloned().collect::<Vec<_>>()).collect(),
            _ => Vec::new(),
        }
    }

    /// `flag` appears, with or without a value.
    pub fn has(&self, flag: &str) -> bool {
        let id = id_of(flag);
        self.m.try_contains_id(id).unwrap_or(false)
            && self.m.value_source(id) == Some(clap::parser::ValueSource::CommandLine)
    }

    pub fn positional(&self) -> Vec<String> {
        self.m.get_many::<String>("positional").map(|v| v.cloned().collect()).unwrap_or_default()
    }

    pub fn first_positional(&self) -> Option<String> {
        self.positional().into_iter().next()
    }
}

/// Parses a scan of `command`'s words with clap.
pub fn parse(command: &str, scan: &Scan) -> Result<Parsed, FiosError> {
    command_for(command)
        .try_get_matches_from(scan.canonical())
        .map(|m| Parsed { m })
        .map_err(|e| FiosError::usage(format!("{} See `fast-ios {command} --help`.", clap_message(&e))))
}

fn command_for(name: &str) -> clap::Command {
    command(name)
}

/// clap's error in one line, without its own usage block.
fn clap_message(e: &clap::Error) -> String {
    let text = e.render().to_string();
    let first = text.lines().next().unwrap_or("").trim();
    let first = first.strip_prefix("error: ").unwrap_or(first);
    let mut s = first.to_string();
    if !s.ends_with('.') {
        s.push('.');
    }
    s
}

/// `--app X --keep a` the `Args` way, through clap.
pub fn simple(command: &str, words: &[String]) -> Result<Parsed, FiosError> {
    parse(command, &scan_simple(words))
}

/// `Flags.check`, then the `Flags` scan, through clap.
pub fn checked(command: &str, words: &[String]) -> Result<Parsed, FiosError> {
    check_flags(command, words)?;
    parse(command, &scan_valued(command, words))
}

/// The word after the last `name`, as `Flags.value` read it.
pub fn last_value(words: &[String], name: &str) -> Option<String> {
    let i = words.iter().rposition(|w| w == name)?;
    words.get(i + 1).cloned()
}

/// Every word after an occurrence of `name` (`--keep a --keep b`).
pub fn all_values(words: &[String], name: &str) -> Vec<String> {
    words
        .iter()
        .enumerate()
        .filter(|(i, w)| *w == name && i + 1 < words.len())
        .map(|(i, _)| words[i + 1].clone())
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn w(words: &[&str]) -> Vec<String> {
        words.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn simple_scan_reads_like_swift() {
        let p = simple("slim", &w(&["booted", "--app", "-weird.app", "--keep", "a", "--keep", "b", "--boot"])).unwrap();
        assert_eq!(p.value("--app").as_deref(), Some("-weird.app"));
        assert_eq!(p.values("--keep"), vec!["a", "b"]);
        assert!(p.has("--boot") && !p.has("--full"));
        assert_eq!(p.first_positional().as_deref(), Some("booted"));
        // A valued flag at the end is present without a value.
        let p = simple("slim", &w(&["booted", "--app"])).unwrap();
        assert!(p.has("--app"));
        assert_eq!(p.value("--app"), None);
    }

    #[test]
    fn flags_check_words_like_swift() {
        let e = checked("run", &w(&["--app", "--json"])).unwrap_err();
        assert_eq!(e.to_string(), "--app needs a value (<app|folder>). See `fast-ios run --help`.");
        let e = checked("run", &w(&["--folder", "x"])).unwrap_err();
        assert_eq!(e.to_string(), "run has no option --folder. See `fast-ios run --help`.");
        let p = checked("run", &w(&["--ttl", "5m", "--keep", "a", "--keep", "b", "--headless"])).unwrap();
        assert_eq!(p.value("--ttl").as_deref(), Some("5m"));
        assert_eq!(p.values("--keep").len(), 2);
        assert!(p.has("--headless"));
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

    #[test]
    fn every_command_builds() {
        for c in spec::commands().iter().chain(hidden::commands()) {
            command(c.name).debug_assert();
        }
    }
}
