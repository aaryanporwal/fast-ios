import Foundation

/// Anonymous usage analytics, sent to PostHog. On by default; one switch
/// turns it off for the app, the command and the MCP server together.
///
/// What is sent: which command, app action or MCP tool ran, whether it
/// worked, how long it took, the fast-ios version, the macOS version, the
/// Mac's CPU type, and (for MCP) the agent's name and version. Every event
/// carries a random install ID made on this Mac, never a name, email, path,
/// app, simulator, argument or error text. No person profiles are made.
///
/// Off when any of these holds:
/// - `fast-ios analytics off`, or Options > Share Anonymous Usage Data in the app
/// - `FASTIOS_NO_ANALYTICS=1` or `DO_NOT_TRACK=1`
/// - `CI` is set, or `FASTIOS_STATE_DIR` is set (the tests use it)
/// - no PostHog project token is built in
///
/// Events go to a queue file first, so a command never waits for the network.
/// The menu-bar app and the MCP server send the queue every few minutes; the
/// command sends it itself only when it has grown large or old.
public enum Analytics {
    // MARK: Configuration

    /// The PostHog project token (public, write-only: it can send events but
    /// read nothing). Empty turns analytics off. `FASTIOS_POSTHOG_TOKEN`
    /// overrides it, for testing against another project.
    static let builtInToken = ""
    /// PostHog ingestion host: us.i.posthog.com or eu.i.posthog.com.
    static let builtInHost = "https://us.i.posthog.com"

    static var token: String {
        let env = ProcessInfo.processInfo.environment["FASTIOS_POSTHOG_TOKEN"] ?? ""
        return env.isEmpty ? builtInToken : env
    }

    static var host: String {
        let env = ProcessInfo.processInfo.environment["FASTIOS_POSTHOG_HOST"] ?? ""
        return env.isEmpty ? builtInHost : env
    }

    /// Who is sending: "cli", "app" or "mcp", and the fast-ios version.
    /// Set once at start-up.
    public static func configure(source: String, version: String) {
        state.withLock { $0.source = source; $0.version = version }
    }

    /// Records nothing more in this process: for screenshot and demo runs
    /// of the app, whose clicks are not real use.
    public static func suspend() {
        state.withLock { $0.suspended = true }
    }

    // MARK: The switch

    public enum Status: Sendable, Equatable {
        case on
        /// Turned off by the user (setting or environment), with the reason.
        case off(String)
        /// Not available in this build or environment, with the reason.
        case unavailable(String)

        public var isOn: Bool { self == .on }
    }

    /// Whether events are recorded, and if not, why.
    public static var status: Status {
        let env = ProcessInfo.processInfo.environment
        func set(_ key: String) -> Bool {
            guard let v = env[key]?.lowercased(), !v.isEmpty else { return false }
            return !["0", "false", "no"].contains(v)
        }
        if set("FASTIOS_NO_ANALYTICS") { return .off("FASTIOS_NO_ANALYTICS is set") }
        if set("DO_NOT_TRACK") { return .off("DO_NOT_TRACK is set") }
        if settings().enabled == false { return .off("turned off with `fast-ios analytics off` or in the app") }
        if env["CI"] != nil { return .unavailable("CI is set") }
        if env["FASTIOS_STATE_DIR"] != nil { return .unavailable("FASTIOS_STATE_DIR is set") }
        if token.isEmpty { return .unavailable("this build has no analytics project") }
        return .on
    }

    /// The saved choice: true or false once someone chose, nil before.
    public static var savedChoice: Bool? { settings().enabled }

    /// Turns analytics on or off for the app, the command and the MCP server.
    /// Turning it off also deletes events not yet sent.
    public static func setEnabled(_ on: Bool) throws {
        var s = settings()
        s.enabled = on
        try save(s)
        if !on { try? FileManager.default.removeItem(at: queueURL) }
    }

    // MARK: Recording

    /// Records an event. Never throws, never blocks on the network.
    /// `properties` must be strings, numbers or booleans: no free text.
    public static func capture(_ event: String, _ properties: [String: JSONValue] = [:],
                               at time: Date = Date(), sessionID: String? = nil) {
        guard status.isOn, !state.withLock({ $0.suspended }) else { return }
        let (source, version) = state.withLock { ($0.source, $0.version) }
        var props = properties
        props["source"] = .string(source)
        props["fast_ios_version"] = .string(version)
        props["os_version"] = .string(osVersion)
        props["arch"] = .string(arch)
        props["$lib"] = "fast-ios"
        props["$lib_version"] = .string(version)
        // Anonymous: no person profile, no location from the IP address.
        props["$process_person_profile"] = false
        props["$geoip_disable"] = true
        if let sessionID { props["$session_id"] = .string(sessionID) }
        props["distinct_id"] = .string(installID)
        let e: JSONValue = [
            "event": .string(event),
            "uuid": .string(uuidV7(at: time)),
            "timestamp": .string(iso(time)),
            "properties": .object(props),
        ]
        append(e)
    }

    // MARK: Sending

    /// Sends queued events when the queue has grown large or old. For the
    /// command, at exit: usually returns at once.
    public static func flushIfDue(timeout: TimeInterval = 2) {
        guard status.isOn,
              let attrs = try? FileManager.default.attributesOfItem(atPath: queueURL.path),
              let size = attrs[.size] as? Int, size > 0 else { return }
        let created = (attrs[.creationDate] as? Date) ?? Date()
        if size > 64_000 || Date().timeIntervalSince(created) > 24 * 3600 {
            flush(timeout: timeout)
        }
    }

    /// Sends every queued event, waiting at most `timeout`. Events that fail
    /// to send go back in the queue; events older than a week are dropped.
    public static func flush(timeout: TimeInterval = 10) {
        guard status.isOn else { return }
        let fm = FileManager.default
        // Claim the queue with a rename, so two processes never send the same events.
        let claimed = queueURL.deletingLastPathComponent()
            .appendingPathComponent("analytics-sending-\(ProcessInfo.processInfo.processIdentifier)-\(UUID().uuidString).jsonl")
        guard (try? fm.moveItem(at: queueURL, to: claimed)) != nil else { return }
        defer { try? fm.removeItem(at: claimed) }
        guard let data = try? Data(contentsOf: claimed) else { return }
        let weekAgo = Date().addingTimeInterval(-7 * 24 * 3600)
        let events: [JSONValue] = data.split(separator: UInt8(ascii: "\n")).compactMap { line in
            guard let e = try? JSONDecoder().decode(JSONValue.self, from: Data(line)) else { return nil }
            if let t = e["timestamp"]?.string, let d = parseISO(t), d < weekAgo { return nil }
            return e
        }
        guard !events.isEmpty else { return }
        for start in stride(from: 0, to: events.count, by: 200) {
            let chunk = Array(events[start..<min(start + 200, events.count)])
            if !send(chunk, timeout: timeout) {
                for e in events[start...] { append(e) }
                break
            }
        }
    }

    /// Sends the queue every `interval` while the process runs (app, MCP server).
    public static func startPeriodicFlush(every interval: TimeInterval = 300) {
        guard status.isOn else { return }
        // A plain dispatch timer: flush blocks while it sends, so it stays
        // off Swift's cooperative threads.
        let timer = DispatchSource.makeTimerSource(queue: .global(qos: .utility))
        timer.schedule(deadline: .now() + interval, repeating: interval)
        timer.setEventHandler { flush() }
        timer.resume()
        flushTimer.withLock { $0 = timer }
    }

    static let flushTimer = Locked<DispatchSourceTimer?>(nil)

    /// One POST to PostHog's batch endpoint. True when PostHog took it, or
    /// refused it for good (a bad request is not retried).
    static func send(_ batch: [JSONValue], timeout: TimeInterval) -> Bool {
        guard let url = URL(string: host + "/batch/") else { return true }
        let body: JSONValue = ["api_key": .string(token), "historical_migration": false, "batch": .array(batch)]
        guard let data = try? JSONEncoder().encode(body) else { return true }
        var request = URLRequest(url: url, timeoutInterval: timeout)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("fast-ios", forHTTPHeaderField: "User-Agent")
        request.httpBody = data
        let done = DispatchSemaphore(value: 0)
        let result = Locked(false)
        URLSession.shared.dataTask(with: request) { _, response, error in
            if error == nil, let code = (response as? HTTPURLResponse)?.statusCode {
                // 2xx: taken. 4xx other than 408/429: will never be taken.
                result.withLock { $0 = (200..<300).contains(code) || ((400..<500).contains(code) && code != 408 && code != 429) }
            }
            done.signal()
        }.resume()
        _ = done.wait(timeout: .now() + timeout + 1)
        return result.withLock { $0 }
    }

    // MARK: Storage

    struct Settings: Codable {
        var enabled: Bool?
        var installID: String?
        var suspended = false
    }

    /// `analytics.json` beside state.json: the switch and the install ID.
    static var settingsURL: URL { StateStore.url.deletingLastPathComponent().appendingPathComponent("analytics.json") }

    /// `~/Library/Caches/fast-ios/analytics-queue.jsonl`: events not yet sent.
    static var queueURL: URL {
        let base = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("fast-ios", isDirectory: true).appendingPathComponent("analytics-queue.jsonl")
    }

    static func settings() -> Settings {
        guard let data = try? Data(contentsOf: settingsURL),
              let s = try? JSONDecoder().decode(Settings.self, from: data) else { return Settings() }
        return s
    }

    static func save(_ s: Settings) throws {
        try FileManager.default.createDirectory(at: settingsURL.deletingLastPathComponent(), withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        try encoder.encode(s).write(to: settingsURL, options: .atomic)
    }

    /// A random ID made the first time an event is recorded on this Mac.
    static var installID: String {
        if let id = state.withLock({ $0.installID }) { return id }
        var s = settings()
        let id = s.installID ?? UUID().uuidString.lowercased()
        if s.installID == nil {
            s.installID = id
            try? save(s)
        }
        state.withLock { $0.installID = id }
        return id
    }

    /// Appends one event as one line. A single small `write` with O_APPEND,
    /// so lines from several processes never mix.
    static func append(_ event: JSONValue) {
        guard var line = try? JSONEncoder().encode(event) else { return }
        line.append(UInt8(ascii: "\n"))
        try? FileManager.default.createDirectory(at: queueURL.deletingLastPathComponent(), withIntermediateDirectories: true)
        let fd = open(queueURL.path, O_WRONLY | O_APPEND | O_CREAT, 0o600)
        guard fd >= 0 else { return }
        defer { close(fd) }
        _ = line.withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
    }

    // MARK: Helpers

    struct State {
        var source = "cli"
        var version = "unknown"
        var installID: String?
    }

    static let state = Locked(State())

    static var osVersion: String {
        let v = ProcessInfo.processInfo.operatingSystemVersion
        return "\(v.majorVersion).\(v.minorVersion)"
    }

    static var arch: String {
        #if arch(arm64)
        "arm64"
        #else
        "x86_64"
        #endif
    }

    static func iso(_ date: Date) -> String {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.string(from: date)
    }

    static func parseISO(_ text: String) -> Date? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.date(from: text) ?? ISO8601DateFormatter().date(from: text)
    }

    /// A UUIDv7: 48 bits of Unix milliseconds, then random bits.
    public static func uuidV7(at date: Date = Date()) -> String {
        var bytes = [UInt8](repeating: 0, count: 16)
        for i in 0..<16 { bytes[i] = UInt8.random(in: 0...255) }
        let ms = UInt64(max(0, date.timeIntervalSince1970 * 1000))
        for i in 0..<6 { bytes[i] = UInt8((ms >> (8 * (5 - i))) & 0xFF) }
        bytes[6] = (bytes[6] & 0x0F) | 0x70
        bytes[8] = (bytes[8] & 0x3F) | 0x80
        let hex = bytes.map { String(format: "%02x", $0) }.joined()
        let c = Array(hex)
        return "\(String(c[0..<8]))-\(String(c[8..<12]))-\(String(c[12..<16]))-\(String(c[16..<20]))-\(String(c[20..<32]))"
    }
}

/// A value behind a lock, safe to share between threads.
public final class Locked<Value>: @unchecked Sendable {
    private var value: Value
    private let lock = NSLock()
    public init(_ value: Value) { self.value = value }
    public func withLock<T>(_ body: (inout Value) throws -> T) rethrows -> T {
        lock.lock(); defer { lock.unlock() }
        return try body(&value)
    }
}
