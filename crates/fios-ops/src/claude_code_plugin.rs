//! Installs the fast-ios plugin into Claude Code by running the `claude`
//! command line tool, so the menu bar app can offer it as one button:
//!
//! ```text
//! claude plugin marketplace add --scope user aaryanporwal/fast-ios
//! claude plugin install --scope user fast-ios@fast-ios
//! ```
//!
//! Both commands do nothing when the step is already done, so Connect
//! always runs both. `FASTIOS_PLUGIN_MARKETPLACE` replaces the marketplace
//! source (a local folder, for testing a plugin that is not on GitHub yet),
//! and `FASTIOS_CLAUDE_PATH` replaces the search for `claude` (a path that
//! does not exist shows the "not found" state).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use fios_core::FiosError;
use fios_host::shell::{self, Cmd, ShellResult};
use serde::Deserialize;

pub const PLUGIN_ID: &str = "fast-ios@fast-ios";
pub const DEFAULT_MARKETPLACE: &str = "aaryanporwal/fast-ios";

/// Whether the plugin is in `claude plugin list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginState {
    Missing,
    Disabled,
    Enabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    NotFound,
    NotConnected { claude: PathBuf },
    Connected { claude: PathBuf },
}

/// The process environment as a map.
pub fn environment() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

pub fn marketplace_source(env: &BTreeMap<String, String>) -> String {
    match env.get("FASTIOS_PLUGIN_MARKETPLACE") {
        Some(s) if !s.is_empty() => s.clone(),
        _ => DEFAULT_MARKETPLACE.into(),
    }
}

// MARK: Finding claude

/// Where the Claude Code installers put `claude`. An app opened from Finder
/// gets a PATH of /usr/bin:/bin:/usr/sbin:/sbin, so the PATH alone rarely
/// finds it.
pub fn candidates(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join(".local/bin/claude"),
        home.join(".claude/local/claude"),
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ]
}

/// True when `path` is a file with an execute bit.
pub fn is_executable(path: &str) -> bool {
    crate::auto_mode::is_executable_file(path)
}

/// The first `claude` in the usual install folders, then on PATH.
pub fn find_claude(
    env: &BTreeMap<String, String>,
    home: &Path,
    is_executable: impl Fn(&str) -> bool,
) -> Option<PathBuf> {
    if let Some(forced) = env.get("FASTIOS_CLAUDE_PATH") {
        return is_executable(forced).then(|| PathBuf::from(forced));
    }
    let on_path: Vec<PathBuf> = env
        .get("PATH")
        .map(|p| p.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join("claude")).collect())
        .unwrap_or_default();
    candidates(home).into_iter().chain(on_path).find(|p| is_executable(&p.to_string_lossy()))
}

/// [`find_claude`], then the user's login shell, which reads their profile
/// and so has their full PATH (nvm, asdf, a custom npm prefix).
pub async fn locate() -> Option<PathBuf> {
    let env = environment();
    if let Some(found) = find_claude(&env, &fios_host::paths::home(), is_executable) {
        return Some(found);
    }
    if env.contains_key("FASTIOS_CLAUDE_PATH") {
        return None;
    }
    let shell_path = env.get("SHELL").filter(|s| !s.is_empty()).cloned().unwrap_or_else(|| "/bin/zsh".into());
    let r = shell::run(
        Cmd::new(shell_path).args(["-l", "-c", "command -v claude"]).unchecked().timeout(Duration::from_secs(5)),
    )
    .await
    .ok()?;
    if r.status != 0 {
        return None;
    }
    path_from_shell(&r.text(), is_executable)
}

/// The last line of a login shell's output that is an executable path;
/// profiles can print other lines first.
pub fn path_from_shell(output: &str, is_executable: impl Fn(&str) -> bool) -> Option<PathBuf> {
    output
        .lines()
        .map(|l| l.trim_matches(|c: char| c == ' ' || c == '\t'))
        .rfind(|l| l.starts_with('/') && is_executable(l))
        .map(PathBuf::from)
}

// MARK: Status

/// Reads `claude plugin list --json`: an array of `{ "id", "enabled" }`.
pub fn plugin_state(list_json: &[u8]) -> Result<PluginState, FiosError> {
    #[derive(Deserialize)]
    struct Entry {
        id: String,
        enabled: Option<bool>,
    }
    let entries: Vec<Entry> = serde_json::from_slice(list_json)?;
    Ok(match entries.iter().find(|e| e.id == PLUGIN_ID) {
        None => PluginState::Missing,
        Some(e) if e.enabled == Some(false) => PluginState::Disabled,
        Some(_) => PluginState::Enabled,
    })
}

pub async fn status() -> Status {
    let Some(claude) = locate().await else { return Status::NotFound };
    let state = run_claude(&claude, &["plugin", "list", "--json"], Duration::from_secs(30))
        .await
        .ok()
        .filter(|r| r.status == 0)
        .and_then(|r| plugin_state(&r.stdout).ok());
    if state == Some(PluginState::Enabled) { Status::Connected { claude } } else { Status::NotConnected { claude } }
}

// MARK: Connecting

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Shown while the step runs.
    pub title: String,
    pub arguments: Vec<String>,
}

pub fn connect_steps(source: &str, state: PluginState) -> Vec<Step> {
    let step = |title: &str, args: &[&str]| Step {
        title: title.into(),
        arguments: args.iter().map(|s| s.to_string()).collect(),
    };
    let mut steps = vec![
        step("Adding the fast-ios marketplace", &["plugin", "marketplace", "add", "--scope", "user", source]),
        step("Installing the fast-ios plugin", &["plugin", "install", "--scope", "user", PLUGIN_ID]),
    ];
    // Installing an installed plugin leaves it switched off.
    if state == PluginState::Disabled {
        steps.push(step("Turning the plugin on", &["plugin", "enable", "--scope", "user", PLUGIN_ID]));
    }
    steps
}

/// A step that failed: the command and what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    pub command: String,
    pub output: String,
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} failed: {}", self.command, self.output)
    }
}

impl std::error::Error for ConnectError {}

impl From<ConnectError> for FiosError {
    fn from(e: ConnectError) -> Self {
        FiosError::internal(e.to_string())
    }
}

/// Runs the steps in order and stops at the first that fails, with its own
/// output. `progress` hears each step's title as it starts.
pub async fn connect(claude: &Path, source: &str, progress: &(dyn Fn(&str) + Send + Sync)) -> Result<(), ConnectError> {
    let state = match run_claude(claude, &["plugin", "list", "--json"], Duration::from_secs(30)).await {
        Ok(list) if list.status == 0 => plugin_state(&list.stdout).unwrap_or(PluginState::Missing),
        _ => PluginState::Missing,
    };
    for step in connect_steps(source, state) {
        progress(&step.title);
        let args: Vec<&str> = step.arguments.iter().map(String::as_str).collect();
        // A marketplace from GitHub is a git clone.
        let result = run_claude(claude, &args, Duration::from_secs(180))
            .await
            .map_err(|e| ConnectError { command: command_line(&step.arguments), output: e.to_string() })?;
        if result.status != 0 {
            return Err(ConnectError { command: command_line(&step.arguments), output: error_text(&result) });
        }
    }
    Ok(())
}

/// The marketplace's name in Claude Code (`name` in the repository's
/// `.claude-plugin/marketplace.json`), which `marketplace update` takes.
pub const MARKETPLACE_NAME: &str = "fast-ios";

/// The commands that move an installed plugin to the version the marketplace
/// offers now: refresh the marketplace, then update the plugin. Without
/// `--scope`, Claude Code updates it where it is installed.
pub fn update_steps() -> Vec<Step> {
    let step = |title: &str, args: &[&str]| Step {
        title: title.into(),
        arguments: args.iter().map(|s| s.to_string()).collect(),
    };
    vec![
        step("Refreshing the fast-ios marketplace", &["plugin", "marketplace", "update", MARKETPLACE_NAME]),
        step("Updating the fast-ios plugin", &["plugin", "update", PLUGIN_ID]),
    ]
}

/// After fast-ios itself updated: brings the Claude Code plugin to the same
/// release, so the app, the command and the plugin stay in step. Returns
/// `Ok(false)` when the plugin is not installed (nothing to keep in step).
/// A new plugin version loads in Claude Code's next session.
pub async fn update_installed(claude: &Path) -> Result<bool, ConnectError> {
    let installed = match run_claude(claude, &["plugin", "list", "--json"], Duration::from_secs(30)).await {
        Ok(list) if list.status == 0 => plugin_state(&list.stdout).is_ok_and(|s| s != PluginState::Missing),
        _ => false,
    };
    if !installed {
        return Ok(false);
    }
    for step in update_steps() {
        let args: Vec<&str> = step.arguments.iter().map(String::as_str).collect();
        let result = run_claude(claude, &args, Duration::from_secs(180))
            .await
            .map_err(|e| ConnectError { command: command_line(&step.arguments), output: e.to_string() })?;
        if result.status != 0 {
            return Err(ConnectError { command: command_line(&step.arguments), output: error_text(&result) });
        }
    }
    Ok(true)
}

fn command_line(arguments: &[String]) -> String {
    std::iter::once("claude").chain(arguments.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
}

/// What the tool said: stderr, else stdout, without colour codes.
pub fn error_text(result: &ShellResult) -> String {
    [result.stderr.clone(), result.text()]
        .iter()
        .map(|s| strip_ansi(s).trim().to_string())
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| format!("It exited with status {} and printed nothing.", result.status))
}

/// Removes `ESC [ <digits ; ?> <letter>` sequences.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('\u{1b}') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let seq = tail.strip_prefix('[').and_then(|t| {
            let params = t.find(|c: char| !(c.is_ascii_digit() || c == ';' || c == '?')).unwrap_or(t.len());
            t[params..].chars().next().filter(char::is_ascii_alphabetic).map(|_| 1 + params + 1)
        });
        match seq {
            Some(len) => rest = &tail[len..],
            None => {
                out.push('\u{1b}');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Runs `claude` with no terminal: stdin is empty, and git and ssh are told
/// never to prompt, so nothing can ask for a password and hang.
pub async fn run_claude(claude: &Path, arguments: &[&str], timeout: Duration) -> Result<ShellResult, FiosError> {
    let mut dirs: Vec<String> = vec![claude.parent().map(|p| p.display().to_string()).unwrap_or_default()];
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(String::from));
    dirs.extend(std::env::var("PATH").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(String::from));
    let mut seen = BTreeSet::new();
    let path: Vec<String> = dirs.into_iter().filter(|d| seen.insert(d.clone())).collect();
    let cmd = Cmd::new(claude.display().to_string())
        .args(arguments.iter().copied())
        .env("PATH", path.join(":"))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
        .env("NO_COLOR", "1")
        .unchecked()
        .timeout(timeout);
    shell::run(cmd).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::FakeMac;

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn home() -> PathBuf {
        PathBuf::from("/tmp/test-home")
    }

    #[test]
    fn finds_claude_in_the_usual_folders_before_path() {
        let found = find_claude(&env(&[("PATH", "/usr/bin:/custom/bin")]), &home(), |p| {
            p == "/custom/bin/claude" || p == "/opt/homebrew/bin/claude"
        });
        assert_eq!(found, Some(PathBuf::from("/opt/homebrew/bin/claude")));
    }

    #[test]
    fn falls_back_to_path() {
        let found = find_claude(&env(&[("PATH", "/usr/bin:/custom/bin")]), &home(), |p| p == "/custom/bin/claude");
        assert_eq!(found, Some(PathBuf::from("/custom/bin/claude")));
    }

    #[test]
    fn home_installer_comes_first() {
        assert_eq!(find_claude(&env(&[]), &home(), |_| true), Some(PathBuf::from("/tmp/test-home/.local/bin/claude")));
    }

    #[test]
    fn override_replaces_the_search() {
        let e = env(&[("FASTIOS_CLAUDE_PATH", "/nowhere/claude"), ("PATH", "/usr/bin")]);
        assert_eq!(find_claude(&e, &home(), |p| p != "/nowhere/claude"), None);
        assert_eq!(find_claude(&e, &home(), |_| true), Some(PathBuf::from("/nowhere/claude")));
    }

    #[test]
    fn login_shell_output_skips_profile_noise() {
        let output = "Welcome back!\n/tmp/test-home/.nvm/versions/node/v22/bin/claude\n";
        assert_eq!(
            path_from_shell(output, |_| true),
            Some(PathBuf::from("/tmp/test-home/.nvm/versions/node/v22/bin/claude"))
        );
        assert_eq!(path_from_shell("claude not found\n", |_| true), None);
    }

    #[test]
    fn reads_the_plugin_list() {
        let missing = br#"[{"id":"expo@claude-plugins-official","enabled":true}]"#;
        let on = br#"[{"id":"fast-ios@fast-ios","version":"0.1.0","scope":"user","enabled":true}]"#;
        let off = br#"[{"id":"fast-ios@fast-ios","enabled":false}]"#;
        assert_eq!(plugin_state(b"[]").unwrap(), PluginState::Missing);
        assert_eq!(plugin_state(missing).unwrap(), PluginState::Missing);
        assert_eq!(plugin_state(on).unwrap(), PluginState::Enabled);
        assert_eq!(plugin_state(off).unwrap(), PluginState::Disabled);
        assert!(plugin_state(b"No plugins").is_err());
    }

    #[test]
    fn steps_use_user_scope_and_the_fixed_names() {
        let steps = connect_steps("aaryanporwal/fast-ios", PluginState::Missing);
        let args: Vec<Vec<String>> = steps.into_iter().map(|s| s.arguments).collect();
        assert_eq!(
            args,
            [
                vec!["plugin", "marketplace", "add", "--scope", "user", "aaryanporwal/fast-ios"],
                vec!["plugin", "install", "--scope", "user", "fast-ios@fast-ios"],
            ]
        );
        let disabled = connect_steps("/tmp/m", PluginState::Disabled);
        assert_eq!(disabled.last().unwrap().arguments, ["plugin", "enable", "--scope", "user", "fast-ios@fast-ios"]);
    }

    #[test]
    fn marketplace_override() {
        assert_eq!(marketplace_source(&env(&[])), "aaryanporwal/fast-ios");
        assert_eq!(marketplace_source(&env(&[("FASTIOS_PLUGIN_MARKETPLACE", "")])), "aaryanporwal/fast-ios");
        assert_eq!(marketplace_source(&env(&[("FASTIOS_PLUGIN_MARKETPLACE", "/tmp/m")])), "/tmp/m");
    }

    #[test]
    fn error_text_prefers_stderr_and_drops_colour() {
        let both = ShellResult {
            status: 1,
            stdout: b"progress".to_vec(),
            stderr: "\u{1b}[31m✘ Marketplace not found\u{1b}[0m\n".into(),
            timed_out: false,
        };
        assert_eq!(error_text(&both), "✘ Marketplace not found");
        let out_only =
            ShellResult {
                status: 1, stdout: "✘ Failed\n".as_bytes().to_vec(), stderr: "  ".into(), timed_out: false
            };
        assert_eq!(error_text(&out_only), "✘ Failed");
        let silent = ShellResult { status: 3, ..Default::default() };
        assert_eq!(error_text(&silent), "It exited with status 3 and printed nothing.");
        assert_eq!(strip_ansi("a\u{1b}[?25lb\u{1b}x"), "ab\u{1b}x");
    }

    /// Keeping the plugin in step refreshes the marketplace, then updates
    /// the plugin; it does nothing when the plugin is not installed.
    #[tokio::test]
    async fn update_keeps_the_plugin_in_step() {
        let mac = FakeMac::new(|cmd| {
            if cmd.contains(&"list".to_string()) {
                (0, r#"[{"id":"fast-ios@fast-ios","enabled":true}]"#.into())
            } else {
                (0, String::new())
            }
        });
        assert!(mac.run(update_installed(Path::new("/x/claude"))).await.unwrap());
        let calls = mac.calls();
        assert_eq!(calls.len(), 3);
        assert!(calls[1].ends_with(&["plugin".into(), "marketplace".into(), "update".into(), "fast-ios".into()]));
        assert!(calls[2].ends_with(&["plugin".into(), "update".into(), "fast-ios@fast-ios".into()]));

        let none = FakeMac::new(|_| (0, "[]".into()));
        assert!(!none.run(update_installed(Path::new("/x/claude"))).await.unwrap());
        assert_eq!(none.calls().len(), 1, "only the list");
    }

    /// Connect runs every step in order, and stops at the first failure with its output.
    #[tokio::test]
    async fn connect_runs_the_steps() {
        let mac = FakeMac::new(|cmd| {
            if cmd.contains(&"list".to_string()) {
                (0, r#"[{"id":"fast-ios@fast-ios","enabled":false}]"#.into())
            } else {
                (0, String::new())
            }
        });
        let titles = std::sync::Mutex::new(Vec::new());
        mac.run(connect(Path::new("/x/claude"), "src", &|t| titles.lock().unwrap().push(t.to_string()))).await.unwrap();
        assert_eq!(
            *titles.lock().unwrap(),
            ["Adding the fast-ios marketplace", "Installing the fast-ios plugin", "Turning the plugin on"]
        );
        assert_eq!(mac.calls().len(), 4);

        let failing = FakeMac::new(|cmd| {
            if cmd.contains(&"marketplace".to_string()) {
                (1, "\u{1b}[31mno network\u{1b}[0m".into())
            } else {
                (0, "[]".into())
            }
        });
        let e = failing.run(connect(Path::new("/x/claude"), "src", &|_| {})).await.unwrap_err();
        assert_eq!(e.to_string(), "claude plugin marketplace add --scope user src failed: no network");
    }
}
