//! `fast-ios on` and `fast-ios off`: keep every simulator light without
//! thinking about it. Turning on installs a user LaunchAgent (the
//! background helper) and makes every simulator light; turning off removes
//! it and makes them full again. Nothing here needs a password: the helper
//! lives in `gui/<uid>`.
//!
//! The helper's work is split into calls that both the legacy `_agent`
//! loop ([`run_agent`]) and the daemon drive: [`Helper::on_new_device`],
//! [`Helper::lighten_stopped`], [`Helper::restore_lost_light`],
//! [`Helper::heal_running`] and [`Helper::trim_pool`]. What it does is
//! reported as [`HelperEvent`]s through a callback.
//!
//! The LaunchAgent now runs `fast-ios daemon` ([`DAEMON_ARGUMENTS`]); a
//! helper a Swift release installed (`fast-ios _agent`) is replaced on the
//! next `fast-ios on`: booted out, rewritten, bootstrapped and checked.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fios_core::model::{SimDevice, SlimProfile};
use fios_core::{FiosError, SCHEMA_VERSION, catalog, profile};
use fios_host::shell::{self, BoxFuture, Cmd};
use fios_sim::{Log, agent_ids, disabled_store, light_state, live_slimmer, pending_light, simctl, state_store};
use serde::Serialize;

use crate::heal_store::{self, HealEvent};
use crate::healer::{self, HealOptions, HealingSet};
use crate::watcher::{DeviceSetWatcher, NewDevice};

// MARK: - launchctl

/// What `launchctl` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchctlResult {
    pub status: i32,
    /// stdout and stderr together, trimmed.
    pub output: String,
}

/// Runs `launchctl`. The real one is [`SystemLaunchctl`]; tests pass a fake.
pub trait LaunchctlRunner: Send + Sync {
    fn run(&self, arguments: Vec<String>) -> BoxFuture<'_, LaunchctlResult>;
}

/// `/bin/launchctl`, as the current user, through `fios_host::shell`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLaunchctl;

impl LaunchctlRunner for SystemLaunchctl {
    fn run(&self, arguments: Vec<String>) -> BoxFuture<'_, LaunchctlResult> {
        Box::pin(async move {
            match shell::run(Cmd::new("/bin/launchctl").args(arguments).unchecked()).await {
                Ok(r) => {
                    LaunchctlResult { status: r.status, output: format!("{}{}", r.text(), r.stderr).trim().to_string() }
                }
                Err(_) => LaunchctlResult { status: -1, output: "launchctl could not be started".into() },
            }
        })
    }
}

async fn launchctl(runner: &dyn LaunchctlRunner, args: &[&str]) -> LaunchctlResult {
    runner.run(args.iter().map(|s| s.to_string()).collect()).await
}

// MARK: - Configuration

/// The arguments the LaunchAgent runs after the program: the daemon.
pub const DAEMON_ARGUMENTS: &[&str] = &["daemon"];

/// What the Swift releases' helper ran: `fast-ios _agent`.
pub const LEGACY_AGENT_ARGUMENT: &str = "_agent";

/// Who the switch is for. The CLI builds one from its environment; the menu
/// bar app builds its own (its embedded CLI path, its own label in tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoModeConfig {
    /// The program the LaunchAgent runs: a Homebrew `fast-ios`, or the CLI
    /// inside `fast-ios.app`.
    pub executable_path: String,
    /// What the program is told to do: [`DAEMON_ARGUMENTS`] by default.
    /// `--set <folder>` is added for a custom device set.
    pub helper_arguments: Vec<String>,
    /// The LaunchAgent label. Default `dev.fast-ios.auto`.
    pub label: String,
    /// The device set to keep light; None is the default set.
    pub device_set: Option<String>,
    pub launch_agents_folder: PathBuf,
    pub log_file: PathBuf,
    pub user_id: u32,
    /// A custom state folder for the helper (`FASTIOS_STATE_DIR`): tests and
    /// demos must not reach the real one.
    pub state_dir: Option<String>,
}

impl AutoModeConfig {
    /// A config with the default folders, the current user and the daemon as the helper.
    pub fn new(executable_path: impl Into<String>, label: impl Into<String>, device_set: Option<String>) -> Self {
        let paths = agent_ids::AgentPaths::new(label, None, None);
        Self {
            executable_path: executable_path.into(),
            helper_arguments: DAEMON_ARGUMENTS.iter().map(|s| s.to_string()).collect(),
            label: paths.label,
            device_set: device_set.filter(|s| !s.is_empty()),
            launch_agents_folder: paths.launch_agents_folder,
            log_file: paths.log_file,
            user_id: fios_host::sys::getuid(),
            state_dir: None,
        }
    }

    /// The CLI's config: `FASTIOS_AGENT_LABEL` and `FASTIOS_LOG_FILE`
    /// (tests), the device set in effect (`--set`), and `FASTIOS_STATE_DIR`.
    pub fn from_environment(executable_path: impl Into<String>) -> Self {
        let paths = agent_ids::AgentPaths::from_environment();
        let mut c = Self::new(executable_path, paths.label, simctl::device_set());
        c.log_file = paths.log_file;
        c.state_dir = std::env::var("FASTIOS_STATE_DIR").ok().filter(|s| !s.is_empty());
        c
    }

    /// `<LaunchAgents>/<label>.plist`
    pub fn plist_path(&self) -> PathBuf {
        self.launch_agents_folder.join(format!("{}.plist", self.label))
    }

    /// `gui/<uid>`
    pub fn domain(&self) -> String {
        format!("gui/{}", self.user_id)
    }

    /// `gui/<uid>/<label>`
    pub fn service(&self) -> String {
        format!("{}/{}", self.domain(), self.label)
    }

    /// The plist's `ProgramArguments`: the program, the helper arguments, and `--set`.
    pub fn program_arguments(&self) -> Vec<String> {
        let mut args = vec![self.executable_path.clone()];
        args.extend(self.helper_arguments.iter().cloned());
        if let Some(set) = &self.device_set {
            args.extend(["--set".to_string(), set.clone()]);
        }
        args
    }
}

// MARK: - Results

/// Another LaunchAgent that slims simulators (simslim's watch).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OtherSlimmingAgent {
    pub label: String,
    pub loaded: bool,
}

/// A LaunchAgent, under another label, whose program is fast-ios's helper.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OtherFastIOSAgent {
    pub label: String,
    pub loaded: bool,
    pub executable_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoModeStatus {
    /// The helper is installed: fast-ios keeps simulators light.
    pub is_on: bool,
    pub agent_installed: bool,
    /// launchd has the helper loaded (`launchctl print gui/<uid>/<label>`).
    pub agent_loaded: bool,
    pub agent_label: String,
    pub plist_path: String,
    /// The device set in the installed helper (None: default set, or not installed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
    /// The program the installed helper runs, from its plist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
    /// The installed helper runs the Swift release's `_agent`, not the daemon.
    pub runs_legacy_agent: bool,
    /// The profile new and stopped simulators get: "general".
    pub profile_name: String,
    /// Services the general profile keeps on.
    pub kept_services: Vec<String>,
    pub conflicting_agents: Vec<OtherSlimmingAgent>,
    /// A conflicting agent would fight fast-ios: it watches the default set,
    /// and this config uses the default set.
    pub conflict_blocks_turning_on: bool,
    /// fast-ios helpers installed under other labels (a test label, an
    /// older install, the menu bar app's own).
    #[serde(rename = "otherFastIOSAgents")]
    pub other_fast_ios_agents: Vec<OtherFastIOSAgent>,
}

/// Why the switch failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AutoModeErrorKind {
    /// Another tool already slims simulators; nothing was changed.
    ConflictingAgent,
    /// `executable_path` is not an executable file; nothing was changed.
    ExecutableMissing,
    /// The helper's file could not be written or removed.
    FileSystem,
    /// launchctl refused to load or unload the helper.
    LaunchctlFailed,
    /// The helper's state changed, but simulators could not be listed or changed.
    Simulators,
}

impl AutoModeErrorKind {
    /// The error code in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ConflictingAgent => "conflictingAgent",
            Self::ExecutableMissing => "executableMissing",
            Self::FileSystem => "fileSystem",
            Self::LaunchctlFailed => "launchctlFailed",
            Self::Simulators => "simulators",
        }
    }
}

/// Every failure of the switch: what happened, in plain words, and what to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoModeError {
    #[serde(rename = "code")]
    pub kind: AutoModeErrorKind,
    pub message: String,
    pub next_step: String,
}

impl AutoModeError {
    fn new(kind: AutoModeErrorKind, message: impl Into<String>, next_step: impl Into<String>) -> Self {
        Self { kind, message: message.into(), next_step: next_step.into() }
    }
}

impl std::fmt::Display for AutoModeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.message, self.next_step)
    }
}

impl std::error::Error for AutoModeError {}

/// `{"schemaVersion": 1, "error": {"code": "<kind>", "message", "nextStep"}}`, as `--json` prints it.
impl From<AutoModeError> for FiosError {
    fn from(e: AutoModeError) -> Self {
        FiosError::with_next_step(e.kind.as_str(), e.message, e.next_step)
    }
}

/// What `turn_on` or `turn_off` would do, without doing it (`--dry-run`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoModePlan {
    pub turning_on: bool,
    /// Why it would stop without changing anything. None: it would go ahead.
    pub blocked_by: Option<AutoModeError>,
    pub agent_label: String,
    pub plist_path: String,
    /// Turning on: the helper would be written and loaded. Turning off: an
    /// installed helper would be unloaded and removed.
    pub changes_agent: bool,
    /// Stopped simulators that would change (light when turning on, full when turning off).
    pub would_change: Vec<String>,
    /// Running simulators: made light in place when turning on; services
    /// turned back on when turning off.
    pub running: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoModeOnResult {
    pub agent_label: String,
    /// Stopped simulators made light by this call.
    pub made_light: Vec<String>,
    /// Simulators that were light before this call, running or not.
    pub already_light: usize,
    /// Running simulators that are full and could not be made light in
    /// place; light after their next start.
    pub running_left_alone: Vec<String>,
    /// Running simulators made light by this call, in place, without a restart.
    pub made_light_running: Vec<String>,
    /// The helper was already installed, loaded and unchanged.
    pub already_on: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoModeOffResult {
    pub agent_removed: bool,
    /// Stopped simulators made full.
    pub made_full: Vec<String>,
    /// Running simulators: services turned back on now, fully normal after their next start.
    pub running_full_after_restart: Vec<String>,
}

// MARK: - JSON output

/// `fast-ios on --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OnOutput {
    pub schema_version: i64,
    pub on: bool,
    pub agent_label: String,
    pub already_on: bool,
    pub made_light: Vec<String>,
    pub already_light: usize,
    pub made_light_running: Vec<String>,
    pub running_left_alone: Vec<String>,
}

impl From<&AutoModeOnResult> for OnOutput {
    fn from(r: &AutoModeOnResult) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            on: true,
            agent_label: r.agent_label.clone(),
            already_on: r.already_on,
            made_light: r.made_light.clone(),
            already_light: r.already_light,
            made_light_running: r.made_light_running.clone(),
            running_left_alone: r.running_left_alone.clone(),
        }
    }
}

/// `fast-ios off --json` (the switch, no simulator).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OffAutoOutput {
    pub schema_version: i64,
    pub on: bool,
    pub agent_removed: bool,
    pub made_full: Vec<String>,
    pub running_full_after_restart: Vec<String>,
}

impl From<&AutoModeOffResult> for OffAutoOutput {
    fn from(r: &AutoModeOffResult) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            on: false,
            agent_removed: r.agent_removed,
            made_full: r.made_full.clone(),
            running_full_after_restart: r.running_full_after_restart.clone(),
        }
    }
}

/// `fast-ios on --dry-run --json` and `fast-ios off --dry-run --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SwitchDryRunOutput {
    pub schema_version: i64,
    pub dry_run: bool,
    pub turning_on: bool,
    pub agent_label: String,
    pub changes_agent: bool,
    pub would_change: Vec<String>,
    pub running: Vec<String>,
    /// `{code, message, nextStep}` when it would stop; null otherwise.
    pub blocked_by: Option<AutoModeError>,
}

impl From<&AutoModePlan> for SwitchDryRunOutput {
    fn from(p: &AutoModePlan) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            dry_run: true,
            turning_on: p.turning_on,
            agent_label: p.agent_label.clone(),
            changes_agent: p.changes_agent,
            would_change: p.would_change.clone(),
            running: p.running.clone(),
            blocked_by: p.blocked_by.clone(),
        }
    }
}

// MARK: - The switch

/// A plist's dictionary, or None.
fn read_plist(path: &Path) -> Option<plist::Dictionary> {
    plist::Value::from_file(path).ok()?.into_dictionary()
}

fn string_array(dict: &plist::Dictionary, key: &str) -> Option<Vec<String>> {
    dict.get(key)?.as_array()?.iter().map(|v| v.as_string().map(str::to_string)).collect()
}

fn set_argument(args: &[String]) -> Option<String> {
    let i = args.iter().position(|a| a == "--set")?;
    args.get(i + 1).cloned()
}

/// True when `path` is a file with an execute bit.
pub fn is_executable_file(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Reads the switch. Never fails: anything it cannot read shows as off or not loaded.
pub async fn status(config: &AutoModeConfig, launchctl_runner: &dyn LaunchctlRunner) -> AutoModeStatus {
    let path = config.plist_path();
    let installed = path.exists();
    let loaded = launchctl(launchctl_runner, &["print", &config.service()]).await.status == 0;
    let args = read_plist(&path).and_then(|d| string_array(&d, "ProgramArguments")).unwrap_or_default();
    let others = other_slimming_agents(config, launchctl_runner).await;
    let general = general_profile();
    AutoModeStatus {
        is_on: installed,
        agent_installed: installed,
        agent_loaded: loaded,
        agent_label: config.label.clone(),
        plist_path: path.display().to_string(),
        device_set: if installed { set_argument(&args) } else { None },
        executable_path: args.first().cloned(),
        runs_legacy_agent: args.iter().any(|a| a == LEGACY_AGENT_ARGUMENT),
        profile_name: general.name.clone(),
        kept_services: general.keep.keys().cloned().collect(),
        conflict_blocks_turning_on: !others.is_empty() && config.device_set.is_none(),
        conflicting_agents: others,
        other_fast_ios_agents: other_fast_ios_agents(config, launchctl_runner).await,
    }
}

/// Plists in the LaunchAgents folder, other than this config's, whose
/// program is a `fast-ios…` running `_agent` or `daemon`.
pub async fn other_fast_ios_agents(
    config: &AutoModeConfig,
    launchctl_runner: &dyn LaunchctlRunner,
) -> Vec<OtherFastIOSAgent> {
    let own = config.plist_path();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&config.launch_agents_folder)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    files.sort();
    let mut out = Vec::new();
    for file in files {
        if file.extension().is_none_or(|x| x != "plist") || file == own {
            continue;
        }
        let Some(dict) = read_plist(&file) else { continue };
        let Some(label) = dict.get("Label").and_then(plist::Value::as_string) else { continue };
        let Some(args) = string_array(&dict, "ProgramArguments") else { continue };
        let Some(exe) = args.first() else { continue };
        let is_helper =
            args.iter().skip(1).any(|a| a == LEGACY_AGENT_ARGUMENT || DAEMON_ARGUMENTS.contains(&a.as_str()));
        let is_fast_ios = Path::new(exe).file_name().is_some_and(|n| n.to_string_lossy().starts_with("fast-ios"));
        if !is_helper || !is_fast_ios {
            continue;
        }
        let loaded = launchctl(launchctl_runner, &["print", &format!("{}/{label}", config.domain())]).await.status == 0;
        out.push(OtherFastIOSAgent {
            label: label.to_string(),
            loaded,
            executable_path: exe.clone(),
            device_set: set_argument(&args),
        });
    }
    out
}

fn executable_missing(config: &AutoModeConfig) -> AutoModeError {
    AutoModeError::new(
        AutoModeErrorKind::ExecutableMissing,
        format!("The fast-ios program was not found at {}.", config.executable_path),
        "Reinstall fast-ios, or pass the path of the fast-ios program.",
    )
}

/// What `turn_on` / `turn_off` would do. Changes nothing.
pub async fn plan(
    turning_on: bool,
    config: &AutoModeConfig,
    launchctl_runner: &dyn LaunchctlRunner,
    apply_to_simulators: bool,
) -> AutoModePlan {
    let installed = config.plist_path().exists();
    let mut blocked = None;
    if turning_on {
        if !is_executable_file(&config.executable_path) {
            blocked = Some(executable_missing(config));
        } else if config.device_set.is_none()
            && let Some(other) = other_slimming_agents(config, launchctl_runner).await.first()
        {
            blocked = Some(AutoModeError::new(
                AutoModeErrorKind::ConflictingAgent,
                "fast-ios would not turn on, because simslim already makes your simulators light.",
                format!("Stop simslim's helper first (launchctl bootout {}/{}).", config.domain(), other.label),
            ));
        }
    }
    let (mut change, mut running) = (Vec::new(), Vec::new());
    if apply_to_simulators && blocked.is_none() {
        simctl::with_device_set(config.device_set.clone(), async {
            let devices = simctl::list_devices().await.unwrap_or_default();
            let recorded = state_store::load().devices;
            for d in devices.iter().filter(|d| d.is_available) {
                let off = disabled_store::disabled_labels(&d.udid);
                if turning_on {
                    if d.is_booted() {
                        if !light_state::is_light(d, true).await {
                            running.push(d.name.clone());
                        }
                        continue;
                    }
                    let light = recorded.contains_key(&d.udid) && off.iter().any(|l| catalog::is_slimmable(l));
                    if d.state == "Shutdown" && !light {
                        change.push(d.name.clone());
                    }
                } else if off.iter().any(|l| catalog::is_managed(l)) {
                    if d.is_booted() {
                        running.push(d.name.clone());
                    } else {
                        change.push(d.name.clone());
                    }
                }
            }
        })
        .await;
    }
    AutoModePlan {
        turning_on,
        changes_agent: blocked.is_none() && (turning_on || installed),
        blocked_by: blocked,
        agent_label: config.label.clone(),
        plist_path: config.plist_path().display().to_string(),
        would_change: change,
        running,
    }
}

/// Installs and loads the helper, then makes every simulator in the set
/// light (with `apply_to_simulators`): stopped ones by their overrides,
/// running ones in place, without a restart. Also when the helper was
/// already on, so `on` always repairs a simulator that went back to full.
/// Nothing is deleted. Refuses, changing nothing, when another slimming
/// agent watches the same (default) set. A helper installed for another
/// program or other arguments (a Swift release's `_agent`) is replaced.
/// `log` hears about slow steps (about 15 s per running simulator).
pub async fn turn_on(
    config: &AutoModeConfig,
    launchctl_runner: &dyn LaunchctlRunner,
    apply_to_simulators: bool,
    log: Log<'_>,
) -> Result<AutoModeOnResult, AutoModeError> {
    if !is_executable_file(&config.executable_path) {
        return Err(executable_missing(config));
    }
    if config.device_set.is_none()
        && let Some(other) = other_slimming_agents(config, launchctl_runner).await.first()
    {
        return Err(AutoModeError::new(
            AutoModeErrorKind::ConflictingAgent,
            "fast-ios did not turn on, because simslim already makes your simulators light, and two tools doing this undo each other's work.",
            format!(
                "Stop simslim's helper first (launchctl bootout {}/{}), then turn fast-ios on again. Or keep simslim and leave fast-ios off.",
                config.domain(),
                other.label
            ),
        ));
    }
    let service = config.service();
    // Already on with the same program and set: the helper stays as it is,
    // but every simulator that went back to full is made light again.
    let already_on =
        is_installed_as_configured(config) && launchctl(launchctl_runner, &["print", &service]).await.status == 0;
    if already_on {
        if !apply_to_simulators {
            return Ok(AutoModeOnResult { agent_label: config.label.clone(), already_on: true, ..Default::default() });
        }
        return simctl::with_device_set(config.device_set.clone(), make_simulators_light(&config.label, log))
            .await
            .map(|r| AutoModeOnResult { already_on: true, ..r })
            .map_err(|e| {
                AutoModeError::new(
                    AutoModeErrorKind::Simulators,
                    format!("fast-ios is on, but it could not check your simulators ({e})."),
                    "Run `fast-ios doctor`, then `fast-ios on` again.",
                )
            });
    }
    // A helper with another program or arguments (a Swift release's
    // `_agent`, an older path) is stopped before its file is replaced.
    launchctl(launchctl_runner, &["bootout", &service]).await;
    install_agent(config)?;
    let path = config.plist_path().display().to_string();
    let boot = launchctl(launchctl_runner, &["bootstrap", &config.domain(), &path]).await;
    let loaded = boot.status == 0 && launchctl(launchctl_runner, &["print", &service]).await.status == 0;
    if !loaded {
        let _ = std::fs::remove_file(config.plist_path());
        let why = if boot.status != 0 && !boot.output.is_empty() {
            boot.output
        } else if boot.status != 0 {
            format!("launchctl exit {}", boot.status)
        } else {
            launchctl(launchctl_runner, &["bootout", &service]).await;
            format!("launchctl print {service} found nothing")
        };
        return Err(AutoModeError::new(
            AutoModeErrorKind::LaunchctlFailed,
            format!("macOS did not start the fast-ios helper ({why}). Nothing was changed."),
            "Run `fast-ios doctor`, then try again.",
        ));
    }
    if !apply_to_simulators {
        return Ok(AutoModeOnResult { agent_label: config.label.clone(), ..Default::default() });
    }
    simctl::with_device_set(config.device_set.clone(), make_simulators_light(&config.label, log)).await.map_err(|e| {
        AutoModeError::new(
            AutoModeErrorKind::Simulators,
            format!("fast-ios is on, but it could not make the stopped simulators light yet ({e})."),
            "They become light as they are created or restarted; run `fast-ios doctor` if this repeats.",
        )
    })
}

/// Unloads and removes the helper, then makes every simulator in the set
/// full (with `apply_to_simulators`): stopped ones at once, running ones
/// get their services turned back on now and are not restarted. Nothing is
/// deleted.
pub async fn turn_off(
    config: &AutoModeConfig,
    launchctl_runner: &dyn LaunchctlRunner,
    apply_to_simulators: bool,
) -> Result<AutoModeOffResult, AutoModeError> {
    let path = config.plist_path();
    let existed = path.exists();
    launchctl(launchctl_runner, &["bootout", &config.service()]).await;
    if existed && let Err(e) = std::fs::remove_file(&path) {
        return Err(AutoModeError::new(
            AutoModeErrorKind::FileSystem,
            format!("The fast-ios helper is stopped, but its file {} could not be removed ({e}).", path.display()),
            "Delete that file yourself so the helper does not start again at login.",
        ));
    }
    pending_light::clear();
    if !apply_to_simulators {
        return Ok(AutoModeOffResult { agent_removed: existed, ..Default::default() });
    }
    simctl::with_device_set(config.device_set.clone(), make_simulators_full(existed)).await.map_err(|e| {
        AutoModeError::new(
            AutoModeErrorKind::Simulators,
            format!("The fast-ios helper is off, but simulators could not be made full ({e})."),
            "Run `fast-ios off` again; a simulator also goes back to full with `fast-ios off <simulator>`.",
        )
    })
}

// MARK: - Profile and other tools

/// The profile for simulators whose app fast-ios does not know yet: the
/// whole catalog off except what most apps under development use (push,
/// the photo library, universal links, Spotlight for the document picker's
/// Recents, speech), plus everything heal learned for any app. Measured on
/// iPhone 18 Pro / iOS 27.0 with the same keep list: 85 processes, 638 MB.
pub fn general_profile() -> SlimProfile {
    let mut keep: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let common = [
        ("com.apple.apsd", "push notifications"),
        ("com.apple.assetsd", "photo library and photo picker"),
        ("com.apple.assetsd.nebulad", "photo library and photo picker"),
        ("com.apple.swcd", "universal links"),
        ("com.apple.searchd", "Recents in the document picker"),
        ("com.apple.corespeechd", "speech recognition and dictation"),
    ];
    for (label, why) in common {
        keep.entry(label.into()).or_default().push(format!("general profile: {why}"));
    }
    for (app, services) in heal_store::learned() {
        for label in services.keys() {
            keep.entry(label.clone()).or_default().push(format!("heal learned it for {app}"));
        }
    }
    profile::build("general", None, keep)
}

/// LaunchAgents with "simslim" in the label, installed in the config's
/// LaunchAgents folder or loaded. They watch the default and testing sets.
pub async fn other_slimming_agents(
    config: &AutoModeConfig,
    launchctl_runner: &dyn LaunchctlRunner,
) -> Vec<OtherSlimmingAgent> {
    let plists: Vec<String> = std::fs::read_dir(&config.launch_agents_folder)
        .map(|r| {
            r.flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_string))
                .filter(|n| n.to_lowercase().contains("simslim") && n.ends_with(".plist"))
                .map(|n| n[..n.len() - 6].to_string())
                .collect()
        })
        .unwrap_or_default();
    let listed = launchctl(launchctl_runner, &["list"]).await.output;
    let loaded: Vec<String> = listed
        .split('\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.split('\t').next_back().map(str::to_string))
        .filter(|l| l.to_lowercase().contains("simslim"))
        .collect();
    let all: BTreeSet<String> = plists.into_iter().chain(loaded.iter().cloned()).collect();
    all.into_iter().map(|label| OtherSlimmingAgent { loaded: loaded.contains(&label), label }).collect()
}

// MARK: - Steps

/// The helper's plist, keys in the order Apple's serializer writes them.
pub fn agent_plist(config: &AutoModeConfig) -> plist::Dictionary {
    let log = plist::Value::String(config.log_file.display().to_string());
    let mut d = plist::Dictionary::new();
    // A custom state folder (tests, demos) must reach the helper too, or it
    // reads and writes the real one.
    if let Some(dir) = &config.state_dir {
        let mut env = plist::Dictionary::new();
        env.insert("FASTIOS_STATE_DIR".into(), dir.clone().into());
        d.insert("EnvironmentVariables".into(), plist::Value::Dictionary(env));
    }
    d.insert("KeepAlive".into(), true.into());
    d.insert("Label".into(), config.label.clone().into());
    d.insert("ProcessType".into(), "Background".into());
    d.insert(
        "ProgramArguments".into(),
        plist::Value::Array(config.program_arguments().into_iter().map(plist::Value::String).collect()),
    );
    d.insert("RunAtLoad".into(), true.into());
    d.insert("StandardErrorPath".into(), log.clone());
    d.insert("StandardOutPath".into(), log);
    d
}

/// The helper's plist as the XML file [`install_agent`] writes.
pub fn agent_plist_xml(config: &AutoModeConfig) -> Result<Vec<u8>, FiosError> {
    let mut bytes = Vec::new();
    plist::Value::Dictionary(agent_plist(config))
        .to_writer_xml(&mut bytes)
        .map_err(|e| FiosError::internal(e.to_string()))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Writes the helper's plist (XML, atomically).
pub fn install_agent(config: &AutoModeConfig) -> Result<(), AutoModeError> {
    let path = config.plist_path();
    let write = || -> Result<(), FiosError> {
        std::fs::create_dir_all(&config.launch_agents_folder)?;
        if let Some(dir) = config.log_file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        fios_host::fsx::write_atomic(&path, &agent_plist_xml(config)?)
    };
    write().map_err(|e| {
        AutoModeError::new(
            AutoModeErrorKind::FileSystem,
            format!("fast-ios could not write its helper file {} ({e}). Nothing was changed.", path.display()),
            format!("Check that you can write to {}, then try again.", config.launch_agents_folder.display()),
        )
    })
}

/// The installed plist runs this config's program and arguments on this
/// config's set, under this label.
pub fn is_installed_as_configured(config: &AutoModeConfig) -> bool {
    let Some(dict) = read_plist(&config.plist_path()) else { return false };
    string_array(&dict, "ProgramArguments").as_deref() == Some(&config.program_arguments()[..])
        && dict.get("Label").and_then(plist::Value::as_string) == Some(config.label.as_str())
}

/// The profile a simulator should have: the one fast-ios recorded for it
/// (its own list of labels; an older record without one gets the general
/// profile), else the general profile.
pub fn profile_for(record: Option<&fios_core::model::DeviceRecord>, general: &SlimProfile) -> SlimProfile {
    match record {
        Some(r) if r.disabled.as_ref().is_some_and(|d| !d.is_empty()) => {
            let mut disable = r.disabled.clone().unwrap_or_default();
            disable.sort();
            SlimProfile { name: r.profile_name.clone(), app_path: r.app_path.clone(), keep: BTreeMap::new(), disable }
        }
        _ => general.clone(),
    }
}

/// Makes every available simulator in the current set light.
pub async fn make_simulators_light(label: &str, log: Log<'_>) -> Result<AutoModeOnResult, FiosError> {
    let general = general_profile();
    let mut r = AutoModeOnResult { agent_label: label.into(), ..Default::default() };
    let recorded = state_store::load().devices;
    let mut pending = Vec::new();
    let devices = simctl::list_devices().await;
    let result = async {
        for d in devices?.iter().filter(|d| d.is_available) {
            if d.is_booted() {
                // A running simulator another tool slimmed live is light already.
                if light_state::is_light(d, false).await {
                    r.already_light += 1;
                    continue;
                }
                // Full, or light in memory only (`off` ran while it ran):
                // turn its services off now. launchd_sim stores each one,
                // so it also starts light next time.
                let profile = profile_for(recorded.get(&d.udid), &general);
                log(&format!("Making {} light now, without restarting it…", d.name));
                match live_slimmer::make_light(d, &profile).await {
                    Ok(_) => r.made_light_running.push(d.name.clone()),
                    Err(e) => {
                        // Light as soon as it stops (pending light).
                        log(&format!("{}: {e}", d.name));
                        r.running_left_alone.push(d.name.clone());
                        pending.push(d.udid.clone());
                    }
                }
                continue;
            }
            if d.state != "Shutdown" {
                continue;
            }
            if recorded.contains_key(&d.udid)
                && disabled_store::disabled_labels(&d.udid).iter().any(|l| catalog::is_slimmable(l))
            {
                r.already_light += 1;
                continue;
            }
            let profile = profile_for(recorded.get(&d.udid), &general);
            let change = disabled_store::apply(&d.udid, &profile.disable_set())?;
            state_store::record(&d.udid, &profile)?;
            if change.is_empty() {
                r.already_light += 1;
            } else {
                r.made_light.push(d.name.clone());
            }
        }
        Ok::<_, FiosError>(())
    }
    .await;
    let _ = pending_light::add(&pending);
    result.map(|_| r)
}

/// The helper's repair, every 30 s: a simulator fast-ios made light that is
/// full again. Stopped: macOS deleted its overrides (it empties
/// /private/var/tmp when the Mac restarts), so they are written again.
/// Running with nothing turned off: it started before the helper could do
/// that, so its services are turned off in place. A simulator made full on
/// purpose (`off`) has no record and is left alone. Returns the UDIDs made
/// light.
pub async fn restore_lost_light(devices: &[SimDevice], log: Log<'_>) -> Vec<String> {
    let recorded = state_store::load().devices;
    if recorded.is_empty() {
        return Vec::new();
    }
    let general = general_profile();
    let mut made = Vec::new();
    for d in devices.iter().filter(|d| d.is_available) {
        let Some(record) = recorded.get(&d.udid) else { continue };
        let profile = profile_for(Some(record), &general);
        if d.state == "Shutdown" {
            if disabled_store::disabled_labels(&d.udid).iter().any(|l| catalog::is_slimmable(l)) {
                continue;
            }
            let result = disabled_store::apply(&d.udid, &profile.disable_set())
                .and_then(|change| state_store::record(&d.udid, &profile).map(|_| change));
            match result {
                Ok(change) => {
                    made.push(d.udid.clone());
                    log(&format!(
                        "{}: its light settings were gone (macOS empties /private/var/tmp when the Mac restarts); wrote them again ({} services off)",
                        d.udid,
                        change.disabled.len()
                    ));
                }
                Err(e) => log(&format!("{}: could not write its light settings again: {e}", d.udid)),
            }
        } else if d.is_booted() {
            let Some(running) = simctl::live_disabled(&d.udid).await else { continue };
            if running.iter().any(|l| catalog::is_slimmable(l)) {
                continue;
            }
            match live_slimmer::make_light(d, &profile).await {
                Ok(r) => {
                    made.push(d.udid.clone());
                    log(&format!(
                        "{}: was running full; made light without a restart ({} services off)",
                        d.udid,
                        r.turned_off()
                    ));
                }
                Err(e) => log(&format!("{}: could not make it light while it runs: {e}", d.udid)),
            }
        }
    }
    made
}

/// Makes every available simulator in the current set full.
pub async fn make_simulators_full(agent_removed: bool) -> Result<AutoModeOffResult, FiosError> {
    let mut r = AutoModeOffResult { agent_removed, ..Default::default() };
    for d in simctl::list_devices().await?.into_iter().filter(|d| d.is_available) {
        let managed_off: Vec<String> =
            disabled_store::disabled_labels(&d.udid).into_iter().filter(|l| catalog::is_managed(l)).collect();
        if managed_off.is_empty() {
            continue;
        }
        if d.is_booted() {
            // One `launchctl enable` per label (a shell inside the simulator
            // cannot start launchctl: "DYLD_ROOT_PATH not set"), eight at a
            // time; launchd_sim writes each enable to the store.
            let mut tasks = tokio::task::JoinSet::new();
            for label in managed_off {
                if tasks.len() >= live_slimmer::CONCURRENCY {
                    tasks.join_next().await;
                }
                let udid = d.udid.clone();
                fios_sim::spawn_scoped(&mut tasks, async move {
                    let target = format!("system/{label}");
                    let _ = simctl::simctl_unchecked(["spawn", &udid, "launchctl", "enable", &target]).await;
                });
            }
            while tasks.join_next().await.is_some() {}
            r.running_full_after_restart.push(d.name.clone());
        } else {
            disabled_store::apply(&d.udid, &BTreeSet::new())?;
            r.made_full.push(d.name.clone());
        }
        let still_light = d.is_booted();
        let now = fios_host::clock::now();
        state_store::update(|s| {
            s.devices.remove(&d.udid);
            // Enabled, but not started: light in memory until it restarts.
            if still_light {
                s.full_after_restart.get_or_insert_with(Default::default).insert(d.udid.clone(), now);
            }
        })?;
    }
    Ok(r)
}

// MARK: - The helper

/// What the helper reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperEvent {
    /// A line for the helper's log, as the Swift helper wrote it
    /// (`<udid>: what happened` for actions on one simulator).
    Log(String),
    /// An event from the healer of a running simulator.
    Heal { udid: String, event: Box<HealEvent> },
}

impl HelperEvent {
    /// The line the helper's log gets, if any: every [`HelperEvent::Log`],
    /// and heal events that changed something or hit the cap.
    pub fn log_line(&self) -> Option<String> {
        match self {
            Self::Log(line) => Some(line.clone()),
            Self::Heal { udid, event: e }
                if matches!(e.event.as_str(), "repaired" | "repair-failed" | "cap-reached") =>
            {
                Some(format!(
                    "{udid}: {} {} for {}: {}",
                    e.event,
                    e.label.as_deref().unwrap_or(""),
                    e.bundle_identifier,
                    e.why.as_deref().unwrap_or("")
                ))
            }
            Self::Heal { .. } => None,
        }
    }
}

/// Where the helper sends its events.
pub type EventSink = Arc<dyn Fn(HelperEvent) + Send + Sync>;

/// `<ISO 8601 time> <line>`, as the legacy helper printed each log line.
pub fn timestamped(line: &str) -> String {
    format!("{} {line}", fios_core::json::date::format(&fios_host::clock::now()))
}

/// Shuts down idle pool simulators that are not worth their memory. The
/// lease crate provides it (`LeaseManager.trimIdle` in the Swift version);
/// the helper only calls it once a minute. Any
/// `for<'a> Fn(Log<'a>) -> BoxFuture<'a, ()>` is one.
pub trait PoolTrimmer: Send + Sync {
    fn trim_idle<'a>(&'a self, log: Log<'a>) -> BoxFuture<'a, ()>;
}

impl<F> PoolTrimmer for F
where
    F: for<'a> Fn(Log<'a>) -> BoxFuture<'a, ()> + Send + Sync,
{
    fn trim_idle<'a>(&'a self, log: Log<'a>) -> BoxFuture<'a, ()> {
        self(log)
    }
}

/// How often each part of the helper runs.
pub const HEAL_INTERVAL: Duration = Duration::from_secs(5);
pub const RESTORE_INTERVAL: Duration = Duration::from_secs(30);
pub const TRIM_INTERVAL: Duration = Duration::from_secs(60);
/// [`Helper::lighten_stopped`] checks this often while simulators are pending.
pub const PENDING_INTERVAL: Duration = Duration::from_secs(1);
/// … and this often while none is.
pub const IDLE_PENDING_INTERVAL: Duration = Duration::from_secs(5);

/// The background helper's state: which simulators are being healed, and
/// where events go. Every method is one unit of work; [`run_agent`] calls
/// them on their timers, and the daemon can call them from its own loop.
pub struct Helper {
    events: EventSink,
    healing: HealingSet,
    heal_tasks: std::sync::Mutex<tokio::task::JoinSet<()>>,
    heal_options: HealOptions,
    schedule: std::sync::Mutex<Schedule>,
}

/// When each part of [`Helper::tick`] runs next (None: at the next tick).
#[derive(Debug, Default)]
struct Schedule {
    heal: Option<std::time::Instant>,
    pending: Option<std::time::Instant>,
    restore: Option<std::time::Instant>,
    trim: Option<std::time::Instant>,
}

impl Helper {
    pub fn new(events: EventSink) -> Self {
        Self {
            events,
            healing: HealingSet::default(),
            heal_tasks: std::sync::Mutex::new(tokio::task::JoinSet::new()),
            heal_options: HealOptions::default(),
            schedule: std::sync::Mutex::new(Schedule::default()),
        }
    }

    /// One pass of the helper for a caller with its own loop (the daemon):
    /// runs every part that is due (all of them on the first call) and
    /// returns how long to wait before the next tick. New simulators come
    /// from [`Helper::on_new_device`], not from here.
    pub async fn tick(&self, trimmer: &dyn PoolTrimmer) -> Duration {
        let now = std::time::Instant::now();
        let due = |at: Option<std::time::Instant>| at.is_none_or(|t| t <= now);
        let (heal, pending, restore, trim) = {
            let s = self.schedule.lock().unwrap_or_else(|p| p.into_inner());
            (due(s.heal), due(s.pending), due(s.restore), due(s.trim))
        };
        if heal {
            self.heal_running().await;
            self.schedule.lock().unwrap_or_else(|p| p.into_inner()).heal = Some(now + HEAL_INTERVAL);
        }
        if pending {
            let wait = self.lighten_stopped().await;
            self.schedule.lock().unwrap_or_else(|p| p.into_inner()).pending = Some(now + wait);
        }
        if restore {
            self.restore_lost_light().await;
            self.schedule.lock().unwrap_or_else(|p| p.into_inner()).restore = Some(now + RESTORE_INTERVAL);
        }
        if trim {
            self.trim_pool(trimmer).await;
            self.schedule.lock().unwrap_or_else(|p| p.into_inner()).trim = Some(now + TRIM_INTERVAL);
        }
        let s = self.schedule.lock().unwrap_or_else(|p| p.into_inner());
        [s.heal, s.pending, s.restore, s.trim]
            .into_iter()
            .flatten()
            .min()
            .map(|t| t.saturating_duration_since(std::time::Instant::now()))
            .unwrap_or(PENDING_INTERVAL)
    }

    fn log(&self, line: String) {
        (self.events)(HelperEvent::Log(line));
    }

    /// A new simulator appeared (the watcher): while it is still stopped it
    /// gets the general profile before its first start. Returns the number
    /// of services turned off.
    pub fn on_new_device(&self, device: &NewDevice) -> Option<usize> {
        if !device.is_shutdown {
            return None;
        }
        let profile = general_profile();
        let result = disabled_store::apply(&device.udid, &profile.disable_set())
            .and_then(|change| state_store::record(&device.udid, &profile).map(|_| change));
        match result {
            // Already light (the same folder reported twice): nothing to say,
            // and a "0 services off" line would hide the real one.
            Ok(change) if change.disabled.is_empty() => Some(0),
            Ok(change) => {
                self.log(format!(
                    "{}: new simulator made light before its first start ({} services off)",
                    device.udid,
                    change.disabled.len()
                ));
                Some(change.disabled.len())
            }
            Err(e) => {
                self.log(format!("{}: could not make it light: {e}", device.udid));
                None
            }
        }
    }

    /// Simulators that were running at `fast-ios on` become light the
    /// moment they stop. Returns how long to wait before the next call
    /// ([`PENDING_INTERVAL`] while any are pending), so a quick quit and
    /// start still starts light.
    pub async fn lighten_stopped(&self) -> Duration {
        if !pending_light::load().is_empty()
            && let Ok(devices) = simctl::list_devices().await
        {
            pending_light::apply_stopped(&devices, &general_profile(), &|l| self.log(l.to_string()));
        }
        if pending_light::load().is_empty() { IDLE_PENDING_INTERVAL } else { PENDING_INTERVAL }
    }

    /// Every [`RESTORE_INTERVAL`], and once at start (the helper starts at
    /// login, right after a Mac restart deleted the overrides): see
    /// [`restore_lost_light`]. Returns the UDIDs made light.
    pub async fn restore_lost_light(&self) -> Vec<String> {
        match simctl::list_devices().await {
            Ok(devices) => restore_lost_light(&devices, &|l| self.log(l.to_string())).await,
            Err(_) => Vec::new(),
        }
    }

    /// Every [`HEAL_INTERVAL`]: starts a healer for every user app on each
    /// running simulator fast-ios made light that has none yet. A healer
    /// ends when its simulator stops (its log stream closes). Returns the
    /// UDIDs whose healer started now.
    pub async fn heal_running(&self) -> Vec<String> {
        let light = state_store::load().devices;
        let mut started = Vec::new();
        for d in simctl::list_devices().await.unwrap_or_default() {
            if !d.is_booted() || !light.contains_key(&d.udid) || !self.healing.insert(&d.udid).await {
                continue;
            }
            started.push(d.udid.clone());
            let (events, healing, options) = (self.events.clone(), self.healing.clone(), self.heal_options.clone());
            let mut tasks = self.heal_tasks.lock().unwrap_or_else(|p| p.into_inner());
            while tasks.try_join_next().is_some() {}
            fios_sim::spawn_scoped(&mut tasks, async move {
                let udid = d.udid.clone();
                let emit = |event: HealEvent| events(HelperEvent::Heal { udid: udid.clone(), event: Box::new(event) });
                let _ = healer::run_for_user_apps(&d, &options, &emit).await;
                healing.remove(&d.udid).await;
            });
        }
        started
    }

    /// Simulators with a healer running now.
    pub async fn healing(&self, udid: &str) -> bool {
        self.healing.contains(udid).await
    }

    /// Every [`TRIM_INTERVAL`]: shut down free pool simulators fast-ios made
    /// that are not worth their memory, so a warm one never sits on memory
    /// while the Mac is short of it.
    pub async fn trim_pool(&self, trimmer: &dyn PoolTrimmer) {
        trimmer.trim_idle(&|l| self.log(l.to_string())).await;
    }
}

/// What the legacy helper runs (`fast-ios _agent`), and what the daemon can
/// run as is: make new simulators light before their first start with the
/// general profile, make pending ones light when they stop, put back light
/// settings macOS deleted, heal every running light simulator for whichever
/// app it runs, and trim the pool. Runs until the future is dropped.
pub async fn run_agent(events: EventSink, trimmer: Arc<dyn PoolTrimmer>) {
    let watcher = DeviceSetWatcher::for_device_set(simctl::device_set().as_deref());
    let helper = Helper::new(events);
    let folders: Vec<String> = watcher.set_folders.iter().map(|f| f.display().to_string()).collect();
    helper.log(format!("fast-ios helper started; watching {}", folders.join(", ")));
    let healing = async {
        loop {
            helper.heal_running().await;
            tokio::time::sleep(HEAL_INTERVAL).await;
        }
    };
    let pending = async {
        loop {
            let wait = helper.lighten_stopped().await;
            tokio::time::sleep(wait).await;
        }
    };
    let repairing = async {
        loop {
            helper.restore_lost_light().await;
            tokio::time::sleep(RESTORE_INTERVAL).await;
        }
    };
    let trimming = async {
        loop {
            helper.trim_pool(trimmer.as_ref()).await;
            tokio::time::sleep(TRIM_INTERVAL).await;
        }
    };
    let watching = async {
        if let Err(e) = watcher
            .run(|device| {
                helper.on_new_device(&device);
                async {}
            })
            .await
        {
            helper.log(format!("new simulators are not watched: {e}"));
        }
    };
    tokio::join!(healing, pending, repairing, trimming, watching);
}

#[cfg(test)]
mod tests;
