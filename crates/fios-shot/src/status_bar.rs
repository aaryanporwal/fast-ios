//! `--clean-status-bar`: the status bar of an App Store screenshot, with
//! `xcrun simctl status_bar`. It is set for one shot and cleared after it.

use fios_core::FiosError;
use fios_sim::simctl;

/// 9:41, full signal, full battery (iOS 27 draws a bolt for `charged`,
/// none for `discharging`).
const CLEAN: [&str; 16] = [
    "--time",
    "9:41",
    "--dataNetwork",
    "wifi",
    "--wifiMode",
    "active",
    "--wifiBars",
    "3",
    "--cellularMode",
    "active",
    "--cellularBars",
    "4",
    "--batteryState",
    "discharging",
    "--batteryLevel",
    "100",
];

pub async fn clean(udid: &str) -> Result<(), FiosError> {
    let args = ["status_bar", udid, "override"].into_iter().chain(CLEAN);
    simctl::simctl(args).await.map(|_| ())
}

/// Removes every override, also one set by someone else before the shot.
pub async fn clear(udid: &str) -> Result<(), FiosError> {
    simctl::simctl(["status_bar", udid, "clear"]).await.map(|_| ())
}
