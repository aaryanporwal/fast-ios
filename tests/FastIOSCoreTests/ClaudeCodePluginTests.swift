import Foundation
import Testing
@testable import FastIOSCore

@Suite("Connect Claude Code")
struct ClaudeCodePluginTests {
    let home = URL(fileURLWithPath: "/tmp/test-home")

    @Test func findsClaudeInTheUsualFoldersBeforePath() {
        let env = ["PATH": "/usr/bin:/custom/bin"]
        let found = ClaudeCodePlugin.findClaude(environment: env, home: home) {
            $0 == "/custom/bin/claude" || $0 == "/opt/homebrew/bin/claude"
        }
        #expect(found?.path == "/opt/homebrew/bin/claude")
    }

    @Test func fallsBackToPath() {
        let found = ClaudeCodePlugin.findClaude(environment: ["PATH": "/usr/bin:/custom/bin"], home: home) {
            $0 == "/custom/bin/claude"
        }
        #expect(found?.path == "/custom/bin/claude")
    }

    @Test func homeInstallerComesFirst() {
        let found = ClaudeCodePlugin.findClaude(environment: [:], home: home) { _ in true }
        #expect(found?.path == "/tmp/test-home/.local/bin/claude")
    }

    @Test func overrideReplacesTheSearch() {
        let env = ["FASTIOS_CLAUDE_PATH": "/nowhere/claude", "PATH": "/usr/bin"]
        #expect(ClaudeCodePlugin.findClaude(environment: env, home: home) { $0 != "/nowhere/claude" } == nil)
        #expect(ClaudeCodePlugin.findClaude(environment: env, home: home) { _ in true }?.path == "/nowhere/claude")
    }

    @Test func loginShellOutputSkipsProfileNoise() {
        let output = "Welcome back!\n/tmp/test-home/.nvm/versions/node/v22/bin/claude\n"
        #expect(ClaudeCodePlugin.pathFromShell(output) { _ in true }?.path == "/tmp/test-home/.nvm/versions/node/v22/bin/claude")
        #expect(ClaudeCodePlugin.pathFromShell("claude not found\n") { _ in true } == nil)
    }

    @Test func readsThePluginList() throws {
        let missing = Data(#"[{"id":"expo@claude-plugins-official","enabled":true}]"#.utf8)
        let on = Data(#"[{"id":"fast-ios@fast-ios","version":"0.1.0","scope":"user","enabled":true}]"#.utf8)
        let off = Data(#"[{"id":"fast-ios@fast-ios","enabled":false}]"#.utf8)
        #expect(try ClaudeCodePlugin.pluginState(listJSON: Data("[]".utf8)) == .missing)
        #expect(try ClaudeCodePlugin.pluginState(listJSON: missing) == .missing)
        #expect(try ClaudeCodePlugin.pluginState(listJSON: on) == .enabled)
        #expect(try ClaudeCodePlugin.pluginState(listJSON: off) == .disabled)
        #expect(throws: (any Error).self) { try ClaudeCodePlugin.pluginState(listJSON: Data("No plugins".utf8)) }
    }

    @Test func stepsUseUserScopeAndTheFixedNames() {
        let steps = ClaudeCodePlugin.connectSteps(source: "aaryanporwal/fast-ios", state: .missing)
        #expect(steps.map(\.arguments) == [
            ["plugin", "marketplace", "add", "--scope", "user", "aaryanporwal/fast-ios"],
            ["plugin", "install", "--scope", "user", "fast-ios@fast-ios"],
        ])
        let disabled = ClaudeCodePlugin.connectSteps(source: "/tmp/m", state: .disabled)
        #expect(disabled.last?.arguments == ["plugin", "enable", "--scope", "user", "fast-ios@fast-ios"])
    }

    @Test func marketplaceOverride() {
        #expect(ClaudeCodePlugin.marketplaceSource([:]) == "aaryanporwal/fast-ios")
        #expect(ClaudeCodePlugin.marketplaceSource(["FASTIOS_PLUGIN_MARKETPLACE": ""]) == "aaryanporwal/fast-ios")
        #expect(ClaudeCodePlugin.marketplaceSource(["FASTIOS_PLUGIN_MARKETPLACE": "/tmp/m"]) == "/tmp/m")
    }

    @Test func errorTextPrefersStderrAndDropsColour() {
        let both = ShellResult(status: 1, stdout: Data("progress".utf8), stderr: "\u{1B}[31m✘ Marketplace not found\u{1B}[0m\n")
        #expect(ClaudeCodePlugin.errorText(both) == "✘ Marketplace not found")
        let outOnly = ShellResult(status: 1, stdout: Data("✘ Failed\n".utf8), stderr: "  ")
        #expect(ClaudeCodePlugin.errorText(outOnly) == "✘ Failed")
        #expect(ClaudeCodePlugin.errorText(ShellResult(status: 3, stdout: Data(), stderr: "")) == "It exited with status 3 and printed nothing.")
    }
}
