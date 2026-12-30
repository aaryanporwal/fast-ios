//! The screens of a simulator with more than one, such as iPhone Duo: the
//! outer one it shows while closed and the inner one it shows while open.
//!
//! Only one is in use at a time. `simctl io screenshot` does not know
//! which: it fails with "Cannot choose between 2 displays", or on some
//! Xcode versions photographs the dark one. `devicectl device info
//! displays` does know.

use std::time::Duration;

use fios_core::FiosError;
use fios_core::model::SimDevice;
use fios_host::shell::{self, Cmd};
use serde_json::Value;

use crate::simctl;

const READ_TIMEOUT: Duration = Duration::from_secs(20);
/// How long [`lit`] waits while the simulator moves from one screen to the other.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(250);

/// One built-in screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Display {
    /// The name simctl's `--display` takes, such as "LCD".
    pub name: String,
    /// The outer screen of a foldable; the only screen of any other device.
    pub primary: bool,
    /// Shows the UI. During a fold, both are for a moment.
    pub active: bool,
    pub backlight_off: bool,
    /// Pixels, in the screen's own upright orientation.
    pub width: u32,
    pub height: u32,
    /// How far a picture of it is turned clockwise from the way the screen
    /// is built, in degrees. This, not how the device is held, says how the
    /// picture lies: an app may not turn along.
    pub turned: Option<u32>,
}

impl Display {
    /// "outer" or "inner".
    pub fn side(&self) -> &'static str {
        if self.primary { "outer" } else { "inner" }
    }
}

/// Whether the simulator folds, by its device type.
pub fn is_foldable(device: &SimDevice) -> bool {
    device.device_type_identifier.as_deref().is_some_and(is_foldable_type)
}

/// [`is_foldable`] for a device type identifier.
pub fn is_foldable_type(device_type: &str) -> bool {
    device_type.rsplit('.').next().unwrap_or(device_type).starts_with("iPhone-Duo")
}

/// devicectl only sees the default device set.
pub(crate) fn needs_default_set(what: &str) -> Result<(), FiosError> {
    match simctl::device_set() {
        Some(set) => Err(FiosError::simulator(format!(
            "{what} a simulator that folds works only in the normal set of simulators, not in {set}: Xcode's devicectl, which tells which screen is lit, does not see other sets. Leave out --set."
        ))),
        None => Ok(()),
    }
}

/// The built-in screens of a booted simulator.
pub async fn read(udid: &str) -> Result<Vec<Display>, FiosError> {
    let cmd = Cmd::new("/usr/bin/xcrun")
        .args(["devicectl", "device", "info", "displays", "-d", udid, "-q", "-j", "-"])
        .timeout(READ_TIMEOUT);
    let out = shell::run(cmd).await?;
    let displays = parse(&out.stdout);
    if displays.is_empty() {
        return Err(FiosError::simulator(format!("Xcode's devicectl listed no screens for the simulator {udid}.")));
    }
    Ok(displays)
}

/// The built-in screens in `devicectl device info displays -j -`.
pub fn parse(json: &[u8]) -> Vec<Display> {
    let doc: Value = serde_json::from_slice(json).unwrap_or_default();
    let Some(list) = doc.pointer("/result/displays").and_then(Value::as_array) else { return Vec::new() };
    let integrated: Vec<&Value> = list.iter().filter(|d| d.pointer("/type/integrated").is_some()).collect();
    let only = integrated.len() == 1;
    integrated
        .into_iter()
        .filter_map(|d| {
            let backlight = d.get("backlightState").and_then(Value::as_str);
            let pixels = |i: usize| {
                d.pointer(&format!("/nativeSize/{i}")).and_then(Value::as_f64).map(|v| v as u32).unwrap_or_default()
            };
            Some(Display {
                name: d.get("name")?.as_str()?.to_string(),
                primary: only || d.get("primary").and_then(Value::as_bool).unwrap_or(false),
                // Older runtimes leave `active` out; a lit backlight stands in for it.
                active: only
                    || d.get("active")
                        .and_then(Value::as_bool)
                        .unwrap_or_else(|| backlight.is_some_and(|b| b != "off" && b != "unknown")),
                backlight_off: backlight == Some("off"),
                width: pixels(0),
                height: pixels(1),
                // "rot90"
                turned: d
                    .get("currentOrientation")
                    .and_then(Value::as_str)
                    .and_then(|o| o.strip_prefix("rot")?.parse().ok()),
            })
        })
        .collect()
}

/// The one screen in use, None while the simulator changes screens.
pub fn settled(displays: &[Display]) -> Option<&Display> {
    let mut active = displays.iter().filter(|d| d.active);
    match (active.next(), active.next()) {
        (Some(d), None) if !d.backlight_off => Some(d),
        _ => None,
    }
}

/// The screen in use, waiting a few seconds for a fold in progress.
pub async fn lit(udid: &str) -> Result<Display, FiosError> {
    needs_default_set("Taking a screenshot of")?;
    let deadline = tokio::time::Instant::now() + SWITCH_TIMEOUT;
    loop {
        let displays = read(udid).await?;
        if let Some(d) = settled(&displays) {
            return Ok(d.clone());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(FiosError::simulator(format!(
                "No screen of the simulator {udid} is lit, so there is nothing to photograph. It may be locked or still starting."
            )));
        }
        tokio::time::sleep(POLL).await;
    }
}

#[cfg(test)]
pub(crate) mod testing {
    /// What devicectl prints for a Duo with these screens in use.
    pub fn duo(outer: bool, inner: bool) -> String {
        let screen = |name: &str, primary: bool, active: bool, size: [u32; 2]| {
            serde_json::json!({"name": name, "primary": primary, "active": active, "nativeSize": size,
                "currentOrientation": if name == "LCD" { "rot0" } else { "rot90" },
                "backlightState": if active { "activeOn" } else { "off" }, "type": {"integrated": {}}})
        };
        serde_json::json!({"result": {"displays": [
            screen("LCD", true, outer, [1398, 2034]),
            {"name": "TVOut", "primary": false, "type": {"external": {}}},
            screen("LCD-1", false, inner, [2007, 2853]),
        ]}})
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::duo;
    use super::*;

    #[test]
    fn the_lit_screen_of_a_duo() {
        let closed = parse(duo(true, false).as_bytes());
        assert_eq!(closed.len(), 2, "TV-out is not a built-in screen");
        let d = settled(&closed).unwrap();
        assert_eq!((d.name.as_str(), d.side(), d.width, d.height), ("LCD", "outer", 1398, 2034));
        let open = parse(duo(false, true).as_bytes());
        assert_eq!(settled(&open).map(|d| (d.name.as_str(), d.side())), Some(("LCD-1", "inner")));
        assert_eq!(settled(&parse(duo(true, true).as_bytes())), None, "still switching");
        assert_eq!(settled(&parse(duo(false, false).as_bytes())), None);
        assert!(parse(b"not json").is_empty());
    }

    #[test]
    fn one_screen_is_always_the_lit_one() {
        let json = r#"{"result":{"displays":[{"name":"LCD","type":{"integrated":{}}}]}}"#;
        assert_eq!(settled(&parse(json.as_bytes())).map(Display::side), Some("outer"));
    }

    #[test]
    fn only_the_duo_folds() {
        assert!(is_foldable_type("com.apple.CoreSimulator.SimDeviceType.iPhone-Duo"));
        assert!(!is_foldable_type("com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro"));
    }
}
