//! What the bar does on this Mac whatever the source: the helper switch
//! (`fast-ios on` / `off`), Claude Code's plugin, the onboarding's Mac
//! check, and updates. The same in daemon and direct mode, as in the Swift app (which ran
//! these through FastIOSCore, never through the helper).
//!
//! Every tool runs through `fios_host::shell::run`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use fios_daemon::launchd::{self, AgentConfig};
use fios_host::shell::{self, Cmd, ShellResult};
use serde::Deserialize;

use super::{ActionError, ActionId, BarAction, BarEvent, EventSink};
use crate::model::{CheckStatus, ClaudeStatus, ConflictingAgent, HelperStatus, SetupAction, SetupCheck, UpdateInfo};

// MARK: the command line tool

/// The `fast-ios` command line tool: beside this binary (inside the app
/// bundle, or in a cargo target folder), else where the installer links it,
/// else on PATH.
pub fn cli() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|d| d.join("fast-ios")));
    let home = fios_host::paths::home();
    let fixed = [PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin"), home.join(".local/bin")];
    let on_path: Vec<PathBuf> =
        std::env::var("PATH").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    beside.into_iter().chain(fixed.into_iter().chain(on_path).map(|d| d.join("fast-ios"))).find(|p| is_executable(p))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// What a tool said when it failed: stderr, else stdout, without colour codes.
pub fn error_text(result: &ShellResult) -> String {
    [result.stderr.clone(), result.text()]
        .into_iter()
        .map(|t| strip_ansi(&t).trim().to_string())
        .find(|t| !t.is_empty())
        .unwrap_or_else(|| format!("It exited with status {} and printed nothing.", result.status))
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

/// Splits "message\nnext step" as the CLI prints an error: the last line
/// that starts with a hint word is the next step.
fn cli_error(result: &ShellResult) -> ActionError {
    let text = error_text(result);
    let mut lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let next = lines
        .iter()
        .rposition(|l| l.to_ascii_lowercase().starts_with("next") || l.starts_with("Run ") || l.starts_with("Try "))
        .filter(|&i| i > 0)
        .map(|i| lines.remove(i).trim_start_matches("next step:").trim_start_matches("Next step:").trim().to_string());
    let message = lines.join(" ").trim_start_matches("error:").trim().to_string();
    ActionError { message, next_step: next }
}

// MARK: the helper

/// `fast-ios on` installed its LaunchAgent; launchd runs it unless the user
/// paused it under Login Items. Another slimming tool's agent (simslim) is a
/// conflict.
pub async fn helper_status() -> HelperStatus {
    let config = AgentConfig::from_environment(cli().unwrap_or_else(|| PathBuf::from("fast-ios")), None);
    let installed = config.plist_path().exists();
    let loaded = if installed { launchd::is_loaded(&config).await.unwrap_or(true) } else { false };
    let conflict = std::fs::read_dir(&config.launch_agents_dir).ok().and_then(|entries| {
        entries.flatten().find_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let label = name.strip_suffix(".plist")?;
            label.contains("simslim").then(|| ConflictingAgent { label: label.to_string() })
        })
    });
    HelperStatus { is_on: installed, agent_installed: installed, agent_loaded: loaded, conflict }
}

/// Runs `fast-ios on` or `fast-ios off`.
pub async fn set_helper(on: bool) -> Result<(), ActionError> {
    let Some(cli) = cli() else {
        return Err(ActionError {
            message: "The fast-ios command line tool was not found.".into(),
            next_step: Some("Reinstall fast-ios, then try again.".into()),
        });
    };
    let cmd = Cmd::new(cli.to_string_lossy()).arg(if on { "on" } else { "off" }).timeout(Duration::from_secs(300));
    let result = shell::run(cmd.unchecked()).await.map_err(|e| ActionError::new(e.to_string()))?;
    if result.ok() { Ok(()) } else { Err(cli_error(&result)) }
}

// MARK: Claude Code

pub const PLUGIN_ID: &str = "fast-ios@fast-ios";
pub const DEFAULT_MARKETPLACE: &str = "aaryanporwal/fast-ios";

/// Whether the plugin is in `claude plugin list --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginState {
    Missing,
    Disabled,
    Enabled,
}

/// Reads `claude plugin list --json`: an array of `{ "id", "enabled" }`.
pub fn plugin_state(list: &[u8]) -> Option<PluginState> {
    #[derive(Deserialize)]
    struct Entry {
        id: String,
        enabled: Option<bool>,
    }
    let entries: Vec<Entry> = serde_json::from_slice(list).ok()?;
    Some(match entries.iter().find(|e| e.id == PLUGIN_ID) {
        None => PluginState::Missing,
        Some(e) if e.enabled == Some(false) => PluginState::Disabled,
        Some(_) => PluginState::Enabled,
    })
}

/// Where the Claude Code installers put `claude`, then PATH. An app opened
/// from Finder has a short PATH, so the usual folders come first.
pub fn find_claude() -> Option<PathBuf> {
    if let Ok(forced) = std::env::var("FASTIOS_CLAUDE_PATH") {
        let p = PathBuf::from(forced);
        return is_executable(&p).then_some(p);
    }
    let home = fios_host::paths::home();
    let fixed = [
        home.join(".local/bin/claude"),
        home.join(".claude/local/claude"),
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ];
    let on_path = std::env::var("PATH").unwrap_or_default();
    fixed
        .into_iter()
        .chain(on_path.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join("claude")))
        .find(|p| is_executable(p))
}

/// [`find_claude`], then the login shell, which has the user's full PATH.
pub async fn locate_claude() -> Option<PathBuf> {
    if let Some(p) = find_claude() {
        return Some(p);
    }
    if std::env::var_os("FASTIOS_CLAUDE_PATH").is_some() {
        return None;
    }
    let shell_path = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
    let cmd = Cmd::new(shell_path).args(["-l", "-c", "command -v claude"]).timeout(Duration::from_secs(5)).unchecked();
    let result = shell::run(cmd).await.ok().filter(ShellResult::ok)?;
    result.text().lines().map(str::trim).filter(|l| l.starts_with('/')).map(PathBuf::from).rfind(|p| is_executable(p))
}

async fn run_claude(claude: &Path, args: &[&str], timeout: Duration) -> Result<ShellResult, String> {
    let dir = claude.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
    let mut path: Vec<String> = vec![dir];
    path.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(String::from));
    path.extend(std::env::var("PATH").unwrap_or_default().split(':').map(String::from));
    let mut seen = std::collections::BTreeSet::new();
    path.retain(|p| !p.is_empty() && seen.insert(p.clone()));
    let cmd = Cmd::new(claude.to_string_lossy())
        .args(args.iter().copied())
        .env("PATH", path.join(":"))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
        .env("NO_COLOR", "1")
        .stdin(Vec::new())
        .timeout(timeout)
        .unchecked();
    shell::run(cmd).await.map_err(|e| e.to_string())
}

async fn plugin_state_of(claude: &Path) -> Option<PluginState> {
    let r = run_claude(claude, &["plugin", "list", "--json"], Duration::from_secs(30)).await.ok()?;
    if r.ok() { plugin_state(&r.stdout) } else { None }
}

/// Claude Code and the plugin, as the panel shows them.
pub async fn claude_status() -> ClaudeStatus {
    let Some(claude) = locate_claude().await else { return ClaudeStatus::NotFound };
    match plugin_state_of(&claude).await {
        Some(PluginState::Enabled) => ClaudeStatus::Connected,
        _ => ClaudeStatus::NotConnected,
    }
}

/// The commands Connect runs, with the line shown while each runs.
pub fn connect_steps(source: &str, state: PluginState) -> Vec<(&'static str, Vec<String>)> {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut steps = vec![
        ("Adding the fast-ios marketplace", v(&["plugin", "marketplace", "add", "--scope", "user", source])),
        ("Installing the fast-ios plugin", v(&["plugin", "install", "--scope", "user", PLUGIN_ID])),
    ];
    // Installing an installed plugin leaves it switched off.
    if state == PluginState::Disabled {
        steps.push(("Turning the plugin on", v(&["plugin", "enable", "--scope", "user", PLUGIN_ID])));
    }
    steps
}

/// Connect Claude Code, reporting each step; sends `Claude` with the result.
async fn connect_claude(sink: &EventSink, id: ActionId) -> Result<(), ActionError> {
    let Some(claude) = locate_claude().await else {
        sink.send(BarEvent::Claude(ClaudeStatus::NotFound));
        return Err(ActionError::new("Claude Code was not found on this Mac."));
    };
    let source = std::env::var("FASTIOS_PLUGIN_MARKETPLACE")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MARKETPLACE.into());
    let state = plugin_state_of(&claude).await.unwrap_or(PluginState::Missing);
    for (title, args) in connect_steps(&source, state) {
        sink.send(BarEvent::ActionProgress { id, note: title.into() });
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let line = format!("claude {}", args.join(" "));
        let result = run_claude(&claude, &refs, Duration::from_secs(180))
            .await
            .map_err(|e| ActionError::new(format!("{line} failed: {e}")))?;
        if !result.ok() {
            return Err(ActionError::new(format!("{line} failed: {}", error_text(&result))));
        }
    }
    sink.send(BarEvent::ActionProgress { id, note: "Checking the plugin".into() });
    sink.send(BarEvent::Claude(claude_status().await));
    Ok(())
}

// MARK: the Mac check

/// One `fast-ios doctor --json` check.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct DoctorCheck {
    pub id: String,
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub fix: Option<String>,
}

/// The first `backticked` command in a fix line.
pub fn first_command(fix: &str) -> Option<String> {
    let parts: Vec<&str> = fix.split('`').collect();
    (parts.len() >= 3).then(|| parts[1].to_string())
}

fn check(id: &str, title: impl Into<String>, detail: impl Into<String>, status: CheckStatus) -> SetupCheck {
    SetupCheck { id: id.into(), title: title.into(), detail: detail.into(), status, command: None, action: None }
}

/// Doctor's findings, rewritten for someone who has never used a terminal
/// (the Swift onboarding's `plain`).
pub fn plain(c: &DoctorCheck) -> Option<SetupCheck> {
    let command = c.fix.as_deref().and_then(first_command);
    let with = |mut s: SetupCheck, command: Option<String>, action: Option<SetupAction>| {
        s.command = command;
        s.action = action;
        s
    };
    Some(match (c.id.as_str(), c.status.as_str()) {
        ("xcode", "ok") => {
            let version = c.summary.split(' ').take(2).collect::<Vec<_>>().join(" ");
            check(
                &c.id,
                format!("{version} is ready"),
                "Simulators come from Xcode, and it is installed.",
                CheckStatus::Ok,
            )
        }
        ("xcode", _) if c.summary.contains("Command Line Tools") => with(
            check(
                &c.id,
                "Xcode is installed but not chosen",
                "Your Mac points at the Command Line Tools instead. Paste this in Terminal; it asks for your password.",
                CheckStatus::Fail,
            ),
            command,
            None,
        ),
        ("xcode", _) => with(
            check(
                &c.id,
                "Xcode is missing",
                "fast-ios works through Xcode's simulators. Install Xcode, open it once, then check again.",
                CheckStatus::Fail,
            ),
            None,
            Some(SetupAction::GetXcode),
        ),
        ("xcode-license", "ok") => {
            check(&c.id, "Xcode is set up", "Its licence is accepted and its parts are installed.", CheckStatus::Ok)
        }
        ("xcode-license", _) if c.summary.contains("licence") => with(
            check(
                &c.id,
                "Agree to the Xcode licence",
                "Simulators do not start until the licence is accepted. Paste this in Terminal; it asks for your password.",
                CheckStatus::Fail,
            ),
            command,
            Some(SetupAction::OpenXcode),
        ),
        ("xcode-license", _) => with(
            check(
                &c.id,
                "Let Xcode finish installing",
                "Open Xcode once and let it install its parts, then check again.",
                CheckStatus::Fail,
            ),
            command,
            Some(SetupAction::OpenXcode),
        ),
        ("runtimes", "ok") => {
            check(&c.id, "iOS runtimes are installed", c.summary.replace("iOS runtimes: ", ""), CheckStatus::Ok)
        }
        ("runtimes", "warn") => with(
            check(
                &c.id,
                "Your iOS runtime is old",
                "Light settings do not survive a restart on iOS older than 18.5. Download a current one.",
                CheckStatus::Warn,
            ),
            command,
            None,
        ),
        ("runtimes", _) => with(
            check(
                &c.id,
                "No iOS runtime yet",
                "Simulators need one. Download it with this command, or in Xcode > Settings > Components.",
                CheckStatus::Fail,
            ),
            Some("xcodebuild -downloadPlatform iOS".into()),
            None,
        ),
        ("simslim-watch", "warn") => with(
            check(
                &c.id,
                "Another tool also makes simulators light",
                "simslim's helper is running. Keep one of them on so they do not undo each other.",
                CheckStatus::Warn,
            ),
            command,
            None,
        ),
        _ => return None,
    })
}

/// The simulators that exist now. None is fine: the next one starts light.
pub fn simulators_check(devices: &[fios_core::model::SimDevice]) -> SetupCheck {
    let usable: Vec<_> = devices.iter().filter(|d| d.is_available).collect();
    if usable.is_empty() {
        return check(
            "simulators",
            "No simulators yet",
            "That is fine. Create one in Xcode under Window > Devices and Simulators. With fast-ios on, it starts light.",
            CheckStatus::Info,
        );
    }
    let has = |d: &&fios_core::model::SimDevice, k: &str| d.device_type_identifier.as_deref().unwrap_or("").contains(k);
    let ipads = usable.iter().filter(|d| has(d, "iPad")).count();
    let iphones = usable.iter().filter(|d| has(d, "iPhone")).count();
    let others = usable.len() - ipads - iphones;
    let count = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    let mut kinds = Vec::new();
    if iphones > 0 {
        kinds.push(count(iphones, "iPhone", "iPhones"));
    }
    if ipads > 0 {
        kinds.push(count(ipads, "iPad", "iPads"));
    }
    if others > 0 {
        kinds.push(count(others, "other", "others"));
    }
    let title =
        if usable.len() == 1 { "1 simulator found".into() } else { format!("{} simulators found", usable.len()) };
    check("simulators", title, format!("{}.", kinds.join(", ")), CheckStatus::Ok)
}

/// Xcode's licence and first-launch parts (Doctor+FirstLaunch).
async fn first_launch_check() -> DoctorCheck {
    let run = |args: &'static [&'static str]| async move {
        shell::run(Cmd::new("/usr/bin/xcrun").args(args.iter().copied()).timeout(Duration::from_secs(30)).unchecked())
            .await
            .ok()
    };
    if run(&["xcodebuild", "-license", "check"]).await.is_some_and(|r| !r.ok()) {
        return DoctorCheck {
            id: "xcode-license".into(),
            status: "fail".into(),
            summary: "The Xcode licence has not been accepted on this Mac.".into(),
            fix: Some("Run `sudo xcodebuild -license accept` in Terminal (it asks for your password), or open Xcode once and agree.".into()),
        };
    }
    if run(&["xcodebuild", "-checkFirstLaunchStatus"]).await.is_some_and(|r| !r.ok()) {
        return DoctorCheck {
            id: "xcode-license".into(),
            status: "fail".into(),
            summary: "Xcode has not finished installing its components.".into(),
            fix: Some("Open Xcode once and let it install, or run `xcodebuild -runFirstLaunch` in Terminal.".into()),
        };
    }
    DoctorCheck {
        id: "xcode-license".into(),
        status: "ok".into(),
        summary: "Xcode licence accepted and components installed.".into(),
        fix: None,
    }
}

/// `fast-ios doctor --json`'s checks; empty when the tool is missing or fails.
async fn doctor() -> Vec<DoctorCheck> {
    #[derive(Deserialize)]
    struct Out {
        #[serde(default)]
        checks: Vec<DoctorCheck>,
    }
    let Some(cli) = cli() else { return Vec::new() };
    let cmd = Cmd::new(cli.to_string_lossy()).args(["doctor", "--json"]).timeout(Duration::from_secs(60)).unchecked();
    match shell::run(cmd).await {
        // doctor exits non-zero when a check fails; its JSON is still there.
        Ok(r) => serde_json::from_slice::<Out>(&r.stdout).map(|o| o.checks).unwrap_or_default(),
        Err(e) => {
            tracing::debug!("fast-ios doctor: {e}");
            Vec::new()
        }
    }
}

const CHECK_ORDER: [&str; 5] = ["xcode", "xcode-license", "runtimes", "simulators", "simslim-watch"];

/// The rows shown while the check runs.
pub fn checking_rows() -> Vec<SetupCheck> {
    let title = |id: &str| match id {
        "xcode" => "Looking for Xcode",
        "xcode-license" => "Checking the Xcode licence",
        "runtimes" => "Looking for iOS runtimes",
        _ => "Counting your simulators",
    };
    CHECK_ORDER[..4].iter().map(|id| check(id, title(id), "", CheckStatus::Checking)).collect()
}

/// The whole Mac check.
pub async fn run_checks() -> Vec<SetupCheck> {
    let (raw, first, devices) = futures::join!(doctor(), first_launch_check(), fios_sim::simctl::list_devices());
    let mut rows: Vec<SetupCheck> = raw.iter().chain(std::iter::once(&first)).filter_map(plain).collect();
    if let Ok(devices) = devices {
        rows.push(simulators_check(&devices));
    }
    let rank = |c: &SetupCheck| CHECK_ORDER.iter().position(|id| *id == c.id).unwrap_or(9);
    rows.sort_by_key(rank);
    rows
}

// MARK: updates

/// `fast-ios update --check --json`.
pub async fn check_for_updates() -> Result<UpdateInfo, ActionError> {
    let Some(cli) = cli() else {
        return Err(ActionError::new("The fast-ios command line tool was not found."));
    };
    let cmd = Cmd::new(cli.to_string_lossy())
        .args(["update", "--check", "--json"])
        // The app looks every few minutes; that is not someone using the command.
        .env("FASTIOS_NO_ANALYTICS", "1")
        .timeout(Duration::from_secs(60))
        .unchecked();
    let result = shell::run(cmd).await.map_err(|e| ActionError::new(e.to_string()))?;
    if !result.ok() {
        return Err(cli_error(&result));
    }
    UpdateInfo::from_json(&result.stdout)
        .map(|info| info.for_running(env!("CARGO_PKG_VERSION")))
        .ok_or_else(|| ActionError::new("`fast-ios update --check --json` printed something unexpected."))
}

/// Where the output of an update from the menu bar goes.
pub fn update_log() -> PathBuf {
    crate::settings::state_dir().join("update.log")
}

/// The app a Homebrew update installed: `<brew prefix>/opt/fast-ios/fast-ios.app`
/// for a command at `<brew prefix>/Cellar/...`. None for other installs.
pub fn homebrew_app(cli: &Path) -> Option<PathBuf> {
    let text = cli.to_string_lossy();
    let at = text.find("/Cellar/")?;
    Some(PathBuf::from(&text[..at]).join("opt/fast-ios/fast-ios.app"))
}

/// The app an update leaves behind for the command at `cli` (links
/// resolved): Homebrew's stable path, else the bundle the command is in.
pub fn updated_app(cli: &Path) -> Option<PathBuf> {
    homebrew_app(cli).or_else(|| {
        let app = cli.parent()?.parent()?.parent()?;
        (app.extension()? == "app").then(|| app.to_path_buf())
    })
}

/// What `<app>/Contents/MacOS/fast-ios --version` says.
async fn app_version(app: &Path) -> Option<String> {
    let cli = app.join("Contents/MacOS/fast-ios");
    let cmd = Cmd::new(cli.to_string_lossy()).arg("--version").timeout(Duration::from_secs(20)).unchecked();
    let r = shell::run(cmd).await.ok().filter(ShellResult::ok)?;
    r.text().trim().strip_prefix("fast-ios ").map(str::to_string)
}

/// What to do once `fast-ios update` ended well while this app still runs:
/// open the installed copy when it is newer, else say what is wrong. Never
/// nothing: up to 1.2.0 the button came back without a word.
fn after_update(app: Option<PathBuf>, installed: Option<&str>, running: &str) -> Result<PathBuf, ActionError> {
    match (app, installed) {
        (Some(app), Some(v)) if crate::model::is_newer(v, running) => Ok(app),
        (_, v) => Err(ActionError {
            message: format!("The update ended, but the installed fast-ios is {}.", v.unwrap_or("missing")),
            next_step: Some("Run `fast-ios update` in Terminal.".into()),
        }),
    }
}

/// The line of the update log that says why it stopped: the last `error:`
/// line, else the last line.
pub fn update_failure(log: &str) -> String {
    let lines: Vec<String> = log.lines().map(|l| strip_ansi(l).trim().to_string()).filter(|l| !l.is_empty()).collect();
    lines
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix("error:").map(|r| r.trim().to_string()))
        .or_else(|| lines.last().cloned())
        .unwrap_or_else(|| "The update stopped without saying why.".into())
}

/// Runs `fast-ios update` in a process group of its own, writing to
/// [`update_log`] instead of a pipe: the install script quits this app part
/// way through (and opens the new one at the end), and the update must not
/// die with it.
///
/// Nothing here downloads a file itself. The install script fetches the
/// release with curl, which does not mark files as downloaded, so the new
/// app opens without macOS's "Not Opened" warning, as on a first install.
async fn install_update(sink: &EventSink, id: ActionId) -> Result<(), ActionError> {
    let Some(cli) = cli() else {
        return Err(ActionError::new("The fast-ios command line tool was not found."));
    };
    // Now, not after: Homebrew deletes the folder this copy is in.
    let app = updated_app(&cli.canonicalize().unwrap_or_else(|_| cli.clone()));
    let log = update_log();
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let open = || std::fs::File::create(&log).map_err(|e| ActionError::new(format!("{}: {e}", log.display())));
    let (out, err) = (open()?, open()?);
    let mut cmd = std::process::Command::new(&cli);
    cmd.arg("update").stdin(std::process::Stdio::null()).stdout(out).stderr(err);
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(|e| ActionError::new(format!("Could not start fast-ios update: {e}")))?;
    sink.send(BarEvent::ActionProgress { id, note: "Downloading and installing the new version…".into() });
    let status = tokio::task::spawn_blocking(move || child.wait())
        .await
        .map_err(|e| ActionError::new(e.to_string()))?
        .map_err(|e| ActionError::new(e.to_string()))?;
    if !status.success() {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        return Err(ActionError {
            message: update_failure(&text),
            next_step: Some(format!("The full output is in {}.", log.display())),
        });
    }
    // The install script has normally quit this app by now and opened the new
    // one. Homebrew does neither, and there may have been nothing to install
    // because the new version was already on disk.
    let installed = match &app {
        Some(app) => app_version(app).await,
        None => None,
    };
    let app = after_update(app, installed.as_deref(), env!("CARGO_PKG_VERSION"))?;
    sink.send(BarEvent::Relaunch(app));
    Ok(())
}

// MARK: dispatch

/// True for actions [`perform`] handles.
pub fn handles(action: &BarAction) -> bool {
    matches!(
        action,
        BarAction::SetHelper { .. }
            | BarAction::ConnectClaude
            | BarAction::RefreshClaude
            | BarAction::RunChecks
            | BarAction::CheckForUpdates
            | BarAction::InstallUpdate
    )
}

/// Runs a local action to its end, sending its events and `ActionFinished`.
pub async fn perform(sink: EventSink, id: ActionId, action: BarAction) {
    let outcome = match action {
        BarAction::SetHelper { on } => {
            let r = set_helper(on).await;
            sink.send(BarEvent::Helper(helper_status().await));
            r
        }
        BarAction::ConnectClaude => connect_claude(&sink, id).await,
        BarAction::RefreshClaude => {
            sink.send(BarEvent::Claude(claude_status().await));
            Ok(())
        }
        BarAction::RunChecks => {
            sink.send(BarEvent::Checks(checking_rows()));
            sink.send(BarEvent::Checks(run_checks().await));
            Ok(())
        }
        BarAction::CheckForUpdates => check_for_updates().await.map(|info| {
            sink.send(BarEvent::Update(info));
        }),
        BarAction::InstallUpdate => install_update(&sink, id).await,
        other => Err(ActionError::new(format!("{other:?} is not a local action."))),
    };
    sink.send(BarEvent::ActionFinished { id, outcome });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_plugin_list() {
        assert_eq!(plugin_state(br#"[]"#), Some(PluginState::Missing));
        assert_eq!(plugin_state(br#"[{"id":"fast-ios@fast-ios","enabled":false}]"#), Some(PluginState::Disabled));
        assert_eq!(plugin_state(br#"[{"id":"fast-ios@fast-ios"}]"#), Some(PluginState::Enabled));
        assert_eq!(plugin_state(b"nope"), None);
        assert_eq!(connect_steps("x", PluginState::Disabled).len(), 3);
        assert_eq!(connect_steps("x", PluginState::Missing).len(), 2);
    }

    #[test]
    fn doctor_lines_become_plain_words() {
        let c = |id: &str, status: &str, summary: &str, fix: Option<&str>| DoctorCheck {
            id: id.into(),
            status: status.into(),
            summary: summary.into(),
            fix: fix.map(String::from),
        };
        let ok = plain(&c("xcode", "ok", "Xcode 27.0 Build 1 at /Applications", None)).unwrap();
        assert_eq!(ok.title, "Xcode 27.0 is ready");
        let clt = plain(&c(
            "xcode",
            "fail",
            "Only the Command Line Tools are selected",
            Some("Run `sudo xcode-select -s /Applications/Xcode.app`."),
        ))
        .unwrap();
        assert_eq!(clt.command.as_deref(), Some("sudo xcode-select -s /Applications/Xcode.app"));
        assert_eq!(plain(&c("xcode", "fail", "missing", None)).unwrap().action, Some(SetupAction::GetXcode));
        assert!(plain(&c("memory", "ok", "", None)).is_none());
        assert_eq!(first_command("no command"), None);
    }

    #[test]
    fn cli_errors_split_the_next_step() {
        let r = ShellResult {
            status: 1,
            stdout: Vec::new(),
            stderr: "error: \u{1b}[1msimslim\u{1b}[0m is on\nRun `fast-ios doctor`.\n".into(),
            timed_out: false,
        };
        let e = cli_error(&r);
        assert_eq!(e.message, "simslim is on");
        assert_eq!(e.next_step.as_deref(), Some("Run `fast-ios doctor`."));
    }

    #[test]
    fn update_helpers() {
        assert_eq!(
            homebrew_app(Path::new("/opt/homebrew/Cellar/fast-ios/1.0.0/fast-ios.app/Contents/MacOS/fast-ios")),
            Some(PathBuf::from("/opt/homebrew/opt/fast-ios/fast-ios.app"))
        );
        assert_eq!(homebrew_app(Path::new("/Applications/fast-ios.app/Contents/MacOS/fast-ios")), None);
        let app = PathBuf::from("/Applications/fast-ios.app");
        assert_eq!(updated_app(&app.join("Contents/MacOS/fast-ios")), Some(app.clone()));
        assert_eq!(updated_app(Path::new("/src/fast-ios/target/release/fast-ios")), None);
        assert_eq!(after_update(Some(app.clone()), Some("1.2.0"), "1.1.1"), Ok(app.clone()));
        // Success that changed nothing is reported, not swallowed.
        assert!(after_update(Some(app.clone()), Some("1.1.1"), "1.1.1").is_err());
        assert!(after_update(Some(app), None, "1.1.1").is_err());
        assert!(after_update(None, None, "1.1.1").is_err());
        let log = "fast-ios: downloading x\n\u{1b}[31merror:\u{1b}[0m The install script stopped (exit 1)\nhint\n";
        assert_eq!(update_failure(log), "The install script stopped (exit 1)");
        assert_eq!(update_failure("one\nlast line\n"), "last line");
        assert_eq!(update_failure(""), "The update stopped without saying why.");
    }

    #[test]
    fn simulator_counts() {
        let d = |t: &str| fios_core::model::SimDevice {
            udid: "U".into(),
            name: "n".into(),
            state: "Shutdown".into(),
            is_available: true,
            runtime_identifier: "r".into(),
            device_type_identifier: Some(t.into()),
        };
        let c = simulators_check(&[d("iPhone-18"), d("iPhone-17"), d("iPad-Pro")]);
        assert_eq!(c.title, "3 simulators found");
        assert_eq!(c.detail, "2 iPhones, 1 iPad.");
        assert_eq!(simulators_check(&[]).status, CheckStatus::Info);
    }
}
