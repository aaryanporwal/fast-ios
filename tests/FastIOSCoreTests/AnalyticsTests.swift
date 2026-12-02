import Foundation
import Testing
@testable import FastIOSCore

@Suite("Anonymous analytics")
struct AnalyticsTests {
    @Test("UUIDv7: version 7, RFC variant, time first")
    func uuidV7() throws {
        let early = Analytics.uuidV7(at: Date(timeIntervalSince1970: 1_700_000_000))
        let late = Analytics.uuidV7(at: Date(timeIntervalSince1970: 1_800_000_000))
        #expect(UUID(uuidString: early) != nil)
        #expect(early.count == 36)
        #expect(Array(early)[14] == "7")
        #expect("89ab".contains(Array(early)[19]))
        #expect(early < late)
    }

    @Test("MCP error types are fixed codes, never the message")
    func errorTypes() {
        #expect(MCPAnalytics.errorType(InvalidArguments("arguments.udid is required.")) == "validation")
        #expect(MCPAnalytics.errorType(UsageError("secret path /Users/x")) == "validation")
        #expect(MCPAnalytics.errorType(CancellationError()) == "cancelled")
    }

    @Test("Tests never send: FASTIOS_STATE_DIR or CI turns analytics off")
    func offInTests() {
        _ = TestEnv.ready()
        #expect(!Analytics.status.isOn)
    }
}
