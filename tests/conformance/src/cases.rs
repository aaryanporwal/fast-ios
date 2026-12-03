//! Which command line produced each golden file.
//!
//! `tests/conformance/cases.txt` names the command line for a golden file,
//! one `<key> | <arguments>` per line. A file without an entry falls back to
//! the naming convention of the golden folders ([`conventional_args`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{files, read_exit};

/// One golden file and the command line that produced it.
#[derive(Debug, Clone)]
pub struct Case {
    /// The golden file's path relative to the golden folder, without its
    /// extension, such as `json/status`.
    pub key: String,
    /// The golden file.
    pub file: PathBuf,
    /// The arguments; `{set}` stands for the empty device set.
    pub args: Vec<String>,
}

impl Case {
    pub fn args(&self) -> Vec<&str> {
        self.args.iter().map(String::as_str).collect()
    }

    /// The golden exit code, from `<key>.exit` next to the file, if any.
    pub fn golden_exit(&self) -> Option<i32> {
        let p = self.file.with_extension("exit");
        p.is_file().then(|| read_exit(&p))
    }
}

/// The command lines in `tests/conformance/cases.txt`, by key.
pub fn manifest() -> BTreeMap<String, Vec<String>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("cases.txt");
    parse_manifest(&std::fs::read_to_string(path).unwrap_or_default())
}

/// Parses `<key> | <arguments>` lines; `#` starts a comment line.
pub fn parse_manifest(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, args)) = line.split_once('|') {
            out.insert(key.trim().to_owned(), split_args(args.trim()));
        }
    }
    out
}

/// Splits a command line on spaces, keeping 'single' and "double" quoted
/// words together. A leading `fast-ios` is dropped.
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
    if words.first().is_some_and(|w| w == "fast-ios" || w.ends_with("/fast-ios")) {
        words.remove(0);
    }
    words
}

/// The command line for a golden file without a manifest entry:
/// `help/<command>.txt` is `<command> --help` (`help/main.txt` is `help`),
/// `json/<command>.json` is `<command> --json`, `text/<command>.txt` is
/// `<command>`. JSON and text commands run against the empty device set.
pub fn conventional_args(key: &str) -> Option<Vec<String>> {
    let (dir, stem) = key.split_once('/')?;
    let words = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    match dir {
        "help" => Some(match stem {
            "main" | "help" | "usage" | "fast-ios" => words(&["help"]),
            cmd => words(&[cmd, "--help"]),
        }),
        "json" => Some(match stem {
            "version" => words(&["--version", "--json"]),
            cmd => words(&[cmd, "--json", "--set", "{set}"]),
        }),
        "text" => Some(match stem {
            "version" => words(&["--version"]),
            cmd => words(&[cmd, "--set", "{set}"]),
        }),
        _ => None,
    }
}

/// The cases for every file with `ext` in `<golden>/<dir>`. Panics, naming
/// them, when files have neither a manifest entry nor a conventional
/// command line.
pub fn cases(golden: &Path, dir: &str, ext: &str) -> Vec<Case> {
    let manifest = manifest();
    let mut out = Vec::new();
    let mut unmapped = Vec::new();
    for file in files(&golden.join(dir), ext) {
        let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let key = format!("{dir}/{stem}");
        match manifest.get(&key).cloned().or_else(|| conventional_args(&key)) {
            Some(args) => out.push(Case { key, file, args }),
            None => unmapped.push(key),
        }
    }
    assert!(unmapped.is_empty(), "no command line for {unmapped:?}: add them to tests/conformance/cases.txt");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_lines() {
        let m =
            parse_manifest("# c\njson/leases | fast-ios leases --json --set {set}\n\ntext/x | profile 'My App.app'\n");
        assert_eq!(m["json/leases"], ["leases", "--json", "--set", "{set}"]);
        assert_eq!(m["text/x"], ["profile", "My App.app"]);
        assert_eq!(split_args("a \"\" b"), ["a", "", "b"]);
    }

    #[test]
    fn conventions() {
        assert_eq!(conventional_args("help/main").unwrap(), ["help"]);
        assert_eq!(conventional_args("help/run").unwrap(), ["run", "--help"]);
        assert_eq!(conventional_args("json/status").unwrap(), ["status", "--json", "--set", "{set}"]);
        assert_eq!(conventional_args("json/version").unwrap(), ["--version", "--json"]);
        assert!(conventional_args("state/x").is_none());
    }
}
