//! Shows a simulator's screen in a window, for a person who ran `fast-ios run`.
//!
//! Apple's Simulator app (`com.apple.iphonesimulator`) opens a device from
//! the normal device set with `-CurrentDeviceUDID <udid>`. It has no option
//! to read another device set, so a simulator made with `--set` cannot get
//! a window: the result says so instead of opening the wrong one.

use std::path::Path;

use fios_host::shell::{self, Cmd};

use crate::simctl;

/// The Simulator app's bundle id.
pub const SIMULATOR_APP: &str = "com.apple.iphonesimulator";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The window was asked for; the text says which app shows it.
    Opened(String),
    /// No window is possible; the text says why and what to use instead.
    NotPossible(String),
}

impl Outcome {
    pub fn message(&self) -> &str {
        match self {
            Self::Opened(m) | Self::NotPossible(m) => m,
        }
    }
}

/// Decides without side effects. `device_set` None means the normal set.
pub fn plan(udid: &str, name: &str, device_set: Option<&str>, simulator_app_installed: bool) -> Outcome {
    if device_set.is_some() {
        return Outcome::NotPossible(format!(
            "No window opened: {name} is in a separate set of simulators (--set), and the Simulator app shows only your normal simulators. See its screen with `fast-ios shot --udid {udid} --app <app>`."
        ));
    }
    if !simulator_app_installed {
        return Outcome::NotPossible(format!(
            "No window opened: the Simulator app was not found on this Mac. The app is running on {name}; see its screen with `fast-ios shot --udid {udid} --app <app>`."
        ));
    }
    Outcome::Opened(format!("Opened the Simulator app on {name}."))
}

/// True when the selected Xcode has Simulator.app, where Xcode keeps it
/// (`<developer dir>/Applications/Simulator.app`).
pub async fn simulator_app_installed() -> bool {
    let Ok(dir) = shell::run(Cmd::new("/usr/bin/xcode-select").arg("-p")).await else { return false };
    let path = format!("{}/Applications/Simulator.app", dir.text().trim());
    Path::new(&path).exists()
}

/// Opens the window when [`plan`] allows it. Never boots another simulator:
/// the device is already running when `run` calls this.
pub async fn show(udid: &str, name: &str) -> Outcome {
    let outcome = plan(udid, name, simctl::device_set().as_deref(), simulator_app_installed().await);
    if !matches!(outcome, Outcome::Opened(_)) {
        return outcome;
    }
    let cmd = Cmd::new("/usr/bin/open").args(["-b", SIMULATOR_APP, "--args", "-CurrentDeviceUDID", udid]).unchecked();
    if shell::run(cmd).await.is_ok_and(|r| r.status == 0) {
        return outcome;
    }
    Outcome::NotPossible(format!(
        "No window opened: macOS did not open the Simulator app. The app is running on {name}; open Simulator yourself, or use `fast-ios shot --udid {udid} --app <app>`."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans() {
        assert_eq!(plan("U", "Phone", None, true), Outcome::Opened("Opened the Simulator app on Phone.".into()));
        assert!(plan("U", "Phone", Some("/s"), true).message().contains("separate set of simulators (--set)"));
        assert!(
            plan("U", "Phone", None, false).message().starts_with("No window opened: the Simulator app was not found")
        );
    }
}
