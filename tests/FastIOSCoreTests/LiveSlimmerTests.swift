import Foundation
import Synchronization
import Testing
@testable import FastIOSCore

/// A launchctl inside a fake simulator: records every call and answers with
/// the status `answer` gives.
final class FakeSimLaunchctl: Sendable {
    let calls = Mutex<[[String]]>([])
    let answer: @Sendable ([String]) -> Int32

    init(answer: @escaping @Sendable ([String]) -> Int32 = { _ in 0 }) { self.answer = answer }

    var run: LiveSlimmer.Launchctl {
        { [self] _, args in
            calls.withLock { $0.append(args) }
            return (answer(args), "")
        }
    }

    func labels(_ verb: String) -> Set<String> {
        Set(calls.withLock { $0 }.filter { $0.first == verb }.map { String($0[1].dropFirst("system/".count)) })
    }
}

extension StateFile {
@Suite("Live slimming: a running simulator made light without a restart", .serialized)
struct LiveSlimmerTests {
    @Test("Each service is disabled, then booted out; one that was not running still counts as off")
    func disablesThenBootsOut() async {
        let fake = FakeSimLaunchctl { args in args == ["bootout", "system/com.apple.b"] ? 3 : 0 }
        let r = await LiveSlimmer.turnOff("U", labels: ["com.apple.a", "com.apple.b"], launchctl: fake.run)
        #expect(r.stopped == ["com.apple.a"])
        #expect(r.notRunning == ["com.apple.b"])
        #expect(r.failed.isEmpty)
        #expect(r.turnedOff == 2)
        #expect(fake.labels("disable") == ["com.apple.a", "com.apple.b"])
        #expect(fake.labels("bootout") == ["com.apple.a", "com.apple.b"])
    }

    @Test("A service whose disable fails is reported and never booted out")
    func disableFailure() async {
        let fake = FakeSimLaunchctl { args in args[0] == "disable" && args[1] == "system/com.apple.bad" ? 1 : 0 }
        let r = await LiveSlimmer.turnOff("U", labels: ["com.apple.bad", "com.apple.ok"], launchctl: fake.run)
        #expect(r.failed.keys.sorted() == ["com.apple.bad"])
        #expect(!fake.labels("bootout").contains("com.apple.bad"))
        #expect(r.stopped == ["com.apple.ok"])
    }

    @Test("Never-disable services are skipped even when asked for")
    func skipsProtected() async {
        let fake = FakeSimLaunchctl()
        let r = await LiveSlimmer.turnOff("U", labels: ["com.apple.SpringBoard", "com.apple.a"], launchctl: fake.run)
        #expect(r.stopped == ["com.apple.a"])
        #expect(!fake.labels("disable").contains("com.apple.SpringBoard"))
    }

    @Test("makeLight turns off only what is not off yet, and records the simulator")
    func makeLightRecords() async throws {
        TestEnv.ready()
        let udid = TestEnv.fakeUDID()
        defer { TestEnv.cleanUp(udid); try? StateStore.update { $0.devices[udid] = nil } }
        let profile = AutoMode.generalProfile()
        let alreadyOff = profile.disable[0]
        let fake = FakeSimLaunchctl()
        let r = try await LiveSlimmer.makeLight(TestEnv.device(udid), profile: profile, launchctl: fake.run,
                                                live: { _ in [alreadyOff] })
        #expect(r.turnedOff == profile.disableSet.subtracting(NeverDisable.labels.keys).count - 1)
        #expect(!fake.labels("disable").contains(alreadyOff))
        let record = try #require(StateStore.load().devices[udid])
        #expect(record.disabled == profile.disable)
    }

    @Test("makeLight throws, and records nothing, when a service will not turn off")
    func makeLightFailure() async throws {
        TestEnv.ready()
        let udid = TestEnv.fakeUDID()
        defer { TestEnv.cleanUp(udid) }
        let fake = FakeSimLaunchctl { args in args[0] == "disable" ? 1 : 0 }
        await #expect(throws: SimctlError.self) {
            try await LiveSlimmer.makeLight(TestEnv.device(udid), profile: AutoMode.generalProfile(), launchctl: fake.run,
                                            live: { _ in [] })
        }
        #expect(StateStore.load().devices[udid] == nil)
    }

    @Test("A record without a label list gets the general profile; one with a list gets its own list")
    func profileForRecord() {
        let general = AutoMode.generalProfile()
        let old = FastIOSState.DeviceRecord(profileName: "auto: MyApp.app", appPath: nil, disabledCount: 3, updatedAt: Date())
        #expect(AutoMode.profile(for: old, general: general).disable == general.disable)
        #expect(AutoMode.profile(for: nil, general: general).disable == general.disable)
        var withList = old
        withList.disabled = ["com.apple.b", "com.apple.a"]
        let p = AutoMode.profile(for: withList, general: general)
        #expect(p.disable == ["com.apple.a", "com.apple.b"])
        #expect(p.name == "auto: MyApp.app")
    }
}

@Suite("The helper puts back light settings a Mac restart deleted", .serialized)
struct RestoreLostLightTests {
    @Test("A recorded, stopped simulator with no overrides gets its own list written again")
    func stoppedRecorded() async throws {
        TestEnv.ready()
        let udid = TestEnv.fakeUDID()
        defer { TestEnv.cleanUp(udid); try? StateStore.update { $0.devices[udid] = nil } }
        let labels = Array(ServiceCatalog.slimmable.sorted().prefix(5))
        try StateStore.record(udid, profile: SlimProfile(name: "auto: MyApp.app", appPath: nil, keep: [:], disable: labels))
        // macOS emptied /private/var/tmp: no disabled.plist any more.
        TestEnv.cleanUp(udid)
        var lines: [String] = []
        let made = await AutoMode.restoreLostLight(devices: [TestEnv.device(udid, state: "Shutdown")], log: { lines.append($0) })
        #expect(made == [udid])
        #expect(DisabledStore.disabledLabels(udid) == Set(labels))
        #expect(lines.first?.contains("/private/var/tmp") == true)
    }

    @Test("A stopped simulator fast-ios never recorded (made full on purpose) is left alone")
    func stoppedUnrecorded() async {
        TestEnv.ready()
        let udid = TestEnv.fakeUDID()
        defer { TestEnv.cleanUp(udid) }
        let made = await AutoMode.restoreLostLight(devices: [TestEnv.device(udid, state: "Shutdown")], log: { _ in })
        #expect(made.isEmpty)
        #expect(DisabledStore.disabledLabels(udid).isEmpty)
    }

    @Test("A stopped simulator that still has its overrides is not touched")
    func stoppedIntact() async throws {
        TestEnv.ready()
        let udid = TestEnv.fakeUDID()
        defer { TestEnv.cleanUp(udid); try? StateStore.update { $0.devices[udid] = nil } }
        let profile = AutoMode.generalProfile()
        try DisabledStore.apply(udid, disable: profile.disableSet)
        try StateStore.record(udid, profile: profile)
        let made = await AutoMode.restoreLostLight(devices: [TestEnv.device(udid, state: "Shutdown")], log: { _ in })
        #expect(made.isEmpty)
    }

    @Test("A recorded simulator running full is made light in place; one running light is not touched")
    func runningRecorded() async throws {
        TestEnv.ready()
        let full = TestEnv.fakeUDID(), light = TestEnv.fakeUDID()
        defer {
            for u in [full, light] { TestEnv.cleanUp(u) }
            try? StateStore.update { $0.devices[full] = nil; $0.devices[light] = nil }
        }
        let profile = AutoMode.generalProfile()
        try StateStore.record(full, profile: profile)
        try StateStore.record(light, profile: profile)
        let fake = FakeSimLaunchctl()
        let lightSet = profile.disableSet
        let made = await AutoMode.restoreLostLight(
            devices: [TestEnv.device(full, state: "Booted"), TestEnv.device(light, state: "Booted")],
            live: { udid in udid == light ? lightSet : [] }, launchctl: fake.run, log: { _ in })
        #expect(made == [full])
        #expect(!fake.labels("bootout").isEmpty)
    }
}
}
