//! What identifies "the same simulator app" for the app cache: a SHA-256
//! over named inputs. Two projects with the same fingerprint build the same
//! app. The inputs and the hash are exactly what the Swift version computed,
//! so existing cache entries keep matching.
//!
//! Two kinds:
//! - `expo`: an Expo or React Native project with `@expo/fingerprint`
//!   installed, built in a Debug configuration. Its inputs are the native
//!   ones only, so a JavaScript change keeps the fingerprint: a Debug
//!   simulator build loads its JavaScript from Metro.
//! - `files`: everything else. Every file in the git repository (tracked, or
//!   untracked and not ignored), by content. Only identical sources hit.
//!
//! Both kinds add the Xcode version, the build configuration, the Mac's
//! architecture, an optional variant, and any `.env` files at the project
//! root or in `ios/`. When in doubt the fingerprint changes: a miss costs a
//! compile, a wrong reuse costs a wrong app.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fios_core::FiosError;
use fios_host::shell::{Cmd, run};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};

/// Bumped when the rules change, so old cache entries stop matching.
pub const SCHEMA: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Expo,
    Files,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expo => "expo",
            Self::Files => "files",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppFingerprint {
    /// SHA-256 over `inputs`, hex.
    pub hash: String,
    pub kind: Kind,
    /// Input name -> its hash. Names: "file:<path>", "expo:<source>",
    /// "env:<file>", and the settings "xcode", "configuration", "arch",
    /// "variant", "kind", "schema".
    pub inputs: BTreeMap<String, String>,
    /// The same app in another worktree has the same project ID: the git
    /// repository's first commit plus the project's folder inside it.
    #[serde(rename = "projectID")]
    pub project_id: String,
    pub configuration: String,
}

impl AppFingerprint {
    /// Adds the `kind`, `schema` and `configuration` inputs and hashes.
    pub fn new(kind: Kind, mut inputs: BTreeMap<String, String>, project_id: String, configuration: String) -> Self {
        inputs.insert("kind".into(), kind.as_str().into());
        inputs.insert("schema".into(), SCHEMA.to_string());
        inputs.insert("configuration".into(), configuration.clone());
        let hash = digest(&inputs);
        Self { hash, kind, inputs, project_id, configuration }
    }

    /// Short form for people: the first 12 hex digits.
    pub fn short(&self) -> &str {
        &self.hash[..self.hash.len().min(12)]
    }
}

/// SHA-256 of "key=value\n" for every input, keys sorted, hex.
pub fn digest(inputs: &BTreeMap<String, String>) -> String {
    let mut h = Sha256::new();
    for (k, v) in inputs {
        h.update(format!("{k}={v}\n").as_bytes());
    }
    hex::encode(h.finalize())
}

/// How two fingerprints differ: input names only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FingerprintDiff {
    pub changed: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl FingerprintDiff {
    pub fn new(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> Self {
        let mut d = Self::default();
        for (k, v) in new {
            match old.get(k) {
                Some(o) if o != v => d.changed.push(k.clone()),
                Some(_) => {}
                None => d.added.push(k.clone()),
            }
        }
        d.removed = old.keys().filter(|k| !new.contains_key(*k)).cloned().collect();
        d
    }

    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.added.is_empty() && self.removed.is_empty()
    }
}

/// Why fast-ios will not cache this project at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotCacheable {
    pub reason: String,
}

impl fmt::Display for NotCacheable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for NotCacheable {}

/// A fingerprint that could not be computed: the project is not cacheable,
/// or something failed.
#[derive(Debug, thiserror::Error)]
pub enum FingerprintError {
    #[error("{0}")]
    NotCacheable(NotCacheable),
    #[error(transparent)]
    Failed(#[from] FiosError),
}

impl From<NotCacheable> for FingerprintError {
    fn from(e: NotCacheable) -> Self {
        Self::NotCacheable(e)
    }
}

impl From<std::io::Error> for FingerprintError {
    fn from(e: std::io::Error) -> Self {
        Self::Failed(FiosError::Io(e))
    }
}

impl From<FingerprintError> for FiosError {
    /// A not-cacheable project becomes an `internal` error with its reason,
    /// as the Swift version reported it.
    fn from(e: FingerprintError) -> Self {
        match e {
            FingerprintError::NotCacheable(n) => FiosError::Internal(n.reason),
            FingerprintError::Failed(f) => f,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintOptions {
    pub configuration: String,
    /// Free text added to the fingerprint, for builds that differ in ways
    /// the files do not show (a scheme, a build setting on the command line).
    pub variant: Option<String>,
    /// Use the `files` kind even when `@expo/fingerprint` is present.
    pub force_files: bool,
}

impl Default for FingerprintOptions {
    fn default() -> Self {
        Self { configuration: "Debug".into(), variant: None, force_files: false }
    }
}

fn resolve(folder: &str) -> PathBuf {
    let expanded = fios_host::paths::expand_tilde(folder);
    let full = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir().map(|d| d.join(&expanded)).unwrap_or(expanded)
    };
    let standard = fios_host::paths::standardize(&full);
    std::fs::canonicalize(&standard).unwrap_or(standard)
}

fn merge_missing(into: &mut BTreeMap<String, String>, from: BTreeMap<String, String>) {
    for (k, v) in from {
        into.entry(k).or_insert(v);
    }
}

/// Computes the fingerprint of the project in `folder`. Fails with
/// [`FingerprintError::NotCacheable`] when the dependency versions are not
/// pinned.
pub async fn compute(folder: &str, options: &FingerprintOptions) -> Result<AppFingerprint, FingerprintError> {
    let root = resolve(folder);
    if !root.is_dir() {
        return Err(FiosError::app(format!(
            "{} is not a folder. Pass the project folder (the one with your .xcodeproj, Package.swift or package.json).",
            root.display()
        ))
        .into());
    }
    let repo = git_top_level(&root).await;
    let project_id = project_identity(&root, repo.as_deref()).await;
    let mut inputs = BTreeMap::new();
    let kind = match expo_fingerprint_cli(&root) {
        Some(cli) if !options.force_files && is_debug(&options.configuration) => {
            merge_missing(&mut inputs, expo_inputs(&root, &cli).await?);
            Kind::Expo
        }
        _ => {
            let files = file_inputs(&root, repo.as_deref()).await?;
            let base = repo.clone().unwrap_or_else(|| root.clone());
            let paths: Vec<String> = files.keys().map(|k| k["file:".len()..].to_string()).collect();
            check_pinned(&paths, |p| std::fs::read_to_string(base.join(p)).ok())?;
            merge_missing(&mut inputs, files);
            Kind::Files
        }
    };
    merge_missing(&mut inputs, env_files(&root));
    merge_missing(&mut inputs, settings(options.variant.as_deref()).await);
    Ok(AppFingerprint::new(kind, inputs, project_id, options.configuration.clone()))
}

pub fn is_debug(configuration: &str) -> bool {
    configuration.to_lowercase().contains("debug")
}

// MARK: Settings

/// Xcode version and build, the Mac's architecture, the variant.
pub async fn settings(variant: Option<&str>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    out.insert("arch".into(), host_arch().into());
    out.insert("xcode".into(), xcode_version().await);
    if let Some(v) = variant.filter(|v| !v.is_empty()) {
        out.insert("variant".into(), v.into());
    }
    out
}

/// `uname -m`: "arm64" or "x86_64".
pub fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    }
}

/// "27.2 (27B52)", read from the selected Xcode's version.plist (no
/// xcodebuild start-up). "unknown" when it cannot be read: then every such
/// build shares one value, so it is still stable, never wrong across two
/// known versions.
pub async fn xcode_version() -> String {
    let mut developer = std::env::var("DEVELOPER_DIR").ok().filter(|d| !d.is_empty());
    if developer.is_none() {
        developer = run(Cmd::new("/usr/bin/xcode-select").arg("-p")).await.ok().map(|r| r.text().trim().to_string());
    }
    let Some(developer) = developer.filter(|d| !d.is_empty()) else { return "unknown".into() };
    let plist = Path::new(&developer).parent().unwrap_or(Path::new("/")).join("version.plist");
    let Some(dict) = plist::from_file::<_, plist::Value>(&plist).ok().and_then(plist::Value::into_dictionary) else {
        return "unknown".into();
    };
    let Some(version) = dict.get("CFBundleShortVersionString").and_then(plist::Value::as_string) else {
        return "unknown".into();
    };
    let build = dict.get("ProductBuildVersion").and_then(plist::Value::as_string).unwrap_or("?");
    format!("{version} ({build})")
}

// MARK: Project identity

async fn git_top_level(root: &Path) -> Option<PathBuf> {
    let r =
        run(Cmd::new("/usr/bin/git").args(["-C", &root.to_string_lossy(), "rev-parse", "--show-toplevel"]).unchecked())
            .await
            .ok()?;
    if r.status != 0 {
        return None;
    }
    let path = r.text().trim().to_string();
    if path.is_empty() {
        return None;
    }
    Some(std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(path)))
}

/// The repository's first commit plus the folder inside it, so every
/// worktree of one app shares it. Outside git: the folder's name.
async fn project_identity(root: &Path, repo: Option<&Path>) -> String {
    let folder =
        || format!("folder:{}", root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let Some(repo) = repo else { return folder() };
    let Ok(r) = run(Cmd::new("/usr/bin/git")
        .args(["-C", &root.to_string_lossy(), "rev-list", "--max-parents=0", "HEAD"])
        .unchecked())
    .await
    else {
        return folder();
    };
    if r.status != 0 {
        return folder();
    }
    let text = r.text();
    let mut firsts: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
    firsts.sort();
    let Some(first) = firsts.first() else { return folder() };
    let sub = if root == repo {
        ".".to_string()
    } else {
        root.strip_prefix(repo).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| ".".into())
    };
    format!("git:{}:{sub}", &first[..first.len().min(12)])
}

/// The cheap part of [`compute`]: the project ID alone (one or two git calls).
pub async fn project_id(folder: &str) -> String {
    let root = resolve(folder);
    let repo = git_top_level(&root).await;
    project_identity(&root, repo.as_deref()).await
}

// MARK: Expo

fn expo_fingerprint_cli(root: &Path) -> Option<PathBuf> {
    let cli = root.join("node_modules/@expo/fingerprint/bin/cli.js");
    cli.exists().then_some(cli)
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// `@expo/fingerprint` with the strict preset (the default "balanced" one
/// skips the app version and build number, which are in Info.plist).
async fn expo_inputs(root: &Path, cli: &Path) -> Result<BTreeMap<String, String>, FiosError> {
    let command = format!(
        "cd {} && exec node {} fingerprint:generate --platform ios --preset strict",
        shell_quote(&root.to_string_lossy()),
        shell_quote(&cli.to_string_lossy())
    );
    let cmd = Cmd::new("/bin/sh").args(["-c", &command]).timeout(Duration::from_secs(120)).unchecked();
    let display = cmd.display();
    let r = run(cmd).await?;
    if r.timed_out {
        return Err(FiosError::Timeout { command: display, seconds: 120 });
    }
    let parsed: Option<(String, Vec<serde_json::Value>)> = (r.status == 0)
        .then(|| serde_json::from_slice::<serde_json::Value>(&r.stdout).ok())
        .flatten()
        .and_then(|json| {
            let hash = json.get("hash")?.as_str()?.to_string();
            let sources = json.get("sources")?.as_array()?.clone();
            Some((hash, sources))
        });
    let Some((hash, sources)) = parsed else {
        let why = r.stderr.split('\n').rfind(|l| !l.is_empty()).unwrap_or("no output").to_string();
        return Err(FiosError::app(format!(
            "Could not compute the Expo fingerprint (node node_modules/@expo/fingerprint): {why}. Next: run `npm install` (or bun/yarn install) in {}, check that `node` is on PATH, then try again.",
            root.display()
        )));
    };
    let mut out = BTreeMap::new();
    out.insert("expo:hash".to_string(), hash);
    for s in sources {
        let Some(h) = s.get("hash").and_then(|h| h.as_str()) else { continue };
        let id =
            s.get("filePath").and_then(|v| v.as_str()).or_else(|| s.get("id").and_then(|v| v.as_str())).unwrap_or("?");
        out.insert(format!("expo:{id}"), h.to_string());
    }
    Ok(out)
}

// MARK: Files

/// "file:<path relative to the repo>" -> "<mode>:<git blob id>", for every
/// tracked file and every untracked file git does not ignore. Blob IDs come
/// from the git index for unchanged files and are computed for changed ones,
/// so a clean and a dirty copy of the same content agree.
async fn file_inputs(root: &Path, repo: Option<&Path>) -> Result<BTreeMap<String, String>, FingerprintError> {
    let Some(repo) = repo else { return Ok(walk_inputs(root)) };
    let repo_s = repo.to_string_lossy().into_owned();
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut gitlinks = BTreeSet::new();
    let staged = run(Cmd::new("/usr/bin/git").args(["-C", &repo_s, "ls-files", "-s", "-z"])).await?;
    for entry in split0(&staged.stdout) {
        // "<mode> <blob> <stage>\t<path>"
        let Some(tab) = entry.find('\t') else { continue };
        let meta: Vec<&str> = entry[..tab].split(' ').filter(|s| !s.is_empty()).collect();
        let path = entry[tab + 1..].to_string();
        if meta.len() != 3 {
            continue;
        }
        map.insert(path.clone(), format!("{}:{}", meta[0], meta[1]));
        if meta[0] == "160000" {
            gitlinks.insert(path);
        }
    }
    let status = run(Cmd::new("/usr/bin/git").args([
        "-C",
        &repo_s,
        "--no-optional-locks",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ]))
    .await?;
    let entries = split0(&status.stdout);
    let mut iter = entries.into_iter();
    while let Some(e) = iter.next() {
        if e.chars().count() <= 3 {
            continue;
        }
        let xy: String = e.chars().take(2).collect();
        let path: String = e.chars().skip(3).collect();
        if xy.contains('R') || xy.contains('C') {
            let from = iter.next().unwrap_or_default();
            if xy.contains('R') {
                map.remove(&from);
            }
        }
        if gitlinks.contains(&path) {
            return Err(NotCacheable {
                reason: format!(
                    "The submodule {path} has uncommitted changes, so fast-ios cannot tell what the app is built from. Commit them, or build without the app cache."
                ),
            }
            .into());
        }
        let value = blob_input(&repo.join(&path))?;
        map.insert(path, value);
    }
    Ok(map.into_iter().map(|(p, v)| (format!("file:{p}"), v)).collect())
}

/// Outside git: every file under the folder, skipping build output,
/// dependencies and per-user Xcode state.
fn walk_inputs(root: &Path) -> BTreeMap<String, String> {
    const SKIP: &[&str] =
        &[".git", "node_modules", "build", "DerivedData", "Pods", ".build", ".expo", "xcuserdata", ".swiftpm"];
    let mut out = BTreeMap::new();
    let mut walker = walkdir::WalkDir::new(root).min_depth(1).follow_links(false).into_iter();
    while let Some(entry) = walker.next() {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_dir() {
            if SKIP.contains(&name.as_str()) {
                walker.skip_current_dir();
            }
            continue;
        }
        if name == ".DS_Store" || name.ends_with(".xcuserstate") {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        if let Ok(v) = blob_input(entry.path()) {
            out.insert(format!("file:{}", rel.to_string_lossy()), v);
        }
    }
    out
}

/// "<git mode>:<git blob id>" of a file on disk; "deleted" when missing.
pub fn blob_input(path: &Path) -> std::io::Result<String> {
    if let Ok(target) = std::fs::read_link(path) {
        return Ok(format!("120000:{}", git_blob_id(target.to_string_lossy().as_bytes())));
    }
    if !path.exists() {
        return Ok("deleted".into());
    }
    let data = std::fs::read(path)?;
    Ok(format!("{}:{}", if is_executable(path) { "100755" } else { "100644" }, git_blob_id(&data)))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|m| m.permissions().mode() & 0o100 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    false
}

/// git's blob ID: SHA-1 of "blob <size>\0<content>".
pub fn git_blob_id(data: &[u8]) -> String {
    let mut h = Sha1::new();
    h.update(format!("blob {}\0", data.len()).as_bytes());
    h.update(data);
    hex::encode(h.finalize())
}

/// `.env` and `.env.*` files at the project root and in `ios/`, by content,
/// whether or not git ignores them.
fn env_files(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (dir, prefix) in [(root.to_path_buf(), ""), (root.join("ios"), "ios/")] {
        let Ok(items) = std::fs::read_dir(&dir) else { continue };
        for item in items.filter_map(|e| e.ok()) {
            let name = item.file_name().to_string_lossy().into_owned();
            if name != ".env" && !name.starts_with(".env.") {
                continue;
            }
            if let Ok(v) = blob_input(&dir.join(&name)) {
                out.insert(format!("env:{prefix}{name}"), v);
            }
        }
    }
    out
}

fn last_component(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// Refuses a project whose dependency versions can float: a Podfile without
/// a Podfile.lock, or Swift packages fetched from a URL without a
/// Package.resolved. `read` returns a file's text by its path relative to
/// the repository.
pub fn check_pinned(paths: &[String], read: impl Fn(&str) -> Option<String>) -> Result<(), NotCacheable> {
    let set: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    for p in paths.iter().filter(|p| last_component(p) == "Podfile") {
        let dir = p.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let lock = if dir.is_empty() { "Podfile.lock".to_string() } else { format!("{dir}/Podfile.lock") };
        if !set.contains(lock.as_str()) {
            return Err(NotCacheable {
                reason: format!(
                    "{p} has no Podfile.lock next to it, so pod versions can change between builds. Commit Podfile.lock to use the app cache."
                ),
            });
        }
    }
    let has_resolved = paths.iter().any(|p| last_component(p) == "Package.resolved");
    let fetches = paths.iter().any(|p| {
        if !(p.ends_with("project.pbxproj") || last_component(p) == "Package.swift") {
            return false;
        }
        read(p).is_some_and(|text| text.contains("XCRemoteSwiftPackageReference") || text.contains(".package(url:"))
    });
    if fetches && !has_resolved {
        return Err(NotCacheable {
            reason: "The project fetches Swift packages but has no Package.resolved, so their versions can change between builds. Commit Package.resolved to use the app cache.".into(),
        });
    }
    Ok(())
}

fn split0(data: &[u8]) -> Vec<String> {
    data.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(items: &[(&str, &str)]) -> BTreeMap<String, String> {
        items.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn git_blob_ids_match_git() {
        assert_eq!(git_blob_id(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
        assert_eq!(git_blob_id(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    }

    #[test]
    fn digest_is_stable() {
        // sha256("a=1\nb=2\n")
        assert_eq!(
            digest(&map(&[("b", "2"), ("a", "1")])),
            "4a73850fde34aad40ff8649b93a66523a5fe744357a3931caea0f10609d0d930"
        );
        let fp = AppFingerprint::new(Kind::Files, map(&[("file:a", "100644:x")]), "folder:p".into(), "Debug".into());
        assert_eq!(fp.inputs["kind"], "files");
        assert_eq!(fp.inputs["schema"], "1");
        assert_eq!(fp.inputs["configuration"], "Debug");
        assert_eq!(fp.hash, "b3fa164eff4d90821ca8da25a545bb6c7d5b269eafd444d9e273fab46d7925cc");
        assert_eq!(fp.short().len(), 12);
        let json = fios_core::json::to_string(&fp).unwrap();
        assert!(json.contains(r#""projectID":"folder:p""#) && json.contains(r#""kind":"files""#));
        let back: AppFingerprint = serde_json::from_str(&json).unwrap();
        assert_eq!(back, fp);
    }

    #[test]
    fn diff_names_inputs() {
        let d = FingerprintDiff::new(
            &map(&[("a", "1"), ("b", "1"), ("c", "1")]),
            &map(&[("a", "1"), ("b", "2"), ("d", "1")]),
        );
        assert_eq!(d.changed, ["b"]);
        assert_eq!(d.added, ["d"]);
        assert_eq!(d.removed, ["c"]);
        assert!(FingerprintDiff::new(&map(&[("a", "1")]), &map(&[("a", "1")])).is_empty());
    }

    #[test]
    fn pinned_checks() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let e = check_pinned(&p(&["ios/Podfile"]), |_| None).unwrap_err();
        assert!(e.reason.starts_with("ios/Podfile has no Podfile.lock next to it"));
        assert!(check_pinned(&p(&["ios/Podfile", "ios/Podfile.lock"]), |_| None).is_ok());
        let pkg = |_: &str| Some(".package(url: \"https://x\")".to_string());
        assert!(check_pinned(&p(&["Package.swift"]), pkg).is_err());
        assert!(check_pinned(&p(&["Package.swift", "Package.resolved"]), pkg).is_ok());
        assert!(check_pinned(&p(&["App.xcodeproj/project.pbxproj"]), |_| Some("plain".into())).is_ok());
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    async fn git(dir: &Path, args: &[&str]) {
        run(Cmd::new("git").arg("-C").arg(dir.to_string_lossy()).args(args.iter().copied())).await.unwrap();
    }

    fn git_available() -> bool {
        Path::new("/usr/bin/git").exists()
    }

    #[tokio::test]
    async fn files_kind_in_a_git_repository() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        git(&root, &["init", "-q"]).await;
        git(&root, &["config", "user.email", "t@example.com"]).await;
        git(&root, &["config", "user.name", "t"]).await;
        std::fs::write(root.join("main.swift"), "print(1)\n").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        git(&root, &["add", "."]).await;
        git(&root, &["commit", "-qm", "first"]).await;
        std::fs::write(root.join(".env"), "KEY=1\n").unwrap();
        std::fs::write(root.join("ignored.txt"), "x").unwrap();
        std::fs::write(root.join("new.swift"), "print(2)\n").unwrap();

        let opts = FingerprintOptions { force_files: true, ..Default::default() };
        let a = compute(root.to_str().unwrap(), &opts).await.unwrap();
        assert_eq!(a.kind, Kind::Files);
        assert_eq!(a.inputs["file:main.swift"], format!("100644:{}", git_blob_id(b"print(1)\n")));
        assert_eq!(a.inputs["file:new.swift"], format!("100644:{}", git_blob_id(b"print(2)\n")));
        assert!(a.inputs.contains_key("env:.env"));
        assert!(!a.inputs.contains_key("file:ignored.txt"));
        assert_eq!(a.inputs["arch"], host_arch());
        assert!(a.project_id.starts_with("git:") && a.project_id.ends_with(":."));

        // A dirty edit with the same content keeps the fingerprint; a real change does not.
        let b = compute(root.to_str().unwrap(), &opts).await.unwrap();
        assert_eq!(a.hash, b.hash);
        std::fs::write(root.join("main.swift"), "print(3)\n").unwrap();
        let c = compute(root.to_str().unwrap(), &opts).await.unwrap();
        assert_ne!(a.hash, c.hash);
        assert_eq!(FingerprintDiff::new(&a.inputs, &c.inputs).changed, ["file:main.swift"]);

        // An unpinned Podfile is refused.
        std::fs::write(root.join("Podfile"), "pod 'X'\n").unwrap();
        let e = compute(root.to_str().unwrap(), &opts).await.unwrap_err();
        assert!(matches!(e, FingerprintError::NotCacheable(_)));
    }

    #[tokio::test]
    async fn outside_git_walks_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap().join("Proj");
        std::fs::create_dir_all(root.join("build")).unwrap();
        std::fs::create_dir_all(root.join("Sources")).unwrap();
        std::fs::write(root.join("build/out.o"), "x").unwrap();
        std::fs::write(root.join("Sources/a.swift"), "a").unwrap();
        std::fs::write(root.join(".DS_Store"), "x").unwrap();
        let inputs = walk_inputs(&root);
        assert_eq!(inputs.keys().cloned().collect::<Vec<_>>(), ["file:Sources/a.swift"]);
        assert_eq!(project_id(root.to_str().unwrap()).await.split(':').next(), Some("folder"));
        let e = compute(root.join("nope").to_str().unwrap(), &FingerprintOptions::default()).await.unwrap_err();
        assert_eq!(FiosError::from(e).code(), "app");
    }
}
