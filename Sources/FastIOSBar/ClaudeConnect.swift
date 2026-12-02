import FastIOSCore
import Foundation
import Observation

/// "Connect Claude Code": installs the fast-ios plugin into Claude Code, so
/// the agent runs apps on light simulators. One instance, shared by the
/// onboarding and the Options menu.
@MainActor
@Observable
final class ClaudeConnect {
    enum Status: Equatable { case checking, notFound, notConnected, connected }

    private(set) var status: Status = .checking
    /// The step running now; nil when nothing runs.
    private(set) var working: String?
    /// The failed command and what it printed.
    private(set) var error: String?
    /// Set when Connect finished in this run of the app.
    private(set) var justConnected = false
    private var claude: URL?
    /// `--claude-working` is showing: nothing runs.
    private var fixed = false

    var isWorking: Bool { working != nil }

    func refresh() {
        guard working == nil, !fixed else { return }
        Task {
            let found = await ClaudeCodePlugin.status()
            guard working == nil else { return }
            apply(found)
        }
    }

    func connect() {
        guard working == nil, !fixed else { return }
        error = nil
        working = "Looking for Claude Code"
        Task {
            if claude == nil { claude = await ClaudeCodePlugin.locate() }
            guard let claude else {
                working = nil
                status = .notFound
                return
            }
            do {
                try await ClaudeCodePlugin.connect(claude: claude) { title in
                    await MainActor.run { self.working = title }
                }
                working = "Checking the plugin"
                let after = await ClaudeCodePlugin.status()
                apply(after)
                Analytics.capture("claude_code_connect", ["ok": .bool(status == .connected)])
                if status == .connected {
                    justConnected = true
                } else {
                    error = "The commands finished, but `claude plugin list` does not show \(ClaudeCodePlugin.pluginID) as on."
                }
            } catch {
                Analytics.capture("claude_code_connect", ["ok": false])
                self.error = error.localizedDescription
            }
            working = nil
        }
    }

    func dismissError() { error = nil }

    private func apply(_ found: ClaudeCodePlugin.Status) {
        switch found {
        case .notFound: claude = nil; status = .notFound
        case .notConnected(let url): claude = url; status = .notConnected
        case .connected(let url): claude = url; status = .connected
        }
    }

    /// `--claude-working`: the progress row, which a real Connect shows for
    /// only a second or two.
    func showWorkingFixture() {
        fixed = true
        status = .notConnected
        working = "Installing the fast-ios plugin"
    }
}
