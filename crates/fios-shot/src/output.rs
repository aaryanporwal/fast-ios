//! What `shot --json` prints and the MCP `shot` tool returns as
//! `structuredContent` (Swift's `Shot.Result`), plus the small pure helpers
//! the orchestration uses to fill it.
//!
//! Optional fields are always present, as null when they do not apply
//! (Swift's `@EncodeNull`), so every `Option` here serializes as null.

use std::path::{Path, PathBuf};
use std::time::Duration;

use fios_core::model::SimDevice;
use fios_core::{Date, JsonValue, SCHEMA_VERSION};
use serde::Serialize;

use crate::settle::Stability;
use crate::shot_tree::Tap;
use crate::steps::StepResult;
use crate::tree_diff::TreeDiff;

/// The simulator used; `state` is its state when the shot was taken
/// (Swift's `SimulatorRef`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorRef {
    pub udid: String,
    pub name: String,
    /// "iOS 27.0"
    pub runtime: String,
    pub runtime_identifier: String,
    pub device_type: Option<String>,
    /// simctl's state: "Booted", "Shutdown", …
    pub state: String,
}

impl From<&SimDevice> for SimulatorRef {
    fn from(d: &SimDevice) -> Self {
        Self {
            udid: d.udid.clone(),
            name: d.name.clone(),
            runtime: d.runtime_name(),
            runtime_identifier: d.runtime_identifier.clone(),
            device_type: d.device_type_identifier.clone(),
            state: d.state.clone(),
        }
    }
}

/// One timed step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct Timing {
    pub step: String,
    pub ms: i64,
}

/// The `shot` result. `C` is the app cache summary (fios-cache's
/// `AppCacheSummary`); it defaults to raw JSON so this crate does not
/// depend on the cache.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShotResult<C = JsonValue> {
    pub schema_version: i64,
    /// The simulator used; `state` is its state when the shot was taken.
    pub simulator: Option<SimulatorRef>,
    /// "given", "booted-slim" (already running slim) or "booted-now".
    pub simulator_source: String,
    pub bundle_id: String,
    pub app_path: String,
    /// Whether this call installed the app (false: the same build was installed).
    pub installed: bool,
    pub url: Option<String>,
    /// With url and the tree runner: whether an "Open in …?" prompt
    /// appeared and was accepted. null when the runner did not look.
    pub open_prompt_accepted: Option<bool>,
    pub url_note: Option<String>,
    /// One per --tap, in order. Not part of the Swift output: left out of
    /// the JSON when nothing was to be tapped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taps: Vec<Tap>,
    /// One per tap, swipe and hold, in order. Left out of the JSON when
    /// there were only taps, or nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepResult>,
    /// On a simulator that folds, the screen photographed: "outer" (closed)
    /// or "inner" (open). Left out of the JSON on any other simulator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    pub screenshot: String,
    /// Size of the PNG as written, after any --max-width or --scale.
    pub screenshot_bytes: u64,
    pub screenshot_width: u32,
    pub screenshot_height: u32,
    /// With --frame, where the screen is in the picture, in pixels: x, y,
    /// width and height. Left out of the JSON without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_rect: Option<[u32; 4]>,
    /// Screenshot pixels per tree point (multiply a tree frame by this to
    /// find it in the PNG, and with --frame add the corner of screenRect);
    /// null without a tree.
    pub pixels_per_point: Option<f64>,
    /// "started" (this shot started the runner session), "reused" (it was
    /// running: fast), "off" (--no-session) or null (no tree).
    pub tree_session: Option<String>,
    /// Permissions granted before launch.
    pub granted: Vec<String>,
    /// The screen settled before the timeout: three screenshots in a row
    /// identical, or differing only in a small area (see screenStability).
    pub screen_stable: bool,
    /// "identical", "small-animation" (a spinner or similar kept moving in
    /// under 1% of the screen, ignored) or "still-changing" (timeout).
    pub screen_stability: String,
    /// Largest share of the screen that changed between the last
    /// screenshots, in percent; null when the screen never settled.
    pub changed_percent: Option<f64>,
    pub wait_text: Option<String>,
    /// null when there was no wait text or no tree to search.
    pub wait_text_found: Option<bool>,
    /// "ok", "skipped" (no tree asked), "unavailable" or "failed".
    pub tree_status: String,
    /// Why the tree is missing, or how it was read.
    pub tree_note: Option<String>,
    /// One element per line: `Type "label" id=… value="…" [x,y,w,h]`, in points.
    pub tree: Option<String>,
    pub tree_elements: Option<usize>,
    /// What changed in the tree since this simulator's previous shot of
    /// the same app. Not part of the Swift output: left out of the JSON
    /// unless the caller fills it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_diff: Option<TreeDiff>,
    /// Whether the app came from the app cache; null when it was not used.
    pub app_cache: Option<C>,
    pub timings: Vec<Timing>,
    pub total_ms: i64,
    /// Progress lines, in order.
    pub log: Vec<String>,
}

impl<C> Default for ShotResult<C> {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            simulator: None,
            simulator_source: String::new(),
            bundle_id: String::new(),
            app_path: String::new(),
            installed: false,
            url: None,
            open_prompt_accepted: None,
            url_note: None,
            taps: Vec::new(),
            steps: Vec::new(),
            screen: None,
            screenshot: String::new(),
            screenshot_bytes: 0,
            screenshot_width: 0,
            screenshot_height: 0,
            screen_rect: None,
            pixels_per_point: None,
            tree_session: None,
            granted: Vec::new(),
            screen_stable: false,
            screen_stability: "still-changing".into(),
            changed_percent: None,
            wait_text: None,
            wait_text_found: None,
            tree_status: "skipped".into(),
            tree_note: None,
            tree: None,
            tree_elements: None,
            tree_diff: None,
            app_cache: None,
            timings: Vec::new(),
            total_ms: 0,
            log: Vec::new(),
        }
    }
}

impl<C> ShotResult<C> {
    /// Records how the wait for a stable screen ended; `changedPercent` is
    /// rounded to two decimals.
    pub fn apply(&mut self, s: &Stability) {
        self.screen_stable = s.stable;
        self.screen_stability = s.kind.clone();
        self.changed_percent = s.changed_percent.map(|p| (p * 100.0).round() / 100.0);
    }

    /// Screenshot pixels per tree point, to three decimals; None without a
    /// usable root size. On an open iPhone Duo held upright the root is tall
    /// (669×951) while the app and the picture are wide, so the picture's
    /// width goes with whichever side of the root has the same shape.
    pub fn set_pixels_per_point(&mut self, image: (u32, u32), root: Option<(f64, f64)>) {
        self.pixels_per_point = root.and_then(|(w, h)| {
            let turned = (image.0 > image.1) != (w > h);
            let across = if turned { h } else { w };
            (across > 0.0).then(|| (image.0 as f64 / across * 1000.0).round() / 1000.0)
        });
    }
}

/// `treeNote` when the tree was read in a session.
pub fn tree_note_session(idle_seconds: i64) -> String {
    format!("XCTest XCUIApplication.snapshot() in a runner session kept alive for {idle_seconds} s; frames in points.")
}

/// `treeNote` when the tree was read by one xcodebuild run.
pub const TREE_NOTE_ONE_RUN: &str =
    "XCTest XCUIApplication.snapshot() via xcodebuild test-without-building; frames in points.";

/// `treeNote` for a simulator in a custom device set.
pub fn tree_note_custom_set(set: &str) -> String {
    format!(
        "No tree: the simulator is in the custom device set {set}, and xcodebuild (which runs the XCTest accessibility runner) only sees the default set."
    )
}

/// Appended to `treeNote` when --wait text could not be used.
pub const TREE_NOTE_WAIT_TEXT_NEEDS_TREE: &str =
    " --wait text needs the tree, so this call waited for a stable screen instead.";

/// `urlNote` when a link was opened without the runner.
pub const URL_NOTE_NO_RUNNER: &str = "iOS 27 may show an \"Open in …?\" prompt for a custom-scheme link; without the XCTest runner fast-ios cannot tap Open, so check the screenshot.";

/// What `--wait` asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Wait {
    pub timeout: Duration,
    pub text: Option<String>,
}

impl Default for Wait {
    /// At most 6 s for a stable screen.
    fn default() -> Self {
        Self { timeout: Duration::from_secs(6), text: None }
    }
}

/// `--wait`: a number is the timeout for a stable screen; anything else is
/// text to wait for, with a 20 s timeout.
pub fn parse_wait(wait: &str) -> Wait {
    match wait.parse::<f64>() {
        Ok(seconds) if seconds >= 0.0 && seconds.is_finite() => {
            Wait { timeout: Duration::from_millis((seconds * 1000.0) as u64), text: None }
        }
        _ => Wait { timeout: Duration::from_secs(20), text: Some(wait.to_string()) },
    }
}

/// The default folder for screenshots: `$TMPDIR/fast-ios-shots`.
pub fn default_out_dir() -> PathBuf {
    crate::dirs::temp_dir().join("fast-ios-shots")
}

/// `<out>/<bundleId>-2026-11-15T191338+0530.png`: the local time in ISO
/// 8601 with the colons removed (`Z` in UTC), like the Swift version.
pub fn screenshot_path(out_dir: &Path, bundle_id: &str, now: Date) -> PathBuf {
    out_dir.join(format!("{bundle_id}-{}.png", stamp(&now.with_timezone(&chrono::Local))))
}

/// `2026-11-15T191338+0530`, or `…Z` at UTC.
pub fn stamp<Tz: chrono::TimeZone>(t: &chrono::DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Offset;
    let offset = t.offset().fix().local_minus_utc();
    let zone = if offset == 0 {
        "Z".to_string()
    } else {
        let sign = if offset < 0 { '-' } else { '+' };
        let m = offset.abs() / 60;
        format!("{sign}{:02}{:02}", m / 60, m % 60)
    };
    format!("{}{zone}", t.format("%Y-%m-%dT%H%M%S"))
}

/// Milliseconds, truncated (Swift's `Shot.ms`).
pub fn ms(d: Duration) -> i64 {
    d.as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, TimeZone, Utc};

    #[test]
    fn default_result_serializes_every_swift_field_with_nulls() {
        let r: ShotResult = ShotResult::default();
        let v = serde_json::to_value(&r).unwrap();
        let obj = v.as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort();
        // The required list of the MCP output schema, plus appCache.
        let mut expected = vec![
            "schemaVersion",
            "simulator",
            "simulatorSource",
            "bundleId",
            "appPath",
            "installed",
            "url",
            "openPromptAccepted",
            "urlNote",
            "screenshot",
            "screenshotBytes",
            "screenshotWidth",
            "screenshotHeight",
            "pixelsPerPoint",
            "treeSession",
            "granted",
            "screenStable",
            "screenStability",
            "changedPercent",
            "waitText",
            "waitTextFound",
            "treeStatus",
            "treeNote",
            "tree",
            "treeElements",
            "timings",
            "totalMs",
            "log",
            "appCache",
        ];
        expected.sort();
        assert_eq!(keys, expected);
        assert_eq!(obj["schemaVersion"], 1);
        assert_eq!(obj["screenStability"], "still-changing");
        assert_eq!(obj["treeStatus"], "skipped");
        assert!(obj["simulator"].is_null() && obj["appCache"].is_null() && obj["changedPercent"].is_null());
    }

    #[test]
    fn result_json_matches_the_swift_layout() {
        let device = SimDevice {
            udid: "414244D1".into(),
            name: "iPhone 18 Pro".into(),
            state: "Booted".into(),
            is_available: true,
            runtime_identifier: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
            device_type_identifier: Some("com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro".into()),
        };
        let mut r: ShotResult = ShotResult {
            simulator: Some(SimulatorRef::from(&device)),
            simulator_source: "given".into(),
            timings: vec![Timing { step: "launch".into(), ms: 350 }],
            ..Default::default()
        };
        r.apply(&Stability { stable: true, kind: "small-animation".into(), changed_percent: Some(0.16666) });
        r.set_pixels_per_point((1206, 2622), Some((402.0, 874.0)));
        let text = fios_core::json::to_string(&r).unwrap();
        assert!(text.contains(r#""changedPercent":0.17"#), "{text}");
        assert!(text.contains(r#""pixelsPerPoint":3,"#), "{text}");
        assert!(text.contains(r#""simulator":{"deviceType":"com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro","name":"iPhone 18 Pro","runtime":"iOS 27.0","runtimeIdentifier":"com.apple.CoreSimulator.SimRuntime.iOS-27-0","state":"Booted","udid":"414244D1"}"#), "{text}");
        assert!(text.contains(r#""timings":[{"ms":350,"step":"launch"}]"#));
        assert!(!text.contains("treeDiff"), "the diff is only there when asked for");
        r.tree_diff = Some(TreeDiff::default());
        assert!(fios_core::json::to_string(&r).unwrap().contains(r#""treeDiff":{"added":[]"#));
    }

    #[test]
    fn pixels_per_point_needs_a_root_size() {
        let mut r: ShotResult = ShotResult::default();
        r.set_pixels_per_point((400, 870), Some((402.0, 874.0)));
        assert_eq!(r.pixels_per_point, Some(0.995));
        r.set_pixels_per_point((400, 870), Some((0.0, 0.0)));
        assert_eq!(r.pixels_per_point, None);
        r.set_pixels_per_point((400, 870), None);
        assert_eq!(r.pixels_per_point, None);
    }

    #[test]
    fn an_open_duo_has_the_same_scale_however_it_is_held() {
        let mut r: ShotResult = ShotResult::default();
        for image in [(2853, 2007), (2007, 2853)] {
            r.set_pixels_per_point(image, Some((669.0, 951.0)));
            assert_eq!(r.pixels_per_point, Some(3.0));
        }
    }

    #[test]
    fn still_changing_has_no_percent() {
        let mut r: ShotResult = ShotResult::default();
        r.apply(&Stability::still_changing());
        assert!(!r.screen_stable);
        assert_eq!(r.changed_percent, None);
    }

    #[test]
    fn wait_is_seconds_or_text() {
        assert_eq!(parse_wait("2.5"), Wait { timeout: Duration::from_millis(2500), text: None });
        assert_eq!(parse_wait("0"), Wait { timeout: Duration::ZERO, text: None });
        assert_eq!(parse_wait("Enter URL"), Wait { timeout: Duration::from_secs(20), text: Some("Enter URL".into()) });
        assert_eq!(parse_wait("-1"), Wait { timeout: Duration::from_secs(20), text: Some("-1".into()) });
        assert_eq!(Wait::default().timeout, Duration::from_secs(6));
    }

    #[test]
    fn screenshot_names_use_local_time_without_colons() {
        let ist = FixedOffset::east_opt(5 * 3600 + 1800).unwrap();
        let t = ist.with_ymd_and_hms(2026, 11, 15, 19, 13, 38).unwrap();
        assert_eq!(stamp(&t), "2026-11-15T191338+0530");
        let pst = FixedOffset::west_opt(8 * 3600).unwrap();
        assert_eq!(stamp(&pst.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap()), "2026-01-02T030405-0800");
        assert_eq!(stamp(&Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap()), "2026-01-02T030405Z");
        let p = screenshot_path(Path::new("/shots"), "com.example.app", Utc::now());
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("com.example.app-") && name.ends_with(".png") && !name.contains(':'), "{name}");
    }

    #[test]
    fn notes_read_like_swift() {
        assert_eq!(
            tree_note_session(300),
            "XCTest XCUIApplication.snapshot() in a runner session kept alive for 300 s; frames in points."
        );
        assert!(tree_note_custom_set("/s").starts_with("No tree: the simulator is in the custom device set /s,"));
        assert_eq!(ms(Duration::from_micros(1999)), 1);
    }
}
