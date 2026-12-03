//! Which command line produced each golden file, and how to compare it.
//!
//! Help pages follow their file names (see [`help_args`]). Every JSON and
//! text golden file has a line in `tests/conformance/cases.txt`:
//!
//! ```text
//! <file> | <mode> | [NAME=value ...] <arguments>
//! ```
//!
//! The modes:
//!
//! - `exact`: text, equal once normalised ([`crate::normalize_text`]).
//! - `lines`: text, the same lines in any order (Swift printed some from
//!   unordered dictionaries).
//! - `json-exact`: JSON, equal once every string is normalised.
//! - `shape`: JSON, the same keys and types ([`crate::json_shape_diff`]).
//! - `exit`: only the exit code; the output describes the capture Mac (its
//!   simulators, memory, files) and cannot match another Mac.
//! - `skip`: not a command's output (checked by another test).
//!
//! Placeholders in the arguments and values: `{set}` is an empty device set;
//! `{version}` is the binary's own version (from `--version`); `{udid}` is
//! a booted simulator from `FASTIOS_CONFORMANCE_UDID`, and `{app}` a built
//! simulator `.app` from `FASTIOS_CONFORMANCE_APP`. A case whose
//! placeholder has no value is skipped with a note.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{files, read_exit};

/// How a case's output is compared with its golden file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Exact,
    Lines,
    JsonExact,
    Shape,
    Exit,
    Skip,
}

impl Mode {
    fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "exact" => Mode::Exact,
            "lines" => Mode::Lines,
            "json-exact" => Mode::JsonExact,
            "shape" => Mode::Shape,
            "exit" => Mode::Exit,
            "skip" => Mode::Skip,
            _ => return None,
        })
    }
}

/// One golden file and the command line that produced it.
#[derive(Debug, Clone)]
pub struct Case {
    /// The golden file's path relative to the golden folder, such as
    /// `json/status.json`.
    pub key: String,
    /// The golden file.
    pub file: PathBuf,
    pub mode: Mode,
    /// Environment for this case, before placeholders are filled in.
    pub env: Vec<(String, String)>,
    /// The arguments, before placeholders are filled in.
    pub args: Vec<String>,
}

impl Case {
    /// The golden exit code, from `<file>.exit`, if there is one.
    pub fn golden_exit(&self) -> Option<i32> {
        let mut name = self.file.clone().into_os_string();
        name.push(".exit");
        let p = PathBuf::from(name);
        p.is_file().then(|| read_exit(&p))
    }

    /// The command line as the capture notes would write it.
    pub fn shown(&self) -> String {
        let env: Vec<String> = self.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mut words = env;
        words.push("fast-ios".into());
        words.extend(self.args.iter().cloned());
        words.join(" ")
    }
}

/// One `cases.txt` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub mode: Mode,
    pub env: Vec<(String, String)>,
    pub args: Vec<String>,
}

/// The entries in `tests/conformance/cases.txt`, by file.
pub fn manifest() -> BTreeMap<String, Entry> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("cases.txt");
    parse_manifest(&std::fs::read_to_string(path).unwrap_or_default())
}

/// Parses `<file> | <mode> | <command>` lines; `#` starts a comment line.
pub fn parse_manifest(text: &str) -> BTreeMap<String, Entry> {
    let mut out = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.splitn(3, '|').map(str::trim).collect();
        let [key, mode, command] = parts[..] else {
            panic!("cases.txt line {}: want <file> | <mode> | <command>", n + 1)
        };
        let mode = Mode::parse(mode).unwrap_or_else(|| panic!("cases.txt line {}: unknown mode {mode:?}", n + 1));
        let mut words = split_args(command);
        let mut env = Vec::new();
        while let Some((k, v)) = words.first().and_then(|w| w.split_once('=')).filter(|(k, _)| is_env_name(k)) {
            env.push((k.to_owned(), v.to_owned()));
            words.remove(0);
        }
        if words.first().is_some_and(|w| w == "fast-ios") {
            words.remove(0);
        }
        out.insert(key.to_owned(), Entry { mode, env, args: words });
    }
    out
}

fn is_env_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Splits a command line on spaces, keeping 'single' and "double" quoted
/// words together.
pub fn split_args(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => cur.push(c),
        }
    }
    if started || !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// The command line behind a help page, from its file name:
/// `help.txt` is `--help`, `help-word.txt` is `help`, `<command>--help.txt`
/// is `<command> --help`, and `help-<command>.txt` is `help <command>`.
pub fn help_args(stem: &str) -> Option<Vec<String>> {
    let words = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    Some(match stem {
        "help" => words(&["--help"]),
        "help-word" => words(&["help"]),
        _ => {
            if let Some(cmd) = stem.strip_suffix("--help") {
                words(&[cmd, "--help"])
            } else {
                words(&["help", stem.strip_prefix("help-")?])
            }
        }
    })
}

/// The cases for every golden file in `<golden>/<dir>` (not `.exit` or
/// `.stderr` files). Panics, naming them, when files have no command line.
pub fn cases(golden: &Path, dir: &str) -> Vec<Case> {
    let manifest = manifest();
    let mut out = Vec::new();
    let mut unmapped = Vec::new();
    let mut names: Vec<PathBuf> = std::fs::read_dir(golden.join(dir))
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect())
        .unwrap_or_default();
    names.sort();
    for file in names {
        let name = file.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if name.ends_with(".exit") || name.ends_with(".stderr") || name.starts_with('.') {
            continue;
        }
        let key = format!("{dir}/{name}");
        let entry = manifest.get(&key).cloned().or_else(|| {
            let stem = name.strip_suffix(".txt")?;
            (dir == "help").then(|| help_args(stem)).flatten().map(|args| Entry {
                mode: Mode::Exact,
                env: vec![],
                args,
            })
        });
        match entry {
            Some(Entry { mode, env, args }) => out.push(Case { key, file, mode, env, args }),
            None => unmapped.push(key),
        }
    }
    assert!(unmapped.is_empty(), "no command line for {unmapped:?}: add them to tests/conformance/cases.txt");
    out
}

/// Every case of every golden folder.
pub fn all_cases(golden: &Path) -> Vec<Case> {
    ["help", "json", "text"].iter().flat_map(|d| cases(golden, d)).collect()
}

/// Values for the placeholders.
#[derive(Debug, Clone, Default)]
pub struct Vars {
    pub set: String,
    pub version: Option<String>,
    pub udid: Option<String>,
    pub app: Option<String>,
}

impl Vars {
    /// Fills in `s`; Err names the placeholder that has no value.
    pub fn fill(&self, s: &str) -> Result<String, &'static str> {
        let mut out = s.replace("{set}", &self.set);
        for (name, value, why) in [
            ("{version}", &self.version, "the binary's --version"),
            ("{udid}", &self.udid, "FASTIOS_CONFORMANCE_UDID (a booted simulator)"),
            ("{app}", &self.app, "FASTIOS_CONFORMANCE_APP (a built simulator .app)"),
        ] {
            if out.contains(name) {
                out = out.replace(name, value.as_deref().ok_or(why)?);
            }
        }
        Ok(out)
    }
}

/// Every key in `cases.txt` names a golden file that exists.
pub fn stale_manifest_keys(golden: &Path) -> Vec<String> {
    manifest().into_keys().filter(|k| !golden.join(k).is_file()).collect()
}

/// The `.exit` files in a folder, for completeness checks.
pub fn exit_files(golden: &Path, dir: &str) -> Vec<PathBuf> {
    files(&golden.join(dir), "exit")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_lines() {
        let m = parse_manifest(
            "# c\njson/leases.json | shape | fast-ios leases --json --set {set}\n\ntext/x.txt | exact | A_B=1 profile 'My App.app'\n",
        );
        assert_eq!(m["json/leases.json"].args, ["leases", "--json", "--set", "{set}"]);
        assert_eq!(m["json/leases.json"].mode, Mode::Shape);
        assert_eq!(m["text/x.txt"].args, ["profile", "My App.app"]);
        assert_eq!(m["text/x.txt"].env, [("A_B".to_owned(), "1".to_owned())]);
        assert_eq!(split_args("a \"\" b"), ["a", "", "b"]);
    }

    #[test]
    fn help_file_names() {
        assert_eq!(help_args("help").unwrap(), ["--help"]);
        assert_eq!(help_args("help-word").unwrap(), ["help"]);
        assert_eq!(help_args("help--help").unwrap(), ["help", "--help"]);
        assert_eq!(help_args("run--help").unwrap(), ["run", "--help"]);
        assert_eq!(help_args("help-run").unwrap(), ["help", "run"]);
        assert!(help_args("other").is_none());
    }

    #[test]
    fn placeholders() {
        let v = Vars { set: "/s".into(), version: Some("1.0.0".into()), udid: None, app: None };
        assert_eq!(v.fill("--set={set} {version}").unwrap(), "--set=/s 1.0.0");
        assert!(v.fill("{udid}").is_err());
    }

    #[test]
    fn the_manifest_parses() {
        let m = manifest();
        assert!(m.len() > 20, "cases.txt has {} entries", m.len());
    }
}
