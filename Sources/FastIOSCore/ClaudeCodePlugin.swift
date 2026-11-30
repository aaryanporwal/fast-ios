import Foundation

/// Installs the fast-ios plugin into Claude Code by running the `claude`
/// command line tool, so the menu-bar app can offer it as one button:
///
///     claude plugin marketplace add --scope user aaryanporwal/fast-ios
///     claude plugin install --scope user fast-ios@fast-ios
///
/// Both commands do nothing when the step is already done, so Connect always
/// runs both. `FASTIOS_PLUGIN_MARKETPLACE` replaces the marketplace source (a
/// local folder, for testing a plugin that is not on GitHub yet), and
/// `FASTIOS_CLAUDE_PATH` replaces the search for `claude` (a path that does not
/// exist shows the "not found" state).
public enum ClaudeCodePlugin {
    public static let pluginID = "fast-ios@fast-ios"
    public static let defaultMarketplace = "aaryanporwal/fast-ios"

    /// Whether the plugin is in `claude plugin list`.
    public enum PluginState: Equatable, Sendable { case missing, disabled, enabled }

    public enum Status: Equatable, Sendable {
        case notFound
        case notConnected(claude: URL)
        case connected(claude: URL)
    }

    public static func marketplaceSource(_ env: [String: String] = ProcessInfo.processInfo.environment) -> String {
        if let source = env["FASTIOS_PLUGIN_MARKETPLACE"], !source.isEmpty { return source }
        return defaultMarketplace
    }

    // MARK: Finding claude

    /// Where the Claude Code installers put `claude`. An app opened from
    /// Finder gets a PATH of /usr/bin:/bin:/usr/sbin:/sbin, so the PATH alone
    /// rarely finds it.
    public static func candidates(home: URL) -> [URL] {
        [home.appendingPathComponent(".local/bin/claude"),
         home.appendingPathComponent(".claude/local/claude"),
         URL(fileURLWithPath: "/opt/homebrew/bin/claude"),
         URL(fileURLWithPath: "/usr/local/bin/claude")]
    }

    /// The first `claude` in the usual install folders, then on PATH.
    public static func findClaude(environment env: [String: String] = ProcessInfo.processInfo.environment,
                                  home: URL = FileManager.default.homeDirectoryForCurrentUser,
                                  isExecutable: (String) -> Bool = { FileManager.default.isExecutableFile(atPath: $0) }) -> URL? {
        if let forced = env["FASTIOS_CLAUDE_PATH"] {
            return isExecutable(forced) ? URL(fileURLWithPath: forced) : nil
        }
        let onPath = (env["PATH"] ?? "").split(separator: ":").map { URL(fileURLWithPath: String($0)).appendingPathComponent("claude") }
        return (candidates(home: home) + onPath).first { isExecutable($0.path) }
    }

    /// `findClaude`, then the user's login shell, which reads their profile
    /// and so has their full PATH (nvm, asdf, a custom npm prefix).
    public static func locate() async -> URL? {
        let env = ProcessInfo.processInfo.environment
        if let url = findClaude(environment: env) { return url }
        guard env["FASTIOS_CLAUDE_PATH"] == nil else { return nil }
        let shell = env["SHELL"].flatMap { $0.isEmpty ? nil : $0 } ?? "/bin/zsh"
        guard let result = try? await Shell.run(shell, ["-l", "-c", "command -v claude"], check: false, timeout: 5),
              result.status == 0 else { return nil }
        return pathFromShell(result.text)
    }

    /// The last line of a login shell's output that is an executable path;
    /// profiles can print other lines first.
    public static func pathFromShell(_ output: String,
                                     isExecutable: (String) -> Bool = { FileManager.default.isExecutableFile(atPath: $0) }) -> URL? {
        output.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .last { $0.hasPrefix("/") && isExecutable($0) }
            .map(URL.init(fileURLWithPath:))
    }

    // MARK: Status

    /// Reads `claude plugin list --json`: an array of `{ "id", "enabled" }`.
    public static func pluginState(listJSON: Data) throws -> PluginState {
        struct Entry: Decodable { let id: String; let enabled: Bool? }
        let entries = try JSONDecoder().decode([Entry].self, from: listJSON)
        guard let entry = entries.first(where: { $0.id == pluginID }) else { return .missing }
        return entry.enabled == false ? .disabled : .enabled
    }

    public static func status() async -> Status {
        guard let claude = await locate() else { return .notFound }
        guard let result = try? await runClaude(claude, ["plugin", "list", "--json"], timeout: 30),
              result.status == 0, let state = try? pluginState(listJSON: result.stdout) else {
            return .notConnected(claude: claude)
        }
        return state == .enabled ? .connected(claude: claude) : .notConnected(claude: claude)
    }

    // MARK: Connecting

    public struct Step: Equatable, Sendable {
        /// Shown while the step runs.
        public let title: String
        public let arguments: [String]
    }

    public static func connectSteps(source: String, state: PluginState) -> [Step] {
        var steps = [
            Step(title: "Adding the fast-ios marketplace", arguments: ["plugin", "marketplace", "add", "--scope", "user", source]),
            Step(title: "Installing the fast-ios plugin", arguments: ["plugin", "install", "--scope", "user", pluginID]),
        ]
        // Installing an installed plugin leaves it switched off.
        if state == .disabled {
            steps.append(Step(title: "Turning the plugin on", arguments: ["plugin", "enable", "--scope", "user", pluginID]))
        }
        return steps
    }

    /// Runs the steps in order and stops at the first that fails, throwing
    /// its own output.
    public static func connect(claude: URL, source: String = marketplaceSource(),
                               progress: @escaping @Sendable (String) async -> Void) async throws {
        var state = PluginState.missing
        if let list = try? await runClaude(claude, ["plugin", "list", "--json"], timeout: 30), list.status == 0 {
            state = (try? pluginState(listJSON: list.stdout)) ?? .missing
        }
        for step in connectSteps(source: source, state: state) {
            await progress(step.title)
            let result: ShellResult
            do {
                // A marketplace from GitHub is a git clone.
                result = try await runClaude(claude, step.arguments, timeout: 180)
            } catch {
                throw ConnectError(command: commandLine(step.arguments), output: error.localizedDescription)
            }
            if result.status != 0 {
                throw ConnectError(command: commandLine(step.arguments), output: errorText(result))
            }
        }
    }

    public struct ConnectError: Error, LocalizedError, Sendable {
        public let command: String
        public let output: String
        public var errorDescription: String? { "\(command) failed: \(output)" }
    }

    static func commandLine(_ arguments: [String]) -> String { (["claude"] + arguments).joined(separator: " ") }

    /// What the tool said: stderr, else stdout, without colour codes.
    public static func errorText(_ result: ShellResult) -> String {
        let text = [result.stderr, result.text]
            .map { stripANSI($0).trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty }
        return text ?? "It exited with status \(result.status) and printed nothing."
    }

    static func stripANSI(_ s: String) -> String {
        s.replacingOccurrences(of: "\u{1B}\\[[0-9;?]*[A-Za-z]", with: "", options: .regularExpression)
    }

    /// Runs `claude` with no terminal: stdin is empty, and git and ssh are told
    /// never to prompt, so nothing can ask for a password and hang.
    static func runClaude(_ claude: URL, _ arguments: [String], timeout: TimeInterval) async throws -> ShellResult {
        let path = ([claude.deletingLastPathComponent().path, "/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"]
            + (ProcessInfo.processInfo.environment["PATH"] ?? "").split(separator: ":").map(String.init))
        var seen = Set<String>()
        let env = [
            "PATH": path.filter { seen.insert($0).inserted }.joined(separator: ":"),
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_SSH_COMMAND": "ssh -o BatchMode=yes",
            "NO_COLOR": "1",
        ]
        return try await Shell.run(claude.path, arguments, check: false, environment: env, timeout: timeout)
    }
}
