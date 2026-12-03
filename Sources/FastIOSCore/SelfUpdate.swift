import Foundation

/// `fast-ios update`: how this copy was installed, the newest release on
/// GitHub, and moving to it the same way it was installed.
public enum SelfUpdate {
    public static let repo = "aaryanporwal/fast-ios"
    public static let installScriptURL = "https://raw.githubusercontent.com/\(repo)/main/packaging/install.sh"
    public static let installCommand = "curl -fsSL \(installScriptURL) | bash"
    public static let formula = "\(repo)/fast-ios"

    /// How this copy of the command got onto the Mac.
    public enum Method: Equatable, Sendable {
        /// Homebrew built it (`brew upgrade` updates it). `prefix` is
        /// Homebrew's own folder, such as /opt/homebrew.
        case homebrew(prefix: String)
        /// The command inside fast-ios.app, from the install script or the
        /// DMG. The install script replaces the app in `folder`.
        case app(folder: String)
        /// Anything else, such as a `swift build` in a checkout.
        case other

        /// For `--json`.
        public var id: String {
            switch self {
            case .homebrew: "homebrew"
            case .app: "app"
            case .other: "other"
            }
        }
    }

    /// `executable` is the command's own path with links resolved.
    public static func method(executable: String) -> Method {
        if let r = executable.range(of: "/Cellar/") {
            return .homebrew(prefix: String(executable[..<r.lowerBound]))
        }
        let inApp = "/fast-ios.app/Contents/MacOS/fast-ios"
        if executable.hasSuffix(inApp) {
            return .app(folder: String(executable.dropLast(inApp.count)))
        }
        return .other
    }

    /// "v0.4.2" or "0.4.2" as numbers; nil when it is not a version.
    static func parts(_ version: String) -> [Int]? {
        var v = version.trimmingCharacters(in: .whitespacesAndNewlines)
        if v.hasPrefix("v") { v.removeFirst() }
        let numbers = v.split(separator: ".").map { Int($0) }
        guard !numbers.isEmpty, !numbers.contains(nil) else { return nil }
        return numbers.compactMap { $0 }
    }

    /// True when `candidate` is a later version than `current`.
    public static func isNewer(_ candidate: String, than current: String) -> Bool {
        guard let a = parts(candidate), let b = parts(current) else { return false }
        for i in 0..<max(a.count, b.count) {
            let x = i < a.count ? a[i] : 0, y = i < b.count ? b[i] : 0
            if x != y { return x > y }
        }
        return false
    }

    /// The newest release's version, without a leading "v". FASTIOS_LATEST_VERSION
    /// replaces the GitHub lookup (for tests).
    public static func latestVersion() async throws -> String {
        if let pinned = ProcessInfo.processInfo.environment["FASTIOS_LATEST_VERSION"], !pinned.isEmpty {
            return pinned.hasPrefix("v") ? String(pinned.dropFirst()) : pinned
        }
        let url = "https://api.github.com/repos/\(repo)/releases/latest"
        let result: ShellResult
        do {
            result = try await Shell.run("/usr/bin/curl", ["-fsSL", "-H", "Accept: application/vnd.github+json", url], timeout: 30)
        } catch {
            throw SelfUpdateError("Could not ask GitHub for the newest release of fast-ios. Check your internet connection and try again.")
        }
        guard let object = try? JSONSerialization.jsonObject(with: result.stdout) as? [String: Any],
              let tag = object["tag_name"] as? String, parts(tag) != nil else {
            throw SelfUpdateError("GitHub did not say which release of fast-ios is the newest. Try again in a minute.")
        }
        return tag.hasPrefix("v") ? String(tag.dropFirst()) : tag
    }

    /// The menu-bar app is running.
    public static func menuBarAppRunning() -> Bool {
        ProcessTable.all().contains { $0.name == "FastIOSBar" }
    }

    /// Runs `executable` with its output on this process's stderr (and stdout,
    /// unless `outputToStderr`), so the person sees the installer as it works.
    /// Returns the exit status.
    public static func runVisible(_ executable: String, _ arguments: [String], environment: [String: String] = [:],
                                  outputToStderr: Bool) throws -> Int32 {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: executable)
        p.arguments = arguments
        p.environment = ProcessInfo.processInfo.environment.merging(environment) { _, new in new }
        p.standardInput = FileHandle.nullDevice
        p.standardOutput = outputToStderr ? FileHandle.standardError : FileHandle.standardOutput
        p.standardError = FileHandle.standardError
        fflush(nil)  // what this process printed comes first
        try p.run()
        p.waitUntilExit()
        return p.terminationStatus
    }

    /// `<executable> --version` as a bare version, or nil.
    public static func installedVersion(_ executable: String) async -> String? {
        guard let r = try? await Shell.run(executable, ["--version"], check: false, timeout: 20), r.status == 0 else { return nil }
        let text = r.text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard text.hasPrefix("fast-ios ") else { return nil }
        return String(text.dropFirst("fast-ios ".count))
    }
}

public struct SelfUpdateError: Error, LocalizedError, Sendable {
    public let message: String
    public init(_ message: String) { self.message = message }
    public var errorDescription: String? { message }
}
