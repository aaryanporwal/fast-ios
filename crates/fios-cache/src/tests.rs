//! The app cache: fingerprint rules, the never-reuse checks, eviction and
//! single flight (Swift's AppCacheTests). Every test uses a private cache
//! folder and throwaway git repositories; nothing touches ~/Library/Caches.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use fios_core::FiosError;
use fios_host::shell::{Cmd, run};
use fios_inspect::fingerprint::{self, AppFingerprint, FingerprintDiff, FingerprintError, FingerprintOptions, Kind};

use crate::apps::apps;
use crate::build::{self, AppCacheRequest, ObtainOutcome, ObtainRequest};
use crate::store;
use crate::{AppsInput, CacheInput};

// MARK: Helpers

static TEMP: OnceLock<tempfile::TempDir> = OnceLock::new();
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn temp_root() -> PathBuf {
    std::fs::canonicalize(TEMP.get_or_init(|| tempfile::tempdir().unwrap()).path()).unwrap()
}

fn temp(name: &str) -> PathBuf {
    let dir = temp_root().join(format!("{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A fresh, empty cache folder; held for the whole test.
async fn fresh_cache() -> tokio::sync::MutexGuard<'static, ()> {
    let g = SERIAL.lock().await;
    let dir = temp_root().join("cache");
    let _ = std::fs::remove_dir_all(&dir);
    crate::override_cache_dir(Some(dir.clone()));
    assert!(crate::folder().starts_with(&dir), "tests must never touch the real app cache");
    g
}

async fn git(dir: &Path, args: &[&str]) -> String {
    let mut all = vec!["-C", dir.to_str().unwrap(), "-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    all.extend(["-c", "commit.gpgsign=false"]);
    all.extend(args);
    run(Cmd::new("/usr/bin/git").args(all).timeout(Duration::from_secs(30))).await.unwrap().text()
}

fn write(dir: &Path, path: &str, text: &str) {
    let url = dir.join(path);
    std::fs::create_dir_all(url.parent().unwrap()).unwrap();
    std::fs::write(url, text).unwrap();
}

/// A git repository with an Xcode-style project, committed.
async fn repo(files: &[(&str, &str)]) -> PathBuf {
    let dir = temp("repo");
    git(&dir, &["init", "-q"]).await;
    let mut all: BTreeMap<&str, &str> = [
        ("App.xcodeproj/project.pbxproj", "// project"),
        ("Sources/App.swift", "print(1)\n"),
        (".gitignore", "build/\n.env\n"),
    ]
    .into_iter()
    .collect();
    all.extend(files.iter().copied());
    for (p, t) in all {
        write(&dir, p, t);
    }
    git(&dir, &["add", "-A"]).await;
    git(&dir, &["commit", "-qm", "init"]).await;
    dir
}

async fn fp_with(dir: &Path, configuration: &str, variant: Option<&str>) -> Result<AppFingerprint, FingerprintError> {
    let o = FingerprintOptions {
        configuration: configuration.into(),
        variant: variant.map(String::from),
        ..Default::default()
    };
    fingerprint::compute(dir.to_str().unwrap(), &o).await
}

async fn fp(dir: &Path) -> AppFingerprint {
    fp_with(dir, "Debug", None).await.unwrap()
}

struct FakeApp<'a> {
    folder: &'a str,
    name: &'a str,
    bundle_id: Option<&'a str>,
    platform: &'a str,
    arch: &'a str,
    js_bundle: bool,
}

impl Default for FakeApp<'_> {
    fn default() -> Self {
        Self {
            folder: "Build/Products/Debug-iphonesimulator",
            name: "App",
            bundle_id: Some("dev.example.app"),
            platform: "iPhoneSimulator",
            arch: fingerprint::host_arch(),
            js_bundle: false,
        }
    }
}

/// A minimal simulator .app: Info.plist and a 32-byte Mach-O header for
/// `arch`.
fn fake_app(dir: &Path, o: FakeApp<'_>) -> PathBuf {
    let app = dir.join(o.folder).join(format!("{}.app", o.name));
    std::fs::create_dir_all(&app).unwrap();
    let mut plist = plist::Dictionary::new();
    plist.insert("CFBundleExecutable".into(), o.name.into());
    plist.insert("CFBundleSupportedPlatforms".into(), plist::Value::Array(vec![o.platform.into()]));
    if let Some(b) = o.bundle_id {
        plist.insert("CFBundleIdentifier".into(), b.into());
    }
    plist::Value::Dictionary(plist).to_file_xml(app.join("Info.plist")).unwrap();
    let cpu: u8 = if o.arch == "x86_64" { 0x07 } else { 0x0c };
    let mut header = vec![0xcf, 0xfa, 0xed, 0xfe, cpu, 0, 0, 0x01, 0, 0, 0, 0, 0x02, 0, 0, 0];
    header.extend([0u8; 16]);
    std::fs::write(app.join(o.name), header).unwrap();
    if o.js_bundle {
        std::fs::write(app.join("main.jsbundle"), "js").unwrap();
    }
    app
}

fn test_fp(tag: &str) -> AppFingerprint {
    AppFingerprint::new(Kind::Files, [("file:x".to_string(), tag.to_string())].into(), "p".into(), "Debug".into())
}

fn unique_fp() -> AppFingerprint {
    test_fp(&uuid::Uuid::new_v4().to_string())
}

type Lines = Arc<Mutex<Vec<String>>>;

fn collect() -> (Lines, impl Fn(&str) + Send + Sync + 'static) {
    let lines: Lines = Arc::default();
    let l = lines.clone();
    (lines, move |s: &str| l.lock().unwrap().push(s.to_string()))
}

type BuildFuture = std::pin::Pin<Box<dyn Future<Output = Result<(PathBuf, f64), FiosError>> + Send>>;

/// A builder that counts its calls, sleeps, and returns a fake app.
fn counting_builder(
    calls: Arc<AtomicUsize>,
    delay: Duration,
    fail: bool,
) -> impl FnOnce() -> BuildFuture + Send + 'static {
    let app = fake_app(&temp("b"), FakeApp::default());
    move || {
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(delay).await;
            if fail {
                return Err(FiosError::internal("fake build failed"));
            }
            Ok((app, 1.5))
        })
    }
}

fn quick(command: &str) -> ObtainRequest {
    let mut r = ObtainRequest::new("p", command);
    r.poll = 0.05;
    r
}

// MARK: Fingerprint rules (files kind)

#[tokio::test]
async fn two_clones_at_the_same_commit_have_the_same_fingerprint_and_project_id() {
    let a = repo(&[]).await;
    let b = temp("clone").join("b");
    git(&a, &["clone", "-q", a.to_str().unwrap(), b.to_str().unwrap()]).await;
    let (fa, fb) = (fp(&a).await, fp(&b).await);
    assert_eq!(fa.kind, Kind::Files);
    assert_eq!(fa.hash, fb.hash);
    assert_eq!(fa.project_id, fb.project_id);
}

#[tokio::test]
async fn a_dirty_file_with_the_committed_content_keeps_the_fingerprint() {
    let a = repo(&[]).await;
    let base = fp(&a).await;
    write(&a, "Sources/App.swift", "print(1)\n");
    assert_eq!(fp(&a).await.hash, base.hash);
    write(&a, "Sources/App.swift", "print(2)\n");
    let changed = fp(&a).await;
    assert_ne!(changed.hash, base.hash);
    let d = FingerprintDiff::new(&base.inputs, &changed.inputs);
    assert_eq!(d.changed, ["file:Sources/App.swift"]);
    assert!(d.added.is_empty() && d.removed.is_empty());
}

#[tokio::test]
async fn untracked_files_count_ignored_files_do_not_ignored_env_files_do() {
    let a = repo(&[]).await;
    let base = fp(&a).await;
    write(&a, "build/out.o", "binary");
    assert_eq!(fp(&a).await.hash, base.hash, "build/ is ignored");
    write(&a, "Sources/New.swift", "let x = 1\n");
    let with_new = fp(&a).await;
    assert_eq!(FingerprintDiff::new(&base.inputs, &with_new.inputs).added, ["file:Sources/New.swift"]);
    std::fs::remove_file(a.join("Sources/New.swift")).unwrap();
    write(&a, ".env", "API=1\n");
    let env1 = fp(&a).await;
    assert_ne!(env1.hash, base.hash, ".env is read by builds even when git ignores it");
    write(&a, ".env", "API=2\n");
    assert_ne!(fp(&a).await.hash, env1.hash);
}

#[tokio::test]
async fn a_renamed_file_changes_the_fingerprint_by_its_new_path() {
    let a = repo(&[]).await;
    let base = fp(&a).await;
    git(&a, &["mv", "Sources/App.swift", "Sources/Main.swift"]).await;
    let d = FingerprintDiff::new(&base.inputs, &fp(&a).await.inputs);
    assert_eq!(d.added, ["file:Sources/Main.swift"]);
    assert_eq!(d.removed, ["file:Sources/App.swift"]);
}

#[tokio::test]
async fn configuration_variant_and_the_executable_bit_change_the_fingerprint() {
    use std::os::unix::fs::PermissionsExt;
    let a = repo(&[("run.sh", "echo hi\n")]).await;
    let debug = fp(&a).await;
    assert_ne!(fp_with(&a, "Release", None).await.unwrap().hash, debug.hash);
    assert_ne!(fp_with(&a, "Debug", Some("staging")).await.unwrap().hash, debug.hash);
    assert!(debug.inputs.contains_key("xcode"));
    assert_eq!(debug.inputs["arch"], fingerprint::host_arch());
    std::fs::set_permissions(a.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_ne!(fp(&a).await.hash, debug.hash);
}

#[tokio::test]
async fn outside_git_every_file_counts_build_output_and_dependencies_do_not() {
    let dir = temp("nogit");
    write(&dir, "App.xcodeproj/project.pbxproj", "// p");
    write(&dir, "Sources/A.swift", "1");
    let base = fp(&dir).await;
    assert_eq!(base.project_id, format!("folder:{}", dir.file_name().unwrap().to_string_lossy()));
    write(&dir, "build/x.o", "x");
    write(&dir, "node_modules/p/index.js", "x");
    write(&dir, "App.xcodeproj/xcuserdata/me.xcuserdatad/x.plist", "x");
    assert_eq!(fp(&dir).await.hash, base.hash);
    write(&dir, "Sources/A.swift", "2");
    assert_ne!(fp(&dir).await.hash, base.hash);
}

#[tokio::test]
async fn unpinned_dependencies_are_never_cached() {
    let pods = repo(&[("ios/Podfile", "pod 'X'")]).await;
    assert!(matches!(fp_with(&pods, "Debug", None).await, Err(FingerprintError::NotCacheable(_))));
    write(&pods, "ios/Podfile.lock", "PODS: []");
    fp(&pods).await;

    let spm = repo(&[("App.xcodeproj/project.pbxproj", "/* XCRemoteSwiftPackageReference \"Lib\" */")]).await;
    assert!(matches!(fp_with(&spm, "Debug", None).await, Err(FingerprintError::NotCacheable(_))));
    write(&spm, "App.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved", "{}");
    fp(&spm).await;
}

// MARK: Expo kind

/// node on PATH (a file lookup, no process). Without it the Expo tests are
/// skipped: they need node, never the network.
fn has_node() -> bool {
    std::env::var("PATH").unwrap_or_default().split(':').any(|d| Path::new(d).join("node").is_file())
}

/// A fake `@expo/fingerprint` whose hash is the content of native.txt.
async fn expo_repo() -> PathBuf {
    let cli = "const fs = require('fs');\nconst h = fs.readFileSync('native.txt', 'utf8').trim();\nconsole.log(JSON.stringify({hash: h, sources: [{type: 'file', filePath: 'native.txt', hash: h}]}));\n";
    repo(&[
        ("package.json", "{}"),
        ("App.tsx", "export default 1\n"),
        ("native.txt", "n1"),
        ("node_modules/@expo/fingerprint/bin/cli.js", cli),
        (".gitignore", "node_modules/\n"),
    ])
    .await
}

#[tokio::test]
async fn expo_debug_is_keyed_by_native_inputs() {
    if !has_node() {
        return;
    }
    let a = expo_repo().await;
    let base = fp(&a).await;
    assert_eq!(base.kind, Kind::Expo);
    write(&a, "App.tsx", "export default 2\n");
    assert_eq!(fp(&a).await.hash, base.hash);
    write(&a, "native.txt", "n2");
    assert_ne!(fp(&a).await.hash, base.hash);
}

#[tokio::test]
async fn expo_release_embeds_javascript_so_it_is_keyed_by_every_file() {
    if !has_node() {
        return;
    }
    let a = expo_repo().await;
    let release = fp_with(&a, "Release", None).await.unwrap();
    assert_eq!(release.kind, Kind::Files);
    write(&a, "App.tsx", "export default 3\n");
    assert_ne!(fp_with(&a, "Release", None).await.unwrap().hash, release.hash);
}

// MARK: Never reuse

#[tokio::test]
async fn never_stored_device_builds_no_bundle_id_other_arch_wrong_configuration_bundled_js() {
    let _g = fresh_cache().await;
    let repo = repo(&[]).await;
    let debug = fp(&repo).await;
    let dir = temp("apps");
    let refuse = |app: &Path, fp: &AppFingerprint| {
        let e = store::add(app, fp, "p", None, None).unwrap_err();
        assert_eq!(e.code(), "internal");
        e.to_string()
    };
    let device = fake_app(&dir, FakeApp { folder: "Debug-iphoneos", platform: "iPhoneOS", ..Default::default() });
    assert_eq!(
        refuse(&device, &debug),
        "App.app is built for iPhoneOS, not the iOS Simulator. Build with an iOS Simulator destination and store that .app."
    );
    let no_id = fake_app(&dir, FakeApp { folder: "a/Debug-iphonesimulator", bundle_id: None, ..Default::default() });
    assert_eq!(refuse(&no_id, &debug), "App.app has no CFBundleIdentifier. fast-ios stores only apps it can launch.");
    let other = if fingerprint::host_arch() == "arm64" { "x86_64" } else { "arm64" };
    let other_arch = fake_app(&dir, FakeApp { folder: "b/Debug-iphonesimulator", arch: other, ..Default::default() });
    assert!(refuse(&other_arch, &debug).contains(&format!("is built for {other}, not this Mac")));
    let release = fake_app(&dir, FakeApp { folder: "c/Release-iphonesimulator", ..Default::default() });
    assert_eq!(
        refuse(&release, &debug),
        "App.app is a Release build (its folder says so), but the configuration is Debug. Pass --configuration Release, or store the Debug build."
    );
    let expo_fp =
        AppFingerprint::new(Kind::Expo, [("expo:hash".into(), "x".into())].into(), "p".into(), "Debug".into());
    let bundled = fake_app(&dir, FakeApp { folder: "d/Debug-iphonesimulator", js_bundle: true, ..Default::default() });
    assert!(refuse(&bundled, &expo_fp).contains("has its JavaScript built in (main.jsbundle)"));
    assert!(
        refuse(&dir, &debug)
            .ends_with("has no readable Info.plist, so it is not a built app. Pass the .app your build produced.")
    );
    assert!(store::list().is_empty(), "nothing refused was stored");
}

#[tokio::test]
async fn a_stored_app_is_reused_only_for_the_same_fingerprint_and_configuration() {
    let _g = fresh_cache().await;
    let repo = repo(&[]).await;
    let debug = fp(&repo).await;
    let app = fake_app(&temp("ok"), FakeApp::default());
    let stored = store::add(&app, &debug, "repo", None, Some(42.0)).unwrap();
    assert_eq!(stored.bundle_identifier, "dev.example.app");
    assert_eq!(stored.architectures, [fingerprint::host_arch()]);
    assert_eq!(store::lookup(&debug).map(|m| m.fingerprint), Some(debug.hash.clone()));
    assert!(store::lookup(&fp_with(&repo, "Release", None).await.unwrap()).is_none());
    write(&repo, "Sources/App.swift", "print(3)\n");
    assert!(store::lookup(&fp(&repo).await).is_none());
    assert!(store::has_entries(&debug.project_id));
    // A stored app whose .app was removed by hand is no longer an entry.
    std::fs::remove_dir_all(store::app_path(&stored)).unwrap();
    assert!(store::lookup(&debug).is_none());
}

#[test]
fn configuration_is_read_from_the_build_folder_name() {
    assert_eq!(
        store::configuration_from_path("/x/Build/Products/Debug-iphonesimulator/A.app").as_deref(),
        Some("Debug")
    );
    assert_eq!(
        store::configuration_from_path("/x/Release Staging-iphonesimulator/A.app").as_deref(),
        Some("Release Staging")
    );
    assert_eq!(store::configuration_from_path("/x/A.app"), None);
}

#[test]
fn architectures_are_read_from_thin_and_fat_headers() {
    let thin = [0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0, 0, 0x01, 0, 0, 0, 0];
    assert_eq!(store::architectures_of(&thin).unwrap(), ["arm64"]);
    let mut fat = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2];
    fat.extend([0x01, 0, 0, 0x07, 0, 0, 0, 3, 0, 0, 0x40, 0, 0, 0, 0x10, 0, 0, 0, 0, 14]);
    fat.extend([0x01, 0, 0, 0x0c, 0x80, 0, 0, 2, 0, 0, 0x80, 0, 0, 0, 0x10, 0, 0, 0, 0, 14]);
    assert_eq!(store::architectures_of(&fat).unwrap(), ["x86_64", "arm64e"]);
    assert!(store::architectures_of(b"#!/bin/sh\n").is_none());
    let dir = temp("arch");
    std::fs::write(dir.join("script"), "#!/bin/sh\necho\n").unwrap();
    let e = store::architectures(&dir.join("script")).unwrap_err();
    assert!(e.to_string().starts_with("Cannot read the architectures of "), "{e}");
}

// MARK: Manifest

#[tokio::test]
async fn the_manifest_keeps_milliseconds_and_reads_swift_manifests() {
    let _g = fresh_cache().await;
    let f = test_fp("manifest");
    let app = fake_app(&temp("m"), FakeApp::default());
    let stored = store::add(&app, &f, "p", Some("v"), None).unwrap();
    let text = std::fs::read_to_string(store::entry(&f.hash).join("manifest.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let stored_at = v["storedAt"].as_str().unwrap();
    assert!(stored_at.len() == 24 && stored_at.ends_with('Z') && stored_at.as_bytes()[19] == b'.', "{stored_at}");
    assert!(v["buildSeconds"].is_null(), "buildSeconds encodes null");
    assert_eq!(v["variant"], "v");
    assert_eq!(v["schema"], 1);
    assert_eq!(v["projectID"], "p");
    assert!(text.contains("\"appName\" : \"App.app\""), "Swift's JSON layout: {text}");

    // A manifest as Swift wrote it.
    let swift = r#"{
  "appName" : "App.app",
  "architectures" : [
    "x86_64",
    "arm64"
  ],
  "buildSeconds" : 74.5,
  "builtAt" : "2026-11-26T12:53:23.512Z",
  "bundleIdentifier" : "com.example.myapp",
  "configuration" : "Debug",
  "fingerprint" : "FP",
  "inputs" : {
    "arch" : "arm64"
  },
  "kind" : "files",
  "lastUsedAt" : "2026-11-26T12:53:24.001Z",
  "projectID" : "git:5d1fc5e11651:ios",
  "projectName" : "ios",
  "schema" : 1,
  "sizeBytes" : 225468416,
  "storedAt" : "2026-11-26T12:53:24.000Z",
  "variant" : null,
  "xcodeVersion" : "27.2 (27B52)"
}"#;
    let dir = store::entry("FP");
    std::fs::create_dir_all(dir.join("App.app")).unwrap();
    std::fs::write(dir.join("manifest.json"), swift).unwrap();
    let m = store::load("FP").unwrap();
    assert_eq!(m.build_seconds, Some(74.5));
    assert_eq!(m.variant, None);
    assert_eq!(fios_core::json::date::format_millis(&m.last_used_at), "2026-11-26T12:53:24.001Z");
    assert_eq!(store::list().first().map(|m| m.fingerprint.clone()), Some(stored.fingerprint));
}

#[tokio::test]
async fn apps_list_matches_the_swift_output() {
    let _g = fresh_cache().await;
    let golden = include_str!("../../../tests/golden/swift/json/apps.json");
    let v: serde_json::Value = serde_json::from_str(golden).unwrap();
    for a in v["apps"].as_array().unwrap() {
        let fp = a["fingerprint"].as_str().unwrap();
        let dir = store::entry(fp);
        std::fs::create_dir_all(dir.join(a["appName"].as_str().unwrap())).unwrap();
        let mut m = a.as_object().unwrap().clone();
        m.remove("app");
        for k in ["builtAt", "storedAt", "lastUsedAt"] {
            let d = m[k].as_str().unwrap().replace('Z', ".000Z");
            m.insert(k.into(), d.into());
        }
        m.insert("schema".into(), 1.into());
        m.insert("inputs".into(), serde_json::json!({}));
        std::fs::write(dir.join("manifest.json"), serde_json::to_string(&m).unwrap()).unwrap();
    }
    let out = apps(&AppsInput::default()).await.unwrap();
    let text = fios_core::json::to_string_pretty(&out).unwrap();
    let golden = golden.replace("/Users/USER/Library/Caches/fast-ios/apps", &crate::folder().to_string_lossy());
    assert_eq!(text, golden.trim_end());
}

#[tokio::test]
async fn apps_add_why_and_clear() {
    let _g = fresh_cache().await;
    let repo = repo(&[]).await;
    let app = fake_app(&repo, FakeApp { folder: "build/Build/Products/Debug-iphonesimulator", ..Default::default() });
    let why = apps(&AppsInput {
        action: Some("why".into()),
        target: Some(repo.to_string_lossy().into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let w = why.why.unwrap();
    assert!(!w.hit && w.compared_with.is_none());
    assert!(w.message.starts_with("Miss: nothing is stored for this project yet"), "{}", w.message);

    let added = apps(&AppsInput {
        action: Some("add".into()),
        target: Some(app.to_string_lossy().into()),
        project: Some(repo.to_string_lossy().into()),
        build_seconds: Some(30.0),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(added.apps.len(), 1);
    assert!(added.message.starts_with("Stored App.app as "), "{}", added.message);
    assert!(added.message.ends_with("with the same source files now reuses it."));

    let hit = apps(&AppsInput {
        action: Some("why".into()),
        target: Some(repo.to_string_lossy().into()),
        ..Default::default()
    })
    .await
    .unwrap()
    .why
    .unwrap();
    assert!(hit.hit);
    assert!(hit.message.ends_with("Keyed by every file in the repository."), "{}", hit.message);

    write(&repo, "Sources/App.swift", "print(9)\n");
    let miss = apps(&AppsInput {
        action: Some("why".into()),
        target: Some(repo.to_string_lossy().into()),
        ..Default::default()
    })
    .await
    .unwrap()
    .why
    .unwrap();
    assert_eq!(miss.changed, ["file:Sources/App.swift"]);
    assert!(miss.message.ends_with("in 1 input: Sources/App.swift."), "{}", miss.message);

    let list = apps(&AppsInput::default()).await.unwrap();
    assert_eq!(list.message, "1 stored app.");
    assert_eq!(list.total_bytes, list.apps[0].size_bytes);
    let e = apps(&AppsInput { action: Some("clear".into()), target: Some("zz".into()), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(e.to_string(), "No stored app has the fingerprint zz. See them with `fast-ios apps`.");
    let cleared = apps(&AppsInput { action: Some("clear".into()), ..Default::default() }).await.unwrap();
    assert_eq!(cleared.message, "Removed 1 stored app.");
    let e = apps(&AppsInput { action: Some("nope".into()), ..Default::default() }).await.unwrap_err();
    assert_eq!(e.code(), "invalid_arguments");
    let e = apps(&AppsInput { action: Some("add".into()), ..Default::default() }).await.unwrap_err();
    assert_eq!(e.code(), "invalid_arguments");
}

#[test]
fn plain_names_for_inputs() {
    assert_eq!(crate::AppsWhy::plain("file:ios/Podfile.lock"), "ios/Podfile.lock");
    assert_eq!(crate::AppsWhy::plain("xcode"), "Xcode version");
    assert_eq!(crate::AppsWhy::plain("env:.env"), ".env");
    assert_eq!(crate::AppsWhy::plain("other"), "other");
}

#[test]
fn cache_arguments_are_checked() {
    let r = crate::apps::cache_request(&CacheInput {
        build: Some("make".into()),
        configuration: Some("Release".into()),
        variant: Some("v".into()),
        build_timeout: Some("5m".into()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(r.timeout, 300.0);
    assert_eq!(r.options.configuration, "Release");
    assert_eq!(r.options.variant.as_deref(), Some("v"));
    let e = crate::apps::cache_request(&CacheInput { configuration: Some(String::new()), ..Default::default() })
        .unwrap_err();
    assert_eq!(e.to_string(), "configuration must not be empty, such as Debug.");
    let e = crate::apps::cache_request(&CacheInput { build_timeout: Some("later".into()), ..Default::default() })
        .unwrap_err();
    assert_eq!(e.to_string(), "buildTimeout must look like 90s, 20m or 1h; got later.");
}

// MARK: Eviction

#[tokio::test]
async fn eviction_removes_the_least_recently_used_beyond_the_cap_never_the_one_just_stored() {
    let _g = fresh_cache().await;
    let dir = temp("evict");
    let mut fps = Vec::new();
    for i in 0..3 {
        let f = test_fp(&i.to_string());
        let folder = format!("{i}/Debug-iphonesimulator");
        store::add(&fake_app(&dir, FakeApp { folder: &folder, ..Default::default() }), &f, "p", None, None).unwrap();
        fps.push(f);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    store::lookup(&fps[0]); // the oldest is now the most recently used
    let one = store::list()[0].size_bytes;
    let removed = store::evict(Some(&fps[2].hash), Some(one * 2));
    assert_eq!(removed.iter().map(|m| m.fingerprint.clone()).collect::<Vec<_>>(), [fps[1].hash.clone()]);
    let mut left: Vec<String> = store::list().into_iter().map(|m| m.fingerprint).collect();
    left.sort();
    let mut want = vec![fps[0].hash.clone(), fps[2].hash.clone()];
    want.sort();
    assert_eq!(left, want);
    let all = store::evict(Some(&fps[2].hash), Some(0));
    assert_eq!(all.iter().map(|m| m.fingerprint.clone()).collect::<Vec<_>>(), [fps[0].hash.clone()]);
    assert_eq!(store::list().into_iter().map(|m| m.fingerprint).collect::<Vec<_>>(), [fps[2].hash.clone()]);
    assert_eq!(store::clear(None).unwrap().len(), 1);
    assert!(store::list().is_empty());
}

// MARK: Single flight

#[tokio::test]
async fn five_agents_missing_at_once_one_builds_the_others_wait() {
    let _g = fresh_cache().await;
    let f = unique_fp();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..5 {
        let (f, build) = (f.clone(), counting_builder(calls.clone(), Duration::from_millis(600), false));
        set.spawn(async move { build::obtain(&f, &quick("fake"), &|_| {}, build).await });
    }
    let outcomes: Vec<ObtainOutcome> = set.join_all().await.into_iter().map(Result::unwrap).collect();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(outcomes.iter().filter(|o| matches!(o, ObtainOutcome::Built(_))).count(), 1);
    assert!(outcomes.iter().all(|o| o.app().fingerprint == f.hash));
    // Later callers hit without building.
    let later = build::obtain(&f, &quick("fake"), &|_| {}, counting_builder(calls.clone(), Duration::ZERO, false))
        .await
        .unwrap();
    assert!(matches!(later, ObtainOutcome::Hit(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_builder_that_crashes_releases_the_lock_and_a_waiter_builds() {
    let _g = fresh_cache().await;
    if !Path::new("/usr/bin/perl").exists() {
        return;
    }
    let f = unique_fp();
    let lock = crate::folder().join(format!(".locks/{}.lock", f.hash));
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    // Another process takes the build lock, then is killed with SIGKILL.
    let holder = std::process::Command::new("/usr/bin/perl")
        .args([
            "-e",
            "use Fcntl ':flock'; open(my $f, '>>', $ARGV[0]) or die; flock($f, LOCK_EX) or die; sleep 60",
            lock.to_str().unwrap(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let holder = Arc::new(Mutex::new(holder));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while fios_host::fsx::try_lock(&lock).unwrap().is_some() {
        assert!(std::time::Instant::now() < deadline, "perl never took the build lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let killer = {
        let holder = holder.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let mut h = holder.lock().unwrap();
            let _ = h.kill();
            let _ = h.wait();
        })
    };
    let (lines, log) = collect();
    let mut req = quick("fake");
    req.timeout = 30.0;
    let outcome =
        build::obtain(&f, &req, &log, counting_builder(calls.clone(), Duration::from_millis(50), false)).await.unwrap();
    killer.await.unwrap();
    assert!(matches!(outcome, ObtainOutcome::Built(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let lines = lines.lock().unwrap().clone();
    assert!(lines.iter().any(|l| l.contains("waiting for it")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l == "The other build stopped without storing an app; building it here."),
        "{lines:?}"
    );
}

#[tokio::test]
async fn a_waiter_gives_up_after_its_timeout_and_says_who_is_building() {
    let _g = fresh_cache().await;
    let f = unique_fp();
    let calls = Arc::new(AtomicUsize::new(0));
    let first = {
        let (f, build) = (f.clone(), counting_builder(calls.clone(), Duration::from_secs(3), false));
        tokio::spawn(async move { build::obtain(&f, &quick("slow build"), &|_| {}, build).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (lines, log) = collect();
    let mut req = quick("other");
    req.timeout = 0.5;
    let e = build::obtain(&f, &req, &log, counting_builder(calls.clone(), Duration::from_secs(3), false))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("still building"), "{e}");
    assert!(e.to_string().contains("slow build"), "{e}");
    assert!(e.to_string().starts_with("Waited "), "{e}");
    let lines = lines.lock().unwrap().clone();
    assert!(lines[0].starts_with("Another agent (process "), "{lines:?}");
    first.await.unwrap().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn when_the_build_fails_a_waiting_agent_builds_it_itself() {
    let _g = fresh_cache().await;
    let f = unique_fp();
    let calls = Arc::new(AtomicUsize::new(0));
    let first = {
        let (f, build) = (f.clone(), counting_builder(calls.clone(), Duration::from_millis(300), true));
        tokio::spawn(async move { build::obtain(&f, &quick("a"), &|_| {}, build).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let second =
        build::obtain(&f, &quick("b"), &|_| {}, counting_builder(calls.clone(), Duration::from_millis(10), false))
            .await
            .unwrap();
    assert_eq!(first.await.unwrap().unwrap_err().to_string(), "fake build failed");
    assert!(matches!(second, ObtainOutcome::Built(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

// MARK: Resolve and builds

#[tokio::test]
async fn resolve_applies_only_to_projects_with_stored_apps_or_a_build_command() {
    let _g = fresh_cache().await;
    let repo = repo(&[]).await;
    let folder = repo.to_string_lossy().into_owned();
    assert!(build::is_project_folder(&folder));
    assert!(!build::is_project_folder(&temp("empty").to_string_lossy()));
    let (lines, log) = collect();
    assert!(build::resolve(&folder, &AppCacheRequest::default(), &log).await.unwrap().is_none());

    // A build command that writes a fake app where find_build looks.
    let src = fake_app(&temp("src"), FakeApp::default());
    let command = format!(
        "mkdir -p build/Build/Products/Debug-iphonesimulator && cp -R '{}' build/Build/Products/Debug-iphonesimulator/ && echo built",
        src.display()
    );
    let req = AppCacheRequest { build: Some(command), ..Default::default() };
    let r = build::resolve(&folder, &req, &log).await.unwrap().unwrap();
    assert_eq!(r.summary.status, "built");
    assert!(r.source.starts_with("built with --build, stored as "));
    assert!(r.app.as_ref().unwrap().starts_with(crate::folder()));
    assert!(r.summary.message.starts_with("Built and stored the app in "), "{}", r.summary.message);

    // The same inputs hit, without --build.
    let hit = build::resolve(&folder, &AppCacheRequest::default(), &log).await.unwrap().unwrap();
    assert_eq!(hit.summary.status, "hit");
    assert!(hit.summary.message.starts_with("Reused the app built "), "{}", hit.summary.message);
    assert!(hit.summary.saved_seconds.is_some());
    let v = fios_core::json::to_value(&hit.summary).unwrap();
    for k in ["status", "fingerprint", "kind", "builtAt", "savedSeconds", "message"] {
        assert!(v.get(k).is_some(), "{k}");
    }

    // A change misses; without --build the caller falls back.
    write(&repo, "Sources/App.swift", "print(5)\n");
    let miss = build::resolve(&folder, &AppCacheRequest::default(), &log).await.unwrap().unwrap();
    assert_eq!(miss.summary.status, "miss");
    assert!(miss.app.is_none() && miss.source.is_empty());
    assert!(miss.summary.built_at.is_none() && miss.summary.saved_seconds.is_none());
    assert!(lines.lock().unwrap().iter().any(|l| l.starts_with("No stored app for fingerprint ")));
}

#[tokio::test]
async fn a_failing_build_shows_its_last_lines() {
    let _g = fresh_cache().await;
    let root = temp("fail");
    let e = build::run_build("(echo one; echo two; exit 3)", &root, None, "Debug").await.unwrap_err();
    let text = e.to_string();
    assert!(text.starts_with("The build command failed (exit 3) after "), "{text}");
    assert!(text.contains("Last lines:\none\ntwo\nFull log: "), "{text}");
    let e = build::run_build("true", &root, Some("out/App.app"), "Debug").await.unwrap_err();
    assert!(e.to_string().contains("does not exist. Check --built-app"), "{e}");
    let e = build::run_build("true", &root, None, "Debug").await.unwrap_err();
    assert!(e.to_string().starts_with("The build finished, but fast-ios found no simulator .app"), "{e}");
    fake_app(&root, FakeApp { folder: "out/Release-iphonesimulator", ..Default::default() });
    let e = build::run_build("true", &root, Some("out/Release-iphonesimulator/App.app"), "Debug").await.unwrap_err();
    assert!(e.to_string().starts_with("The build produced a Release app ("), "{e}");
}

#[test]
fn find_build_picks_the_newest_simulator_build() {
    let root = temp("find");
    let e = build::find_build(&root.to_string_lossy()).unwrap_err();
    assert_eq!(e.code(), "app");
    assert!(e.to_string().starts_with("No simulator build found for "));
    fake_app(&root, FakeApp { folder: "build/Build/Products/Debug-iphonesimulator", ..Default::default() });
    let (app, why) = build::find_build(&root.to_string_lossy()).unwrap();
    assert!(app.ends_with("build/Build/Products/Debug-iphonesimulator/App.app"));
    assert_eq!(why, "newest simulator build in build/");
    let (same, why) = build::find_build(&app.to_string_lossy()).unwrap();
    assert_eq!((same, why.as_str()), (app, "the folder is an app"));
}

// MARK: Words

#[test]
fn ages_read_as_plain_words() {
    let now = fios_host::clock::now();
    let ago = |s: i64| store::ago_at(&(now - chrono::Duration::seconds(s)), &now);
    assert_eq!(ago(40), "40 s ago");
    assert_eq!(ago(600), "10 min ago");
    assert_eq!(ago(3600), "1 hour ago");
    assert_eq!(ago(7200), "2 hours ago");
    assert_eq!(ago(3 * 86400), "3 days ago");
    assert_eq!(ago(-5), "0 s ago");
}
