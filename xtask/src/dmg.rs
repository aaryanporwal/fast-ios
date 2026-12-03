//! `cargo xtask dmg`: dist/fast-ios-<version>.dmg, the app and an
//! Applications link on a drag-to-install background.
//!
//! The background (packaging/dmg/background.tiff) is committed. The window
//! layout (icon places, background, size) is a `.DS_Store` at the volume
//! root. When packaging/dmg/DS_Store is committed, it is copied in as is.
//! Until then, scripts/write-ds-store.swift writes one at build time when
//! `swift` is on PATH; `--save-ds-store` keeps that file in
//! packaging/dmg/DS_Store so it can be committed and the Swift script
//! removed.

use std::fs;
use std::path::{Path, PathBuf};

use crate::bundle::{self, APP_NAME};
use crate::util::{self, Result, fail, usage};

const VOLUME: &str = "fast-ios";
const DS_STORE: &str = "packaging/dmg/DS_Store";
const WRITE_DS_STORE: &str = "scripts/write-ds-store.swift";

pub fn run(args: &[String]) -> Result {
    let (mut build, mut save) = (false, false);
    for a in args {
        match a.as_str() {
            "--build" => build = true,
            "--save-ds-store" => save = true,
            other => return Err(usage(format!("dmg has no option `{other}`"))),
        }
    }
    util::require_macos("dmg")?;
    if build {
        bundle::run(&[])?;
    }
    dmg(save)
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

fn dmg(save_ds_store: bool) -> Result {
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
    bundle::mkdirs(&stage.join(".background"))?;
    util::run(util::cmd("ditto").arg(&app).arg(stage.join(APP_NAME)))?;
    std::os::unix::fs::symlink("/Applications", stage.join("Applications"))
        .map_err(|e| fail(format!("cannot link Applications: {e}")))?;
    bundle::copy(&root.join("packaging/dmg/background.tiff"), &stage.join(".background/background.tiff"))?;

    let rw = work.join("rw.dmg");
    let mount = mount_point();
    let _ = util::cmd("hdiutil").args(["detach", "-quiet", &mount]).status();
    util::run(
        util::cmd("hdiutil")
            .args(["create", "-quiet", "-volname", VOLUME, "-srcfolder"])
            .arg(&stage)
            .args(["-fs", "HFS+", "-format", "UDRW", "-ov"])
            .arg(&rw),
    )?;
    util::run(util::cmd("hdiutil").args(["attach", "-quiet", "-noautoopen"]).arg(&rw))?;

    layout(Path::new(&mount), save_ds_store)?;
    util::run(&mut util::cmd("sync"))?;
    let _ = util::cmd("chflags").args(["hidden", &format!("{mount}/.background")]).status();
    util::run(util::cmd("hdiutil").args(["detach", "-quiet", &mount]))?;

    if dmg.exists() {
        fs::remove_file(&dmg).map_err(|e| fail(format!("cannot remove {}: {e}", dmg.display())))?;
    }
    util::run(
        util::cmd("hdiutil")
            .args(["convert", "-quiet"])
            .arg(&rw)
            .args(["-format", "UDZO", "-imagekey", "zlib-level=9", "-o"])
            .arg(&dmg),
    )?;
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

/// Writes the window layout into the mounted read-write volume.
fn layout(mount: &Path, save: bool) -> Result {
    let root = util::root();
    let committed = root.join(DS_STORE);
    let target = mount.join(".DS_Store");
    if committed.is_file() {
        println!("dmg: window layout from {DS_STORE}");
        bundle::copy(&committed, &target)?;
    } else if util::have("swift") && root.join(WRITE_DS_STORE).is_file() {
        println!("dmg: no {DS_STORE} yet; writing the window layout with {WRITE_DS_STORE}");
        util::run(util::cmd("swift").arg(WRITE_DS_STORE).arg(mount))?;
    } else {
        println!("dmg: warning: no {DS_STORE} and no swift; the DMG opens without its window layout");
        return Ok(());
    }
    if save {
        bundle::copy(&target, &committed)?;
        println!("dmg: saved the window layout to {DS_STORE}; commit it");
    }
    Ok(())
}
