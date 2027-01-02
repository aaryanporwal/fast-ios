//! `fast-ios run --mac`: compile an iOS app with Mac Catalyst and open it on
//! this Mac, for what the Simulator cannot do (Metal ray tracing).
//!
//! No project file is changed and no Apple account is used: the Catalyst
//! settings go on the xcodebuild command line, and the app is signed "to run
//! locally" with [`ENTITLEMENTS`] in place of its own. Push, app groups and
//! the like need a provisioning profile, and macOS refuses to start an app
//! that claims them without one.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fios_core::FiosError;
use fios_core::units::{fmt1, tenths};
use fios_host::shell::{Cmd, run};
use fios_host::{fsx, paths};
use fios_inspect::fingerprint::host_arch;
use fios_sim::Log;
use serde::Serialize;
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

/// The sandbox gives the app its own data folder. Without it an app's
/// "Documents" is the person's own Documents folder.
const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.security.app-sandbox</key>
	<true/>
	<key>com.apple.security.network.client</key>
	<true/>
	<key>com.apple.security.network.server</key>
	<true/>
	<key>com.apple.security.files.user-selected.read-write</key>
	<true/>
	<key>com.apple.security.get-task-allow</key>
	<true/>
</dict>
</plist>
"#;

/// What `run --mac` does.
#[derive(Debug, Clone, PartialEq)]
pub struct MacRunRequest {
    /// A project folder, an .xcworkspace or .xcodeproj, or a built Mac .app.
    pub app: String,
    pub scheme: Option<String>,
    pub configuration: String,
    pub launch: bool,
    /// Open the window behind the others.
    pub background: bool,
    /// How long the app has to appear, and then to stay up.
    pub start_wait: Duration,
    pub settle: Duration,
}

impl MacRunRequest {
    pub fn new(app: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            scheme: None,
            configuration: "Debug".into(),
            launch: true,
            background: false,
            start_wait: Duration::from_secs(20),
            settle: Duration::from_secs(2),
        }
    }
}

/// `run --mac --json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MacRunOutput {
    pub schema_version: i64,
    /// Always "mac".
    pub platform: String,
    pub app: String,
    pub bundle_identifier: Option<String>,
    /// False for a built .app passed with --app.
    pub compiled: bool,
    pub launched: bool,
    pub pid: Option<i32>,
    /// The file with what the app prints (stdout and stderr).
    pub log: Option<String>,
    pub seconds: MacRunTimings,
}

/// Seconds, to one decimal.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MacRunTimings {
    pub compile: f64,
    pub launch: f64,
    pub total: f64,
}

/// An Xcode project or workspace.
#[derive(Debug, Clone, PartialEq)]
struct Project {
    path: PathBuf,
    workspace: bool,
}

impl Project {
    fn at(path: PathBuf) -> Option<Self> {
        match path.extension()?.to_str()? {
            "xcworkspace" => Some(Self { path, workspace: true }),
            "xcodeproj" => Some(Self { path, workspace: false }),
            _ => None,
        }
    }
    fn args(&self) -> [String; 2] {
        let flag = if self.workspace { "-workspace" } else { "-project" };
        [flag.into(), self.path.to_string_lossy().into_owned()]
    }
    fn name(&self) -> String {
        self.path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    }
}

/// The project in `folder`, or in its `ios` folder (Expo, React Native). A
/// workspace wins: with CocoaPods the project alone does not compile.
fn find_project(folder: &Path) -> Result<Project, FiosError> {
    for dir in [folder.to_path_buf(), folder.join("ios")] {
        let mut all: Vec<Project> =
            std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|e| Project::at(e.path())).collect();
        if all.iter().any(|p| p.workspace) {
            all.retain(|p| p.workspace);
        }
        all.sort_by(|a, b| a.path.cmp(&b.path));
        match all.len() {
            0 => {}
            1 => return Ok(all.remove(0)),
            _ => {
                let names: Vec<String> = all.iter().map(|p| p.path.display().to_string()).collect();
                return Err(FiosError::app(format!(
                    "{} has more than one Xcode project: {}. Pass the one to compile with --app.",
                    dir.display(),
                    names.join(", ")
                )));
            }
        }
    }
    Err(FiosError::app(format!(
        "No Xcode project or workspace in {0} or {0}/ios. Run fast-ios from the project folder, or pass --app <folder, .xcodeproj or .xcworkspace>.",
        folder.display()
    )))
}

/// The scheme to compile: the only one, or the one named like the project.
fn pick_scheme(list: &str, project: &str) -> Result<String, FiosError> {
    let json: serde_json::Value = serde_json::from_str(list).unwrap_or_default();
    let schemes: Vec<&str> = ["project", "workspace"]
        .iter()
        .filter_map(|k| json[k]["schemes"].as_array())
        .flatten()
        .filter_map(|s| s.as_str())
        .collect();
    match schemes.as_slice() {
        [] => Err(FiosError::app(format!("{project} has no shared scheme. Open it in Xcode once, or pass --scheme."))),
        [one] => Ok(one.to_string()),
        many => many.iter().find(|s| **s == project).map(|s| s.to_string()).ok_or_else(|| {
            FiosError::app(format!("{project} has more than one scheme: {}. Pass one with --scheme.", many.join(", ")))
        }),
    }
}

/// The xcodebuild arguments.
///
/// xcodebuild checks `-destination` against the project file before it reads
/// settings from the command line, so a project that does not list Mac
/// Catalyst is refused. Naming the SDK and its variant skips that check.
/// EFFECTIVE_PLATFORM_NAME makes the app look for its Swift packages in the
/// folder they are compiled into.
fn compile_args(
    project: &Project,
    scheme: &str,
    configuration: &str,
    derived: &Path,
    entitlements: &Path,
) -> Vec<String> {
    let mut args: Vec<String> = project.args().into();
    args.extend(["-scheme", scheme, "-configuration", configuration, "-sdk", "macosx"].map(String::from));
    args.extend(["-derivedDataPath".into(), derived.to_string_lossy().into_owned()]);
    args.extend(
        [
            "SDK_VARIANT=iosmac",
            "SUPPORTS_MACCATALYST=YES",
            "EFFECTIVE_PLATFORM_NAME=-maccatalyst",
            "CODE_SIGN_STYLE=Manual",
            "CODE_SIGN_IDENTITY=-",
            "DEVELOPMENT_TEAM=",
            "PROVISIONING_PROFILE_SPECIFIER=",
        ]
        .map(String::from),
    );
    args.push(format!("ARCHS={}", host_arch()));
    args.push(format!("CODE_SIGN_ENTITLEMENTS={}", entitlements.display()));
    args.push("build".into());
    args
}

/// The error lines of a failed compile, and what to do about a library that
/// has no Catalyst version.
fn compile_failure(output: &str, log: &Path) -> FiosError {
    let mut errors: Vec<&str> = Vec::new();
    for line in output.lines().map(str::trim) {
        if (line.contains("error:") || line.starts_with("ld: ")) && !errors.contains(&line) {
            errors.push(line);
        }
    }
    let blocked = errors.iter().any(|l| {
        let l = l.to_lowercase();
        l.contains("no library for this platform") || l.contains("maccatalyst") || l.contains("mac catalyst")
    });
    let hint = if blocked {
        " A library or API in the app has no Mac Catalyst version, so this app cannot use --mac as it is. Leave it out of Catalyst builds (`#if !targetEnvironment(macCatalyst)`), or use `fast-ios run` for the Simulator."
    } else {
        ""
    };
    let shown = if errors.is_empty() {
        let lines: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(10)..].join("\n")
    } else {
        errors[..errors.len().min(10)].join("\n")
    };
    FiosError::app(format!("The app did not compile for the Mac.{hint}\n{shown}\nFull log: {}", log.display()))
}

/// The newest .app directly in `products`, leaving test runners out.
fn built_app(products: &Path) -> Option<PathBuf> {
    std::fs::read_dir(products)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "app") && !p.to_string_lossy().ends_with("-Runner.app"))
        .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

/// `~/Library/Caches/fast-ios/mac`: compiled files and logs. Not the state
/// folder: its path has a space, which breaks some projects' build scripts.
fn folder() -> PathBuf {
    fios_cache::folder().with_file_name("mac")
}

/// The name of a project's folder in [`folder`]: readable, and its own for
/// each path, so two worktrees of one app do not share compiled files.
fn slot(path: &Path) -> String {
    let hash = Sha256::digest(path.to_string_lossy().as_bytes());
    let short: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{}-{short}", path.file_stem().unwrap_or_default().to_string_lossy())
}

/// Bundle ID and executable of a Mac app.
fn mac_app(app: &Path) -> Result<(Option<String>, PathBuf), FiosError> {
    let info = plist::from_file::<_, plist::Value>(app.join("Contents/Info.plist"))
        .ok()
        .and_then(plist::Value::into_dictionary)
        .ok_or_else(|| {
            FiosError::app(format!(
                "{} is not a Mac app. --mac needs one compiled with Mac Catalyst: pass the project folder and fast-ios compiles it.",
                app.display()
            ))
        })?;
    let text = |k: &str| info.get(k).and_then(plist::Value::as_string).map(String::from);
    let executable = text("CFBundleExecutable")
        .ok_or_else(|| FiosError::app(format!("{} has no CFBundleExecutable.", app.display())))?;
    Ok((text("CFBundleIdentifier"), app.join("Contents/MacOS").join(executable)))
}

/// The processes that run `executable`.
async fn pids(executable: &Path) -> Result<Vec<i32>, FiosError> {
    let out = run(Cmd::new("/bin/ps").args(["-axww", "-o", "pid=,comm="])).await?.text();
    let path = executable.to_string_lossy();
    Ok(out
        .lines()
        .filter_map(|l| l.trim().split_once(' '))
        .filter(|(_, comm)| comm.trim() == path)
        .filter_map(|(pid, _)| pid.parse().ok())
        .collect())
}

async fn compile(r: &MacRunRequest, given: &Path, log: Log<'_>) -> Result<PathBuf, FiosError> {
    let project = match Project::at(given.to_path_buf()) {
        Some(p) => p,
        None => find_project(given)?,
    };
    let scheme = match &r.scheme {
        Some(s) => s.clone(),
        None => {
            let list =
                run(Cmd::new("/usr/bin/xcrun").args(["xcodebuild", "-list", "-json"]).args(project.args())).await?;
            pick_scheme(&list.text(), &project.name())?
        }
    };
    let root = folder().join(slot(&project.path));
    std::fs::create_dir_all(&root)?;
    let entitlements = root.join("run.entitlements");
    fsx::write_atomic(&entitlements, ENTITLEMENTS.as_bytes())?;
    let derived = root.join("DerivedData");

    log(&format!("Compiling {scheme} for this Mac with Mac Catalyst…"));
    let args = compile_args(&project, &scheme, &r.configuration, &derived, &entitlements);
    let result = run(Cmd::new("/usr/bin/xcrun").arg("xcodebuild").args(args).unchecked()).await?;
    let output = format!("{}\n{}", result.text(), result.stderr);
    let compile_log = root.join("compile.log");
    fsx::write_atomic(&compile_log, output.as_bytes())?;
    if !result.ok() {
        return Err(compile_failure(&output, &compile_log));
    }
    let products = derived.join("Build/Products").join(format!("{}-maccatalyst", r.configuration));
    built_app(&products).ok_or_else(|| {
        FiosError::app(format!(
            "{scheme} compiled, but there is no .app in {}. Pass the app's scheme with --scheme.",
            products.display()
        ))
    })
}

/// Opens the app and returns its process ID. What it prints goes to `log_file`.
async fn open(r: &MacRunRequest, app: &Path, executable: &Path, log_file: &Path) -> Result<i32, FiosError> {
    // An instance that still runs has the old code.
    for pid in pids(executable).await? {
        run(Cmd::new("/bin/kill").arg(pid.to_string()).unchecked()).await?;
    }
    let file = log_file.to_string_lossy();
    fsx::write_atomic(log_file, b"")?;
    let mut cmd = Cmd::new("/usr/bin/open").args(["-n", "--stdout", &file, "--stderr", &file]);
    // Print at once: output to a file waits in a buffer otherwise.
    cmd = cmd.args(["--env", "NSUnbufferedIO=YES"]);
    if r.background {
        cmd = cmd.arg("-g");
    }
    let old = pids(executable).await?;
    run(cmd.arg(app.to_string_lossy())).await?;

    let printed = || {
        let text = std::fs::read_to_string(log_file).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let tail = lines[lines.len().saturating_sub(10)..].join("\n");
        let said = if tail.is_empty() { "It printed nothing.".into() } else { format!("It printed:\n{tail}") };
        // UIKit's own reason (no scene life cycle, say) is only in the system log.
        let name = executable.file_name().unwrap_or_default().to_string_lossy();
        format!(
            "{said}\nThe system log may say why: /usr/bin/log show --last 2m --predicate 'process == \"{name}\" AND messageType >= error'"
        )
    };
    let start = Instant::now();
    let pid = loop {
        if let Some(pid) = pids(executable).await?.into_iter().find(|p| !old.contains(p)) {
            break pid;
        }
        if start.elapsed() >= r.start_wait {
            return Err(FiosError::app(format!("The app did not start, or quit at once. {}", printed())));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    tokio::time::sleep(r.settle).await;
    if !pids(executable).await?.contains(&pid) {
        return Err(FiosError::app(format!("The app opened and then quit. {}", printed())));
    }
    Ok(pid)
}

/// Compiles the app when it is a project, then opens it.
pub async fn run_mac(r: &MacRunRequest, log: Log<'_>) -> Result<MacRunOutput, FiosError> {
    let start = Instant::now();
    let given = paths::expand_tilde(&r.app);
    // ps shows real paths: /private/tmp, not /tmp.
    let given = given
        .canonicalize()
        .map_err(|_| FiosError::app(format!("{} does not exist. Nothing was compiled.", given.display())))?;
    let is_app = given.extension().is_some_and(|e| e == "app");
    let app = if is_app { given } else { compile(r, &given, log).await?.canonicalize()? };
    let compile_seconds = if is_app { 0.0 } else { tenths(start.elapsed().as_secs_f64()) };
    let (bundle_identifier, executable) = mac_app(&app)?;
    if !is_app {
        log(&format!("Compiled in {} s.", fmt1(compile_seconds)));
    }

    let launch_start = Instant::now();
    let (mut pid, mut log_file) = (None, None);
    if r.launch {
        let dir = folder().join(slot(&app));
        std::fs::create_dir_all(&dir)?;
        let file = dir.join("app.log");
        pid = Some(open(r, &app, &executable, &file).await?);
        log_file = Some(file.to_string_lossy().into_owned());
    }
    Ok(MacRunOutput {
        schema_version: fios_core::SCHEMA_VERSION,
        platform: "mac".into(),
        app: app.to_string_lossy().into_owned(),
        bundle_identifier,
        compiled: !is_app,
        launched: pid.is_some(),
        pid,
        log: log_file,
        seconds: MacRunTimings {
            compile: compile_seconds,
            launch: tenths(launch_start.elapsed().as_secs_f64()),
            total: tenths(start.elapsed().as_secs_f64()),
        },
    })
}
