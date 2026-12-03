//! Stored apps: reading, the never-reuse checks, storing, eviction
//! (Swift's `AppCache` in AppCache.swift).

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use fios_core::json::date;
use fios_core::{Date, FiosError};
use fios_host::{clock, fsx};
use fios_inspect::fingerprint::{AppFingerprint, Kind, host_arch};
use serde::{Deserialize, Serialize};

use crate::folder;

fn schema_one() -> i64 {
    1
}

/// One stored app: `<cache>/apps/<fingerprint>/manifest.json` next to the .app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedApp {
    #[serde(default = "schema_one")]
    pub schema: i64,
    pub fingerprint: String,
    pub kind: Kind,
    #[serde(rename = "projectID")]
    pub project_id: String,
    /// The project folder's name when it was stored (for people only).
    pub project_name: String,
    pub configuration: String,
    #[serde(default)]
    pub variant: Option<String>,
    pub bundle_identifier: String,
    /// File name of the .app inside the entry folder.
    pub app_name: String,
    pub architectures: Vec<String>,
    pub xcode_version: String,
    /// When the .app was built (its executable's modification date).
    #[serde(with = "date::iso_millis")]
    pub built_at: Date,
    #[serde(with = "date::iso_millis")]
    pub stored_at: Date,
    #[serde(with = "date::iso_millis")]
    pub last_used_at: Date,
    pub size_bytes: i64,
    /// How long the build took, when fast-ios ran it (`--build`).
    #[serde(default)]
    pub build_seconds: Option<f64>,
    pub inputs: BTreeMap<String, String>,
}

/// Why `run` or `shot` used, built or skipped the app cache. In `run --json`
/// as `appCache`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppCacheSummary {
    /// hit: reused a stored app. built: this call built and stored it.
    /// waited: another agent built it while this one waited.
    /// miss: no stored app matches and nothing was built (a local build was used).
    pub status: String,
    pub fingerprint: String,
    /// expo or files.
    pub kind: String,
    /// ISO 8601.
    pub built_at: Option<String>,
    /// Compile time skipped on a hit, when the stored app's build was timed.
    pub saved_seconds: Option<f64>,
    pub message: String,
}

fn cache_error(message: impl Into<String>) -> FiosError {
    FiosError::internal(message)
}

/// The folder of one entry.
pub fn entry(fingerprint: &str) -> PathBuf {
    folder().join(fingerprint)
}

// MARK: Reading

/// Every stored app, most recently used first.
pub fn list() -> Vec<CachedApp> {
    let Ok(dir) = fs::read_dir(folder()) else { return Vec::new() };
    let mut all: Vec<CachedApp> = dir
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .filter(|n| !n.starts_with('.'))
        .filter_map(|n| load(&n))
        .collect();
    all.sort_by_key(|m| std::cmp::Reverse(m.last_used_at));
    all
}

/// The entry for `fingerprint`; None when its manifest is unreadable or its
/// app is gone (cleared by hand).
pub fn load(fingerprint: &str) -> Option<CachedApp> {
    let data = fs::read(entry(fingerprint).join("manifest.json")).ok()?;
    let m: CachedApp = serde_json::from_slice(&data).ok()?;
    entry(fingerprint).join(&m.app_name).exists().then_some(m)
}

/// The stored .app of `m`.
pub fn app_path(m: &CachedApp) -> PathBuf {
    entry(&m.fingerprint).join(&m.app_name)
}

/// The stored app for this fingerprint, checked again before it is reused:
/// same fingerprint, same configuration, built for this Mac's architecture.
/// Marks it used.
pub fn lookup(fp: &AppFingerprint) -> Option<CachedApp> {
    let mut m = load(&fp.hash)?;
    if m.fingerprint != fp.hash
        || m.configuration != fp.configuration
        || m.kind != fp.kind
        || !m.architectures.iter().any(|a| a == host_arch())
    {
        return None;
    }
    m.last_used_at = clock::now();
    let _ = save(&m);
    Some(m)
}

/// True when anything is stored for this project: `run` computes a
/// fingerprint only then (or with --build), so the cache costs nothing until
/// it is used.
pub fn has_entries(project_id: &str) -> bool {
    list().iter().any(|m| m.project_id == project_id)
}

// MARK: Writing

/// What [`validate`] learns about an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppFacts {
    pub bundle: String,
    pub architectures: Vec<String>,
    pub built_at: Date,
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Checks that `app` may be stored under `fp` and returns its facts.
/// Refuses a device build, an app without a bundle ID, an app not built for
/// this Mac, and a configuration that does not match the path.
pub fn validate(app: &Path, fp: &AppFingerprint) -> Result<AppFacts, FiosError> {
    let name = file_name(app);
    let plist = plist::from_file::<_, plist::Value>(app.join("Info.plist"))
        .ok()
        .and_then(plist::Value::into_dictionary)
        .ok_or_else(|| {
            cache_error(format!(
                "{} has no readable Info.plist, so it is not a built app. Pass the .app your build produced.",
                app.display()
            ))
        })?;
    let bundle = plist.get("CFBundleIdentifier").and_then(plist::Value::as_string).unwrap_or("").to_string();
    if bundle.is_empty() {
        return Err(cache_error(format!("{name} has no CFBundleIdentifier. fast-ios stores only apps it can launch.")));
    }
    let platforms: Vec<String> = plist
        .get("CFBundleSupportedPlatforms")
        .and_then(plist::Value::as_array)
        .map(|a| a.iter().filter_map(plist::Value::as_string).map(String::from).collect())
        .unwrap_or_default();
    if !platforms.iter().any(|p| p == "iPhoneSimulator") {
        let first = platforms.first().map(String::as_str).unwrap_or("an unknown platform");
        return Err(cache_error(format!(
            "{name} is built for {first}, not the iOS Simulator. Build with an iOS Simulator destination and store that .app."
        )));
    }
    if let Some(inferred) = configuration_from_path(&app.to_string_lossy())
        && inferred != fp.configuration
    {
        let c = &fp.configuration;
        return Err(cache_error(format!(
            "{name} is a {inferred} build (its folder says so), but the configuration is {c}. Pass --configuration {inferred}, or store the {c} build."
        )));
    }
    // An app with its JavaScript inside cannot be keyed by native inputs alone.
    if fp.kind == Kind::Expo && app.join("main.jsbundle").exists() {
        return Err(cache_error(format!(
            "{name} has its JavaScript built in (main.jsbundle), so a JavaScript change would make it wrong. fast-ios stores Debug simulator builds that load JavaScript from Metro; store a build without FORCE_BUNDLING, or use --configuration Release to key it by every file."
        )));
    }
    let executable = plist
        .get("CFBundleExecutable")
        .and_then(plist::Value::as_string)
        .map(String::from)
        .unwrap_or_else(|| app.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    let exe = app.join(executable);
    let archs = architectures(&exe)?;
    if !archs.iter().any(|a| a == host_arch()) {
        return Err(cache_error(format!(
            "{name} is built for {}, not this Mac ({}). Build it again on this Mac.",
            archs.join(", "),
            host_arch()
        )));
    }
    let built_at = fs::metadata(&exe).and_then(|m| m.modified()).map(Date::from).unwrap_or_else(|_| clock::now());
    Ok(AppFacts { bundle, architectures: archs, built_at })
}

/// "Debug" from ".../Debug-iphonesimulator/App.app", else None.
pub fn configuration_from_path(path: &str) -> Option<String> {
    let part = path
        .split('/')
        .filter(|p| !p.is_empty())
        .rev()
        .find(|p| p.ends_with("-iphonesimulator") || p.ends_with("-iphoneos"))?;
    let pieces: Vec<&str> = part.split('-').filter(|p| !p.is_empty()).collect();
    Some(pieces[..pieces.len().saturating_sub(1)].join("-"))
}

const CPU_ARCH_ABI64: u32 = 0x0100_0000;
const CPU_ARCH_ABI64_32: u32 = 0x0200_0000;
const CPU_TYPE_X86: u32 = 7;
const CPU_TYPE_ARM: u32 = 12;

/// lipo's name for a CPU type and subtype.
pub fn arch_name(cputype: u32, cpusubtype: u32) -> String {
    let sub = cpusubtype & 0x00ff_ffff;
    match cputype {
        t if t == CPU_TYPE_ARM | CPU_ARCH_ABI64 => if sub == 2 { "arm64e" } else { "arm64" }.into(),
        t if t == CPU_TYPE_ARM | CPU_ARCH_ABI64_32 => "arm64_32".into(),
        t if t == CPU_TYPE_X86 | CPU_ARCH_ABI64 => if sub == 8 { "x86_64h" } else { "x86_64" }.into(),
        CPU_TYPE_X86 => "i386".into(),
        CPU_TYPE_ARM => match sub {
            6 => "armv6",
            9 => "armv7",
            11 => "armv7s",
            12 => "armv7k",
            _ => "arm",
        }
        .into(),
        other => format!("cputype {other}"),
    }
}

/// The architectures of a Mach-O header (thin or fat), in file order, as
/// `lipo -archs` prints them. None when `bytes` does not start one; for a
/// fat file `bytes` must hold the whole fat header.
pub fn architectures_of(bytes: &[u8]) -> Option<Vec<String>> {
    let be = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let le = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    match be(0)? {
        magic @ (0xcafe_babe | 0xcafe_babf) => {
            let count = be(4)? as usize;
            let size = if magic == 0xcafe_babe { 20 } else { 32 };
            if count == 0 || count > 64 {
                return None;
            }
            (0..count).map(|i| Some(arch_name(be(8 + i * size)?, be(12 + i * size)?))).collect()
        }
        0xfeed_face | 0xfeed_facf => Some(vec![arch_name(be(4)?, be(8)?)]),
        0xcefa_edfe | 0xcffa_edfe => Some(vec![arch_name(le(4)?, le(8)?)]),
        _ => None,
    }
}

/// The architectures `executable` is built for, read from its header.
pub fn architectures(executable: &Path) -> Result<Vec<String>, FiosError> {
    let fail = |why: &str| {
        cache_error(format!("Cannot read the architectures of {} ({why}). Is the app complete?", executable.display()))
    };
    let mut file = fs::File::open(executable).map_err(|e| fail(&e.to_string()))?;
    let mut head = vec![0u8; 8];
    file.read_exact(&mut head).map_err(|_| fail("not a Mach-O file"))?;
    let magic = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let want = match magic {
        0xcafe_babe => 8 + 20 * (u32::from_be_bytes([head[4], head[5], head[6], head[7]]).min(64) as usize),
        0xcafe_babf => 8 + 32 * (u32::from_be_bytes([head[4], head[5], head[6], head[7]]).min(64) as usize),
        _ => 12,
    };
    let mut rest = vec![0u8; want.saturating_sub(8)];
    file.read_exact(&mut rest).map_err(|_| fail("not a Mach-O file"))?;
    head.extend(rest);
    match architectures_of(&head) {
        Some(a) if !a.is_empty() => Ok(a),
        _ => Err(fail("not a Mach-O file")),
    }
}

/// `path` made absolute against the current folder, `~` expanded, `.` and
/// `..` resolved (Foundation's `standardizedFileURL`).
pub fn absolute(path: &str) -> PathBuf {
    let expanded = fios_host::paths::expand_tilde(path);
    let full = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir().map(|d| d.join(&expanded)).unwrap_or(expanded)
    };
    fios_host::paths::standardize(&full)
}

/// Copies a folder tree, keeping symbolic links and permissions. On APFS
/// `fs::copy` clones each file, so the copy takes no extra disk space.
fn copy_tree(from: &Path, to: &Path) -> Result<(), FiosError> {
    for item in walkdir::WalkDir::new(from) {
        let item = item.map_err(|e| FiosError::Io(e.into()))?;
        let rel = item.path().strip_prefix(from).unwrap_or(Path::new(""));
        let target = to.join(rel);
        let kind = item.file_type();
        if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(item.path())?, &target)?;
        } else if kind.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            fs::copy(item.path(), &target)?;
        }
    }
    Ok(())
}

/// Stores a copy of `app` under `fp`. If another process stored the same
/// fingerprint first, keeps that one. Then evicts the least recently used
/// apps beyond the size cap.
pub fn add(
    app: &Path,
    fp: &AppFingerprint,
    project_name: &str,
    variant: Option<&str>,
    build_seconds: Option<f64>,
) -> Result<CachedApp, FiosError> {
    let app = absolute(&app.to_string_lossy());
    let facts = validate(&app, fp)?;
    let root = folder();
    fs::create_dir_all(&root)?;
    let incoming = root.join(format!(".incoming-{}", uuid::Uuid::new_v4().to_string().to_uppercase()));
    fs::create_dir_all(&incoming)?;
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(incoming.clone());
    let app_name = file_name(&app);
    let copy = incoming.join(&app_name);
    copy_tree(&app, &copy)?;
    let now = clock::now();
    let m = CachedApp {
        schema: 1,
        fingerprint: fp.hash.clone(),
        kind: fp.kind,
        project_id: fp.project_id.clone(),
        project_name: project_name.to_string(),
        configuration: fp.configuration.clone(),
        variant: variant.map(String::from),
        bundle_identifier: facts.bundle,
        app_name,
        architectures: facts.architectures,
        xcode_version: fp.inputs.get("xcode").cloned().unwrap_or_else(|| "unknown".into()),
        built_at: facts.built_at,
        stored_at: now,
        last_used_at: now,
        size_bytes: size_of(&copy),
        build_seconds,
        inputs: fp.inputs.clone(),
    };
    fsx::write_json_pretty(&incoming.join("manifest.json"), &m)?;
    let target = entry(&fp.hash);
    if target.exists() {
        if let Some(existing) = load(&fp.hash) {
            return Ok(existing);
        }
        fs::remove_dir_all(&target)?; // a broken entry: replace it
    }
    if let Err(e) = fs::rename(&incoming, &target) {
        if let Some(existing) = load(&fp.hash) {
            return Ok(existing);
        }
        return Err(e.into());
    }
    evict(Some(&fp.hash), None);
    Ok(m)
}

/// Writes `m`'s manifest.
pub fn save(m: &CachedApp) -> Result<(), FiosError> {
    fsx::write_json_pretty(&entry(&m.fingerprint).join("manifest.json"), m)
}

/// Removes least recently used entries until the total is within `cap`
/// (default [`crate::max_bytes`]). Never removes `keeping`. Returns what was
/// removed.
pub fn evict(keeping: Option<&str>, cap: Option<i64>) -> Vec<CachedApp> {
    let cap = cap.unwrap_or_else(crate::max_bytes);
    let mut all = list();
    let mut total: i64 = all.iter().map(|m| m.size_bytes).sum();
    let mut removed = Vec::new();
    while total > cap {
        let Some(victim) = all.iter().rev().find(|m| Some(m.fingerprint.as_str()) != keeping).cloned() else { break };
        let _ = fs::remove_dir_all(entry(&victim.fingerprint));
        total -= victim.size_bytes;
        all.retain(|m| m.fingerprint != victim.fingerprint);
        removed.push(victim);
    }
    removed
}

/// Removes one entry (by full or short fingerprint), or all with None.
pub fn clear(fingerprint: Option<&str>) -> Result<Vec<CachedApp>, FiosError> {
    let targets: Vec<CachedApp> =
        list().into_iter().filter(|m| fingerprint.is_none_or(|f| m.fingerprint.starts_with(f))).collect();
    if let Some(f) = fingerprint {
        if targets.is_empty() {
            return Err(cache_error(format!("No stored app has the fingerprint {f}. See them with `fast-ios apps`.")));
        }
        if targets.len() > 1 {
            return Err(cache_error(format!(
                "{} stored apps start with {f}. Give more of the fingerprint.",
                targets.len()
            )));
        }
    }
    for t in &targets {
        fs::remove_dir_all(entry(&t.fingerprint))?;
    }
    Ok(targets)
}

/// Bytes on disk of the files under `path` (allocated blocks, else the
/// file size; folders count nothing, as in Swift).
pub fn size_of(path: &Path) -> i64 {
    use std::os::unix::fs::MetadataExt;
    walkdir::WalkDir::new(path)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter_map(|e| e.path().symlink_metadata().ok())
        .filter(|m| !m.is_dir())
        .map(|m| if m.blocks() > 0 { (m.blocks() * 512) as i64 } else { m.len() as i64 })
        .sum()
}

/// ISO 8601, whole seconds.
pub fn iso(d: &Date) -> String {
    date::format(d)
}

/// "2 hours ago", "40 s ago".
pub fn ago(d: &Date) -> String {
    ago_at(d, &clock::now())
}

/// [`ago`] measured from `now`.
pub fn ago_at(d: &Date, now: &Date) -> String {
    let s = ((*now - *d).num_milliseconds() / 1000).max(0);
    match s {
        0..60 => format!("{s} s ago"),
        60..3600 => format!("{} min ago", s / 60),
        3600..172_800 => {
            if s / 3600 == 1 {
                "1 hour ago".into()
            } else {
                format!("{} hours ago", s / 3600)
            }
        }
        _ => format!("{} days ago", s / 86_400),
    }
}
