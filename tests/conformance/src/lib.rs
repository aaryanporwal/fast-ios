//! Black-box tests for any fast-ios binary.
//!
//! The tests in `tests/` run the binary named by `FASTIOS_BIN` (the Swift
//! 0.4.2 release or the Rust port) and compare what it prints with the golden
//! files the Swift release produced, in `tests/golden/swift/`. Without
//! `FASTIOS_BIN`, or without the golden files, every test returns early with
//! a note on stderr, so `cargo test` stays green on any machine.
//!
//! Every command runs the safe way the golden files were captured: its own
//! state folder (`FASTIOS_STATE_DIR`, a fresh copy of the golden
//! `state/app-support`), an empty cache folder, no colour, and `--set`
//! pointed at an empty device set for the commands that would trim or
//! change pool simulators (`leases`, `pool`). Only read-only and dry-run
//! commands are run, so no real simulator, lease or setting is changed.
//!
//! This module holds the pieces: finding the binary and the golden files,
//! running a command in a sandbox, normalising text, comparing JSON by
//! shape, and a small MCP client over stdio.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

pub mod cases;
pub mod runner;
pub use cases::{Case, Mode, Vars, all_cases, cases};
pub use runner::{json_value_diff, run_case, vars};

/// The binary under test, from `FASTIOS_BIN`.
pub fn binary() -> Option<PathBuf> {
    let raw = std::env::var_os("FASTIOS_BIN").filter(|v| !v.is_empty())?;
    let p = PathBuf::from(raw);
    Some(if p.is_absolute() { p } else { workspace_root().join(p) })
}

/// The repository root.
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).map(Path::to_path_buf).unwrap_or_default()
}

/// The golden files: `FASTIOS_GOLDEN_DIR`, or `tests/golden/swift`.
pub fn golden_dir() -> PathBuf {
    std::env::var_os("FASTIOS_GOLDEN_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root().join("tests/golden/swift"))
}

/// The binary and the golden folder, or None (with a note on stderr) when
/// either is missing. Each test starts with this.
pub fn setup(test: &str) -> Option<(PathBuf, PathBuf)> {
    let Some(bin) = binary() else {
        eprintln!(
            "conformance: {test}: skipped, FASTIOS_BIN is not set (FASTIOS_BIN=path/to/fast-ios cargo test -p fios-conformance)"
        );
        return None;
    };
    assert!(bin.is_file(), "FASTIOS_BIN={} is not a file", bin.display());
    let golden = golden_dir();
    if !golden.is_dir() {
        eprintln!("conformance: {test}: skipped, no golden files in {}", golden.display());
        return None;
    }
    Some((bin, golden))
}

/// What a command printed, and how it exited.
#[derive(Debug, Clone)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

/// Fresh, empty folders for one command: state, cache, device set, scratch.
/// Removed on drop.
pub struct Sandbox {
    dir: tempfile::TempDir,
    bin: PathBuf,
}

impl Sandbox {
    pub fn new(bin: &Path) -> Self {
        let dir = tempfile::Builder::new().prefix("fios-conformance-").tempdir().expect("temp dir");
        for sub in ["state", "cache", "set", "work"] {
            std::fs::create_dir_all(dir.path().join(sub)).expect("sandbox folder");
        }
        Sandbox { dir, bin: bin.to_path_buf() }
    }

    /// A sandbox whose state folder is a copy of the golden
    /// `state/app-support`, as every golden command ran.
    pub fn with_golden_state(bin: &Path, golden: &Path) -> Self {
        let sandbox = Sandbox::new(bin);
        let state = golden.join("state/app-support");
        if state.is_dir() {
            copy_tree(&state, &sandbox.state_dir());
        }
        sandbox
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }
    pub fn state_dir(&self) -> PathBuf {
        self.root().join("state")
    }
    pub fn cache_dir(&self) -> PathBuf {
        self.root().join("cache")
    }
    /// An empty CoreSimulator device set, for `--set`.
    pub fn device_set(&self) -> PathBuf {
        self.root().join("set")
    }
    pub fn work_dir(&self) -> PathBuf {
        self.root().join("work")
    }

    /// A command for the binary with the sandbox's environment.
    pub fn command(&self) -> Command {
        let mut c = Command::new(&self.bin);
        c.current_dir(self.work_dir())
            .env("FASTIOS_STATE_DIR", self.state_dir())
            .env("FASTIOS_CACHE_DIR", self.cache_dir())
            .env_remove("FASTIOS_DEVICE_SET")
            .env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .env_remove("CLICOLOR_FORCE")
            .env_remove("FORCE_COLOR")
            .stdin(Stdio::null());
        c
    }

    /// Runs the binary with `args` (`{set}` is replaced by the empty device
    /// set) and waits for it, with a time limit.
    pub fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, &[])
    }

    /// [`Sandbox::run`] with extra environment variables.
    pub fn run_with(&self, args: &[&str], env: &[(String, String)]) -> Output {
        let set = self.device_set();
        let args: Vec<String> = args.iter().map(|a| a.replace("{set}", &set.to_string_lossy())).collect();
        let mut child = self
            .command()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("cannot run {}: {e}", self.bin.display()));
        let mut out = child.stdout.take().expect("stdout");
        let mut err = child.stderr.take().expect("stderr");
        let t_out = std::thread::spawn(move || {
            let mut s = Vec::new();
            let _ = std::io::Read::read_to_end(&mut out, &mut s);
            s
        });
        let t_err = std::thread::spawn(move || {
            let mut s = Vec::new();
            let _ = std::io::Read::read_to_end(&mut err, &mut s);
            s
        });
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if started.elapsed() < COMMAND_TIMEOUT => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("`fast-ios {}` did not finish", args.join(" "));
                }
            }
        };
        Output {
            stdout: String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned(),
            stderr: String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned(),
            code: status.code().unwrap_or(-1),
        }
    }

    /// Replaces this sandbox's paths with stable names.
    pub fn scrub(&self, text: &str) -> String {
        let mut s = text.to_owned();
        for (path, name) in [
            (self.state_dir(), "<state>"),
            (self.cache_dir(), "<cache>"),
            (self.device_set(), "<set>"),
            (self.work_dir(), "<work>"),
            (self.root().to_path_buf(), "<sandbox>"),
        ] {
            let p = path.to_string_lossy().into_owned();
            s = s.replace(&p, name);
            // macOS reports temp folders under /private as well.
            if let Some(stripped) = p.strip_prefix("/private") {
                s = s.replace(stripped, name);
            } else {
                s = s.replace(&format!("/private{p}"), name);
            }
        }
        s
    }
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

// MARK: Normalising text

/// Makes text from two machines or two versions comparable: version
/// numbers, UUIDs, times, memory sizes, home folders and temp paths become
/// placeholders; trailing spaces and the final newline are dropped.
pub fn normalize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.replace("\r\n", "\n").lines() {
        out.push_str(&normalize_line(line));
        out.push('\n');
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out.trim_end_matches('\n').to_owned()
}

fn normalize_line(line: &str) -> String {
    let mut s = strip_ansi(line);
    if let Some(home) = std::env::var_os("HOME").map(|h| h.to_string_lossy().into_owned()).filter(|h| h.len() > 1) {
        s = s.replace(&home, "~");
    }
    s = replace_users_home(&s);
    s = replace_tokens(&s);
    s.trim_end().to_owned()
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `/Users/<name>` → `~`.
fn replace_users_home(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("/Users/") {
        out.push_str(&rest[..i]);
        let after = &rest[i + "/Users/".len()..];
        let end = after.find(|c: char| c == '/' || c.is_whitespace() || "\"'`),".contains(c)).unwrap_or(after.len());
        if end == 0 || after.starts_with("Shared") {
            out.push_str("/Users/");
            rest = after;
            continue;
        }
        out.push('~');
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// Replaces version numbers, UUIDs, ISO times and sizes token by token.
fn replace_tokens(s: &str) -> String {
    let bytes: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        let rest: String = bytes[i..].iter().collect();
        let prev_is_word = i > 0 && (bytes[i - 1].is_ascii_alphanumeric());
        if !prev_is_word {
            if let Some(n) = match_uuid(&rest) {
                out.push_str("<uuid>");
                i += n;
                continue;
            }
            if let Some(n) = match_iso_time(&rest) {
                out.push_str("<time>");
                i += n;
                continue;
            }
            if let Some(n) = match_version(&rest) {
                out.push_str("<version>");
                i += n;
                continue;
            }
            if let Some(n) = match_size(&rest) {
                out.push_str("<size>");
                i += n;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn take_digits(s: &str) -> usize {
    s.chars().take_while(char::is_ascii_digit).count()
}

/// 8-4-4-4-12 hex digits.
fn match_uuid(s: &str) -> Option<usize> {
    let groups = [8, 4, 4, 4, 12];
    let chars: Vec<char> = s.chars().take(36).collect();
    if chars.len() < 36 {
        return None;
    }
    let mut i = 0;
    for (g, len) in groups.iter().enumerate() {
        for _ in 0..*len {
            if !chars[i].is_ascii_hexdigit() {
                return None;
            }
            i += 1;
        }
        if g < 4 {
            if chars[i] != '-' {
                return None;
            }
            i += 1;
        }
    }
    let next = s.chars().nth(36);
    if next.is_some_and(|c| c.is_ascii_alphanumeric()) { None } else { Some(36) }
}

/// `2026-12-03T05:19:11Z`, with optional fraction and offset.
fn match_iso_time(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let shape = b"dddd-dd-ddTdd:dd:dd";
    if b.len() < shape.len() {
        return None;
    }
    for (c, want) in b.iter().zip(shape) {
        let ok = if *want == b'd' { c.is_ascii_digit() } else { c == want };
        if !ok {
            return None;
        }
    }
    let mut n = shape.len();
    if b.get(n) == Some(&b'.') {
        n += 1 + take_digits(&s[n + 1..]);
    }
    match b.get(n) {
        Some(b'Z') => n += 1,
        Some(b'+') | Some(b'-') if b.len() >= n + 6 => n += 6,
        _ => {}
    }
    Some(n)
}

/// `1.2.3` (three or more dotted numbers), optionally after a `v`.
fn match_version(s: &str) -> Option<usize> {
    let (prefix, body) = if let Some(b) = s.strip_prefix('v') { (1, b) } else { (0, s) };
    let mut n = 0;
    let mut parts = 0;
    loop {
        let d = take_digits(&body[n..]);
        if d == 0 {
            break;
        }
        n += d;
        parts += 1;
        if body[n..].starts_with('.') && body[n + 1..].starts_with(|c: char| c.is_ascii_digit()) {
            n += 1;
        } else {
            break;
        }
    }
    let next = body[n..].chars().next();
    if parts >= 3 && !next.is_some_and(|c| c.is_ascii_alphanumeric()) { Some(prefix + n) } else { None }
}

/// A memory or disk size: `812 MB`, `2.8 GB`, `512MB`, `1.2 KB`.
fn match_size(s: &str) -> Option<usize> {
    let mut n = take_digits(s);
    if n == 0 {
        return None;
    }
    if s[n..].starts_with('.') {
        let d = take_digits(&s[n + 1..]);
        if d == 0 {
            return None;
        }
        n += 1 + d;
    }
    let after_space = if s[n..].starts_with(' ') { n + 1 } else { n };
    for unit in ["KB", "MB", "GB", "TB", "kB", "bytes"] {
        if s[after_space..].starts_with(unit) {
            let end = after_space + unit.len();
            if !s[end..].starts_with(|c: char| c.is_ascii_alphanumeric()) {
                return Some(end);
            }
        }
    }
    None
}

// MARK: Comparing JSON by shape

/// JSON keys whose values are compared exactly (after normalising): the
/// parts of the output that are a contract rather than a measurement.
pub const EXACT_KEYS: &[&str] = &["schemaVersion", "code", "ok", "isError", "type"];

/// Compares `actual` with `golden`: the same keys at every level, the same
/// type for every value, and equal values for [`EXACT_KEYS`]. Arrays may
/// differ in length (machines differ); every element must have the shape of
/// a golden element. `null` matches any type, since an optional value set
/// on one machine is often unset on another. Returns one line per
/// difference, empty when they match.
pub fn json_shape_diff(golden: &Value, actual: &Value) -> Vec<String> {
    let mut diffs = Vec::new();
    shape(golden, actual, "$", &mut diffs);
    diffs
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn shape(golden: &Value, actual: &Value, path: &str, diffs: &mut Vec<String>) {
    match (golden, actual) {
        (Value::Null, _) | (_, Value::Null) => {}
        (Value::Object(g), Value::Object(a)) => {
            for k in g.keys().filter(|k| !a.contains_key(*k)) {
                diffs.push(format!("{path}.{k}: missing"));
            }
            for k in a.keys().filter(|k| !g.contains_key(*k)) {
                diffs.push(format!("{path}.{k}: not in the golden file"));
            }
            for (k, gv) in g {
                if let Some(av) = a.get(k) {
                    let p = format!("{path}.{k}");
                    if EXACT_KEYS.contains(&k.as_str()) && !gv.is_null() && !av.is_null() {
                        let (gn, an) = (normalize_value(gv), normalize_value(av));
                        if gn != an {
                            diffs.push(format!("{p}: {gv} in the golden file, {av} here"));
                            continue;
                        }
                    }
                    shape(gv, av, &p, diffs);
                }
            }
        }
        (Value::Array(g), Value::Array(a)) => {
            if g.is_empty() || a.is_empty() {
                return;
            }
            for (i, av) in a.iter().enumerate() {
                // The closest golden element: the one with the fewest differences.
                let best = g
                    .iter()
                    .map(|gv| {
                        let mut d = Vec::new();
                        shape(gv, av, &format!("{path}[{i}]"), &mut d);
                        d
                    })
                    .min_by_key(Vec::len)
                    .unwrap_or_default();
                diffs.extend(best);
            }
        }
        (g, a) if type_name(g) != type_name(a) => {
            diffs.push(format!("{path}: {} in the golden file, {} here", type_name(g), type_name(a)));
        }
        _ => {}
    }
}

/// A JSON value with every string normalised by [`normalize_text`].
pub fn normalize_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(normalize_text(s)),
        Value::Array(a) => Value::Array(a.iter().map(normalize_value).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), normalize_value(v))).collect()),
        other => other.clone(),
    }
}

/// Parses a command's stdout as one JSON document.
pub fn parse_json(text: &str, what: &str) -> Value {
    serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("{what}: stdout is not JSON ({e}):\n{text}"))
}

// MARK: Golden files

/// Reads a golden file as text.
pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// The files with `ext` in `dir`, sorted; empty when `dir` is missing.
pub fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|e| e == ext)).collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// A golden `.exit` file's code.
pub fn read_exit(path: &Path) -> i32 {
    let text = read(path);
    let word = text.split_whitespace().find_map(|w| w.trim_start_matches("exit=").parse::<i32>().ok());
    word.unwrap_or_else(|| panic!("{}: no exit code in {text:?}", path.display()))
}

/// Copies a folder tree.
pub fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create folder");
    for entry in std::fs::read_dir(from).unwrap_or_else(|e| panic!("cannot read {}: {e}", from.display())) {
        let entry = entry.expect("folder entry");
        let target = to.join(entry.file_name());
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

/// Collects failures across many cases so one run reports all of them.
#[derive(Default)]
pub struct Failures(Vec<String>);

impl Failures {
    pub fn push(&mut self, case: &str, detail: impl AsRef<str>) {
        self.0.push(format!("--- {case}\n{}", detail.as_ref()));
    }
    pub fn check(self, what: &str, cases: usize) {
        assert!(cases > 0, "{what}: no cases found in the golden files");
        assert!(self.0.is_empty(), "{what}: {} of {cases} cases differ:\n\n{}", self.0.len(), self.0.join("\n\n"));
    }
}

/// A short line diff for failure messages.
pub fn line_diff(golden: &str, actual: &str) -> String {
    let (g, a): (Vec<&str>, Vec<&str>) = (golden.lines().collect(), actual.lines().collect());
    let mut out = String::new();
    let mut shown = 0;
    for i in 0..g.len().max(a.len()) {
        let (gl, al) = (g.get(i).copied(), a.get(i).copied());
        if gl != al {
            out.push_str(&format!(
                "line {}:\n  golden: {}\n  here:   {}\n",
                i + 1,
                gl.unwrap_or("<none>"),
                al.unwrap_or("<none>")
            ));
            shown += 1;
            if shown == 8 {
                out.push_str("  ...\n");
                break;
            }
        }
    }
    out
}

// MARK: MCP over stdio

/// A `fast-ios mcp` process and its lines.
pub struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    next_id: u64,
    _sandbox: Sandbox,
}

const MCP_TIMEOUT: Duration = Duration::from_secs(30);

impl Mcp {
    pub fn start(bin: &Path) -> Mcp {
        let sandbox = Sandbox::new(bin);
        let mut child = sandbox
            .command()
            .arg("mcp")
            // Nothing in this test needs a simulator; keep real ones out of reach.
            .env("FASTIOS_DEVICE_SET", sandbox.device_set())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("cannot start `fast-ios mcp`: {e}"));
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Mcp { child, stdin, lines, next_id: 1, _sandbox: sandbox }
    }

    /// Sends a request and returns the response with the same id. Every
    /// line on stdout must be a JSON-RPC message.
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self.lines.recv_timeout(MCP_TIMEOUT).unwrap_or_else(|_| panic!("no reply to {method}"));
            if line.trim().is_empty() {
                continue;
            }
            let msg: Value = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("stdout of `fast-ios mcp` has a line that is not JSON ({e}): {line}"));
            assert_eq!(msg.get("jsonrpc").and_then(Value::as_str), Some("2.0"), "not JSON-RPC 2.0: {line}");
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                return msg;
            }
        }
    }

    pub fn notify(&mut self, method: &str) {
        self.send(&serde_json::json!({"jsonrpc": "2.0", "method": method}));
    }

    fn send(&mut self, msg: &Value) {
        writeln!(self.stdin, "{msg}").expect("write to `fast-ios mcp`");
        self.stdin.flush().expect("flush");
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The `result` of a JSON-RPC response, or the value itself when it is not
/// a response (a golden file may hold either).
pub fn rpc_result(v: &Value) -> &Value {
    v.get("result").unwrap_or(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_uuids_times_and_sizes_are_placeholders() {
        let t =
            "fast-ios 0.4.2 on 414244D1-2A58-4AF3-8BEC-7DB59D5362A3 at 2026-12-03T05:19:11.123Z uses 812 MB of 2.8 GB";
        assert_eq!(normalize_text(t), "fast-ios <version> on <uuid> at <time> uses <size> of <size>");
        assert_eq!(normalize_text("v1.0.0."), "<version>.");
        assert_eq!(normalize_text("iOS 27.0 and 2 simulators"), "iOS 27.0 and 2 simulators");
    }

    #[test]
    fn home_folders_and_colour_go() {
        assert_eq!(normalize_text("/Users/someone/Library/x and \u{1b}[1mbold\u{1b}[0m  "), "~/Library/x and bold");
        assert_eq!(normalize_text("/Users/Shared/x"), "/Users/Shared/x");
        assert_eq!(normalize_text("a\r\nb\n\n\n"), "a\nb");
    }

    #[test]
    fn json_shapes() {
        let g = json!({"schemaVersion": 1, "simulators": [{"udid": "A", "memoryMB": 1, "name": "x"}], "note": null});
        let same = json!({"schemaVersion": 1, "simulators": [], "note": "set"});
        assert!(json_shape_diff(&g, &same).is_empty());
        let more =
            json!({"schemaVersion": 1, "simulators": [{"udid": "B", "memoryMB": 2.5, "name": "y"}], "note": null});
        assert!(json_shape_diff(&g, &more).is_empty());

        let bad = json!({"schemaVersion": 2, "simulators": [{"udid": 1, "name": "y", "extra": true}]});
        let d = json_shape_diff(&g, &bad);
        assert!(d.iter().any(|l| l.starts_with("$.schemaVersion")), "{d:?}");
        assert!(d.iter().any(|l| l == "$.note: missing"), "{d:?}");
        let bad2 = json!({"schemaVersion": 1, "simulators": [{"udid": 1, "name": "y", "extra": true}], "note": null});
        let d2 = json_shape_diff(&g, &bad2);
        assert!(d2.contains(&"$.simulators[0].udid: string in the golden file, number here".to_owned()), "{d2:?}");
        assert!(d2.contains(&"$.simulators[0].memoryMB: missing".to_owned()), "{d2:?}");
        assert!(d2.contains(&"$.simulators[0].extra: not in the golden file".to_owned()), "{d2:?}");
    }

    #[test]
    fn exact_keys_compare_normalised_values() {
        let g = json!({"error": {"code": "usage", "message": "Bad 0.4.2"}});
        assert!(json_shape_diff(&g, &json!({"error": {"code": "usage", "message": "other"}})).is_empty());
        assert_eq!(json_shape_diff(&g, &json!({"error": {"code": "simulator", "message": "x"}})).len(), 1);
    }

    #[test]
    fn exit_files() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [("a.exit", "64\n"), ("b.exit", "exit=2")] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        assert_eq!(read_exit(&dir.path().join("a.exit")), 64);
        assert_eq!(read_exit(&dir.path().join("b.exit")), 2);
        assert_eq!(files(dir.path(), "exit").len(), 2);
    }
}
