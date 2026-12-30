//! `fast-ios shot`: one call that installs, launches and photographs an app
//! screen, with its accessibility tree, for an agent that changed the UI
//! (Swift's `Shot` in Shot.swift).
//!
//! The steps, each timed into `timings`: the app cache for a project folder
//! (`app cache`), the simulator (`simulator`), `install` (skipped when the
//! same build is installed), `grant`, `launch`, `openurl`, the tree runner
//! (`treeRunnerPrepare`, `treeSession`, `tree`), the stable screenshot
//! (`stableScreen`) and `resize`. Every tool runs through
//! `fios_host::shell::run`, so cancelling the future stops what it started.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fios_cache::apps::{CacheInput, cache_request};
use fios_cache::{AppCacheRequest, AppCacheSummary};
use fios_core::model::SimDevice;
use fios_core::{FiosError, catalog, profile};
use fios_host::clock;
use fios_sim::displays::{self, Display};
use fios_sim::{Log, disabled_store, learned, privacy, simctl, slimmer};

use crate::output::{self, ShotResult, SimulatorRef, Timing, ms};
use crate::shot_runner::Steps;
use crate::shot_tree::{RunnerStep, Tap};
use crate::steps::{Step, StepResult};
use crate::{dirs, frame, settle, shot_image, shot_runner, shot_session, shot_tree, status_bar, tree_diff};

/// How long to wait for a stable screen after the runner's steps.
const SETTLE: Duration = Duration::from_secs(5);

/// What one shot does.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// A .app, a folder to search for one, or a project folder (which may
    /// use the app cache).
    pub app_path: String,
    pub udid: Option<String>,
    pub url: Option<String>,
    /// Wait for this text (label or identifier) before the screenshot.
    pub wait_text: Option<String>,
    /// How long to wait for a stable screen (default 6 s; a screen with only
    /// a small animation settles in about 1 s) or for `wait_text`.
    pub timeout: Duration,
    pub out_dir: PathBuf,
    pub tree: bool,
    /// Keep the XCTest runner alive for the next shot (see shot_session).
    pub session: bool,
    /// Shrink the PNG to at most this many pixels wide.
    pub max_width: Option<u32>,
    /// Shrink the PNG by this factor (0 < scale ≤ 1).
    pub scale: Option<f64>,
    /// simctl privacy services to grant before launch (already validated).
    pub grant: Vec<String>,
    /// The app cache, when `app_path` is a project folder.
    pub cache: AppCacheRequest,
    /// Fill `treeDiff` with what changed since this simulator's previous
    /// shot of the app (not in the Swift version; off by default).
    pub tree_diff: bool,
    /// Leave a running app as it is instead of restarting it (one that is
    /// not running is still launched).
    pub no_relaunch: bool,
    /// Taps, swipes and holds, in order, before the wait and the screenshot.
    pub steps: Vec<Step>,
    /// Remove the installed app and its data first.
    pub fresh: bool,
    /// 9:41, full battery and signal in the status bar for this shot.
    pub clean_status_bar: bool,
    /// Save a JPEG instead of a PNG.
    pub jpeg: bool,
    /// Put the screen inside the device's frame (see [`crate::frame`]).
    pub frame: bool,
}

impl Options {
    pub fn new(app_path: impl Into<String>, out_dir: PathBuf) -> Self {
        Self {
            app_path: app_path.into(),
            udid: None,
            url: None,
            wait_text: None,
            timeout: Duration::from_secs(6),
            out_dir,
            tree: true,
            session: true,
            max_width: None,
            scale: None,
            grant: Vec::new(),
            cache: AppCacheRequest::default(),
            tree_diff: false,
            no_relaunch: false,
            steps: Vec::new(),
            fresh: false,
            clean_status_bar: false,
            jpeg: false,
            frame: false,
        }
    }

    /// `--wait`: a number is the timeout for a stable screen; anything else
    /// is text to wait for, with a 20 s timeout.
    pub fn set_wait(&mut self, wait: &str) {
        let w = output::parse_wait(wait);
        self.timeout = w.timeout;
        if w.text.is_some() {
            self.wait_text = w.text;
        }
    }
}

/// The `shot` tool's arguments (the MCP arguments; the CLI maps its flags
/// onto these).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShotInput {
    pub app: String,
    pub udid: Option<String>,
    pub url: Option<String>,
    /// Seconds for a stable screen, or text to wait for.
    pub wait: Option<String>,
    /// Whole seconds.
    pub timeout: Option<i64>,
    pub out: Option<String>,
    pub no_tree: bool,
    pub no_session: bool,
    pub max_width: Option<i64>,
    pub scale: Option<f64>,
    pub grant: Vec<String>,
    pub cache: CacheInput,
    pub tree_diff: bool,
    pub no_relaunch: bool,
    /// Labels or identifiers to tap, before `steps`.
    pub tap: Vec<String>,
    /// "tap …", "swipe …" and "hold …" (see [`crate::steps`]).
    pub steps: Vec<String>,
    pub fresh: bool,
    pub clean_status_bar: bool,
    pub jpeg: bool,
    pub frame: bool,
}

/// Builds the options, checking every argument before anything runs (a
/// permission simctl cannot grant fails here, not after a build).
pub fn options(a: &ShotInput) -> Result<Options, FiosError> {
    let out_dir = a.out.as_deref().map(fios_host::paths::expand_tilde).unwrap_or_else(output::default_out_dir);
    let mut o = Options::new(a.app.clone(), out_dir);
    o.udid = a.udid.clone();
    o.url = a.url.clone();
    o.tree = !a.no_tree;
    o.session = !a.no_session;
    o.tree_diff = a.tree_diff;
    o.no_relaunch = a.no_relaunch;
    o.steps =
        a.tap.iter().map(|t| Step::tap(t)).chain(a.steps.iter().map(|s| Step::parse(s))).collect::<Result<_, _>>()?;
    o.fresh = a.fresh;
    o.clean_status_bar = a.clean_status_bar;
    o.jpeg = a.jpeg;
    o.frame = a.frame;
    check(&o)?;
    if let Some(w) = a.max_width {
        if w <= 0 {
            return Err(FiosError::invalid("maxWidth must be a positive number of pixels."));
        }
        o.max_width = Some(u32::try_from(w).unwrap_or(u32::MAX));
    }
    if let Some(s) = a.scale {
        if !(s > 0.0 && s <= 1.0) {
            return Err(FiosError::invalid("scale must be more than 0 and at most 1."));
        }
        o.scale = Some(s);
    }
    o.grant = privacy::validate(&a.grant)?;
    o.cache = cache_request(&a.cache)?;
    if let Some(w) = &a.wait {
        o.set_wait(w);
    }
    if let Some(t) = a.timeout {
        if t < 0 {
            return Err(FiosError::invalid("timeout must be 0 or more seconds."));
        }
        o.timeout = Duration::from_secs(t as u64);
    }
    Ok(o)
}

/// Options that cannot go together. Steps go through the XCTest runner that
/// also reads the tree.
pub fn check(o: &Options) -> Result<(), FiosError> {
    if !o.steps.is_empty() && !o.tree {
        return Err(FiosError::invalid(
            "tap, swipe and hold use the runner that reads the accessibility tree, so they cannot go with noTree (--no-tree).",
        ));
    }
    if o.fresh && o.no_relaunch {
        return Err(FiosError::invalid(
            "fresh removes the app and installs it again, so it cannot go with noRelaunch (--no-relaunch).",
        ));
    }
    Ok(())
}

/// A shot error (Swift's `ShotError`): code `internal`.
fn shot_error(message: impl Into<String>) -> FiosError {
    FiosError::internal(message)
}

/// Runs a shot and puts its progress lines in `log` of the result (what
/// `shot --json` and the MCP tool return).
pub async fn run(options: &Options) -> Result<ShotResult<AppCacheSummary>, FiosError> {
    let lines = Mutex::new(Vec::<String>::new());
    let collect = |l: &str| lines.lock().unwrap_or_else(|e| e.into_inner()).push(l.to_string());
    let mut result = run_with_log(options, &collect).await?;
    result.log = lines.into_inner().unwrap_or_else(|e| e.into_inner());
    Ok(result)
}

macro_rules! timed {
    ($result:expr, $step:expr, $body:expr) => {{
        let t0 = Instant::now();
        let out = $body;
        $result.timings.push(Timing { step: $step.into(), ms: ms(t0.elapsed()) });
        out
    }};
}

/// Runs a shot, sending progress lines to `log`.
pub async fn run_with_log(options: &Options, log: Log<'_>) -> Result<ShotResult<AppCacheSummary>, FiosError> {
    let start = Instant::now();
    let mut result: ShotResult<AppCacheSummary> = ShotResult::default();
    check(options)?;
    if !options.steps.is_empty()
        && let Some(set) = simctl::device_set()
    {
        return Err(FiosError::invalid(format!(
            "tap, swipe and hold cannot reach the custom device set {set}: xcodebuild, which does them, only sees the default set. Nothing was changed."
        )));
    }

    // A project folder may use the app cache (same rules as `run`).
    let mut app_path = options.app_path.clone();
    if fios_cache::build::is_project_folder(&app_path) {
        let res = timed!(result, "app cache", fios_cache::build::resolve(&app_path, &options.cache, log).await)?;
        if let Some(res) = res {
            if let Some(cached) = &res.app {
                app_path = cached.to_string_lossy().into_owned();
            }
            result.app_cache = Some(res.summary);
        }
    }
    let app = fios_inspect::locate_app(&app_path)?;
    let Some(bundle_id) = bundle_identifier(&app) else {
        return Err(shot_error(format!("{} has no CFBundleIdentifier in its Info.plist.", app.display())));
    };
    result.app_path = app.to_string_lossy().into_owned();
    result.bundle_id = bundle_id.clone();
    result.url = options.url.clone();
    result.wait_text = options.wait_text.clone();

    let (device, source) = timed!(result, "simulator", pick_simulator(options.udid.as_deref(), &app, log).await)?;
    result.simulator = Some(SimulatorRef::from(&device));
    result.simulator_source = source.into();
    let udid = device.udid.clone();
    if options.frame {
        frame::check(&device).await?;
    }

    result.installed = timed!(
        result,
        "install",
        async {
            if options.fresh {
                if app_container(&bundle_id, &udid).await?.is_some() {
                    log("Removing the installed app and its data…");
                    simctl::simctl(["uninstall", udid.as_str(), bundle_id.as_str()]).await?;
                }
            } else if installed_matches(&app, &bundle_id, &udid).await? {
                return Ok::<bool, FiosError>(false);
            }
            let name = app.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            log(&format!("Installing {name}…"));
            simctl::simctl(["install", udid.as_str(), &app.to_string_lossy()]).await?;
            Ok(true)
        }
        .await
    )?;
    if !options.grant.is_empty() {
        timed!(result, "grant", privacy::grant(&options.grant, &bundle_id, &udid).await)?;
        result.granted = privacy::expand(&options.grant);
    }
    timed!(
        result,
        "launch",
        async {
            // Without --terminate-running-process, `simctl launch` brings a
            // running app to the front as it is, and starts one that is not.
            let mut args = vec!["launch"];
            if !options.no_relaunch {
                args.push("--terminate-running-process");
            }
            args.extend([udid.as_str(), bundle_id.as_str()]);
            simctl::simctl(args).await
        }
        .await
    )?;
    if let Some(url) = &options.url {
        timed!(result, "openurl", simctl::simctl(["openurl", udid.as_str(), url.as_str()]).await)?;
    }

    // The tree needs xcodebuild, which only sees the default device set.
    let device_set = simctl::device_set();
    let mut xctestrun: Option<PathBuf> = None;
    if !options.tree {
        result.tree_status = "skipped".into();
    } else if let Some(set) = &device_set {
        result.tree_status = "unavailable".into();
        result.tree_note = Some(output::tree_note_custom_set(set));
    } else {
        match timed!(result, "treeRunnerPrepare", shot_runner::prepare(log).await) {
            Ok((path, _)) => xctestrun = Some(path),
            Err(e) => {
                result.tree_status = "failed".into();
                result.tree_note = Some(e.to_string());
            }
        }
    }

    std::fs::create_dir_all(&options.out_dir)?;
    let png = output::screenshot_path(&options.out_dir, &bundle_id, clock::now());
    result.screenshot = png.to_string_lossy().into_owned();

    let mut root_size: Option<(f64, f64)> = None;
    let pictures = dirs::temp_dir().join(format!("fast-ios-holds-{}", shot_runner::new_uuid()));
    let _pictures = shot_runner::RemoveOnDrop(pictures.clone());
    if options.steps.iter().any(|s| matches!(s, Step::Hold { .. })) {
        std::fs::create_dir_all(&pictures)?;
    }
    let tree = TreeRead {
        options,
        udid: &udid,
        bundle_id: &bundle_id,
        xctestrun: xctestrun.as_deref(),
        pictures: &pictures,
        log,
    };

    if options.url.is_some() && xctestrun.is_none() {
        result.url_note = Some(output::URL_NOTE_NO_RUNNER.into());
    }
    if options.clean_status_bar {
        timed!(result, "statusBar", status_bar::clean(&udid).await)?;
    }
    // Which screen of a foldable is lit, read right before the photograph:
    // a tap or a link may have taken a while.
    let folds = displays::is_foldable(&device);
    let screen = async || if folds { displays::lit(&udid).await.map(Some) } else { Ok(None) };
    let mut photographed: Option<Display> = None;
    let captured: Result<(), FiosError> = async {
        if xctestrun.is_some() && (options.wait_text.is_some() || options.url.is_some() || !options.steps.is_empty()) {
            // The runner accepts the link prompt, does the steps and waits for the text, then
            // reads the tree; the screenshot follows once the screen settles.
            tree.read(&mut result, &mut root_size, options.wait_text.as_deref(), options.url.is_some()).await;
            let screen = screen().await?;
            result.screen = screen.as_ref().map(|d| d.side().into());
            let display = screen.as_ref().map(|d| d.name.as_str());
            let s = timed!(
                result,
                "stableScreen",
                settle::stable_screenshot(
                    &udid,
                    &png,
                    if options.wait_text.is_some() { SETTLE } else { SETTLE.min(options.timeout) },
                    3,
                    device_set.as_deref(),
                    display,
                    options.frame
                )
                .await
            )?;
            result.apply(&s);
            photographed = screen;
        } else {
            if options.wait_text.is_some() && result.tree_status != "skipped" {
                let note = result.tree_note.take().unwrap_or_default();
                result.tree_note = Some(note + output::TREE_NOTE_WAIT_TEXT_NEEDS_TREE);
            }
            let screen = screen().await?;
            result.screen = screen.as_ref().map(|d| d.side().into());
            let display = screen.as_ref().map(|d| d.name.as_str());
            let s = timed!(
                result,
                "stableScreen",
                settle::stable_screenshot(
                    &udid,
                    &png,
                    options.timeout,
                    3,
                    device_set.as_deref(),
                    display,
                    options.frame
                )
                .await
            )?;
            result.apply(&s);
            photographed = screen;
            tree.read(&mut result, &mut root_size, None, false).await;
        }
        Ok(())
    }
    .await;
    // Give the real status bar back, also when the shot failed.
    if options.clean_status_bar
        && let Err(e) = status_bar::clear(&udid).await
    {
        log(&format!("The status bar still shows 9:41 ({e}). To reset it: xcrun simctl status_bar {udid} clear"));
    }
    captured?;
    // A step that never ran (no runner, or it failed) is reported, not lost.
    if result.taps.is_empty() && result.steps.is_empty() {
        record_steps(&mut result, &options.steps, Vec::new());
    }
    if result.steps.iter().any(|s| s.screenshot.is_some()) {
        timed!(result, "holdPictures", hold_pictures(&mut result.steps, &png, options))?;
    }
    let framed = if options.frame {
        let rect =
            timed!(result, "frame", add_frame(&png, &device, photographed.as_ref(), device_set.is_none()).await)?;
        Some((rect, crate::png_io::dimensions(&std::fs::read(&png)?).map_or(1, |d| d.0)))
    } else {
        None
    };
    let mut image = timed!(result, "resize", shot_image::finish(&png, options.max_width, options.scale))?;
    if options.jpeg {
        let (jpeg, size) = timed!(result, "jpeg", shot_image::to_jpeg(&png))?;
        result.screenshot = jpeg.to_string_lossy().into_owned();
        image = size;
    }
    result.screenshot_width = image.width;
    result.screenshot_height = image.height;
    result.screenshot_bytes = image.bytes;
    let mut screen_size = (image.width, image.height);
    if let Some((rect, full_width)) = framed {
        let shrunk = rect.map(|v| (v as f64 * image.width as f64 / full_width as f64).round() as u32);
        result.screen_rect = Some(shrunk);
        screen_size = (shrunk[2], shrunk[3]);
    }
    result.set_pixels_per_point(screen_size, root_size);
    result.total_ms = ms(start.elapsed());
    Ok(result)
}

/// Frames the picture. Which way it lies comes from devicectl, which only
/// sees the default device set; without it the picture's shape has to do.
async fn add_frame(
    png: &std::path::Path,
    device: &SimDevice,
    photographed: Option<&Display>,
    ask: bool,
) -> Result<frame::Rect, FiosError> {
    let only = match photographed {
        None if ask => displays::read(&device.udid).await.ok().and_then(|d| d.into_iter().find(|d| d.primary)),
        _ => None,
    };
    frame::add(png, device, photographed.or(only.as_ref())).await
}

/// What the runner says about each of `steps`, into the result. `taps` lists
/// the taps; `steps` lists everything once there is more than taps.
fn record_steps(result: &mut ShotResult<AppCacheSummary>, steps: &[Step], outcomes: Vec<RunnerStep>) {
    let unknown = || RunnerStep {
        note: Some("the runner did not finish, so it is not known to have been done; see treeNote".into()),
        ..Default::default()
    };
    let outcomes: Vec<RunnerStep> =
        outcomes.into_iter().chain(std::iter::repeat_with(unknown)).take(steps.len()).collect();
    result.taps = steps
        .iter()
        .zip(&outcomes)
        .filter_map(|(step, o)| match step {
            Step::Tap { target } => {
                Some(Tap { target: target.clone(), tapped: o.done, place: o.place.clone(), note: o.note.clone() })
            }
            _ => None,
        })
        .collect();
    if result.taps.len() < steps.len() {
        result.steps = steps
            .iter()
            .zip(outcomes)
            .map(|(step, o)| StepResult {
                step: step.to_string(),
                done: o.done,
                place: o.place,
                note: o.note,
                screenshot: o.screenshot,
            })
            .collect();
    }
}

/// Moves the pictures of holds next to the screenshot, as
/// `<screenshot>-hold-<step number>`, in its size and format.
fn hold_pictures(steps: &mut [StepResult], png: &Path, options: &Options) -> Result<(), FiosError> {
    let name = png.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for (i, step) in steps.iter_mut().enumerate() {
        let Some(from) = step.screenshot.take() else { continue };
        let mut to = png.with_file_name(format!("{name}-hold-{}.png", i + 1));
        std::fs::copy(&from, &to)?;
        shot_image::finish(&to, options.max_width, options.scale)?;
        if options.jpeg {
            to = shot_image::to_jpeg(&to)?.0;
        }
        step.screenshot = Some(to.to_string_lossy().into_owned());
    }
    Ok(())
}

/// Reading the tree, once the runner is prepared.
struct TreeRead<'a> {
    options: &'a Options,
    udid: &'a str,
    bundle_id: &'a str,
    xctestrun: Option<&'a Path>,
    /// Folder for the pictures of holds.
    pictures: &'a Path,
    log: Log<'a>,
}

impl TreeRead<'_> {
    async fn read(
        &self,
        result: &mut ShotResult<AppCacheSummary>,
        root_size: &mut Option<(f64, f64)>,
        wait_text: Option<&str>,
        accept_open_prompt: bool,
    ) {
        let Some(xctestrun) = self.xctestrun else { return };
        let (udid, bundle, timeout) = (self.udid, self.bundle_id, self.options.timeout);
        // The runner puts the pictures of holds here; they move next to the
        // screenshot once it is taken.
        let steps = Steps { steps: &self.options.steps, pictures: self.pictures };
        let out = if self.options.session {
            let started = timed!(result, "treeSession", shot_session::ensure(udid, xctestrun, self.log).await);
            match started {
                Ok(started) => {
                    result.tree_session = Some(if started { "started" } else { "reused" }.into());
                    timed!(
                        result,
                        "tree",
                        shot_session::read(udid, bundle, wait_text, accept_open_prompt, steps, timeout).await
                    )
                }
                Err(e) => Err(e),
            }
        } else {
            result.tree_session = Some("off".into());
            // The one-off run starts the same runner app, which fails while a
            // session has it open.
            shot_session::stop_and_wait(udid, Duration::from_secs(10)).await;
            timed!(
                result,
                "tree",
                shot_runner::read(udid, bundle, wait_text, accept_open_prompt, steps, timeout, xctestrun).await
            )
        };
        match out {
            Ok(out) => {
                result.tree = Some(shot_tree::compact(&out.root));
                result.tree_elements = Some(out.root.count());
                *root_size = out.root.size();
                result.tree_status = "ok".into();
                result.tree_note = Some(if self.options.session {
                    output::tree_note_session(shot_session::idle_seconds())
                } else {
                    output::TREE_NOTE_ONE_RUN.into()
                });
                if wait_text.is_some() {
                    result.wait_text_found = out.wait_text_found;
                }
                result.open_prompt_accepted = out.open_prompt_accepted;
                record_steps(result, &self.options.steps, out.steps);
                if self.options.tree_diff {
                    result.tree_diff = tree_diff::diff_with_previous(udid, bundle, &out.root);
                }
            }
            Err(e) => {
                result.tree_status = "failed".into();
                result.tree_note = Some(e.to_string());
            }
        }
    }
}

// MARK: Steps

/// The app's CFBundleIdentifier.
pub fn bundle_identifier(app: &Path) -> Option<String> {
    let dict = plist::from_file::<_, plist::Value>(app.join("Info.plist")).ok()?.into_dictionary()?;
    dict.get("CFBundleIdentifier").and_then(plist::Value::as_string).map(String::from)
}

fn is_slim(d: &SimDevice) -> bool {
    let slimmable = catalog::slimmable();
    disabled_store::disabled_labels(&d.udid).iter().any(|l| slimmable.contains(l))
}

/// The given simulator (booted if needed), else a booted slim iOS
/// simulator, else a shut-down iPhone, slimmed for this app and booted. A
/// booted simulator that is not slim is never rebooted. Returns the device
/// and "given", "booted-slim" or "booted-now".
pub async fn pick_simulator(
    selector: Option<&str>,
    app: &Path,
    log: Log<'_>,
) -> Result<(SimDevice, &'static str), FiosError> {
    if let Some(selector) = selector {
        let device = simctl::resolve(selector).await?;
        if !device.is_booted() {
            log(&format!("Booting {}…", device.name));
            simctl::boot_and_wait(&device.udid).await?;
        }
        return Ok((simctl::device(&device.udid).await?, "given"));
    }
    let devices: Vec<SimDevice> = simctl::list_devices()
        .await?
        .into_iter()
        .filter(|d| d.is_available && d.runtime_name().starts_with("iOS"))
        .collect();
    if let Some(booted) = devices.iter().find(|d| d.is_booted() && is_slim(d)) {
        return Ok((booted.clone(), "booted-slim"));
    }
    let mut iphones: Vec<&SimDevice> = devices
        .iter()
        .filter(|d| !d.is_booted() && d.device_type_identifier.as_deref().unwrap_or(&d.name).contains("iPhone"))
        .collect();
    // Prefer one fast-ios already slimmed, then the newest runtime.
    iphones.sort_by(|a, b| {
        let (sa, sb) = (if is_slim(a) { 0 } else { 1 }, if is_slim(b) { 0 } else { 1 });
        sa.cmp(&sb).then_with(|| b.runtime_identifier.cmp(&a.runtime_identifier))
    });
    let Some(pick) = iphones.first().copied() else {
        return Err(shot_error(
            "No running light simulator and no stopped iPhone simulator to start. Pass --udid, or create one with `xcrun simctl create`.",
        ));
    };
    let facts = fios_inspect::inspect(app)?;
    let (profile, _) = profile::derive(&facts, &[], false, &learned::for_app(&facts));
    log(&format!("Starting {} light for {}…", pick.name, facts.app_name()));
    slimmer::slim(pick, &profile, true, log).await?;
    Ok((simctl::device(&pick.udid).await?, "booted-now"))
}

/// True when the installed app has the same files (path, size, mtime) as the
/// built one. `simctl install` copies the bundle verbatim and keeps
/// modification dates, so a rebuilt app always differs.
pub async fn installed_matches(app: &Path, bundle_id: &str, udid: &str) -> Result<bool, FiosError> {
    let Some(installed) = app_container(bundle_id, udid).await? else { return Ok(false) };
    Ok(fingerprint(app) == fingerprint(&installed))
}

/// Where the app is installed on the simulator, None when it is not.
async fn app_container(bundle_id: &str, udid: &str) -> Result<Option<PathBuf>, FiosError> {
    let container = simctl::simctl_unchecked(["get_app_container", udid, bundle_id, "app"]).await?;
    Ok((container.status == 0).then(|| PathBuf::from(container.text().trim())))
}

/// Relative path ("/Info.plist") -> "size@mtime" of every regular file in
/// the bundle.
pub fn fingerprint(bundle: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(root) = std::fs::canonicalize(bundle) else { return out };
    for item in walkdir::WalkDir::new(&root).min_depth(1).into_iter().filter_map(Result::ok) {
        if !item.file_type().is_file() {
            continue;
        }
        let Ok(meta) = item.metadata() else { continue };
        let rel = item.path().strip_prefix(&root).map(|p| format!("/{}", p.to_string_lossy())).unwrap_or_default();
        let mtime = meta
            .modified()
            .ok()
            .map(|t| match t.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => d.as_secs() as i64,
                Err(e) => -(e.duration().as_secs() as i64),
            })
            .unwrap_or(i64::MIN);
        out.insert(rel, format!("{}@{mtime}", meta.len()));
    }
    out
}

#[cfg(test)]
#[path = "shot_tests.rs"]
mod tests;
