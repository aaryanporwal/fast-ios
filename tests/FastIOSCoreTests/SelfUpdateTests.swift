import Foundation
import Testing
@testable import FastIOSCore

@Suite("fast-ios update")
struct SelfUpdateTests {
    @Test("Finds how fast-ios was installed from the command's own path")
    func method() {
        #expect(SelfUpdate.method(executable: "/opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios") == .homebrew(prefix: "/opt/homebrew"))
        #expect(SelfUpdate.method(executable: "/usr/local/Cellar/fast-ios/0.4.2/fast-ios.app/Contents/MacOS/fast-ios")
                == .homebrew(prefix: "/usr/local"))
        #expect(SelfUpdate.method(executable: "/Applications/fast-ios.app/Contents/MacOS/fast-ios") == .app(folder: "/Applications"))
        #expect(SelfUpdate.method(executable: "/Users/me/Applications/fast-ios.app/Contents/MacOS/fast-ios")
                == .app(folder: "/Users/me/Applications"))
        #expect(SelfUpdate.method(executable: "/Users/me/code/fast-ios/.build/debug/fast-ios") == .other)
        #expect(SelfUpdate.method(executable: "/Users/me/.build/fast-ios.app/Contents/MacOS/FastIOSBar") == .other)
    }

    @Test("Compares versions by number, with or without a leading v")
    func versions() {
        #expect(SelfUpdate.isNewer("v0.4.3", than: "0.4.2"))
        #expect(SelfUpdate.isNewer("0.10.0", than: "0.9.9"))
        #expect(SelfUpdate.isNewer("1.0", than: "0.9.9"))
        #expect(!SelfUpdate.isNewer("0.4.2", than: "0.4.2"))
        #expect(!SelfUpdate.isNewer("0.4.2", than: "0.4.2.0"))
        #expect(!SelfUpdate.isNewer("0.4.1", than: "0.4.2"))
        #expect(!SelfUpdate.isNewer("nightly", than: "0.4.2"))
    }

    @Test("update --check --json says when this is the newest release, without the network")
    func checkUpToDate() throws {
        guard CLIBinaryTests.binary != nil else { Issue.record("fast-ios was not built next to the tests"); return }
        let state = TestEnv.temp().appendingPathComponent("state")
        try FileManager.default.createDirectory(at: state, withIntermediateDirectories: true)
        let r = try CLIBinaryTests.run(["update", "--check", "--json"], stateDir: state, env: ["FASTIOS_LATEST_VERSION": "v0.0.1"])
        #expect(r.status == 0, "\(r.out)\(r.err)")
        let json = try JSONDecoder().decode(JSONValue.self, from: Data(r.out.utf8))
        #expect(json["updateAvailable"]?.bool == false)
        #expect(json["updated"]?.bool == false)
        #expect(json["latest"]?.string == "0.0.1")
    }

    @Test("update --check says a newer release is out, and changes nothing")
    func checkNewer() throws {
        guard CLIBinaryTests.binary != nil else { Issue.record("fast-ios was not built next to the tests"); return }
        let state = TestEnv.temp().appendingPathComponent("state")
        try FileManager.default.createDirectory(at: state, withIntermediateDirectories: true)
        let r = try CLIBinaryTests.run(["update", "--check"], stateDir: state, env: ["FASTIOS_LATEST_VERSION": "999.0.0"])
        #expect(r.status == 0, "\(r.out)\(r.err)")
        #expect(r.out.contains("fast-ios 999.0.0 is out"))
    }
}
