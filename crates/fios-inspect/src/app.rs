//! Finding a built `.app` and reading what it declares and links (Swift's
//! `AppInspector`). Everything is read in-process: Info.plist with the plist
//! crate, linked frameworks and entitlements from the Mach-O files. No
//! `otool`, no `codesign`.

use std::collections::BTreeSet;
use std::path::Path;
#[cfg(feature = "host")]
use std::{path::PathBuf, time::SystemTime};

#[cfg(feature = "host")]
use fios_core::FiosError;
use fios_core::profile::AppFacts;
use plist::Value;

use crate::macho::BinaryInfo;

/// Folders whose contents are never searched for an app.
#[cfg(feature = "host")]
const SKIPPED: &[&str] = &["Index.noindex", "SourcePackages", "node_modules", "Pods"];

/// Directory extensions macOS treats as packages: never descended into.
#[cfg(feature = "host")]
const PACKAGES: &[&str] = &[
    "app",
    "appex",
    "framework",
    "bundle",
    "plugin",
    "kext",
    "xcodeproj",
    "xcworkspace",
    "xcarchive",
    "dSYM",
    "playground",
    "xcappdata",
];

#[cfg(feature = "host")]
fn absolute(path: &str) -> PathBuf {
    let expanded = fios_host::paths::expand_tilde(path);
    let full = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir().map(|d| d.join(&expanded)).unwrap_or(expanded)
    };
    fios_host::paths::standardize(&full)
}

fn extension(path: &Path) -> &str {
    path.extension().and_then(|e| e.to_str()).unwrap_or("")
}

/// Accepts a `.app`, or a folder to search (a DerivedData project folder,
/// `Build/Products`, or an Xcode project folder). In a folder it picks the
/// most recently built simulator `.app`, skipping index builds.
#[cfg(feature = "host")]
pub fn locate_app(path: &str) -> Result<PathBuf, FiosError> {
    let url = absolute(path);
    if !url.is_dir() {
        return Err(FiosError::app(format!(
            "{path} is not a .app or a folder. Pass the built .app, its DerivedData folder, or the project folder."
        )));
    }
    if extension(&url) == "app" {
        return Ok(url);
    }
    let mut best: Option<(PathBuf, SystemTime)> = None;
    let mut walker = walkdir::WalkDir::new(&url).min_depth(1).into_iter();
    while let Some(entry) = walker.next() {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy();
        if name.starts_with('.') {
            if entry.file_type().is_dir() {
                walker.skip_current_dir();
            }
            continue;
        }
        if !entry.file_type().is_dir() {
            continue;
        }
        if SKIPPED.contains(&name.as_ref()) {
            walker.skip_current_dir();
            continue;
        }
        let item = entry.path();
        let ext = extension(item);
        let is_package = PACKAGES.contains(&ext);
        if ext == "app"
            && item
                .parent()
                .and_then(|p| p.file_name())
                .is_some_and(|p| p.to_string_lossy().ends_with("-iphonesimulator"))
        {
            let date = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(_, d)| date > *d) {
                best = Some((item.to_path_buf(), date));
            }
        }
        if is_package {
            walker.skip_current_dir();
        }
    }
    best.map(|(p, _)| p).ok_or_else(|| {
        FiosError::app(format!(
            "No simulator .app (…-iphonesimulator/*.app) under {path}. Build for an iOS Simulator destination first (Expo: `npx expo run:ios`), or pass the .app itself."
        ))
    })
}

/// The files of one `.app`, by path inside it (`Info.plist`,
/// `Frameworks/Lib.framework/Lib`). A folder on disk for the command; files
/// a visitor dropped on the website for fios-wasm.
pub trait AppFiles {
    fn read(&self, path: &str) -> Option<Vec<u8>>;
    /// Names of the entries of `folder`, in any order; empty when it is missing.
    fn list(&self, folder: &str) -> Vec<String>;
    /// None when the file is missing or not Mach-O.
    fn binary(&self, path: &str) -> Option<BinaryInfo>;
}

/// A `.app` folder on disk.
#[cfg(feature = "host")]
struct DiskApp<'a>(&'a Path);

#[cfg(feature = "host")]
impl AppFiles for DiskApp<'_> {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.0.join(path)).ok()
    }

    fn list(&self, folder: &str) -> Vec<String> {
        let Ok(items) = std::fs::read_dir(self.0.join(folder)) else { return Vec::new() };
        items.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect()
    }

    fn binary(&self, path: &str) -> Option<BinaryInfo> {
        crate::macho::read_file(&self.0.join(path))
    }
}

/// Reads the app's Info.plist, its main binary's entitlements (code
/// signature and `__TEXT,__entitlements`), the system frameworks every
/// binary links, and its embedded extensions.
#[cfg(feature = "host")]
pub fn inspect(app: &Path) -> Result<AppFacts, FiosError> {
    inspect_files(&app.display().to_string(), &DiskApp(app))
        .ok_or_else(|| FiosError::app(format!("{} has no readable Info.plist.", app.display())))
}

/// [`inspect`] for the files of any `.app`; `app_path` names it. None when
/// it has no readable Info.plist.
pub fn inspect_files(app_path: &str, files: &impl AppFiles) -> Option<AppFacts> {
    let info = read_dict(files, "Info.plist")?;
    let background_modes = info
        .get("UIBackgroundModes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_string).map(String::from).collect())
        .unwrap_or_default();
    let executable = info.get("CFBundleExecutable").and_then(Value::as_string).map(String::from).unwrap_or_else(|| {
        Path::new(app_path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    });
    let main = files.binary(&executable);
    let mut frameworks = main.as_ref().map(BinaryInfo::system_frameworks).unwrap_or_default();
    for path in embedded_binaries(files, &executable) {
        frameworks.extend(files.binary(&path).map(|b| b.system_frameworks()).unwrap_or_default());
    }
    Some(AppFacts {
        app_path: app_path.to_string(),
        bundle_identifier: info.get("CFBundleIdentifier").and_then(Value::as_string).map(String::from),
        info_plist_keys: info.keys().cloned().collect(),
        background_modes,
        entitlements: main.as_ref().map(BinaryInfo::entitlement_keys).unwrap_or_default(),
        frameworks,
        extension_points: extension_points(files),
    })
}

fn read_dict(files: &impl AppFiles, path: &str) -> Option<plist::Dictionary> {
    plist::from_bytes::<Value>(&files.read(path)?).ok()?.into_dictionary()
}

/// `NSExtensionPointIdentifier` of each `PlugIns/*.appex`.
fn extension_points(files: &impl AppFiles) -> BTreeSet<String> {
    files
        .list("PlugIns")
        .iter()
        .filter(|name| extension(Path::new(name)) == "appex")
        .filter_map(|appex| {
            let info = read_dict(files, &format!("PlugIns/{appex}/Info.plist"))?;
            let ext = info.get("NSExtension")?.as_dictionary()?;
            ext.get("NSExtensionPointIdentifier")?.as_string().map(String::from)
        })
        .collect()
}

/// The binaries whose links count besides the main one: its `.debug.dylib`
/// (Xcode debug builds), and every embedded framework or dylib. They may not
/// all exist.
fn embedded_binaries(files: &impl AppFiles, executable: &str) -> Vec<String> {
    let mut list = vec![format!("{executable}.debug.dylib")];
    for name in files.list("Frameworks") {
        let item = Path::new(&name);
        match (extension(item), item.file_stem().and_then(|s| s.to_str())) {
            ("framework", Some(stem)) => list.push(format!("Frameworks/{name}/{stem}")),
            ("dylib", _) => list.push(format!("Frameworks/{name}")),
            _ => {}
        }
    }
    list
}

#[cfg(all(test, feature = "host"))]
mod tests {
    use super::*;
    use crate::macho::testbin::Builder;
    use fios_core::profile;
    use std::collections::BTreeMap;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures").join(name)
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let target = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &target);
            } else {
                std::fs::copy(e.path(), target).unwrap();
            }
        }
    }

    /// Info.plist keys, background modes and app extensions keep their services.
    #[test]
    fn sample_app_keeps_declared_services() {
        let facts = inspect(&fixture("Sample.app")).unwrap();
        assert_eq!(facts.bundle_identifier.as_deref(), Some("dev.fastios.sample"));
        assert_eq!(facts.extension_points, ["com.apple.widgetkit-extension".to_string()].into());
        let (p, matches) = profile::derive(&facts, &[], false, &BTreeMap::new());
        for label in ["com.apple.assetsd", "com.apple.contactsd", "com.apple.apsd", "com.apple.chronod"] {
            assert!(p.keep.contains_key(label), "{label} should be kept");
            assert!(!p.disable.iter().any(|l| l == label), "{label} must not be disabled");
        }
        assert!(p.keep["com.apple.assetsd"].iter().any(|r| r.contains("NSPhotoLibraryUsageDescription")));
        assert!(p.keep["com.apple.apsd"].iter().any(|r| r.contains("UIBackgroundModes remote-notification")));
        assert!(p.keep["com.apple.chronod"].iter().any(|r| r.contains("widgetkit-extension")));
        assert!(matches.iter().any(|r| r.trigger.to_string() == "Info.plist NSContactsUsageDescription"));
        assert!(p.disable.iter().any(|l| l == "com.apple.healthd"));
        assert_eq!(p.name, "auto: Sample.app");
    }

    /// An app that declares nothing disables the whole catalog.
    #[test]
    fn plain_app_disables_everything() {
        let facts = inspect(&fixture("Plain.app")).unwrap();
        let (p, matches) = profile::derive(&facts, &[], false, &BTreeMap::new());
        assert!(matches.is_empty());
        assert!(p.keep.is_empty());
        assert_eq!(p.disable.iter().cloned().collect::<BTreeSet<_>>(), *fios_core::catalog::slimmable());
    }

    /// Entitlements embedded in a simulator binary's __TEXT,__entitlements are read.
    #[test]
    fn entitlements_from_binary() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Plain.app");
        copy_dir(&fixture("Plain.app"), &app);
        let mut ent = plist::Dictionary::new();
        ent.insert("aps-environment".into(), Value::String("development".into()));
        ent.insert("com.apple.developer.healthkit".into(), Value::Boolean(true));
        let mut xml = Vec::new();
        Value::Dictionary(ent).to_writer_xml(&mut xml).unwrap();
        std::fs::write(app.join("Plain"), Builder::default().section(&xml).build()).unwrap();
        let facts = inspect(&app).unwrap();
        assert!(facts.entitlements.contains("aps-environment"));
        assert!(facts.entitlements.contains("com.apple.developer.healthkit"));
        let (p, _) = profile::derive(&facts, &[], false, &BTreeMap::new());
        assert!(p.keep["com.apple.apsd"].iter().any(|r| r.contains("entitlement aps-environment")));
        assert!(p.keep.contains_key("com.apple.healthd"));
    }

    #[test]
    fn frameworks_from_every_binary() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Plain.app");
        copy_dir(&fixture("Plain.app"), &app);
        std::fs::write(
            app.join("Plain.debug.dylib"),
            Builder::default()
                .dylib("/System/Library/Frameworks/StoreKit.framework/StoreKit")
                .dylib("/System/Library/PrivateFrameworks/Something.framework/Something")
                .build(),
        )
        .unwrap();
        let fw = app.join("Frameworks/Lib.framework");
        std::fs::create_dir_all(&fw).unwrap();
        std::fs::write(
            fw.join("Lib"),
            Builder::default().dylib("/System/Library/Frameworks/PhotosUI.framework/PhotosUI").build(),
        )
        .unwrap();
        let facts = inspect(&app).unwrap();
        assert_eq!(facts.frameworks, ["PhotosUI", "StoreKit"].map(String::from).into());
    }

    #[test]
    fn missing_info_plist_is_an_app_error() {
        let dir = tempfile::tempdir().unwrap();
        let e = inspect(dir.path()).unwrap_err();
        assert_eq!(e.code(), "app");
        assert!(e.to_string().ends_with("has no readable Info.plist."));
    }

    #[test]
    fn locate_picks_the_newest_simulator_app() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let old = root.join("Build/Products/Debug-iphonesimulator/Old.app");
        let device = root.join("Build/Products/Debug-iphoneos/Device.app");
        let index = root.join("Index.noindex/Build/Products/Debug-iphonesimulator/Index.app");
        for p in [&old, &device, &index] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        let new = root.join("Build/Products/Release-iphonesimulator/New.app");
        std::fs::create_dir_all(new.join("Inner-iphonesimulator/Nested.app")).unwrap();
        // Make the nested app older than New.app's own modification.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(new.join("Info.plist"), b"x").unwrap();
        assert_eq!(locate_app(root.to_str().unwrap()).unwrap(), new);
        assert_eq!(locate_app(old.to_str().unwrap()).unwrap(), old);

        let e = locate_app(root.join("missing").to_str().unwrap()).unwrap_err();
        assert_eq!(e.code(), "app");
        assert!(e.to_string().ends_with(
            "is not a .app or a folder. Pass the built .app, its DerivedData folder, or the project folder."
        ));
        let empty = tempfile::tempdir().unwrap();
        let e = locate_app(empty.path().to_str().unwrap()).unwrap_err();
        assert!(e.to_string().starts_with("No simulator .app (…-iphonesimulator/*.app) under "));
    }
}
