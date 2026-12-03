import Foundation
import Testing
@testable import FastIOSCore

/// A Homebrew install gets the app in its prefix, never in /Applications.
@Suite("Homebrew menu-bar app")
struct HomebrewAppTests {
    @Test("a Homebrew command maps to the app's stable opt path")
    func appPathFromCellar() {
        #expect(HomebrewApp.appPath(forExecutable: "/opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios")
                == "/opt/homebrew/opt/fast-ios/fast-ios.app")
        #expect(HomebrewApp.appPath(forExecutable: "/usr/local/Cellar/fast-ios/0.4.1_1/bin/fast-ios")
                == "/usr/local/opt/fast-ios/fast-ios.app")
        #expect(HomebrewApp.appPath(forExecutable: "/opt/homebrew/Cellar/fast-ios/HEAD-fadb560/bin/fast-ios")
                == "/opt/homebrew/opt/fast-ios/fast-ios.app")
    }

    @Test("any other install has no Homebrew app")
    func otherInstalls() {
        #expect(HomebrewApp.appPath(forExecutable: "/Applications/fast-ios.app/Contents/MacOS/fast-ios") == nil)
        #expect(HomebrewApp.appPath(forExecutable: "/Users/me/.local/bin/fast-ios") == nil)
        #expect(HomebrewApp.appPath(forExecutable: "/Users/me/src/fast-ios/.build/release/fast-ios") == nil)
        #expect(HomebrewApp.appPath(forExecutable: "/opt/homebrew/Cellar/fast-ios/bin/fast-ios") == nil)
    }

    @Test("the hint shows only when the Homebrew app exists and is not running")
    func hint() {
        let exe = "/opt/homebrew/Cellar/fast-ios/0.4.2/bin/fast-ios"
        let hint = HomebrewApp.notOpenHint(forExecutable: exe, appExists: { _ in true }, running: { false })
        #expect(hint?.contains("open /opt/homebrew/opt/fast-ios/fast-ios.app") == true)
        #expect(HomebrewApp.notOpenHint(forExecutable: exe, appExists: { _ in true }, running: { true }) == nil)
        #expect(HomebrewApp.notOpenHint(forExecutable: exe, appExists: { _ in false }, running: { false }) == nil)
        #expect(HomebrewApp.notOpenHint(forExecutable: "/Applications/fast-ios.app/Contents/MacOS/fast-ios",
                                        appExists: { _ in true }, running: { false }) == nil)
    }
}
