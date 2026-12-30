//! `fast-ios shot`: screenshots, settle detection and the accessibility
//! tree through the embedded XCTest runner, and the orchestration around
//! them (app cache, simulator choice, install, launch) in [`shot`].
//!
//! # Modules (Swift source in brackets)
//!
//! - [`shot`] (Shot.swift): [`shot::Options`] (`new`, `set_wait`),
//!   [`shot::ShotInput`] and [`shot::options`] (the MCP arguments, checked
//!   before anything runs: `--grant`, `maxWidth`, `scale`, `timeout`, the
//!   cache arguments), `shot::run(&Options) ->
//!   Result<ShotResult<AppCacheSummary>>` (progress lines in `log`),
//!   `shot::run_with_log(&Options, log)`, and the steps
//!   `pick_simulator`, `installed_matches`, `fingerprint`,
//!   `bundle_identifier`.
//! - [`shot_runner_templates`] (ShotRunnerTemplates.swift): the XCTest
//!   runner sources in `runner/`, embedded with `include_str!`.
//! - [`shot_runner`] (ShotRunner.swift): builds the runner once per Xcode
//!   ([`shot_runner::prepare`]) and does one-off reads
//!   ([`shot_runner::read`], one `xcodebuild test-without-building`).
//! - [`shot_session`] (ShotSession.swift): one runner kept alive per
//!   simulator ([`shot_session::ensure`], [`shot_session::read`],
//!   [`shot_session::stop`], [`shot_session::stop_and_wait`],
//!   [`shot_session::is_live`]).
//! - [`timed_process`] (TimedProcess in ShotRunner.swift): a tool with a
//!   timeout and its merged output in a log file.
//! - [`shot_tree`] (ShotTree.swift): [`shot_tree::AXNode`] and the text form
//!   [`shot_tree::compact`].
//! - [`tree_diff`] (new): [`tree_diff::diff`] and [`tree_diff::render`],
//!   what changed since the previous tree; [`tree_diff::diff_with_previous`]
//!   keeps the last tree per simulator and app between calls.
//! - [`shot_pixels`] (ShotPixels.swift): [`shot_pixels::ScreenPixels`], the
//!   200-px comparison grid.
//! - [`settle`] (the stable-screen loop of Shot.swift, made pure):
//!   [`settle::SettleDetector`] and [`settle::stable_screenshot`].
//! - [`shot_image`] (ShotImage.swift): [`shot_image::finish`] downscales the
//!   PNG in place for `--max-width` / `--scale`.
//! - [`output`]: [`output::ShotResult`] (Swift's `Shot.Result`, the `shot
//!   --json` and MCP `structuredContent` shape) and its helpers.
//! - [`dirs`]: the runner cache and temp folders, overridable in tests.
//! - [`png_io`]: PNG decode, encode and resize (png + fast_image_resize).
//!
//! Every process runs through `fios_host::shell::run`, so cancelling a
//! future kills what it started: a dropped [`shot_runner::read`] or
//! [`shot_runner::prepare`] kills its xcodebuild's process group, and a
//! dropped [`shot_session::ensure`] stops the half-started session. Only a
//! session that became ready outlives the call, on purpose (it ends after
//! `FASTIOS_SHOT_IDLE` seconds idle).
//!
//! # How [`shot::run`] uses the modules below
//!
//! ```text
//! let mut result: ShotResult<AppCacheSummary> = ShotResult::default();
//! // app cache, locate app, bundle id, pick simulator, install, grant,
//! // launch, openurl: fios-cache / fios-inspect / fios-sim, each step timed
//! // into result.timings with output::ms.
//!
//! // Tree runner, default device set only:
//! let xctestrun = if !opts.tree { status "skipped" }
//!     else if let Some(set) = device_set { status "unavailable",
//!          note output::tree_note_custom_set(set) }
//!     else { shot_runner::prepare(log).await  // timed "treeRunnerPrepare"
//!            -> Ok((path, _)) or status "failed", note = error message };
//!
//! let png = output::screenshot_path(&out_dir, &bundle_id, clock::now());
//!
//! // read_tree(wait_text, accept_open):
//! //   session: started = shot_session::ensure(udid, &xctestrun, log)   // "treeSession"
//! //            tree_session = started ? "started" : "reused"
//! //            out = shot_session::read(udid, bundle, wait_text, accept_open, timeout) // "tree"
//! //   else:    tree_session = "off"
//! //            out = shot_runner::read(udid, bundle, wait_text, accept_open, timeout, &xctestrun)
//! //   result.tree = shot_tree::compact(&out.root); tree_elements = out.root.count();
//! //   root_size = out.root.size(); tree_status "ok";
//! //   tree_note = output::tree_note_session(shot_session::idle_seconds())
//! //               or output::TREE_NOTE_ONE_RUN;
//! //   errors: tree_status "failed", tree_note = error message.
//! //   When the caller wants diffs:
//! //   result.tree_diff = tree_diff::diff_with_previous(udid, bundle, &out.root).
//!
//! if url.is_some() && xctestrun.is_none() { url_note = output::URL_NOTE_NO_RUNNER }
//! if xctestrun.is_some() && (wait_text.is_some() || url.is_some()) {
//!     read_tree(wait_text, url.is_some());
//!     result.apply(&settle::stable_screenshot(udid, &png, 5 s, 3, device_set, display, frame)?); // "stableScreen"
//! } else {
//!     if wait_text.is_some() && tree_status != "skipped" {
//!         tree_note += output::TREE_NOTE_WAIT_TEXT_NEEDS_TREE }
//!     result.apply(&settle::stable_screenshot(udid, &png, timeout, 3, device_set, display, frame)?);
//!     read_tree(None, false);
//! }
//! if frame { frame::add(&png, &device, display) }                    // "frame"
//! let size = shot_image::finish(&png, max_width, scale)?;          // "resize"
//! result.screenshot_{width,height,bytes} = size.{width,height,bytes};
//! result.set_pixels_per_point((size.width, size.height), root_size);
//! ```
//!
//! `--wait` parses with [`output::parse_wait`]; the default out folder is
//! [`output::default_out_dir`]. `bench --scenario shot` uses
//! [`shot_session::stop_and_wait`] between rows. Errors from this crate are
//! `FiosError::Internal` with the Swift message (Swift's `RunnerError` and
//! `ShotError`), or `CommandFailed` from a tool.
#![forbid(unsafe_code)]

pub mod dirs;
pub mod frame;
pub mod output;
pub mod png_io;
pub mod settle;
pub mod shot;
pub mod shot_image;
pub mod shot_pixels;
pub mod shot_runner;
pub mod shot_runner_templates;
pub mod shot_session;
pub mod shot_tree;
pub mod status_bar;
pub mod steps;
pub mod timed_process;
pub mod tree_diff;

pub use output::{ShotResult, SimulatorRef, Timing};
pub use settle::{SettleDetector, Stability};
pub use shot_pixels::ScreenPixels;
pub use shot_tree::AXNode;
pub use tree_diff::TreeDiff;
