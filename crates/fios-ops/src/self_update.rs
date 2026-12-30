//! `fast-ios update [--check]`: how this copy was installed, the newest
//! release on GitHub, and moving to it the same way it was installed (the
//! install script for the app, `brew upgrade` for Homebrew). A copy built
//! from a checkout says how to update it instead.

use std::collections::BTreeMap;
use std::sync::RwLock;
use std::time::Duration;

use fios_core::{FiosError, SCHEMA_VERSION};
use fios_host::shell::{self, Cmd};
use serde::Serialize;
use tokio::sync::mpsc;

pub const REPO: &str = "aaryanporwal/fast-ios";
pub const INSTALL_SCRIPT_URL: &str =
    "https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh";
pub const INSTALL_COMMAND: &str =
    "curl -fsSL https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh | bash";
/// The same script from the site behind the short install command, tried
/// when GitHub's raw file host cannot be reached.
pub const INSTALL_SCRIPT_FALLBACK_URL: &str = "https://fast.odinlabs.me/install.sh";
/// What `fast-ios update` runs with /bin/bash for an app install. It says
/// where it gets the install script before each download, gives up on a host
/// it cannot connect to within 15 s, and runs the script only once it has
/// all of it. On some networks a connection to raw.githubusercontent.com
/// stalls for 75 s (the macOS connect timeout) before it starts, and a
/// silent `curl -fsSL | bash` looked hung for all that time.
pub const RUN_INSTALL_SCRIPT: &str = r#"set -o pipefail
for url in "$FASTIOS_SCRIPT" "$FASTIOS_SCRIPT_FALLBACK"; do
  [ -n "$url" ] || continue
  printf 'fast-ios: getting the install script from %s\n' "$url"
  if script=$(curl -fsSL --connect-timeout 15 --max-time 120 "$url"); then
    printf '%s\n' "$script" | bash
    exit $?
  fi
  printf 'fast-ios: could not get the install script from %s\n' "$url"
done
exit 1"#;
pub const FORMULA: &str = "aaryanporwal/fast-ios/fast-ios";
/// Replaces the GitHub lookup (tests, the conformance suite).
pub const LATEST_VERSION_ENV: &str = "FASTIOS_LATEST_VERSION";

/// How this copy of the command got onto the Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// Homebrew built it (`brew upgrade` updates it). `prefix` is
    /// Homebrew's own folder, such as /opt/homebrew.
    Homebrew { prefix: String },
    /// The command inside fast-ios.app, from the install script or the DMG.
    /// The install script replaces the app in `folder`.
    App { folder: String },
    /// Anything else, such as a `cargo build` in a checkout.
    Other,
}

impl Method {
    /// For `--json`.
    pub fn id(&self) -> &'static str {
        match self {
            Self::Homebrew { .. } => "homebrew",
            Self::App { .. } => "app",
            Self::Other => "other",
        }
    }
}

/// `executable` is the command's own path with links resolved.
pub fn method(executable: &str) -> Method {
    if let Some(at) = executable.find("/Cellar/") {
        return Method::Homebrew { prefix: executable[..at].to_string() };
    }
    let in_app = "/fast-ios.app/Contents/MacOS/fast-ios";
    if let Some(folder) = executable.strip_suffix(in_app) {
        return Method::App { folder: folder.to_string() };
    }
    Method::Other
}

/// "v0.4.2" or "0.4.2" as numbers; None when it is not a version.
fn parts(version: &str) -> Option<Vec<u64>> {
    let v = version.trim();
    let v = v.strip_prefix('v').unwrap_or(v);
    let numbers: Option<Vec<u64>> = v.split('.').map(|p| p.parse().ok()).collect();
    numbers.filter(|n| !n.is_empty())
}

/// True when `candidate` is a later version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(a), Some(b)) = (parts(candidate), parts(current)) else { return false };
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

fn strip_v(tag: &str) -> String {
    tag.strip_prefix('v').unwrap_or(tag).to_string()
}

static LATEST_OVERRIDE: RwLock<Option<String>> = RwLock::new(None);

/// Makes [`latest_version`] answer `version` for the whole process (None
/// goes back to `FASTIOS_LATEST_VERSION` and GitHub). Tests use it.
pub fn override_latest_version(version: Option<String>) {
    *LATEST_OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = version;
}

/// The tag of GitHub's `releases/latest` answer, without a leading "v".
pub fn parse_latest(json: &[u8]) -> Result<String, FiosError> {
    let tag = serde_json::from_slice::<serde_json::Value>(json)
        .ok()
        .and_then(|v| v.get("tag_name").and_then(|t| t.as_str()).map(str::to_string))
        .filter(|t| parts(t).is_some());
    tag.map(|t| strip_v(&t)).ok_or_else(|| {
        FiosError::internal("GitHub did not say which release of fast-ios is the newest. Try again in a minute.")
    })
}

/// The newest release's version, without a leading "v".
/// `FASTIOS_LATEST_VERSION` (or [`override_latest_version`]) replaces the
/// GitHub lookup.
pub async fn latest_version() -> Result<String, FiosError> {
    let pinned = LATEST_OVERRIDE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .or_else(|| std::env::var(LATEST_VERSION_ENV).ok())
        .filter(|s| !s.is_empty());
    if let Some(p) = pinned {
        return Ok(strip_v(&p));
    }
    tokio::task::spawn_blocking(fetch_latest).await.map_err(|e| FiosError::internal(e.to_string()))?
}

/// Where `github.com/<repo>/releases/latest` points: `…/releases/tag/v1.2.3`.
pub fn parse_latest_location(location: &str) -> Option<String> {
    let (_, tag) = location.trim().rsplit_once("/releases/tag/")?;
    parts(tag).map(|_| strip_v(tag))
}

/// Asks the release page first: it names a release the moment it is
/// published and has no hourly limit. GitHub's API allows 60 calls an hour
/// for everything on this internet address, so it is only the second try.
fn fetch_latest() -> Result<String, FiosError> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).max_redirects(0).build().into();
    let page = format!("https://github.com/{REPO}/releases/latest");
    let from_page = agent
        .head(&page)
        .call()
        .ok()
        .and_then(|r| r.headers().get("location").and_then(|l| l.to_str().ok()).and_then(parse_latest_location));
    if let Some(version) = from_page {
        return Ok(version);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).build().into();
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = agent
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .and_then(|mut r| r.body_mut().read_to_vec())
        .map_err(|_| {
            FiosError::internal(
                "Could not ask GitHub for the newest release of fast-ios. Check your internet connection and try again.",
            )
        })?;
    parse_latest(&body)
}

/// The menu bar app is running.
pub fn menu_bar_app_running() -> bool {
    fios_host::process::all().iter().any(|p| p.name == fios_sim::agent_ids::MENU_BAR_PROCESS)
}

/// Where the output of a visible step goes, as it arrives.
pub type Output<'a> = &'a (dyn Fn(&[u8]) + Send + Sync);

/// Runs `executable` and hands its output (stdout and stderr together) to
/// `output` as it arrives, so the person sees the installer as it works.
/// Returns the exit status.
pub async fn run_visible(
    executable: &str,
    arguments: &[&str],
    environment: &BTreeMap<String, String>,
    output: Output<'_>,
) -> Result<i32, FiosError> {
    let mut cmd =
        Cmd::new("/bin/sh").args(["-c", "exec \"$0\" \"$@\" 2>&1", executable]).args(arguments.iter().copied());
    for (k, v) in environment {
        cmd = cmd.env(k, v);
    }
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    let run = shell::stream(cmd.unchecked(), tx);
    let show = async {
        while let Some(chunk) = rx.recv().await {
            output(&chunk);
        }
    };
    let (result, ()) = tokio::join!(run, show);
    Ok(result?.status)
}

/// `<executable> --version` as a bare version, or None.
pub async fn installed_version(executable: &str) -> Option<String> {
    let r =
        shell::run(Cmd::new(executable).arg("--version").unchecked().timeout(Duration::from_secs(20))).await.ok()?;
    if r.status != 0 {
        return None;
    }
    r.text().trim().strip_prefix("fast-ios ").map(str::to_string)
}

/// How to move to the newest release, for this way of installing.
pub fn next_step(method: &Method) -> String {
    match method {
        Method::App { .. } | Method::Homebrew { .. } => "fast-ios update".into(),
        Method::Other => {
            format!("In a checkout, `git pull` and build again; or install the release: {INSTALL_COMMAND}")
        }
    }
}

/// `update --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOutput {
    pub schema_version: i64,
    pub current: String,
    pub latest: String,
    pub update_available: bool,
    pub installed_with: String,
    pub updated: bool,
    /// The version now installed; null when it could not be read.
    pub version: Option<String>,
}

/// What `update` tells the person, for the CLI to style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// A plain line.
    Line(String),
    /// `Next: <command>` (the command styled as code).
    Next(String),
    /// A good outcome (bold green), then plain text.
    Good(String, String),
    /// A problem (bold red), then plain text.
    Bad(String, String),
}

/// Who `update` is for and where its words go.
pub struct UpdateRequest<'a> {
    pub check_only: bool,
    /// This command's own path, links resolved.
    pub executable: String,
    /// This command's version.
    pub current: String,
    /// The background helper is installed (its plist exists): a Homebrew
    /// update points it at the new version.
    pub helper_installed: bool,
    pub say: &'a (dyn Fn(Said) + Send + Sync),
    /// The installer's output (stderr with `--json`, else stdout).
    pub installer_output: Output<'a>,
    /// The output of `fast-ios on` after a Homebrew update (stderr).
    pub helper_output: Output<'a>,
}

/// `fast-ios update [--check]`.
pub async fn update(req: &UpdateRequest<'_>) -> Result<UpdateOutput, FiosError> {
    let method = method(&req.executable);
    let current = req.current.clone();
    let latest = latest_version().await?;
    let available = is_newer(&latest, &current);
    let output = |updated: bool, version: Option<String>| UpdateOutput {
        schema_version: SCHEMA_VERSION,
        current: current.clone(),
        latest: latest.clone(),
        update_available: available,
        installed_with: method.id().into(),
        updated,
        version,
    };
    let say = req.say;
    if !available {
        say(Said::Line(format!("fast-ios {current} is the newest release. Nothing to update.")));
        return Ok(output(false, Some(current.clone())));
    }
    if req.check_only {
        say(Said::Line(format!("fast-ios {latest} is out; you have {current}.")));
        say(Said::Next(next_step(&method)));
        return Ok(output(false, Some(current.clone())));
    }
    let new_command = match &method {
        Method::Other => {
            return Err(FiosError::internal(format!(
                "fast-ios {latest} is out, but this fast-ios ({current}) runs from {}, not from the app or Homebrew, so it cannot update itself. {}",
                req.executable,
                next_step(&method)
            )));
        }
        Method::App { folder } => {
            say(Said::Line(format!("Updating fast-ios {current} to {latest} with the install script…")));
            // The script quits the menu bar app; open it again only if it was open.
            let reopen = menu_bar_app_running();
            let env = BTreeMap::from([
                ("FASTIOS_SCRIPT".to_string(), INSTALL_SCRIPT_URL.to_string()),
                ("FASTIOS_SCRIPT_FALLBACK".to_string(), INSTALL_SCRIPT_FALLBACK_URL.to_string()),
                ("FASTIOS_APP_DIR".to_string(), folder.clone()),
                ("FASTIOS_OPEN".to_string(), if reopen { "1" } else { "0" }.to_string()),
            ]);
            let status = run_visible("/bin/bash", &["-c", RUN_INSTALL_SCRIPT], &env, req.installer_output).await?;
            if status != 0 {
                return Err(FiosError::internal(format!(
                    "The install script stopped (exit {status}); fast-ios is still {current}. Run it yourself to see why: {INSTALL_COMMAND}"
                )));
            }
            req.executable.clone()
        }
        Method::Homebrew { prefix } => {
            say(Said::Line(format!("Updating fast-ios {current} to {latest} with Homebrew…")));
            let brew = format!("{prefix}/bin/brew");
            let status = run_visible(&brew, &["upgrade", FORMULA], &BTreeMap::new(), req.installer_output).await?;
            if status != 0 {
                return Err(FiosError::internal(format!(
                    "`brew upgrade {FORMULA}` stopped (exit {status}); fast-ios is still {current}. Run `brew update`, then `fast-ios update` again."
                )));
            }
            let new_command = format!("{prefix}/opt/fast-ios/bin/fast-ios");
            // `fast-ios on` recorded the old version's own path for the
            // background helper, and Homebrew deletes that folder. Point the
            // helper at the new version.
            if req.helper_installed {
                let on = run_visible(&new_command, &["on"], &BTreeMap::new(), req.helper_output).await?;
                if on != 0 {
                    say(Said::Bad(
                        "The background helper still runs the old version.".into(),
                        " Run `fast-ios on` to move it.".into(),
                    ));
                }
            }
            if menu_bar_app_running() {
                say(Said::Line(format!(
                    "Quit the menu-bar app and open it again ({prefix}/opt/fast-ios/fast-ios.app) to use the new version."
                )));
            }
            new_command
        }
    };
    let now = installed_version(&new_command).await;
    match now {
        Some(now) if !is_newer(&latest, &now) => {
            say(Said::Good(
                format!("fast-ios is now {now}."),
                format!(" What changed: https://github.com/{REPO}/releases/tag/v{now}"),
            ));
            Ok(output(true, Some(now)))
        }
        _ => Err(FiosError::internal(format!(
            "The update finished, but {new_command} reports {} instead of {latest}. Check with `fast-ios --version` in a new Terminal window.",
            now.as_deref().unwrap_or("no version")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeMac, repo_file};
    use std::sync::Mutex;

    /// Finds how fast-ios was installed from the command's own path.
    #[test]
    fn install_method() {
        assert_eq!(
            method("/opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios"),
            Method::Homebrew { prefix: "/opt/homebrew".into() }
        );
        assert_eq!(
            method("/usr/local/Cellar/fast-ios/0.4.2/fast-ios.app/Contents/MacOS/fast-ios"),
            Method::Homebrew { prefix: "/usr/local".into() }
        );
        assert_eq!(
            method("/Applications/fast-ios.app/Contents/MacOS/fast-ios"),
            Method::App { folder: "/Applications".into() }
        );
        assert_eq!(
            method("/Users/me/Applications/fast-ios.app/Contents/MacOS/fast-ios"),
            Method::App { folder: "/Users/me/Applications".into() }
        );
        assert_eq!(method("/Users/me/code/fast-ios/target/debug/fast-ios"), Method::Other);
        assert_eq!(
            method("/Users/me/code/fast-ios/target/bundle/fast-ios.app/Contents/MacOS/FastIOSBar"),
            Method::Other
        );
    }

    /// Compares versions by number, with or without a leading v.
    #[test]
    fn versions() {
        assert!(is_newer("v0.4.3", "0.4.2"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.4.2", "0.4.2"));
        assert!(!is_newer("0.4.2", "0.4.2.0"));
        assert!(!is_newer("0.4.1", "0.4.2"));
        assert!(!is_newer("nightly", "0.4.2"));
    }

    #[test]
    fn reads_the_release_tag() {
        assert_eq!(parse_latest(br#"{"tag_name":"v1.0.0","name":"1.0"}"#).unwrap(), "1.0.0");
        assert!(parse_latest(br#"{"tag_name":"nightly"}"#).is_err());
        assert!(parse_latest(b"<html>").is_err());
        let page = "https://github.com/aaryanporwal/fast-ios/releases";
        assert_eq!(parse_latest_location(&format!("{page}/tag/v1.1.2")).as_deref(), Some("1.1.2"));
        assert_eq!(parse_latest_location(page), None, "no release yet");
    }

    fn collect() -> (Mutex<Vec<Said>>, Mutex<Vec<u8>>) {
        (Mutex::new(Vec::new()), Mutex::new(Vec::new()))
    }

    static LATEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// update --check --json says when this is the newest release, without
    /// the network, exactly like the Swift golden.
    #[tokio::test]
    async fn check_up_to_date() {
        let _g = LATEST.lock().await;
        override_latest_version(Some("v0.4.2".into()));
        let (said, out) = collect();
        let req = UpdateRequest {
            check_only: true,
            executable: "/Users/me/code/fast-ios/target/release/fast-ios".into(),
            current: "0.4.2".into(),
            helper_installed: false,
            say: &|s| said.lock().unwrap().push(s),
            installer_output: &|b| out.lock().unwrap().extend_from_slice(b),
            helper_output: &|_| {},
        };
        let r = update(&req).await.unwrap();
        override_latest_version(None);
        let json = fios_core::json::to_string_pretty(&r).unwrap();
        let golden = std::fs::read_to_string(repo_file("tests/golden/swift/json/update-check.json")).unwrap();
        assert_eq!(json.trim_end(), golden.trim_end());
        assert_eq!(
            *said.lock().unwrap(),
            [Said::Line("fast-ios 0.4.2 is the newest release. Nothing to update.".into())]
        );
    }

    /// update --check says a newer release is out, and changes nothing.
    #[tokio::test]
    async fn check_newer() {
        let _g = LATEST.lock().await;
        override_latest_version(Some("999.0.0".into()));
        let (said, _) = collect();
        let mac = FakeMac::new(|_| (0, String::new()));
        let req = UpdateRequest {
            check_only: true,
            executable: "/Applications/fast-ios.app/Contents/MacOS/fast-ios".into(),
            current: "0.4.2".into(),
            helper_installed: true,
            say: &|s| said.lock().unwrap().push(s),
            installer_output: &|_| {},
            helper_output: &|_| {},
        };
        let r = mac.run(update(&req)).await.unwrap();
        override_latest_version(None);
        assert!(r.update_available && !r.updated);
        assert_eq!(r.installed_with, "app");
        assert_eq!(
            *said.lock().unwrap(),
            [Said::Line("fast-ios 999.0.0 is out; you have 0.4.2.".into()), Said::Next("fast-ios update".into())]
        );
        assert!(mac.calls().is_empty(), "a check runs nothing");
    }

    /// A Homebrew update upgrades the formula, moves the helper, and checks the new version.
    #[tokio::test]
    async fn homebrew_update() {
        let _g = LATEST.lock().await;
        override_latest_version(Some("0.5.0".into()));
        let mac = FakeMac::new(|cmd| {
            if cmd.iter().any(|a| a == "--version") {
                (0, "fast-ios 0.5.0\n".into())
            } else {
                (0, "==> Upgrading\n".into())
            }
        });
        let (said, out) = collect();
        let helper = Mutex::new(Vec::new());
        let req = UpdateRequest {
            check_only: false,
            executable: "/opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios".into(),
            current: "0.4.2".into(),
            helper_installed: true,
            say: &|s| said.lock().unwrap().push(s),
            installer_output: &|b| out.lock().unwrap().extend_from_slice(b),
            helper_output: &|b| helper.lock().unwrap().extend_from_slice(b),
        };
        let r = mac.run(update(&req)).await.unwrap();
        override_latest_version(None);
        assert!(r.updated);
        assert_eq!(r.version.as_deref(), Some("0.5.0"));
        let calls = mac.calls();
        assert_eq!(calls[0][3..], ["/opt/homebrew/bin/brew", "upgrade", FORMULA]);
        assert_eq!(calls[1][3..], ["/opt/homebrew/opt/fast-ios/bin/fast-ios", "on"]);
        assert_eq!(calls[2], ["/opt/homebrew/opt/fast-ios/bin/fast-ios", "--version"]);
        assert_eq!(String::from_utf8(out.into_inner().unwrap()).unwrap(), "==> Upgrading\n");
        assert!(!helper.into_inner().unwrap().is_empty());
        let said = said.into_inner().unwrap();
        assert_eq!(said[0], Said::Line("Updating fast-ios 0.4.2 to 0.5.0 with Homebrew…".into()));
        assert!(matches!(said.last(), Some(Said::Good(g, _)) if g == "fast-ios is now 0.5.0."));
    }

    /// A copy built from a checkout cannot update itself and says how instead.
    #[tokio::test]
    async fn checkout_cannot_update_itself() {
        let _g = LATEST.lock().await;
        override_latest_version(Some("0.5.0".into()));
        let req = UpdateRequest {
            check_only: false,
            executable: "/src/fast-ios/target/release/fast-ios".into(),
            current: "0.4.2".into(),
            helper_installed: false,
            say: &|_| {},
            installer_output: &|_| {},
            helper_output: &|_| {},
        };
        let e = update(&req).await.unwrap_err();
        override_latest_version(None);
        assert_eq!(e.code(), "internal");
        assert!(e.to_string().contains("so it cannot update itself. In a checkout, `git pull`"));
    }

    /// The real run_visible merges stderr into the output and returns the status.
    #[tokio::test]
    async fn visible_output() {
        let out = Mutex::new(Vec::new());
        let status = run_visible("/bin/sh", &["-c", "echo out; echo err >&2; exit 3"], &BTreeMap::new(), &|b| {
            out.lock().unwrap().extend_from_slice(b)
        })
        .await
        .unwrap();
        assert_eq!(status, 3);
        assert_eq!(String::from_utf8(out.into_inner().unwrap()).unwrap(), "out\nerr\n");
    }
}
