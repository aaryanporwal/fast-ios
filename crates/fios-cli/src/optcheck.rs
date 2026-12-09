//! Refuses an option a command does not have, before anything runs: before
//! `--set` creates a folder, before the first-run message, and before the
//! command touches a simulator or a LaunchAgent. (`fast-ios on --dry-run`
//! once ignored the unknown option and really turned the switch on.)

use std::collections::BTreeMap;

use crate::{hidden, spec, tools};

/// Options every command takes: flag -> takes a value.
pub fn global() -> BTreeMap<String, bool> {
    [("--set", true), ("--json", false), ("--help", false), ("-h", false), ("--verbose", false), ("--no-color", false)]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

/// The options of one command: its help spec, plus the arguments of its MCP
/// tool (the `--json` path maps --kebab-case flags onto them), plus the
/// global ones. None when fast-ios has no such command.
pub fn accepted(command: &str) -> Option<BTreeMap<String, bool>> {
    let spec = spec::find(command).or_else(|| hidden::find(command));
    let tool = tools::named(command);
    if spec.is_none() && tool.is_none() {
        return None;
    }
    let mut out = global();
    for o in spec.map(|s| s.options.as_slice()).unwrap_or(&[]) {
        out.insert(o.flag.to_string(), o.value.is_some());
    }
    for (name, kind) in tool.map(|t| t.args.as_slice()).unwrap_or(&[]) {
        out.insert(format!("--{}", tools::kebab(name)), *kind != tools::ArgType::Boolean);
    }
    Some(out)
}

/// An option the command line should not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown {
    /// The command it was given to; empty for none.
    pub command: String,
    pub option: String,
}

/// The first unknown option and the command it was given to, or None when
/// every option is known (or the command itself is unknown: dispatch
/// reports that).
pub fn first_unknown(words: &[String]) -> Option<Unknown> {
    // The command is the first word that is not an option or the value of --set.
    let mut i = 0;
    let mut command: Option<&str> = None;
    while i < words.len() {
        let w = &words[i];
        if w == "--set" {
            i += 2;
            continue;
        }
        if !w.starts_with('-') {
            command = Some(w);
            break;
        }
        i += 1;
    }
    let name = command.unwrap_or("");
    let known = if command.is_none() || name == "help" || name == "version" {
        // `help` and `version` (and no command) take only the global options.
        let mut bare = global();
        bare.entry("--version".into()).or_insert(false);
        bare
    } else {
        accepted(name)?
    };
    let mut i = 0;
    let mut seen_command = false;
    while i < words.len() {
        let w = &words[i];
        if !seen_command && w == name {
            seen_command = true;
            i += 1;
            continue;
        }
        if w.starts_with('-') && w != "-" {
            // The parsers read `--flag value` only: `--dry-run=1` once passed
            // this check and then was ignored, so `=` is refused.
            match known.get(w.as_str()) {
                Some(takes_value) if !w.contains('=') => {
                    i += if *takes_value { 2 } else { 1 };
                    continue;
                }
                _ => return Some(Unknown { command: name.to_string(), option: w.clone() }),
            }
        }
        i += 1;
    }
    None
}

/// The usage message for an unknown option, as the Swift version worded it.
pub fn message(bad: &Unknown) -> String {
    if bad.option.contains('=')
        && let Some(flag) = bad.option.split('=').find(|p| !p.is_empty())
    {
        let known = if bad.command.is_empty() { global() } else { accepted(&bad.command).unwrap_or_else(global) };
        match known.get(flag) {
            Some(false) => return format!("`{flag}` takes no value: write just `{flag}`. Nothing was changed."),
            Some(true) => {
                return format!("Write `{flag} <value>` with a space, not `{}`. Nothing was changed.", bad.option);
            }
            None => {}
        }
    }
    let known = if bad.command.is_empty() { global() } else { accepted(&bad.command).unwrap_or_else(global) };
    let close = crate::suggest::similar(&bad.option, known.keys().map(String::as_str).filter(|f| f.starts_with("--")));
    let did_you_mean = crate::suggest::did_you_mean(&close);
    if bad.command.is_empty() {
        format!("fast-ios has no option {}.{did_you_mean} Nothing was changed. See `fast-ios help`.", bad.option)
    } else {
        format!(
            "fast-ios {} has no option {}.{did_you_mean} Nothing was changed. See `fast-ios {} --help` for its options.",
            bad.command, bad.option, bad.command
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(words: &[&str]) -> Option<Unknown> {
        first_unknown(&words.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn unknown_options_are_found() {
        assert_eq!(check(&["on", "--dry-run"]), None);
        let bad = check(&["on", "--nope"]).unwrap();
        assert_eq!(bad, Unknown { command: "on".into(), option: "--nope".into() });
        assert!(message(&bad).starts_with("fast-ios on has no option --nope. Nothing was changed."));
        let typo = check(&["on", "--dryrun"]).unwrap();
        assert!(message(&typo).starts_with("fast-ios on has no option --dryrun. Did you mean --dry-run? Nothing"));
        let eq = check(&["on", "--dry-run=1"]).unwrap();
        assert_eq!(message(&eq), "`--dry-run` takes no value: write just `--dry-run`. Nothing was changed.");
        let eq = check(&["run", "--app=x"]).unwrap();
        assert_eq!(message(&eq), "Write `--app <value>` with a space, not `--app=x`. Nothing was changed.");
    }

    #[test]
    fn set_value_is_not_the_command() {
        assert_eq!(check(&["--set", "/tmp/x", "status", "--verbose"]), None);
        let bad = check(&["--set", "/tmp/x", "status", "--nope"]).unwrap();
        assert_eq!(bad.command, "status");
    }

    #[test]
    fn tool_arguments_are_options_too() {
        assert_eq!(check(&["lease", "--need-mb", "100", "--owner", "me"]), None);
        assert_eq!(check(&["release", "X", "--device-set", "/tmp"]), None);
        assert_eq!(check(&["--version"]), None);
        assert!(check(&["help", "--dry-run"]).is_some());
        // An unknown command is reported by dispatch, not here.
        assert_eq!(check(&["frobnicate", "--x"]), None);
    }
}
