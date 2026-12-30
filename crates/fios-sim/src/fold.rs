//! Folding a simulator that folds (iPhone Duo): `fast-ios fold`.
//!
//! simctl has no command for it. A small helper (`helpers/fold.m`),
//! compiled once with Xcode's clang and started inside the simulator with
//! `simctl spawn`, sends what the hinge slider in Xcode's Device Hub sends,
//! so no window is needed. Which screen is lit comes from [`displays`].

use std::path::PathBuf;
use std::time::Duration;

use fios_core::{FiosError, SCHEMA_VERSION};
use fios_host::shell::{self, Cmd};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::displays::{self, Display};
use crate::{Log, leftovers, simctl};

/// The helper's source. Compiled once per source hash on first use.
pub const HELPER_SOURCE: &str = include_str!("../helpers/fold.m");

const HELPER_TIMEOUT: Duration = Duration::from_secs(20);
/// Closed and open each have their own screen: how long it may take to light.
const SCREEN_TIMEOUT: Duration = Duration::from_secs(30);
/// A fold that works takes about 2 s; after this long it is stuck (see
/// [`close_again`] and [`open_again`]).
const STUCK_AFTER: Duration = Duration::from_secs(6);
/// At an angle in between, either screen may be right, so this only gives a
/// change of screen time to start.
const BETWEEN_TIMEOUT: Duration = Duration::from_secs(4);
const ORIENTATION_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(250);
/// The helper's exit code on a simulator without a hinge.
const NO_HINGE: i32 = 3;

/// The positions `fast-ios fold` takes, with their hinge angle.
pub const POSITIONS: [(&str, f64); 3] = [("closed", 0.0), ("half-open", 90.0), ("open", 180.0)];

/// The orientations it takes: our name, the event's, and devicectl's.
const ORIENTATIONS: [(&str, &str, &str); 4] = [
    ("portrait", "portrait", "portrait"),
    ("landscape-left", "landscape-left", "landscapeLeft"),
    ("landscape-right", "landscape-right", "landscapeRight"),
    ("upside-down", "pud", "portraitUpsideDown"),
];

/// The names of [`ORIENTATIONS`].
pub fn orientation_names() -> Vec<&'static str> {
    ORIENTATIONS.iter().map(|o| o.0).collect()
}

/// What to change; what is None stays as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    /// 0 (closed) to 180 (open).
    pub angle: Option<f64>,
    /// One of [`orientation_names`].
    pub orientation: Option<String>,
}

impl Change {
    /// Checks the words of the command line or the tool call.
    pub fn parse(position: Option<&str>, angle: Option<f64>, orientation: Option<&str>) -> Result<Self, FiosError> {
        let angle = match (position, angle) {
            (Some(_), Some(_)) => {
                return Err(FiosError::invalid("Give a position or an angle, not both. Nothing was changed."));
            }
            (Some(p), None) => match POSITIONS.iter().find(|(name, _)| *name == p) {
                Some((_, angle)) => Some(*angle),
                None => {
                    return Err(FiosError::invalid(format!(
                        "{p} is not a position: use closed, half-open or open. Nothing was changed."
                    )));
                }
            },
            (None, Some(a)) if !(0.0..=180.0).contains(&a) => {
                return Err(FiosError::invalid("The angle goes from 0 (closed) to 180 (open). Nothing was changed."));
            }
            (None, a) => a,
        };
        if let Some(o) = orientation
            && !orientation_names().contains(&o)
        {
            return Err(FiosError::invalid(format!(
                "{o} is not an orientation: use {}. Nothing was changed.",
                orientation_names().join(", ")
            )));
        }
        Ok(Self { angle, orientation: orientation.map(String::from) })
    }
}

/// How a simulator is folded (`fast-ios fold --json`).
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FoldState {
    pub schema_version: i64,
    pub udid: String,
    pub name: String,
    /// "closed", "half-open" or "open".
    pub position: String,
    /// The hinge, from 0 (closed) to 180 (open).
    pub angle: f64,
    /// How the device is held: "portrait", "landscape-left", …
    pub orientation: String,
    /// The screen that shows the app: "outer" or "inner".
    pub screen: String,
    /// That screen's own size in pixels, whichever way the device is held.
    pub screen_width: u32,
    pub screen_height: u32,
}

/// "closed", "half-open" or "open" for a hinge angle.
pub fn position_of(angle: f64) -> &'static str {
    if angle <= 0.5 {
        "closed"
    } else if angle >= 179.5 {
        "open"
    } else {
        "half-open"
    }
}

/// Folds and turns the booted simulator `selector`, then reads its state
/// back; with an empty change it only reads.
pub async fn fold(selector: &str, change: &Change, log: Log<'_>) -> Result<FoldState, FiosError> {
    let device = simctl::resolve(selector).await?;
    if !displays::is_foldable(&device) {
        return Err(FiosError::simulator(format!(
            "{} does not fold. Use an iPhone Duo simulator: `fast-ios lease --device-type \"iPhone Duo\"`. Nothing was changed.",
            device.name
        )));
    }
    displays::needs_default_set("Folding")?;
    if !device.is_booted() {
        return Err(FiosError::simulator(format!(
            "{} is not running, so it cannot fold. Start it first. Nothing was changed.",
            device.name
        )));
    }
    let udid = device.udid.as_str();
    if let Some(angle) = change.angle {
        log(&format!("Folding {} to {angle}°…", device.name));
        set_angle(udid, angle).await?;
    }
    if let Some(orientation) = &change.orientation {
        log(&format!("Turning {} to {orientation}…", device.name));
        set_orientation(udid, orientation).await?;
    }
    let angle = read_angle(udid).await?;
    let screen = displays::lit(udid).await?;
    Ok(FoldState {
        schema_version: SCHEMA_VERSION,
        udid: device.udid.clone(),
        name: device.name.clone(),
        position: position_of(angle).into(),
        angle,
        orientation: read_orientation(udid).await?,
        screen: screen.side().into(),
        screen_width: screen.width,
        screen_height: screen.height,
    })
}

/// Closes a Duo and holds it upright, if it is not already: how fast-ios
/// hands out a pool simulator.
pub async fn reset(udid: &str) -> Result<(), FiosError> {
    // A stuck close leaves the hinge at 0° with the inner screen in use.
    let screens = displays::read(udid).await?;
    let inner = screens.iter().any(|d| d.active && !d.primary);
    if inner || read_angle(udid).await? > 0.5 {
        set_angle(udid, 0.0).await?;
    }
    if read_orientation(udid).await? != "portrait" {
        set_orientation(udid, "portrait").await?;
    }
    Ok(())
}

async fn set_angle(udid: &str, angle: f64) -> Result<(), FiosError> {
    let before = lit_side(udid).await?;
    helper(udid, &["set", &angle.to_string()]).await?;
    // 0° belongs to the outer screen and 180° to the inner one.
    let screen = match position_of(angle) {
        "closed" => "outer",
        "open" => "inner",
        _ => {
            wait_for_screen(udid, BETWEEN_TIMEOUT, |now| now.is_some() && now != before).await?;
            return Ok(());
        }
    };
    let there = |now: Option<&'static str>| now == Some(screen);
    let lit = wait_for_screen(udid, STUCK_AFTER, there).await? || {
        if screen == "outer" {
            close_again(udid).await?;
        } else {
            open_again(udid).await?;
        }
        wait_for_screen(udid, SCREEN_TIMEOUT, there).await?
    };
    if lit {
        return Ok(());
    }
    Err(FiosError::simulator(format!(
        "The hinge is at {angle}°, but the {screen} screen did not light. Open an app and try again: the simulator can ignore a fold on the Home Screen."
    )))
}

/// On the Home Screen the simulator can close the hinge and keep the inner
/// screen lit. Opening it, turning it sideways and back, and closing it again
/// gets it out of that (found by trying, Xcode 27.3 and iOS 27.1).
async fn close_again(udid: &str) -> Result<(), FiosError> {
    let held = read_orientation(udid).await?;
    let sideways = if held == "landscape-left" { "portrait" } else { "landscape-left" };
    helper(udid, &["set", "180"]).await?;
    wait_for_screen(udid, STUCK_AFTER, |now| now == Some("inner")).await?;
    set_orientation(udid, sideways).await?;
    set_orientation(udid, &held).await?;
    helper(udid, &["set", "0"]).await?;
    Ok(())
}

/// Right after a start the first open can leave the outer screen lit. Closing
/// the hinge and opening it again lights the inner one (seen once).
async fn open_again(udid: &str) -> Result<(), FiosError> {
    helper(udid, &["set", "0"]).await?;
    wait_for_screen(udid, STUCK_AFTER, |now| now == Some("outer")).await?;
    helper(udid, &["set", "180"]).await?;
    Ok(())
}

async fn lit_side(udid: &str) -> Result<Option<&'static str>, FiosError> {
    Ok(displays::settled(&displays::read(udid).await?).map(Display::side))
}

/// Whether `accept` took the lit screen before `limit` passed.
async fn wait_for_screen(
    udid: &str,
    limit: Duration,
    accept: impl Fn(Option<&'static str>) -> bool,
) -> Result<bool, FiosError> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if accept(lit_side(udid).await?) {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn set_orientation(udid: &str, orientation: &str) -> Result<(), FiosError> {
    let event = ORIENTATIONS.iter().find(|o| o.0 == orientation).map_or(orientation, |o| o.1);
    helper(udid, &["orient", event]).await?;
    let deadline = tokio::time::Instant::now() + ORIENTATION_TIMEOUT;
    while read_orientation_once(udid).await? != orientation {
        if tokio::time::Instant::now() >= deadline {
            return Err(FiosError::simulator(format!("The simulator did not turn to {orientation}.")));
        }
        tokio::time::sleep(POLL).await;
    }
    Ok(())
}

/// The orientation, read twice: after a turn, devicectl's first answer is
/// still the one before it (10 of 10 turns, Xcode 27.3).
async fn read_orientation(udid: &str) -> Result<String, FiosError> {
    read_orientation_once(udid).await?;
    read_orientation_once(udid).await
}

async fn read_orientation_once(udid: &str) -> Result<String, FiosError> {
    let cmd = Cmd::new("/usr/bin/xcrun")
        .args(["devicectl", "device", "orientation", "get", "-d", udid, "-q", "-j", "-"])
        .timeout(HELPER_TIMEOUT);
    let doc: Value = serde_json::from_slice(&shell::run(cmd).await?.stdout).unwrap_or_default();
    let raw = doc.pointer("/result/deviceOrientationNonFlat").and_then(Value::as_str).unwrap_or("unknown");
    Ok(ORIENTATIONS.iter().find(|o| o.2 == raw).map_or(raw, |o| o.0).to_string())
}

async fn read_angle(udid: &str) -> Result<f64, FiosError> {
    let out = helper(udid, &["read"]).await?;
    out.trim().parse().map_err(|_| FiosError::internal(format!("The fold helper printed no angle: {out}")))
}

/// Runs the helper inside the simulator. On a busy Mac CoreMotion can leave
/// one process without an answer; a second one gets it, so try twice.
async fn helper(udid: &str, args: &[&str]) -> Result<String, FiosError> {
    let path = ensure_helper().await?.to_string_lossy().into_owned();
    let mut command = vec!["spawn", udid, path.as_str()];
    command.extend(args);
    let mut failure = String::new();
    for _ in 0..2 {
        let cmd = simctl::command(command.iter().copied()).await.timeout(HELPER_TIMEOUT).unchecked();
        let out = shell::run(cmd).await?;
        if out.ok() {
            return Ok(out.text());
        }
        failure = out.stderr.trim().to_string();
        if out.status == NO_HINGE {
            break;
        }
    }
    Err(FiosError::simulator(format!(
        "Could not fold the simulator: {failure}. Folding uses a private part of the simulator that a new Xcode can change; `fast-ios update` may have a fix."
    )))
}

/// Compiles the helper for the simulator, unless this source already was.
async fn ensure_helper() -> Result<PathBuf, FiosError> {
    // Under a test's fake Mac nothing compiles, and the real cache stays out of it.
    if shell::is_faked() {
        return Ok(PathBuf::from("fold"));
    }
    let hash = hex::encode(&Sha256::digest(HELPER_SOURCE.as_bytes())[..6]);
    let dir = leftovers::cache_folder().join("fold").join(hash);
    let binary = dir.join("fold");
    if binary.exists() {
        return Ok(binary);
    }
    std::fs::create_dir_all(&dir)?;
    // Two agents may compile at once: each writes its own files.
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let source = dir.join(format!("{unique}.m"));
    let temporary = dir.join(&unique);
    std::fs::write(&source, HELPER_SOURCE)?;
    let (source_arg, out) = (source.to_string_lossy(), temporary.to_string_lossy());
    let compile = Cmd::new("/usr/bin/xcrun")
        .args(["-sdk", "iphonesimulator", "clang", "-target", "arm64-apple-ios17.0-simulator", "-fobjc-arc", "-Os"])
        .args(["-framework", "Foundation", "-framework", "IOKit", "-framework", "CoreMotion"])
        .args([source_arg.as_ref(), "-o", out.as_ref()])
        .timeout(Duration::from_secs(120));
    let built = async {
        shell::run(compile).await?;
        shell::run(Cmd::new("/usr/bin/codesign").args(["-f", "-s", "-", out.as_ref()])).await
    }
    .await;
    let _ = std::fs::remove_file(&source);
    built?;
    std::fs::rename(&temporary, &binary)?;
    Ok(binary)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::displays::testing::duo;
    use fios_fake::FakeSim;
    use fios_fake::sim::FakeDevice;

    /// A booted Duo that folds when the helper is spawned: (angle, orientation).
    fn fake(device_type: &str) -> (FakeSim, String, Arc<Mutex<(f64, String)>>) {
        let sim = FakeSim::new();
        let udid = sim.add(FakeDevice {
            udid: String::new(),
            name: "Duo".into(),
            state: "Booted".into(),
            runtime: "com.apple.CoreSimulator.SimRuntime.iOS-27-1".into(),
            device_type: device_type.into(),
            available: true,
        });
        let state = Arc::new(Mutex::new((0.0, "portrait".to_string())));
        let hinge = state.clone();
        sim.on(&["spawn"], move |args| {
            let mut now = hinge.lock().unwrap();
            match (args[3].as_str(), args.get(4)) {
                ("set", Some(v)) => now.0 = v.parse().unwrap(),
                ("orient", Some(v)) => {
                    now.1 = ORIENTATIONS.iter().find(|o| o.1 == v).unwrap().2.to_string();
                }
                _ => {}
            }
            (0, format!("{:.1}\n", now.0))
        });
        let seen = state.clone();
        sim.on_program("/usr/bin/xcrun", move |args| {
            let now = seen.lock().unwrap();
            if args.iter().any(|a| a == "displays") {
                return (0, duo(now.0 < 45.0, now.0 >= 45.0));
            }
            (0, serde_json::json!({"result": {"deviceOrientationNonFlat": now.1}}).to_string())
        });
        (sim, udid, state)
    }

    const DUO: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-Duo";

    fn change(position: &str, orientation: Option<&str>) -> Change {
        Change::parse(Some(position), None, orientation).unwrap()
    }

    #[tokio::test]
    async fn folding_waits_for_the_right_screen_and_reset_closes_it() {
        let (sim, udid, state) = fake(DUO);
        let log = |_: &str| {};
        let read = sim.run(fold(&udid, &Change::default(), &log)).await.unwrap();
        assert_eq!((read.position.as_str(), read.screen.as_str()), ("closed", "outer"));
        let open = sim.run(fold(&udid, &change("open", Some("landscape-left")), &log)).await.unwrap();
        assert_eq!((open.position.as_str(), open.angle, open.screen.as_str()), ("open", 180.0, "inner"));
        assert_eq!((open.orientation.as_str(), open.screen_width, open.screen_height), ("landscape-left", 2007, 2853));
        sim.run(reset(&udid)).await.unwrap();
        assert_eq!(*state.lock().unwrap(), (0.0, "portrait".to_string()));
    }

    /// The Home Screen case: the hinge is at 0°, the inner screen stays lit
    /// until the device was turned while open.
    #[tokio::test(start_paused = true)]
    async fn a_close_that_gets_stuck_is_done_again() {
        let sim = FakeSim::new();
        // (angle, orientation, turned while open)
        let state = Arc::new(Mutex::new((0.0, "portrait".to_string(), false)));
        let hinge = state.clone();
        sim.on(&["spawn"], move |args| {
            let mut now = hinge.lock().unwrap();
            match (args[3].as_str(), args.get(4)) {
                ("set", Some(v)) => now.0 = v.parse().unwrap(),
                ("orient", Some(v)) => {
                    now.1 = ORIENTATIONS.iter().find(|o| o.1 == v).unwrap().2.to_string();
                    now.2 |= now.0 > 90.0;
                }
                _ => {}
            }
            (0, format!("{:.1}\n", now.0))
        });
        let seen = state.clone();
        sim.on_program("/usr/bin/xcrun", move |args| {
            let now = seen.lock().unwrap();
            if args.iter().any(|a| a == "displays") {
                let outer = now.0 < 45.0 && now.2;
                return (0, duo(outer, !outer));
            }
            (0, serde_json::json!({"result": {"deviceOrientationNonFlat": now.1}}).to_string())
        });
        // The hinge already reads 0°, so only the lit screen gives it away.
        sim.run(reset("U1")).await.unwrap();
        assert_eq!(*state.lock().unwrap(), (0.0, "portrait".to_string(), true));
    }

    /// Right after a start: the first open is ignored, the second works.
    #[tokio::test(start_paused = true)]
    async fn an_open_that_gets_stuck_is_done_again() {
        let sim = FakeSim::new();
        let set = Arc::new(Mutex::new(Vec::<String>::new()));
        let hinge = set.clone();
        sim.on(&["spawn"], move |args| {
            hinge.lock().unwrap().push(args[4].clone());
            (0, format!("{:.1}\n", args[4].parse::<f64>().unwrap()))
        });
        let seen = set.clone();
        sim.on_program("/usr/bin/xcrun", move |_| {
            let inner = seen.lock().unwrap().iter().filter(|a| *a == "180").count() == 2;
            (0, duo(!inner, inner))
        });
        sim.run(set_angle("U1", 180.0)).await.unwrap();
        assert_eq!(*set.lock().unwrap(), ["180", "0", "180"]);
    }

    /// devicectl answers with the turn before the last one the first time.
    #[tokio::test]
    async fn a_stale_first_orientation_is_not_believed() {
        let sim = FakeSim::new();
        let reads = Arc::new(Mutex::new(0));
        sim.on_program("/usr/bin/xcrun", move |_| {
            let mut n = reads.lock().unwrap();
            *n += 1;
            let raw = if *n == 1 { "portrait" } else { "landscapeLeft" };
            (0, serde_json::json!({"result": {"deviceOrientationNonFlat": raw}}).to_string())
        });
        assert_eq!(sim.run(read_orientation("U1")).await.unwrap(), "landscape-left");
    }

    #[tokio::test]
    async fn only_a_simulator_that_folds_is_folded() {
        let (sim, udid, _) = fake("com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro");
        let e = sim.run(fold(&udid, &change("open", None), &|_: &str| {})).await.unwrap_err();
        assert!(e.to_string().starts_with("Duo does not fold."), "{e}");
        assert!(!sim.calls().iter().any(|c| c[0] == "spawn"));
    }

    #[test]
    fn words_are_checked_before_anything_moves() {
        assert_eq!(change("half-open", None).angle, Some(90.0));
        assert_eq!(Change::parse(None, Some(120.0), None).unwrap().angle, Some(120.0));
        for bad in [
            Change::parse(Some("ajar"), None, None),
            Change::parse(Some("open"), Some(90.0), None),
            Change::parse(None, Some(181.0), None),
            Change::parse(None, Some(f64::NAN), None),
            Change::parse(None, None, Some("sideways")),
        ] {
            let e = bad.unwrap_err();
            assert_eq!(e.code(), "invalid_arguments");
            assert!(e.to_string().ends_with("Nothing was changed."), "{e}");
        }
        assert_eq!(
            [0.0, 0.4, 1.0, 90.0, 179.0, 180.0].map(position_of),
            ["closed", "closed", "half-open", "half-open", "half-open", "open"]
        );
    }
}
