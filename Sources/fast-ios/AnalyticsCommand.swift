import FastIOSCore
import Foundation

/// The one usage event per command, recorded when the process exits so the
/// commands that end with `exit()` are counted too.
enum CLIAnalytics {
    struct Run {
        var command: String
        var json: Bool
        var started: Date
        var clock: ContinuousClock.Instant
        var errorCode: String?
    }

    static let current = Locked<Run?>(nil)

    /// Commands with their own events (`mcp`) or none (the background helper).
    static let skipped: Set<String> = ["mcp", "_agent"]
    /// Commands main.swift runs that have no CLISpec entry.
    static let otherKnown: Set<String> = ["home", "help", "heal", "repairs", "shot", "version", "on", "off"]

    static func start(_ command: String, json: Bool) {
        guard !skipped.contains(command) else { return }
        // Only fast-ios's own command names, never a mistyped word.
        let known = CLISpec.find(command) != nil || MCPTools.named(command) != nil || otherKnown.contains(command)
        current.withLock { $0 = Run(command: known ? command : "unknown", json: json, started: Date(), clock: .now) }
        atexit { CLIAnalytics.finish() }
    }

    static func failed(_ error: Error) {
        current.withLock { $0?.errorCode = JSONOutput.classify(error).code }
    }

    static func finish() {
        guard let run = current.withLock({ (r: inout Run?) -> Run? in let taken = r; r = nil; return taken }) else { return }
        let (secs, atto) = (ContinuousClock.now - run.clock).components
        Analytics.capture("cli_command", [
            "command": .string(run.command),
            "ok": .bool(run.errorCode == nil),
            "error_code": run.errorCode.map { .string($0) } ?? .null,
            "json": .bool(run.json),
            "duration_ms": .double(Double(secs) * 1000 + Double(atto) / 1e15),
        ], at: run.started)
        Analytics.flushIfDue()
    }
}

/// `fast-ios analytics [on|off|status]`.
func runAnalyticsCommand(_ words: [String], json: Bool) throws {
    let positional = words.filter { !$0.hasPrefix("-") }
    switch positional.first {
    case nil, "status": break
    case "on": try Analytics.setEnabled(true)
    case "off": try Analytics.setEnabled(false)
    case let other?: throw UsageError("analytics takes on, off or status, not \(other). Nothing was changed.")
    }
    let status = Analytics.status
    if json {
        let reason: JSONValue = switch status {
        case .on: .null
        case .off(let r), .unavailable(let r): .string(r)
        }
        let v: JSONValue = ["schemaVersion": .int(Int64(JSONOutput.schemaVersion)), "on": .bool(status.isOn), "reason": reason]
        print(try JSONOutput.encode(v, pretty: true))
        return
    }
    switch status {
    case .on:
        print("Anonymous usage analytics is on. Turn it off with: fast-ios analytics off")
    case .off(let reason):
        print("Anonymous usage analytics is off (\(reason)).")
    case .unavailable(let reason):
        print("Anonymous usage analytics is not sending anything here (\(reason)).")
    }
    print(Style.dim("What is sent, and what never is: fast-ios analytics --help"))
}
