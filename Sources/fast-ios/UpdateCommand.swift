import FastIOSCore
import Foundation

/// `fast-ios update [--check]`: move to the newest release, the same way this
/// copy was installed (the install script for the app, `brew upgrade` for
/// Homebrew). A copy built from a checkout says how to update it instead.
func runUpdateCommand(checkOnly: Bool) async throws {
    let config = cliAutoConfig()
    let method = SelfUpdate.method(executable: config.executablePath)
    let current = FastIOSVersion.current
    let latest = try await SelfUpdate.latestVersion()
    let available = SelfUpdate.isNewer(latest, than: current)

    func emit(updated: Bool, now: String?) throws {
        guard jsonMode else { return }
        let v: JSONValue = ["schemaVersion": .int(Int64(JSONOutput.schemaVersion)), "current": .string(current),
                            "latest": .string(latest), "updateAvailable": .bool(available),
                            "installedWith": .string(method.id), "updated": .bool(updated),
                            "version": now.map { JSONValue.string($0) } ?? JSONValue.null]
        print(try JSONOutput.encode(v, pretty: true))
    }
    func say(_ line: String) { if !jsonMode { print(line) } }

    guard available else {
        say("fast-ios \(current) is the newest release. Nothing to update.")
        try emit(updated: false, now: current)
        return
    }
    if checkOnly {
        say("fast-ios \(latest) is out; you have \(current).")
        say(Style.bold("Next:") + " " + Style.code(nextStep(method)))
        try emit(updated: false, now: current)
        return
    }

    let newCommand: String
    switch method {
    case .other:
        throw SelfUpdateError("fast-ios \(latest) is out, but this fast-ios (\(current)) runs from \(config.executablePath), not from the app or Homebrew, so it cannot update itself. \(nextStep(method))")

    case .app(let folder):
        say("Updating fast-ios \(current) to \(latest) with the install script…")
        // The script quits the menu-bar app; open it again only if it was open.
        let reopen = SelfUpdate.menuBarAppRunning()
        let status = try SelfUpdate.runVisible("/bin/bash", ["-c", "set -o pipefail; curl -fsSL \"$FASTIOS_SCRIPT\" | bash"],
                                               environment: ["FASTIOS_SCRIPT": SelfUpdate.installScriptURL,
                                                             "FASTIOS_APP_DIR": folder,
                                                             "FASTIOS_OPEN": reopen ? "1" : "0"],
                                               outputToStderr: jsonMode)
        guard status == 0 else {
            throw SelfUpdateError("The install script stopped (exit \(status)); fast-ios is still \(current). Run it yourself to see why: \(SelfUpdate.installCommand)")
        }
        newCommand = config.executablePath

    case .homebrew(let prefix):
        say("Updating fast-ios \(current) to \(latest) with Homebrew…")
        let brew = prefix + "/bin/brew"
        let status = try SelfUpdate.runVisible(brew, ["upgrade", SelfUpdate.formula], outputToStderr: jsonMode)
        guard status == 0 else {
            throw SelfUpdateError("`brew upgrade \(SelfUpdate.formula)` stopped (exit \(status)); fast-ios is still \(current). Run `brew update`, then `fast-ios update` again.")
        }
        newCommand = prefix + "/opt/fast-ios/bin/fast-ios"
        // `fast-ios on` recorded the old version's own path for the
        // background helper, and Homebrew deletes that folder. Point the
        // helper at the new version.
        if FileManager.default.fileExists(atPath: config.plistURL.path) {
            let onStatus = try SelfUpdate.runVisible(newCommand, ["on"], outputToStderr: true)
            if onStatus != 0 { say(Style.bad("The background helper still runs the old version.") + " Run `fast-ios on` to move it.") }
        }
        if SelfUpdate.menuBarAppRunning() {
            say("Quit the menu-bar app and open it again (\(prefix)/opt/fast-ios/fast-ios.app) to use the new version.")
        }
    }

    let now = await SelfUpdate.installedVersion(newCommand)
    if let now, !SelfUpdate.isNewer(latest, than: now) {
        say(Style.good("fast-ios is now \(now).") + " What changed: https://github.com/\(SelfUpdate.repo)/releases/tag/v\(now)")
        try emit(updated: true, now: now)
    } else {
        throw SelfUpdateError("The update finished, but \(newCommand) reports \(now ?? "no version") instead of \(latest). Check with `fast-ios --version` in a new Terminal window.")
    }
}

/// How to move to the newest release, for this way of installing.
private func nextStep(_ method: SelfUpdate.Method) -> String {
    switch method {
    case .app, .homebrew: "fast-ios update"
    case .other: "In a checkout, `git pull` and build again; or install the release: \(SelfUpdate.installCommand)"
    }
}
