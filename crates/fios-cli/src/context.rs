//! What every command handler gets: the command line, the global modes and
//! the device set.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use fios_core::FiosError;

/// How a command reaches the engine. Wave 2 decides per call: the daemon
/// over its socket when it runs, else the engine in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The engine runs in this process (no daemon, or not reachable).
    Direct,
    /// `fiosd` answers over its Unix socket.
    Daemon,
}

#[derive(Debug, Clone)]
pub struct Ctx {
    /// Every word after the program name, as given.
    pub argv: Vec<String>,
    /// `--json` anywhere on the command line: JSON output, JSON errors.
    pub json: bool,
    /// `--verbose` anywhere on the command line.
    pub verbose: bool,
    /// A person at a terminal (not `--json`, stderr is a terminal): shorter
    /// waits, a Simulator window after `run`, plain progress lines.
    pub is_person: bool,
    /// `--set <path>`, resolved and created. None: the default device set.
    pub device_set: Option<PathBuf>,
    pub mode: Mode,
}

impl Ctx {
    pub fn new(argv: Vec<String>) -> Self {
        let json = argv.iter().any(|a| a == "--json");
        let verbose = argv.iter().any(|a| a == "--verbose");
        let is_person = !json && std::io::stderr().is_terminal();
        // FASTIOS_DEVICE_SET from the environment counts as `--set`.
        let device_set = std::env::var("FASTIOS_DEVICE_SET").ok().filter(|s| !s.is_empty()).map(PathBuf::from);
        Self { argv, json, verbose, is_person, device_set, mode: Mode::Direct }
    }

    /// The device set as simctl's `--set` argument, if any.
    pub fn device_set_str(&self) -> Option<String> {
        self.device_set.as_ref().map(|p| p.to_string_lossy().into_owned())
    }

    /// This program's own path, symlinks resolved (what `on` records for
    /// the helper). Not argv[0]: run from PATH that is the bare word.
    pub fn executable_path(&self) -> String {
        std::env::current_exe()
            .ok()
            .and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "fast-ios".into())
    }
}

/// `--set <path>`: the folder, `~` expanded and `.`/`..` collapsed, created
/// when missing. A file there is refused.
pub fn use_device_set(path: &str) -> Result<PathBuf, FiosError> {
    let expanded = fios_host::paths::expand_tilde(path);
    let absolute =
        if expanded.is_absolute() { expanded } else { std::env::current_dir().unwrap_or_default().join(expanded) };
    let full = fios_host::paths::standardize(&absolute);
    let shown = full.display().to_string();
    if full.exists() {
        if !full.is_dir() {
            return Err(FiosError::simulator(format!(
                "{shown} is a file, not a folder. Pass a folder for --set, or leave --set out to use your normal simulators."
            )));
        }
    } else if let Err(e) = std::fs::create_dir_all(&full) {
        return Err(FiosError::simulator(format!(
            "Could not create the folder {shown} for --set ({e}). Pick a folder you can write to."
        )));
    }
    Ok(full)
}

/// A path with the home folder shown as `~`, so output that people paste or
/// record never carries their user name.
pub fn tilde(path: &str) -> String {
    let home = fios_host::paths::home();
    let home = home.to_string_lossy();
    if path == home {
        return "~".into();
    }
    match path.strip_prefix(&format!("{home}/")) {
        Some(rest) => format!("~/{rest}"),
        None => path.to_string(),
    }
}

/// A path for messages.
pub fn show(path: &Path) -> String {
    path.display().to_string()
}
