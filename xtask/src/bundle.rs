//! `cargo xtask bundle`: fast-ios.app and dist/fast-ios-<version>.zip.
//!
//! The app is the menu bar app (Contents/MacOS/FastIOSBar) with the
//! `fast-ios` command line tool next to it (Contents/MacOS/fast-ios), the
//! layout packaging/install.sh expects. The Homebrew formula
//! (packaging/homebrew/fast-ios.rb) builds the same app on the user's Mac.
//!
//! Without SIGN_IDENTITY the app is signed ad hoc ("-"), which runs on this
//! Mac; a downloaded copy is blocked by Gatekeeper until it is signed with a
//! Developer ID and notarized.

use std::fs;
use std::path::{Path, PathBuf};

use crate::sparkle;
use crate::util::{self, Result, fail, usage};

pub const APP_NAME: &str = "fast-ios.app";
pub const BUNDLE_ID: &str = "dev.fast-ios.app";

/// Where the bundled app goes.
pub fn app_path() -> PathBuf {
    util::root().join("target/bundle").join(APP_NAME)
}

pub fn zip_path(version: &str) -> PathBuf {
    util::root().join("dist").join(format!("fast-ios-{version}.zip"))
}

/// What goes in Contents/Resources (the formula copies the same list).
const RESOURCES: [&str; 6] = [
    "packaging/app/AppIcon.icns",
    "packaging/app/MenuBarIcon.png",
    "packaging/app/MenuBarIcon@2x.png",
    "THIRD_PARTY_NOTICES.md",
    "THIRD_PARTY_SIMSLIM_LICENSE",
    "LICENSE",
];

const TARGETS: [(&str, &str); 2] = [("arm64", "aarch64-apple-darwin"), ("x86_64", "x86_64-apple-darwin")];

/// The Rust targets for an `--arch` value (or the ARCHS variable the old
/// script took, such as "arm64 x86_64").
fn targets_for(arch: &str) -> std::result::Result<Vec<&'static str>, String> {
    let mut out = Vec::new();
    for word in arch.split([' ', ',']).filter(|w| !w.is_empty()) {
        let wanted: Vec<&str> = match word {
            "universal" => TARGETS.iter().map(|t| t.1).collect(),
            "native" => vec![if cfg!(target_arch = "x86_64") { TARGETS[1].1 } else { TARGETS[0].1 }],
            other => match TARGETS
                .iter()
                .find(|(name, triple)| *name == other || *triple == other || other == "aarch64" && *name == "arm64")
            {
                Some((_, triple)) => vec![*triple],
                None => return Err(format!("unknown architecture `{other}` (universal, arm64, x86_64 or native)")),
            },
        };
        for t in wanted {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    if out.is_empty() { Err("no architecture given".into()) } else { Ok(out) }
}

pub fn run(args: &[String]) -> Result {
    let mut arch = std::env::var("ARCHS").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "universal".into());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--arch" => arch = it.next().ok_or_else(|| usage("--arch needs a value"))?.clone(),
            other => return Err(usage(format!("bundle has no option `{other}`"))),
        }
    }
    let targets = targets_for(&arch).map_err(usage)?;
    util::require_macos("bundle")?;
    bundle(&targets)
}

fn bundle(targets: &[&str]) -> Result {
    let version = util::workspace_version()?;
    let build = util::build_number();
    let identity = util::sign_identity();
    let notary = util::notary_args();
    if notary.is_some() && identity == "-" {
        return Err(fail("notarization needs a Developer ID: set SIGN_IDENTITY as well"));
    }
    let root = util::root();

    // One cargo run per target builds both products; no tests are built.
    for target in targets {
        util::run(
            util::cmd("cargo")
                .args(["build", "--release", "--locked", "-p", "fios-cli", "-p", "fios-bar", "--target", target])
                .env("FASTIOS_BUILD", &build),
        )
        .map_err(|e| fail(format!("{}\n(is the target installed? rustup target add {target})", e.message)))?;
    }

    let app = app_path();
    if app.exists() {
        fs::remove_dir_all(&app).map_err(|e| fail(format!("cannot remove {}: {e}", app.display())))?;
    }
    let macos = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    mkdirs(&macos)?;
    mkdirs(&resources)?;

    for (bin, dest) in [("FastIOSBar", "FastIOSBar"), ("fast-ios", "fast-ios")] {
        let inputs: Vec<PathBuf> =
            targets.iter().map(|t| root.join("target").join(t).join("release").join(bin)).collect();
        let out = macos.join(dest);
        if inputs.len() == 1 {
            copy(&inputs[0], &out)?;
        } else {
            util::run(util::cmd("lipo").arg("-create").arg("-output").arg(&out).args(&inputs))?;
        }
    }
    for f in RESOURCES {
        let src = root.join(f);
        let name = src.file_name().map(PathBuf::from).unwrap_or_default();
        copy(&src, &resources.join(name))?;
    }
    // Homebrew's copy is built by its formula, without Sparkle: brew updates it.
    sparkle::add_to(&app)?;
    let plist = info_plist(&version, &build).replace("</dict>\n", &format!("{}</dict>\n", sparkle::plist_keys()));
    write(&app.join("Contents/Info.plist"), &plist)?;

    sign(&app, &identity)?;

    let zip = zip_path(&version);
    if let Some(creds) = notary {
        // notarytool takes a zip; the ticket is then stapled to the app and
        // the final zip made again, so it carries the ticket.
        make_zip(&app, &zip)?;
        util::notarize(&zip, &creds)?;
        util::run(util::cmd("xcrun").args(["stapler", "staple"]).arg(&app))?;
    }
    make_zip(&app, &zip)?;
    util::run(util::cmd("shasum").args(["-a", "256"]).arg(&zip))?;
    println!("{} ({version}, build {build}, signed with: {identity})", app.display());
    println!("{}", zip.display());
    Ok(())
}

/// Inside out: Sparkle and the tool, then the app. A Developer ID build needs the
/// hardened runtime and a secure timestamp for notarization.
pub fn sign(app: &Path, identity: &str) -> Result {
    let codesign = |target: &Path| {
        let mut c = util::cmd("codesign");
        c.arg("--force");
        if identity != "-" {
            c.args(["--options", "runtime", "--timestamp"]);
        }
        c.args(["--sign", identity]).arg(target);
        util::run(&mut c)
    };
    for part in sparkle::code_in(app) {
        codesign(&part)?;
    }
    codesign(&app.join("Contents/MacOS/fast-ios"))?;
    codesign(app)?;
    util::run(util::cmd("codesign").args(["--verify", "--deep", "--strict"]).arg(app))
}

/// The zip packaging/install.sh downloads: fast-ios.app at its top level.
pub fn make_zip(app: &Path, zip: &Path) -> Result {
    if let Some(dir) = zip.parent() {
        mkdirs(dir)?;
    }
    if zip.exists() {
        fs::remove_file(zip).map_err(|e| fail(format!("cannot remove {}: {e}", zip.display())))?;
    }
    util::run(util::cmd("ditto").args(["-c", "-k", "--sequesterRsrc", "--keepParent"]).arg(app).arg(zip))
}

pub fn info_plist(version: &str, build: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key><string>en</string>
	<key>CFBundleDisplayName</key><string>fast-ios</string>
	<key>CFBundleExecutable</key><string>FastIOSBar</string>
	<key>CFBundleIconFile</key><string>AppIcon</string>
	<key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
	<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
	<key>CFBundleName</key><string>fast-ios</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>{version}</string>
	<key>CFBundleVersion</key><string>{build}</string>
	<key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
	<key>LSMinimumSystemVersion</key><string>15.0</string>
	<key>LSUIElement</key><true/>
	<key>NSHumanReadableCopyright</key><string>Copyright Aaryan Porwal. PolyForm Noncommercial 1.0.0. Tiger from page-mascot by Kamran Ahmed (MIT).</string>
</dict>
</plist>
"#
    )
}

pub fn mkdirs(p: &Path) -> Result {
    fs::create_dir_all(p).map_err(|e| fail(format!("cannot create {}: {e}", p.display())))
}

pub fn copy(from: &Path, to: &Path) -> Result {
    fs::copy(from, to).map(|_| ()).map_err(|e| fail(format!("cannot copy {} to {}: {e}", from.display(), to.display())))
}

fn write(p: &Path, text: &str) -> Result {
    fs::write(p, text).map_err(|e| fail(format!("cannot write {}: {e}", p.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn architectures() {
        assert_eq!(targets_for("universal").unwrap(), ["aarch64-apple-darwin", "x86_64-apple-darwin"]);
        assert_eq!(targets_for("arm64").unwrap(), ["aarch64-apple-darwin"]);
        assert_eq!(targets_for("arm64 x86_64").unwrap(), ["aarch64-apple-darwin", "x86_64-apple-darwin"]);
        assert_eq!(targets_for("x86_64-apple-darwin").unwrap(), ["x86_64-apple-darwin"]);
        assert_eq!(targets_for("native").unwrap().len(), 1);
        assert!(targets_for("ppc").is_err());
        assert!(targets_for(" ").is_err());
    }

    #[test]
    fn info_plist_keeps_the_swift_keys() {
        let p = info_plist("1.0.0", "202612030000");
        for want in [
            "<key>CFBundleExecutable</key><string>FastIOSBar</string>",
            "<key>CFBundleIdentifier</key><string>dev.fast-ios.app</string>",
            "<key>CFBundleShortVersionString</key><string>1.0.0</string>",
            "<key>CFBundleVersion</key><string>202612030000</string>",
            "<key>LSUIElement</key><true/>",
            "<key>LSMinimumSystemVersion</key><string>15.0</string>",
        ] {
            assert!(p.contains(want), "missing {want}");
        }
    }

    /// The Homebrew formula builds the app itself; its Info.plist and
    /// resources must stay those of `bundle`.
    #[test]
    fn homebrew_formula_makes_the_same_app() {
        let formula = fs::read_to_string(util::root().join("packaging/homebrew/fast-ios.rb")).unwrap();
        for line in info_plist("#{version}", "#{version}").lines().filter(|l| l.starts_with("\t<key>")) {
            assert!(formula.contains(line.trim()), "the formula's Info.plist lacks {}", line.trim());
        }
        for f in RESOURCES {
            assert!(formula.contains(f), "the formula does not copy {f}");
        }
        for want in ["fast-ios.app/Contents", "MacOS/FastIOSBar", "MacOS/fast-ios"] {
            assert!(formula.contains(want), "the formula lacks {want}");
        }
    }
}
