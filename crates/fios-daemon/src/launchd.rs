//! The LaunchAgent that keeps `fast-ios daemon` running.
//!
//! It takes over the Swift helper's label (`dev.fast-ios.auto`), plist path
//! and log file, so installing the daemon replaces the helper in place:
//! boot out whatever runs under the label, rewrite the plist, bootstrap it,
//! check launchd has it. The decision is a pure function
//! ([`plan_install`]); launchctl runs through `fios_host::shell::run`, so
//! fios-fake answers it in tests.
//!
//! Differences from the helper's plist, on purpose:
//! - `ProgramArguments` is `[exe, "daemon", ("--set", set)]` instead of
//!   `[exe, "_agent", …]`.
//! - `KeepAlive` is `{ SuccessfulExit = false }`: launchd restarts the
//!   daemon after a crash or a requested restart (exit 75), but not after
//!   `fast-ios daemon stop` (exit 0); it starts again at the next login.
//! - `ProcessType` is `Standard`, not `Background`: the daemon now answers
//!   interactive CLI and agent requests, and Background would let macOS
//!   throttle its CPU and I/O.
//! - `ThrottleInterval` 5 s, so a daemon that keeps failing does not spin.

use std::path::{Path, PathBuf};

use fios_core::{FiosError, Result};
use fios_host::Cmd;

pub const DEFAULT_LABEL: &str = "dev.fast-ios.auto";
const LAUNCHCTL: &str = "/bin/launchctl";

/// What the agent runs and where its files go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentConfig {
    pub label: String,
    /// The fast-ios binary.
    pub executable: PathBuf,
    /// A custom device set (`--set`); None watches the default and XCTest sets.
    pub device_set: Option<PathBuf>,
    /// stdout and stderr (the daemon's tracing goes to stderr).
    pub log_file: PathBuf,
    /// `~/Library/LaunchAgents`.
    pub launch_agents_dir: PathBuf,
    /// Passed through as `EnvironmentVariables` (FASTIOS_STATE_DIR, FASTIOS_SOCKET).
    pub environment: Vec<(String, String)>,
}

impl AgentConfig {
    /// The CLI's configuration: `FASTIOS_AGENT_LABEL` and `FASTIOS_LOG_FILE`
    /// override the label and log (tests use them), and a custom state
    /// folder or socket reaches the daemon through its environment.
    pub fn from_environment(executable: impl Into<PathBuf>, device_set: Option<PathBuf>) -> Self {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let label = env("FASTIOS_AGENT_LABEL").unwrap_or_else(|| DEFAULT_LABEL.to_string());
        let home = fios_host::paths::home();
        let log_file = env("FASTIOS_LOG_FILE")
            .map(|p| fios_host::paths::expand_tilde(&p))
            .unwrap_or_else(|| home.join("Library/Logs/fast-ios.log"));
        let environment =
            ["FASTIOS_STATE_DIR", "FASTIOS_SOCKET"].iter().filter_map(|k| env(k).map(|v| (k.to_string(), v))).collect();
        Self {
            label,
            executable: executable.into(),
            device_set,
            log_file,
            launch_agents_dir: fios_host::paths::launch_agents_dir(),
            environment,
        }
    }

    pub fn plist_path(&self) -> PathBuf {
        self.launch_agents_dir.join(format!("{}.plist", self.label))
    }

    pub fn program_arguments(&self) -> Vec<String> {
        let mut args = vec![self.executable.to_string_lossy().into_owned(), "daemon".to_string()];
        if let Some(set) = &self.device_set {
            args.push("--set".into());
            args.push(set.to_string_lossy().into_owned());
        }
        args
    }

    /// The plist, as XML.
    pub fn plist_xml(&self) -> Result<String> {
        use plist::{Dictionary, Value};
        let mut d = Dictionary::new();
        d.insert("Label".into(), Value::String(self.label.clone()));
        d.insert(
            "ProgramArguments".into(),
            Value::Array(self.program_arguments().into_iter().map(Value::String).collect()),
        );
        d.insert("RunAtLoad".into(), Value::Boolean(true));
        let mut keep_alive = Dictionary::new();
        keep_alive.insert("SuccessfulExit".into(), Value::Boolean(false));
        d.insert("KeepAlive".into(), Value::Dictionary(keep_alive));
        d.insert("ThrottleInterval".into(), Value::Integer(5.into()));
        d.insert("ProcessType".into(), Value::String("Standard".into()));
        let log = self.log_file.to_string_lossy().into_owned();
        d.insert("StandardOutPath".into(), Value::String(log.clone()));
        d.insert("StandardErrorPath".into(), Value::String(log));
        if !self.environment.is_empty() {
            let env: Dictionary = self.environment.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
            d.insert("EnvironmentVariables".into(), Value::Dictionary(env));
        }
        let mut out = Vec::new();
        Value::Dictionary(d)
            .to_writer_xml(&mut out)
            .map_err(|e| FiosError::internal(format!("cannot write the LaunchAgent plist: {e}")))?;
        String::from_utf8(out).map_err(|e| FiosError::internal(e.to_string()))
    }
}

/// What a plist on disk runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAgent {
    pub label: Option<String>,
    pub program_arguments: Vec<String>,
    /// The file's bytes, to compare with the plist we would write.
    pub xml: String,
}

impl InstalledAgent {
    /// The Swift helper (`<exe> _agent …`).
    pub fn is_legacy_helper(&self) -> bool {
        is_legacy_helper(&self.program_arguments)
    }
}

pub fn is_legacy_helper(program_arguments: &[String]) -> bool {
    program_arguments.get(1).is_some_and(|a| a == "_agent")
}

/// Reads the plist at `path`; None when there is none or it cannot be read.
pub fn read_installed(path: &Path) -> Option<InstalledAgent> {
    let bytes = std::fs::read(path).ok()?;
    let value = plist::Value::from_reader(std::io::Cursor::new(&bytes)).ok()?;
    let d = value.as_dictionary()?;
    Some(InstalledAgent {
        label: d.get("Label").and_then(|v| v.as_string()).map(str::to_string),
        program_arguments: d
            .get("ProgramArguments")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_string().map(str::to_string)).collect())
            .unwrap_or_default(),
        xml: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStep {
    /// `launchctl bootout gui/<uid>/<label>` (the helper or an older daemon).
    Bootout,
    WritePlist,
    /// `launchctl bootstrap gui/<uid> <plist>`.
    Bootstrap,
    /// `launchctl print gui/<uid>/<label>` succeeds.
    Verify,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    pub steps: Vec<InstallStep>,
    /// The Swift helper is installed now and will be replaced.
    pub replaces_legacy_helper: bool,
    /// The right plist is installed and loaded: nothing to do.
    pub unchanged: bool,
}

/// What `install` does, from what is on disk and in launchd now.
pub fn plan_install(desired_xml: &str, installed: Option<&InstalledAgent>, loaded: bool) -> InstallPlan {
    use InstallStep::*;
    let replaces_legacy_helper = installed.is_some_and(InstalledAgent::is_legacy_helper);
    if loaded && installed.is_some_and(|i| i.xml == desired_xml) {
        return InstallPlan { steps: Vec::new(), replaces_legacy_helper: false, unchanged: true };
    }
    let mut steps = Vec::new();
    if loaded {
        steps.push(Bootout);
    }
    steps.extend([WritePlist, Bootstrap, Verify]);
    InstallPlan { steps, replaces_legacy_helper, unchanged: false }
}

/// What `install` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub label: String,
    pub plist: PathBuf,
    /// `gui/<uid>`.
    pub domain: String,
    pub plan: InstallPlan,
}

/// The user's uid, from `id -u`.
pub async fn current_uid() -> Result<u32> {
    let out = fios_host::run(Cmd::new("/usr/bin/id").arg("-u")).await?;
    out.text().trim().parse().map_err(|_| FiosError::internal(format!("`id -u` printed {:?}", out.text())))
}

async fn domain() -> Result<String> {
    Ok(format!("gui/{}", current_uid().await?))
}

async fn launchctl(args: &[&str]) -> Result<fios_host::ShellResult> {
    fios_host::run(Cmd::new(LAUNCHCTL).args(args.iter().copied()).unchecked()).await
}

/// launchd has the agent loaded.
pub async fn is_loaded(config: &AgentConfig) -> Result<bool> {
    let service = format!("{}/{}", domain().await?, config.label);
    Ok(launchctl(&["print", &service]).await?.ok())
}

fn launchctl_failed(message: String, output: &fios_host::ShellResult) -> FiosError {
    let detail = if output.stderr.trim().is_empty() { output.text() } else { output.stderr.clone() };
    let detail = detail.trim();
    let detail = if detail.is_empty() { format!("launchctl exit {}", output.status) } else { detail.to_string() };
    FiosError::with_next_step(
        "launchctl_failed",
        format!("{message} ({detail})."),
        "Run `fast-ios doctor`, then try again.",
    )
}

/// Installs or upgrades the agent (the Swift helper included) and starts it.
pub async fn install(config: &AgentConfig) -> Result<InstallReport> {
    let domain = domain().await?;
    let service = format!("{domain}/{}", config.label);
    let plist_path = config.plist_path();
    let desired = config.plist_xml()?;
    let installed = read_installed(&plist_path);
    let loaded = launchctl(&["print", &service]).await?.ok();
    let plan = plan_install(&desired, installed.as_ref(), loaded);
    let report = InstallReport { label: config.label.clone(), plist: plist_path.clone(), domain: domain.clone(), plan };
    for step in &report.plan.steps {
        match step {
            InstallStep::Bootout => {
                let out = launchctl(&["bootout", &service]).await?;
                if !out.ok() {
                    tracing::debug!(status = out.status, "bootout: {}", out.stderr.trim());
                }
            }
            InstallStep::WritePlist => {
                if let Some(dir) = config.log_file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::create_dir_all(&config.launch_agents_dir)?;
                fios_host::fsx::write_atomic(&plist_path, desired.as_bytes()).map_err(|e| {
                    FiosError::with_next_step(
                        "file_system",
                        format!("fast-ios could not write {} ({e}).", plist_path.display()),
                        format!("Check that you can write to {}, then try again.", config.launch_agents_dir.display()),
                    )
                })?;
            }
            InstallStep::Bootstrap => {
                let plist = plist_path.to_string_lossy().into_owned();
                let out = launchctl(&["bootstrap", &domain, &plist]).await?;
                if !out.ok() {
                    let _ = std::fs::remove_file(&plist_path);
                    return Err(launchctl_failed("macOS did not start the fast-ios daemon".into(), &out));
                }
            }
            InstallStep::Verify => {
                let out = launchctl(&["print", &service]).await?;
                if !out.ok() {
                    return Err(launchctl_failed("macOS loaded the fast-ios daemon but cannot find it".into(), &out));
                }
            }
        }
    }
    Ok(report)
}

/// Stops the agent and removes its plist. True when something was there.
pub async fn uninstall(config: &AgentConfig) -> Result<bool> {
    let service = format!("{}/{}", domain().await?, config.label);
    let booted_out = launchctl(&["bootout", &service]).await?.ok();
    let path = config.plist_path();
    let existed = path.exists();
    if existed {
        std::fs::remove_file(&path).map_err(|e| {
            FiosError::with_next_step(
                "file_system",
                format!("The fast-ios daemon is stopped, but {} could not be removed ({e}).", path.display()),
                "Delete that file yourself so the daemon does not start again at login.",
            )
        })?;
    }
    Ok(booted_out || existed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(dir: &Path) -> AgentConfig {
        AgentConfig {
            label: DEFAULT_LABEL.into(),
            executable: "/opt/homebrew/bin/fast-ios".into(),
            device_set: None,
            log_file: dir.join("Library/Logs/fast-ios.log"),
            launch_agents_dir: dir.join("Library/LaunchAgents"),
            environment: Vec::new(),
        }
    }

    #[test]
    fn program_arguments_follow_the_helper_style() {
        let mut c = config(Path::new("/Users/me"));
        assert_eq!(c.program_arguments(), vec!["/opt/homebrew/bin/fast-ios", "daemon"]);
        c.device_set = Some("/tmp/set".into());
        assert_eq!(c.program_arguments(), vec!["/opt/homebrew/bin/fast-ios", "daemon", "--set", "/tmp/set"]);
        assert!(is_legacy_helper(&["/x/fast-ios".into(), "_agent".into()]));
        assert!(!is_legacy_helper(&c.program_arguments()));
    }

    #[test]
    fn plist_golden() {
        let mut c = config(Path::new("/Users/me"));
        c.environment = vec![("FASTIOS_STATE_DIR".into(), "/tmp/state".into())];
        let xml = c.plist_xml().unwrap();
        let expected = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>dev.fast-ios.auto</string>
	<key>ProgramArguments</key>
	<array>
		<string>/opt/homebrew/bin/fast-ios</string>
		<string>daemon</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ThrottleInterval</key>
	<integer>5</integer>
	<key>ProcessType</key>
	<string>Standard</string>
	<key>StandardOutPath</key>
	<string>/Users/me/Library/Logs/fast-ios.log</string>
	<key>StandardErrorPath</key>
	<string>/Users/me/Library/Logs/fast-ios.log</string>
	<key>EnvironmentVariables</key>
	<dict>
		<key>FASTIOS_STATE_DIR</key>
		<string>/tmp/state</string>
	</dict>
</dict>
</plist>"#;
        pretty_assertions::assert_eq!(xml, expected);
    }

    #[test]
    fn plans() {
        let desired = "<plist/>";
        let same = InstalledAgent { label: None, program_arguments: vec![], xml: desired.into() };
        let legacy = InstalledAgent {
            label: Some(DEFAULT_LABEL.into()),
            program_arguments: vec!["/x/fast-ios".into(), "_agent".into()],
            xml: "<old/>".into(),
        };
        use InstallStep::*;
        assert!(plan_install(desired, Some(&same), true).unchanged);
        assert_eq!(plan_install(desired, Some(&same), false).steps, vec![WritePlist, Bootstrap, Verify]);
        let p = plan_install(desired, Some(&legacy), true);
        assert_eq!(p.steps, vec![Bootout, WritePlist, Bootstrap, Verify]);
        assert!(p.replaces_legacy_helper);
        assert_eq!(plan_install(desired, None, false).steps, vec![WritePlist, Bootstrap, Verify]);
    }
}
