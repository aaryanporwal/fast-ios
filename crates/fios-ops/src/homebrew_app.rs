//! The menu bar app of a Homebrew install. Homebrew builds `fast-ios.app`
//! into the formula's prefix (`…/Cellar/fast-ios/<version>/fast-ios.app`)
//! and cannot put it in /Applications or open it, so a Homebrew user gets
//! the command but nothing in the menu bar until they open the app
//! themselves. The CLI uses this to say where the app is and how to open it.

/// The app that came with the `fast-ios` at `executable` (symlinks
/// resolved), when that is Homebrew's: the stable `opt` path, which
/// survives `brew upgrade`. None for any other install.
///
/// `/opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios` ->
/// `/opt/homebrew/opt/fast-ios/fast-ios.app`
pub fn app_path(executable: &str) -> Option<String> {
    let marker = "/Cellar/fast-ios/";
    if !executable.ends_with("/bin/fast-ios") {
        return None;
    }
    let at = executable.find(marker)?;
    let brew_prefix = &executable[..at];
    // "<version>/bin/fast-ios"
    let rest = &executable[at + marker.len()..];
    let slash = rest.find('/')?;
    if slash == 0 || &rest[slash..] != "/bin/fast-ios" {
        return None;
    }
    Some(format!("{brew_prefix}/opt/fast-ios/fast-ios.app"))
}

/// Whether the menu bar app (any copy) is running now.
pub fn menu_bar_app_running() -> bool {
    crate::self_update::menu_bar_app_running()
}

/// The line `fast-ios` prints when this is a Homebrew install whose app
/// exists but is not running; None otherwise.
pub fn not_open_hint(executable: &str) -> Option<String> {
    not_open_hint_with(executable, |p| std::path::Path::new(p).exists(), menu_bar_app_running)
}

/// [`not_open_hint`] with the checks passed in.
pub fn not_open_hint_with(
    executable: &str,
    app_exists: impl Fn(&str) -> bool,
    running: impl Fn() -> bool,
) -> Option<String> {
    let app = app_path(executable)?;
    if !app_exists(&app) || running() {
        return None;
    }
    Some(format!("The menu-bar app is not open. Homebrew does not put it in Applications; open it with `open {app}`."))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Homebrew command maps to the app's stable opt path.
    #[test]
    fn app_path_from_cellar() {
        assert_eq!(
            app_path("/opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios").as_deref(),
            Some("/opt/homebrew/opt/fast-ios/fast-ios.app")
        );
        assert_eq!(
            app_path("/usr/local/Cellar/fast-ios/0.4.1_1/bin/fast-ios").as_deref(),
            Some("/usr/local/opt/fast-ios/fast-ios.app")
        );
        assert_eq!(
            app_path("/opt/homebrew/Cellar/fast-ios/HEAD-fadb560/bin/fast-ios").as_deref(),
            Some("/opt/homebrew/opt/fast-ios/fast-ios.app")
        );
    }

    /// Any other install has no Homebrew app.
    #[test]
    fn other_installs() {
        assert_eq!(app_path("/Applications/fast-ios.app/Contents/MacOS/fast-ios"), None);
        assert_eq!(app_path("/Users/me/.local/bin/fast-ios"), None);
        assert_eq!(app_path("/Users/me/src/fast-ios/.build/release/fast-ios"), None);
        assert_eq!(app_path("/opt/homebrew/Cellar/fast-ios/bin/fast-ios"), None);
    }

    /// The hint shows only when the Homebrew app exists and is not running.
    #[test]
    fn hint() {
        let exe = "/opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios";
        let h = not_open_hint_with(exe, |_| true, || false).unwrap();
        assert!(h.contains("open /opt/homebrew/opt/fast-ios/fast-ios.app"));
        assert_eq!(not_open_hint_with(exe, |_| true, || true), None);
        assert_eq!(not_open_hint_with(exe, |_| false, || false), None);
        assert_eq!(not_open_hint_with("/Applications/fast-ios.app/Contents/MacOS/fast-ios", |_| true, || false), None);
    }
}
