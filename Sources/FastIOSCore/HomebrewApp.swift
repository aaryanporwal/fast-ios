import Foundation

/// The menu-bar app of a Homebrew install. Homebrew builds `fast-ios.app`
/// into the formula's prefix (`…/Cellar/fast-ios/<version>/fast-ios.app`) and
/// cannot put it in /Applications or open it, so a Homebrew user gets the
/// command but no tiger in the menu bar until they open the app themselves.
/// The CLI uses this to say where the app is and how to open it.
public enum HomebrewApp {
    /// The app that came with the `fast-ios` at `executable` (symlinks
    /// resolved), when that is Homebrew's: the stable `opt` path, which
    /// survives `brew upgrade`. Nil for any other install.
    ///
    ///     /opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios
    ///     → /opt/homebrew/opt/fast-ios/fast-ios.app
    public static func appPath(forExecutable executable: String) -> String? {
        let marker = "/Cellar/fast-ios/"
        guard executable.hasSuffix("/bin/fast-ios"), let range = executable.range(of: marker) else { return nil }
        let brewPrefix = executable[..<range.lowerBound]
        let rest = executable[range.upperBound...]  // "<version>/bin/fast-ios"
        guard let slash = rest.firstIndex(of: "/"), rest[slash...] == "/bin/fast-ios", slash > rest.startIndex else { return nil }
        return "\(brewPrefix)/opt/fast-ios/fast-ios.app"
    }

    /// Whether the menu-bar app (any copy) is running now.
    public static func menuBarAppRunning() -> Bool {
        ProcessTable.all().contains { $0.name == "FastIOSBar" }
    }

    /// The line `fast-ios` prints when this is a Homebrew install whose app
    /// exists but is not running; nil otherwise.
    public static func notOpenHint(forExecutable executable: String, appExists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) },
                                   running: () -> Bool = { HomebrewApp.menuBarAppRunning() }) -> String? {
        guard let app = appPath(forExecutable: executable), appExists(app), !running() else { return nil }
        return "The menu-bar app is not open. Homebrew does not put it in Applications; open it with `open \(app)`."
    }
}
