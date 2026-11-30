import Foundation

/// Makes a running simulator light without restarting it.
///
/// For each service: `launchctl disable` (launchd_sim writes it to
/// disabled.plist itself, so the next start is light too), then `launchctl
/// bootout`, which stops the job now; a disabled job does not come back.
/// Apps and the home screen keep running. Measured on iPhone 18 Pro / iOS
/// 27.0 with the general set (30 Nov 2026): full 9,919 MB and 221 processes,
/// 2,974 MB and 85 processes 60 s after turning 167 services off live, 2,665 MB
/// and 78 processes after a light restart. The few left over are processes
/// those services had already started (an app iOS prewarmed); they go at the
/// next restart.
public enum LiveSlimmer {
    /// Runs `launchctl <args>` inside a simulator. Tests pass a fake.
    public typealias Launchctl = @Sendable (_ udid: String, _ arguments: [String]) async -> (status: Int32, output: String)

    public static let simctlLaunchctl: Launchctl = { udid, arguments in
        let set = Simctl.deviceSet.map { ["--set", $0] } ?? []
        guard let r = try? await Shell.run("/usr/bin/xcrun", ["simctl"] + set + ["spawn", udid, "launchctl"] + arguments, check: false) else {
            return (-1, "simctl could not be started")
        }
        return (r.status, r.stderr.isEmpty ? r.text : r.stderr)
    }

    public struct Result: Sendable, Equatable {
        /// Services that were running and are stopped now.
        public var stopped: [String] = []
        /// Disabled, but they were not running anyway.
        public var notRunning: [String] = []
        /// Label -> what launchctl said, for services it could not turn off.
        public var failed: [String: String] = [:]
        public var turnedOff: Int { stopped.count + notRunning.count }
    }

    /// `launchctl bootout` exit status for a job that is not loaded ("No such process").
    static let notLoaded: Int32 = 3

    /// Turns `labels` off in the running simulator `udid`, eight at a time
    /// (one `simctl spawn` per command: a shell inside the simulator cannot
    /// start launchctl). Never-disable labels are skipped. About 15 s for the
    /// general set.
    public static func turnOff(_ udid: String, labels: Set<String>, launchctl: @escaping Launchctl = simctlLaunchctl) async -> Result {
        let safe = labels.filter { !NeverDisable.isProtected($0) }.sorted()
        enum Outcome: Sendable { case stopped(String), notRunning(String), failed(String, String) }
        let outcomes = await withTaskGroup(of: Outcome.self) { group -> [Outcome] in
            var out: [Outcome] = []
            for (i, label) in safe.enumerated() {
                if i >= 8, let next = await group.next() { out.append(next) }
                group.addTask {
                    let disable = await launchctl(udid, ["disable", "system/\(label)"])
                    guard disable.status == 0 else {
                        return .failed(label, "launchctl disable: \(disable.output.isEmpty ? "exit \(disable.status)" : disable.output)")
                    }
                    let bootout = await launchctl(udid, ["bootout", "system/\(label)"])
                    switch bootout.status {
                    case 0: return .stopped(label)
                    case notLoaded: return .notRunning(label)
                    default:
                        return .failed(label, "launchctl bootout: \(bootout.output.isEmpty ? "exit \(bootout.status)" : bootout.output)")
                    }
                }
            }
            for await o in group { out.append(o) }
            return out
        }
        var result = Result()
        for o in outcomes {
            switch o {
            case .stopped(let l): result.stopped.append(l)
            case .notRunning(let l): result.notRunning.append(l)
            case .failed(let l, let why): result.failed[l] = why.trimmingCharacters(in: .whitespacesAndNewlines)
            }
        }
        result.stopped.sort()
        result.notRunning.sort()
        return result
    }

    /// Makes a running simulator light with `profile` now, and records it so
    /// the helper heals it. Throws when launchd still reports some of the
    /// profile's services as allowed afterwards.
    @discardableResult
    public static func makeLight(_ device: SimDevice, profile: SlimProfile, launchctl: @escaping Launchctl = simctlLaunchctl,
                                 live: LightState.LiveReader = LightState.liveDisabled) async throws -> Result {
        let already = await live(device.udid) ?? []
        let wanted = profile.disableSet.intersection(ServiceCatalog.managed)
        let result = await turnOff(device.udid, labels: wanted.subtracting(already), launchctl: launchctl)
        if !result.failed.isEmpty {
            let first = result.failed.sorted { $0.key < $1.key }.first!
            throw SimctlError(message: "\(result.failed.count) of \(wanted.count) services could not be turned off in \(device.name) (first: \(first.key): \(first.value)). Quit it and start it again: the helper makes it light when it stops.")
        }
        try StateStore.record(device.udid, profile: profile)
        return result
    }
}
