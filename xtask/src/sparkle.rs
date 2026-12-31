//! Sparkle (<https://sparkle-project.org>), which updates the menu bar app.
//!
//! `bundle` puts a pinned Sparkle.framework in the app ([`add_to`]) and
//! `cargo xtask appcast` writes `dist/appcast.xml`, the signed entry for the
//! new release. It is attached to the GitHub release like the zip, and the
//! app reads it from `releases/latest/download/appcast.xml`, so the feed can
//! never name a release that is not out, or miss one that is.
//!
//! Updates are signed with an ed25519 key. The app holds the public half;
//! the private half is on the release Mac only.

use std::fs;
use std::path::{Path, PathBuf};

use crate::bundle::{self, mkdirs};
use crate::util::{self, Result, fail, usage};

const VERSION: &str = "2.11.2";
const SHA256: &str = "5bf1bedbee125ed4de7fa2499969976ba5bd8e2a5bd0c2e3a6ad8757178ac528";
const FEED: &str = "https://github.com/aaryanporwal/fast-ios/releases/latest/download/appcast.xml";
const PUBLIC_KEY: &str = "4tjBUsMZYPUK/oKtstYWsyqYur70AZnJxU87Ss9wqPE=";

/// The unpacked Sparkle release, downloaded once and checked by hash.
fn folder() -> Result<PathBuf> {
    let dir = util::root().join("target/sparkle").join(VERSION);
    if dir.join("Sparkle.framework").is_dir() {
        return Ok(dir);
    }
    let new = dir.with_extension("new");
    let _ = fs::remove_dir_all(&new);
    mkdirs(&new)?;
    let tar = new.join("sparkle.tar.xz");
    let url =
        format!("https://github.com/sparkle-project/Sparkle/releases/download/{VERSION}/Sparkle-{VERSION}.tar.xz");
    util::run(util::cmd("curl").args(["-fsSL", "--retry", "3", "-o"]).arg(&tar).arg(url))?;
    let sum = util::output(util::cmd("shasum").args(["-a", "256"]).arg(&tar))?;
    if sum.split_whitespace().next() != Some(SHA256) {
        return Err(fail(format!("Sparkle {VERSION} has another hash than xtask/src/sparkle.rs expects: {sum}")));
    }
    util::run(util::cmd("tar").arg("-xf").arg(&tar).arg("-C").arg(&new))?;
    let _ = fs::remove_file(&tar);
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&new, &dir).map_err(|e| fail(format!("cannot create {}: {e}", dir.display())))?;
    Ok(dir)
}

/// Puts the framework in `app`, without the parts only a build (headers) or a
/// sandboxed app (XPC services) needs.
pub fn add_to(app: &Path) -> Result {
    let sparkle = folder()?;
    let frameworks = app.join("Contents/Frameworks");
    mkdirs(&frameworks)?;
    let framework = framework(app);
    util::run(util::cmd("ditto").arg(sparkle.join("Sparkle.framework")).arg(&framework))?;
    for part in ["Headers", "PrivateHeaders", "Modules", "XPCServices"] {
        for path in [framework.join(part), framework.join("Versions/B").join(part)] {
            let gone = if path.is_symlink() { fs::remove_file(&path) } else { fs::remove_dir_all(&path) };
            gone.map_err(|e| fail(format!("cannot remove {}: {e}", path.display())))?;
        }
    }
    bundle::copy(&sparkle.join("LICENSE"), &app.join("Contents/Resources/SPARKLE_LICENSE"))
}

fn framework(app: &Path) -> PathBuf {
    app.join("Contents/Frameworks/Sparkle.framework")
}

/// What to sign before the app itself, inside out.
pub fn code_in(app: &Path) -> [PathBuf; 3] {
    let framework = framework(app);
    [framework.join("Versions/B/Autoupdate"), framework.join("Versions/B/Updater.app"), framework]
}

/// Sparkle's Info.plist keys. The app looks for updates itself, every few
/// minutes and whenever its panel opens, so Sparkle's own schedule and its questions about it are off.
pub fn plist_keys() -> String {
    format!(
        "\t<key>SUFeedURL</key><string>{FEED}</string>
	<key>SUPublicEDKey</key><string>{PUBLIC_KEY}</string>
	<key>SUEnableAutomaticChecks</key><false/>
	<key>SUAllowsAutomaticUpdates</key><false/>
"
    )
}

/// The private key: SPARKLE_KEY_FILE, else its place on the release Mac.
pub fn key_file() -> Option<PathBuf> {
    let path = match std::env::var_os("SPARKLE_KEY_FILE").filter(|v| !v.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".fast-ios-signing/sparkle-ed25519-key"),
    };
    path.is_file().then_some(path)
}

pub fn run(args: &[String]) -> Result {
    if let Some(other) = args.first() {
        return Err(usage(format!("appcast has no option `{other}`")));
    }
    util::require_macos("appcast")?;
    let version = util::workspace_version()?;
    let url = format!("https://github.com/aaryanporwal/fast-ios/releases/download/v{version}/fast-ios-{version}.zip");
    let out = util::root().join("dist/appcast.xml");
    let xml = appcast(&url)?;
    fs::write(&out, xml).map_err(|e| fail(format!("cannot write {}: {e}", out.display())))?;
    println!("{}", out.display());
    Ok(())
}

/// The feed for the bundled app, with its zip at `url`.
pub fn appcast(url: &str) -> Result<String> {
    let version = util::workspace_version()?;
    let zip = bundle::zip_path(&version);
    let plist = bundle::app_path().join("Contents/Info.plist");
    let read = |key: &str| util::output(util::cmd("plutil").args(["-extract", key, "raw", "-o", "-"]).arg(&plist));
    if read("CFBundleShortVersionString")? != version {
        return Err(fail("target/bundle/fast-ios.app is another version. Run `cargo xtask bundle` first."));
    }
    let key = key_file().ok_or_else(|| {
        fail("no Sparkle key: set SPARKLE_KEY_FILE, or put it at ~/.fast-ios-signing/sparkle-ed25519-key")
    })?;
    let sign = folder()?.join("bin/sign_update");
    let signature = util::output(util::cmd(sign).arg("--ed-key-file").arg(key).arg("-p").arg(&zip))?;
    let length = fs::metadata(&zip).map_err(|e| fail(format!("cannot read {}: {e}", zip.display())))?.len();
    let notes = util::output(util::cmd("bash").arg("scripts/release-notes.sh").arg(&version)).unwrap_or_default();
    Ok(feed(&version, &read("CFBundleVersion")?, url, &signature, length, &notes))
}

fn feed(version: &str, build: &str, url: &str, signature: &str, length: u64, notes: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>fast-ios</title>
    <item>
      <title>fast-ios {version}</title>
      <sparkle:version>{build}</sparkle:version>
      <sparkle:shortVersionString>{version}</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>15.0</sparkle:minimumSystemVersion>
      <description sparkle:format="markdown">{notes}</description>
      <enclosure url="{url}" type="application/octet-stream" length="{length}" sparkle:edSignature="{signature}"/>
    </item>
  </channel>
</rss>
"#,
        notes = escape(notes),
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_feed_names_the_release() {
        let f = feed("1.3.0", "202612310000", "https://x/a.zip", "c2ln", 42, "- `a` <b> & c");
        for want in [
            "<sparkle:version>202612310000</sparkle:version>",
            "<sparkle:shortVersionString>1.3.0</sparkle:shortVersionString>",
            r#"url="https://x/a.zip""#,
            r#"length="42" sparkle:edSignature="c2ln""#,
            "- `a` &lt;b&gt; &amp; c</description>",
        ] {
            assert!(f.contains(want), "missing {want} in\n{f}");
        }
    }
}
