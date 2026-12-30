//! Waiting for the screen to settle: screenshots every 0.4 s until enough
//! frames in a row are the same, or differ only in a small area (a spinner,
//! a blinking caret).
//!
//! [`SettleDetector`] is the pure decision, fed one reduced frame
//! ([`ScreenPixels`]) at a time; [`stable_screenshot`] drives it with
//! `simctl io screenshot`.

use std::path::Path;
use std::time::Duration;

use fios_core::FiosError;
use fios_host::shell::{self, Cmd};
use serde::Serialize;

use crate::shot_pixels::ScreenPixels;

/// How the wait for a stable screen ended.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Stability {
    pub stable: bool,
    /// "identical", "small-animation" (only a small area kept moving, such
    /// as a spinner) or "still-changing" (gave up at the timeout).
    pub kind: String,
    /// Largest share of the screen that changed between the calm frames, in
    /// percent; None when the screen never settled.
    pub changed_percent: Option<f64>,
}

impl Stability {
    /// The screen never settled.
    pub fn still_changing() -> Self {
        Self { stable: false, kind: "still-changing".into(), changed_percent: None }
    }
}

/// Decides when successive frames have settled.
///
/// Each frame is compared with the one before. A change of at most
/// `threshold` (share of grid cells) is calm; `needed` frames in a row
/// (counting the first of the run) settle the screen. A bigger change starts
/// the count again. A frame that could not be read is skipped in the
/// comparison but replaces the previous frame, as the Swift loop did.
#[derive(Debug, Clone)]
pub struct SettleDetector {
    needed: usize,
    threshold: f64,
    previous: Option<ScreenPixels>,
    calm: usize,
    all_identical: bool,
    worst: f64,
}

impl Default for SettleDetector {
    /// Three frames, under 1% of the screen changing.
    fn default() -> Self {
        Self::new(3, ScreenPixels::SMALL_CHANGE)
    }
}

impl SettleDetector {
    pub fn new(needed: usize, threshold: f64) -> Self {
        Self { needed, threshold, previous: None, calm: 1, all_identical: true, worst: 0.0 }
    }

    /// Feeds the next frame (None: it could not be read). Returns the
    /// result once the screen has settled.
    pub fn push(&mut self, current: Option<ScreenPixels>) -> Option<Stability> {
        if let (Some(previous), Some(current)) = (&self.previous, &current) {
            let changed = current.changed_fraction(previous);
            if changed <= self.threshold {
                self.calm += 1;
                self.worst = self.worst.max(changed);
                if changed > 0.0 {
                    self.all_identical = false;
                }
            } else {
                self.calm = 1;
                self.worst = 0.0;
                self.all_identical = true;
            }
        }
        if self.calm >= self.needed {
            return Some(Stability {
                stable: true,
                kind: if self.all_identical { "identical" } else { "small-animation" }.into(),
                changed_percent: Some(self.worst * 100.0),
            });
        }
        self.previous = current;
        None
    }

    /// The result when time ran out before the screen settled.
    pub fn give_up(&self) -> Stability {
        Stability::still_changing()
    }
}

/// Time between screenshots.
pub const INTERVAL: Duration = Duration::from_millis(400);

/// `xcrun simctl [--set <set>] io <udid> screenshot --type=png [--display=<display>] [--mask=alpha] <png>`.
/// `display` is needed on a simulator with two screens. `mask` cuts the
/// corners round and draws the punch hole or Dynamic Island.
pub fn screenshot_cmd(udid: &str, png: &Path, device_set: Option<&str>, display: Option<&str>, mask: bool) -> Cmd {
    let mut cmd = Cmd::new("/usr/bin/xcrun").arg("simctl");
    if let Some(set) = device_set {
        cmd = cmd.args(["--set", set]);
    }
    cmd = cmd.args(["io", udid, "screenshot", "--type=png"]);
    if let Some(display) = display {
        cmd = cmd.arg(format!("--display={display}"));
    }
    if mask {
        cmd = cmd.arg("--mask=alpha");
    }
    cmd.arg(png.to_string_lossy())
}

/// Screenshots every 0.4 s until `needed` in a row are the same or differ
/// in under 1% of the screen (about one second of no change), or the
/// timeout passes. The last screenshot is kept at `png` either way. A
/// splash screen that holds longer than that still counts as stable: use
/// wait text for those.
///
/// `device_set` is the custom CoreSimulator set simctl calls use
/// (fios-sim's `--set`), None for the default set.
pub async fn stable_screenshot(
    udid: &str,
    png: &Path,
    timeout: Duration,
    needed: usize,
    device_set: Option<&str>,
    display: Option<&str>,
    mask: bool,
) -> Result<Stability, FiosError> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut detector = SettleDetector::new(needed, ScreenPixels::SMALL_CHANGE);
    loop {
        shell::run(screenshot_cmd(udid, png, device_set, display, mask)).await?;
        if let Some(s) = detector.push(ScreenPixels::from_file(png)) {
            return Ok(s);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(detector.give_up());
        }
        tokio::time::sleep(INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::png_io::testing::solid;
    use std::sync::{Arc, Mutex};

    fn frame(rect: Option<(u32, u32, u32, u32, [u8; 3])>) -> Option<ScreenPixels> {
        ScreenPixels::from_png(&solid(400, 800, [255, 255, 255], rect))
    }

    fn spinner(x: u32) -> Option<ScreenPixels> {
        frame(Some((x, 390, 20, 20, [0, 0, 0])))
    }

    fn other_screen() -> Option<ScreenPixels> {
        ScreenPixels::from_png(&solid(400, 800, [0, 0, 255], None))
    }

    #[test]
    fn three_identical_frames_settle_as_identical() {
        let mut d = SettleDetector::default();
        assert_eq!(d.push(frame(None)), None);
        assert_eq!(d.push(frame(None)), None);
        let s = d.push(frame(None)).unwrap();
        assert_eq!(s, Stability { stable: true, kind: "identical".into(), changed_percent: Some(0.0) });
    }

    #[test]
    fn a_moving_spinner_settles_as_a_small_animation() {
        let mut d = SettleDetector::default();
        assert_eq!(d.push(spinner(100)), None);
        assert_eq!(d.push(spinner(140)), None);
        let s = d.push(spinner(180)).unwrap();
        assert!(s.stable);
        assert_eq!(s.kind, "small-animation");
        let p = s.changed_percent.unwrap();
        assert!(p > 0.0 && p <= 1.0, "{p}");
    }

    #[test]
    fn a_big_change_restarts_the_count() {
        let mut d = SettleDetector::default();
        assert_eq!(d.push(frame(None)), None);
        assert_eq!(d.push(frame(None)), None);
        assert_eq!(d.push(other_screen()), None, "a new screen starts over");
        assert_eq!(d.push(other_screen()), None);
        assert_eq!(d.push(other_screen()).unwrap().kind, "identical");
    }

    #[test]
    fn a_spinner_then_identical_frames_still_reports_the_animation() {
        let mut d = SettleDetector::default();
        d.push(spinner(100));
        d.push(spinner(140));
        // calm is 2; the next identical frame settles it as small-animation.
        assert_eq!(d.push(spinner(140)).unwrap().kind, "small-animation");
    }

    #[test]
    fn unreadable_frames_are_skipped_but_break_the_comparison() {
        let mut d = SettleDetector::default();
        assert_eq!(d.push(frame(None)), None);
        assert_eq!(d.push(None), None);
        assert_eq!(d.push(frame(None)), None, "no previous frame to compare with");
        assert_eq!(d.push(frame(None)), None);
        assert!(d.push(frame(None)).is_some());
    }

    #[test]
    fn threshold_and_frame_count_are_configurable() {
        let mut strict = SettleDetector::new(2, 0.0);
        assert_eq!(strict.push(spinner(100)), None);
        assert_eq!(strict.push(spinner(140)), None, "any change is too much");
        assert!(strict.push(spinner(140)).is_some());
        let mut one = SettleDetector::new(1, 0.01);
        assert_eq!(one.push(None).unwrap().kind, "identical");
        assert_eq!(one.give_up(), Stability::still_changing());
    }

    /// A fake simctl that writes the next PNG of a script to the path it is given.
    struct Frames {
        script: Mutex<Vec<Vec<u8>>>,
        calls: Mutex<Vec<String>>,
    }

    impl shell::Spawner for Frames {
        fn spawn(&self, cmd: Cmd) -> shell::BoxFuture<'_, Result<shell::ShellResult, FiosError>> {
            Box::pin(async move {
                self.calls.lock().unwrap().push(cmd.display());
                let mut script = self.script.lock().unwrap();
                let png = if script.len() > 1 { script.remove(0) } else { script[0].clone() };
                std::fs::write(cmd.args.last().unwrap(), png).unwrap();
                Ok(shell::ShellResult::default())
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stable_screenshot_drives_simctl_until_settled() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("s.png");
        let white = solid(40, 80, [255, 255, 255], None);
        let blue = solid(40, 80, [0, 0, 255], None);
        let fake = Arc::new(Frames {
            script: Mutex::new(vec![white.clone(), blue.clone(), blue.clone(), blue]),
            calls: Mutex::new(vec![]),
        });
        let s = shell::with_spawner(
            fake.clone(),
            stable_screenshot("U1", &png, Duration::from_secs(6), 3, Some("/sets/x"), None, false),
        )
        .await
        .unwrap();
        assert_eq!(s.kind, "identical");
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert_eq!(
            calls[0],
            format!("/usr/bin/xcrun simctl --set /sets/x io U1 screenshot --type=png {}", png.display())
        );
        assert!(png.exists(), "the last screenshot is kept");
        assert_eq!(
            screenshot_cmd("U1", Path::new("/s.png"), None, Some("LCD-1"), false).args.join(" "),
            "simctl io U1 screenshot --type=png --display=LCD-1 /s.png"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn stable_screenshot_gives_up_at_the_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("s.png");
        // Alternating screens never settle.
        let mut script = Vec::new();
        for i in 0..100 {
            script.push(solid(40, 80, if i % 2 == 0 { [255, 255, 255] } else { [0, 0, 0] }, None));
        }
        let fake = Arc::new(Frames { script: Mutex::new(script), calls: Mutex::new(vec![]) });
        let s = shell::with_spawner(
            fake.clone(),
            stable_screenshot("U1", &png, Duration::from_secs(2), 3, None, None, false),
        )
        .await
        .unwrap();
        assert_eq!(s, Stability::still_changing());
        // 0, 0.4, … 2.0 s: six screenshots.
        assert_eq!(fake.calls.lock().unwrap().len(), 6);
    }
}
