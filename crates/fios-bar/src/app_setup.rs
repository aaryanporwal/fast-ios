//! Facts about the running app, "Open at login", and putting the `fast-ios`
//! command on the PATH.

use std::path::{Path, PathBuf};

pub use gpui_status_item::login_item::{self, LoginItemState};

/// The app bundle this binary runs from, if it is bundled.
pub fn bundle_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // .../fast-ios.app/Contents/MacOS/FastIOSBar
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// The `fast-ios` command line tool shipped inside the app, if this is a
/// bundled build (a `cargo run` build has none).
pub fn embedded_cli() -> Option<PathBuf> {
    let path = bundle_dir()?.join("Contents/MacOS/fast-ios");
    is_executable(&path).then_some(path)
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Where `fast-ios` was linked, and whether that folder is on the PATH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// The link (or someone else's install that already works).
    pub link: PathBuf,
    /// False when the folder is not on the user's PATH; the copy says how
    /// to add it.
    pub on_path: bool,
}

/// The folders tried, in order: Homebrew's, /usr/local/bin, then
/// ~/.local/bin. `FASTIOS_BIN_DIR` replaces them (tests and packaging).
pub fn candidates() -> Vec<PathBuf> {
    if let Ok(dir) = std::env::var("FASTIOS_BIN_DIR")
        && !dir.is_empty()
    {
        return vec![PathBuf::from(dir)];
    }
    let mut dirs = vec![PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/bin"));
    }
    dirs
}

/// Where the tool is installed now, if anywhere.
pub fn installed() -> Option<PathBuf> {
    candidates().into_iter().map(|d| d.join("fast-ios")).find(|p| p.exists())
}

/// Links this app's `fast-ios` into the first writable folder.
pub fn install_cli() -> Result<Installed, String> {
    let source = embedded_cli()
        .ok_or("This build has no command line tool inside it. Install fast-ios with Homebrew instead.")?;
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let path_env = std::env::var("PATH").unwrap_or_default();
    install_into(&candidates(), &source, &home, &path_env)
}

/// [`install_cli`] with its inputs spelled out, for tests.
pub fn install_into(dirs: &[PathBuf], source: &Path, home: &Path, path_env: &str) -> Result<Installed, String> {
    let on_path_dirs: Vec<&str> = path_env.split(':').collect();
    for dir in dirs {
        let is_home = !home.as_os_str().is_empty() && dir.starts_with(home);
        if is_home {
            let _ = std::fs::create_dir_all(dir);
        }
        if !is_writable_dir(dir) {
            continue;
        }
        let on_path = !is_home || on_path_dirs.iter().any(|p| Path::new(p) == dir);
        let link = dir.join("fast-ios");
        let target = std::fs::read_link(&link).ok();
        let ours = target.as_ref().is_some_and(|t| t.to_string_lossy().contains(".app/Contents/MacOS/fast-ios"));
        if (link.exists() || target.is_some()) && !ours {
            // Someone else's install, such as Homebrew's link into its
            // Cellar: leave it, it already works.
            return Ok(Installed { link, on_path });
        }
        if target.is_some() {
            std::fs::remove_file(&link).map_err(|e| format!("Could not replace {}: {e}", link.display()))?;
        }
        std::os::unix::fs::symlink(source, &link).map_err(|e| format!("Could not link {}: {e}", link.display()))?;
        return Ok(Installed { link, on_path });
    }
    Err("No folder on your PATH can be written without a password.".into())
}

fn is_writable_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    // Try it: permission bits do not tell about ACLs or read-only volumes.
    let probe = dir.join(format!(".fios-bar-probe-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Xcode's Simulator app, if Xcode is where macOS usually puts it.
pub fn simulator_app() -> Option<PathBuf> {
    let candidates = [
        "/Applications/Xcode.app/Contents/Developer/Applications/Simulator.app",
        "/Applications/Xcode-beta.app/Contents/Developer/Applications/Simulator.app",
    ];
    candidates.iter().map(PathBuf::from).find(|p| p.exists())
}

/// Opens an app or file with Launch Services (`open`).
pub fn open_path(path: &Path) {
    if let Err(e) = std::process::Command::new("/usr/bin/open").arg(path).spawn() {
        tracing::warn!("could not open {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fios-bar-setup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn links_into_the_first_writable_folder() {
        let root = scratch("link");
        let source = root.join("fast-ios.app/Contents/MacOS/fast-ios");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, "").unwrap();
        let missing = root.join("missing");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let got = install_into(&[missing, bin.clone()], &source, Path::new("/nonexistent-home"), "").unwrap();
        assert_eq!(got.link, bin.join("fast-ios"));
        assert!(got.on_path, "folders outside home count as on the PATH");
        assert_eq!(std::fs::read_link(&got.link).unwrap(), source);
        // Again: our own link is replaced, not an error.
        let again = install_into(std::slice::from_ref(&bin), &source, Path::new("/nonexistent-home"), "").unwrap();
        assert_eq!(again, got);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn leaves_someone_elses_install() {
        let root = scratch("other");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("fast-ios"), "#!/bin/sh\n").unwrap();
        let got =
            install_into(std::slice::from_ref(&bin), Path::new("/x.app/Contents/MacOS/fast-ios"), Path::new("/h"), "")
                .unwrap();
        assert_eq!(std::fs::read_to_string(&got.link).unwrap(), "#!/bin/sh\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn home_folder_reports_path() {
        let home = scratch("home");
        let local = home.join(".local/bin");
        let source = home.join("src");
        std::fs::write(&source, "").unwrap();
        let got = install_into(std::slice::from_ref(&local), &source, &home, "/usr/bin").unwrap();
        assert!(!got.on_path);
        std::fs::remove_file(&got.link).unwrap();
        let got = install_into(std::slice::from_ref(&local), &source, &home, &format!("/usr/bin:{}", local.display()))
            .unwrap();
        assert!(got.on_path);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn no_writable_folder() {
        let err = install_into(&[PathBuf::from("/nonexistent/bin")], Path::new("/s"), Path::new("/h"), "").unwrap_err();
        assert!(err.contains("PATH"));
    }
}
