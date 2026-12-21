//! `cargo xtask dmg`: dist/fast-ios-<version>.dmg, the "Ready, aim,
//! install!" window: the app in a slingshot, aimed at a crate that is an
//! alias to /Applications.
//!
//! The art is committed in packaging/dmg (drawn by art/draw_scene.py);
//! tiffutil merges the 1x and 2x backgrounds into one HiDPI TIFF. The window
//! layout (icon places, background, size) is a `.DS_Store` at the volume
//! root, committed as packaging/dmg/DS_Store (made by make_layout.sh) and
//! copied in as is. FASTIOS_DMG_PLAIN_APPLICATIONS=1 ships a plain
//! /Applications symlink instead of the crate alias.

use std::fs;
use std::path::{Path, PathBuf};

use crate::bundle::{self, APP_NAME};
use crate::util::{self, Result, fail, usage};

const VOLUME: &str = "fast-ios";
const DS_STORE: &str = "packaging/dmg/DS_Store";
const ART: &str = "packaging/dmg";
/// Where layout.py (dmgbuild) puts the background; the DS_Store points here.
const BACKGROUND: &str = ".background.tiff";

pub fn run(args: &[String]) -> Result {
    let mut build = false;
    for a in args {
        match a.as_str() {
            "--build" => build = true,
            other => return Err(usage(format!("dmg has no option `{other}`"))),
        }
    }
    util::require_macos("dmg")?;
    if build {
        bundle::run(&[])?;
    }
    dmg()
}

/// Detaches the volume and removes the work folder, however the task ends.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = util::cmd("hdiutil").args(["detach", "-quiet", &mount_point()]).status();
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mount_point() -> String {
    format!("/Volumes/{VOLUME}")
}

fn dmg() -> Result {
    let root = util::root();
    let app = bundle::app_path();
    if !app.is_dir() {
        return Err(fail(format!("no {}. Run `cargo xtask bundle` first, or pass --build.", app.display())));
    }
    let version = util::workspace_version()?;
    let dist = root.join("dist");
    bundle::mkdirs(&dist)?;
    let dmg = dist.join(format!("fast-ios-{version}.dmg"));

    let work = std::env::temp_dir().join(format!("fast-ios-dmg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    let _cleanup = Cleanup(work.clone());
    let stage = work.join("stage");
    bundle::mkdirs(&stage)?;
    util::run(util::cmd("ditto").arg(&app).arg(stage.join(APP_NAME)))?;
    let crate_alias = std::env::var("FASTIOS_DMG_PLAIN_APPLICATIONS").map_or(true, |v| v.is_empty() || v == "0");
    if !crate_alias {
        std::os::unix::fs::symlink("/Applications", stage.join("Applications"))
            .map_err(|e| fail(format!("cannot link Applications: {e}")))?;
    }
    let art = root.join(ART);
    util::run(
        util::cmd("tiffutil")
            .arg("-cathidpicheck")
            .arg(art.join("background.png"))
            .arg(art.join("background@2x.png"))
            .arg("-out")
            .arg(stage.join(BACKGROUND)),
    )?;

    // Room for the app plus the alias and its icon, added after mounting.
    let staged_kb: u64 = util::output(util::cmd("du").args(["-sk"]).arg(&stage))?
        .split_whitespace()
        .next()
        .and_then(|k| k.parse().ok())
        .ok_or_else(|| fail("cannot size the staged DMG contents"))?;
    let size = format!("{}k", staged_kb + 32 * 1024);
    let rw = work.join("rw.dmg");
    let mount = mount_point();
    let _ = util::cmd("hdiutil").args(["detach", "-quiet", &mount]).status();
    util::run(
        util::cmd("hdiutil")
            .args(["create", "-quiet", "-volname", VOLUME, "-size", &size, "-srcfolder"])
            .arg(&stage)
            .args(["-fs", "HFS+", "-format", "UDRW", "-ov"])
            .arg(&rw),
    )?;
    util::run(util::cmd("hdiutil").args(["attach", "-quiet", "-noautoopen"]).arg(&rw))?;

    if crate_alias {
        applications_alias(Path::new(&mount))?;
    }
    layout(Path::new(&mount))?;
    util::run(&mut util::cmd("sync"))?;
    let _ = util::cmd("chflags").args(["hidden", &format!("{mount}/{BACKGROUND}")]).status();
    util::run(util::cmd("hdiutil").args(["detach", "-quiet", &mount]))?;

    if dmg.exists() {
        fs::remove_file(&dmg).map_err(|e| fail(format!("cannot remove {}: {e}", dmg.display())))?;
    }
    util::run(util::cmd("hdiutil").args(["convert", "-quiet"]).arg(&rw).args(["-format", "ULFO", "-o"]).arg(&dmg))?;
    let identity = util::sign_identity();
    if identity != "-" {
        util::run(util::cmd("codesign").args(["--force", "--timestamp", "--sign", &identity]).arg(&dmg))?;
        if let Some(creds) = util::notary_args() {
            util::notarize(&dmg, &creds)?;
            util::run(util::cmd("xcrun").args(["stapler", "staple"]).arg(&dmg))?;
        }
    }
    // The zip for the release is made by `bundle`; make it here too when it
    // is missing, so `dmg` alone still leaves both assets.
    let zip = bundle::zip_path(&version);
    if !zip.exists() {
        bundle::make_zip(&app, &zip)?;
    }
    util::run(util::cmd("shasum").args(["-a", "256"]).arg(&dmg).arg(&zip))
}

/// Puts the crate: a Finder alias to /Applications with the crate icon.
/// Made in the mounted volume, since the icon lives in extended attributes.
fn applications_alias(mount: &Path) -> Result {
    let art = util::root().join(ART);
    util::run(
        util::cmd("xcrun")
            .args(["swift", "-suppress-warnings"])
            .arg(art.join("applications_alias.swift"))
            .arg(mount.join("Applications"))
            .arg(art.join("applications.icns")),
    )
}

/// Copies the committed window layout into the mounted read-write volume.
fn layout(mount: &Path) -> Result {
    let committed = util::root().join(DS_STORE);
    if !committed.is_file() {
        return Err(fail(format!("no {DS_STORE}; the DMG window layout is missing")));
    }
    println!("dmg: window layout from {DS_STORE}");
    bundle::copy(&committed, &mount.join(".DS_Store"))
}
