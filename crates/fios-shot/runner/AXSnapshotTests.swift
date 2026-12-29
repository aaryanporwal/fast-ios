import XCTest

final class AXSnapshotTests: XCTestCase {
    /// One read, configured by environment variables, then the test ends.
    func testSnapshot() throws {
        let env = ProcessInfo.processInfo.environment
        guard let bundleID = env["FASTIOS_BUNDLE_ID"], let out = env["FASTIOS_OUT"] else {
            XCTFail("FASTIOS_BUNDLE_ID and FASTIOS_OUT must be set"); return
        }
        let result = try Self.capture(bundleID: bundleID, waitText: env["FASTIOS_WAIT_TEXT"] ?? "",
                                      timeout: Double(env["FASTIOS_TIMEOUT"] ?? "") ?? 20,
                                      acceptOpen: env["FASTIOS_ACCEPT_OPEN"] == "1",
                                      taps: (try? JSONDecoder().decode([String].self, from: Data((env["FASTIOS_TAPS"] ?? "[]").utf8))) ?? [])
        try Self.write(result, to: out)
    }

    /// Stays running and serves reads: fast-ios drops `req-*.json` files in
    /// FASTIOS_SESSION_DIR; each names the app and the output path. Ends after
    /// FASTIOS_IDLE seconds without a request, or when a `stop` file appears.
    /// `heartbeat` is rewritten every loop so fast-ios can tell it is alive.
    func testSession() throws {
        let env = ProcessInfo.processInfo.environment
        guard let dir = env["FASTIOS_SESSION_DIR"] else { XCTFail("FASTIOS_SESSION_DIR must be set"); return }
        let idle = Double(env["FASTIOS_IDLE"] ?? "") ?? 300
        let fm = FileManager.default
        let heartbeat = URL(fileURLWithPath: dir).appendingPathComponent("heartbeat")
        var lastRequest = Date()
        while Date().timeIntervalSince(lastRequest) < idle {
            try? Data("\(Date().timeIntervalSince1970)".utf8).write(to: heartbeat)
            if fm.fileExists(atPath: dir + "/stop") { break }
            let names = ((try? fm.contentsOfDirectory(atPath: dir)) ?? [])
                .filter { $0.hasPrefix("req-") && $0.hasSuffix(".json") }.sorted()
            for name in names {
                let path = dir + "/" + name
                defer { try? fm.removeItem(atPath: path) }
                guard let data = fm.contents(atPath: path),
                      let req = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
                      let out = req["out"] as? String else { continue }
                var result: [String: Any]
                do {
                    result = try Self.capture(bundleID: req["bundleId"] as? String ?? "",
                                              waitText: req["waitText"] as? String ?? "",
                                              timeout: req["timeout"] as? Double ?? 20,
                                              acceptOpen: req["acceptOpen"] as? Bool ?? false,
                                              taps: req["taps"] as? [String] ?? [])
                } catch {
                    result = ["error": "\(error)"]
                }
                try? Self.write(result, to: out)
                lastRequest = Date()
            }
            if names.isEmpty { usleep(50_000) }
        }
    }

    static func write(_ result: [String: Any], to out: String) throws {
        let data = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
        // Write then rename, so fast-ios never reads half a file.
        let temp = out + ".partial"
        try data.write(to: URL(fileURLWithPath: temp))
        _ = rename(temp, out)
    }

    static func capture(bundleID: String, waitText: String, timeout: Double, acceptOpen: Bool, taps: [String]) throws -> [String: Any] {
        let app = XCUIApplication(bundleIdentifier: bundleID)
        let started = Date()
        var result: [String: Any] = [:]
        if acceptOpen {
            // `simctl openurl` with a custom scheme asks "Open in “App”?" on
            // iOS 27; the link only reaches the app once Open is tapped.
            let open = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Open"]
            let shown = open.waitForExistence(timeout: 3)
            if shown { open.tap() }
            result["openPromptAccepted"] = shown
        }
        if app.state != .runningForeground { app.activate() }
        if !taps.isEmpty { result["taps"] = tapAll(taps, in: app, timeout: timeout) }
        if !waitText.isEmpty {
            let match = NSPredicate(format: "label CONTAINS %@ OR identifier == %@", waitText, waitText)
            let found = app.descendants(matching: .any).matching(match).firstMatch.waitForExistence(timeout: timeout)
            result["waitTextFound"] = found
        }
        result["waitSeconds"] = Date().timeIntervalSince(started)
        let snapshot = try app.snapshot()
        result["root"] = Self.encode(snapshot)
        result["appState"] = app.state.rawValue
        return result
    }

    /// Taps each target in order, waiting up to `timeout` for each. Stops at
    /// the first that cannot be tapped: the later ones belong to a screen
    /// that never came.
    static func tapAll(_ targets: [String], in app: XCUIApplication, timeout: Double) -> [[String: Any]] {
        var out: [[String: Any]] = []
        for target in targets {
            if let last = out.last, last["tapped"] as? Bool == false {
                out.append(["target": target, "tapped": false, "note": "skipped: an earlier tap failed"])
                continue
            }
            guard let (element, place) = find(target, in: app, timeout: timeout) else {
                out.append(["target": target, "tapped": false,
                            "note": "no element with this label or identifier appeared in \(Int(timeout)) s"])
                continue
            }
            // tap() scrolls to an element that is in a scroll view but off screen.
            element.tap()
            out.append(["target": target, "tapped": true, "place": place])
        }
        return out
    }

    /// The element to tap: a button of a system alert (a permission prompt)
    /// first, since it covers the app; then the app's element with exactly
    /// this label or identifier; then one whose label contains it. One that
    /// can be hit now wins at once. The others get a short grace, so an
    /// element still animating in, or an exact match still loading, comes
    /// first, and one below the fold does not wait for the whole timeout.
    static func find(_ target: String, in app: XCUIApplication, timeout: Double) -> (XCUIElement, String)? {
        let exact = NSPredicate(format: "label == %@ OR identifier == %@", target, target)
        let part = NSPredicate(format: "label CONTAINS %@", target)
        let system = XCUIApplication(bundleIdentifier: "com.apple.springboard").alerts.buttons.matching(exact)
        let exactQuery = app.descendants(matching: .any).matching(exact)
        let partQuery = app.descendants(matching: .any).matching(part)
        let deadline = Date().addingTimeInterval(timeout)
        var exactSince: Date?
        var partSince: Date?
        while true {
            if system.firstMatch.exists { return (system.firstMatch, "system") }
            if let hit = hittable(exactQuery) { return (hit, "app") }
            let over = Date() >= deadline
            if exactQuery.firstMatch.exists {
                let since = exactSince ?? Date()
                exactSince = since
                if over || Date().timeIntervalSince(since) >= 1.5 { return (exactQuery.firstMatch, "app") }
            } else {
                exactSince = nil
                if partQuery.firstMatch.exists {
                    let since = partSince ?? Date()
                    partSince = since
                    if over || Date().timeIntervalSince(since) >= 3 {
                        return (hittable(partQuery) ?? partQuery.firstMatch, "app")
                    }
                } else {
                    partSince = nil
                }
            }
            if over { return nil }
            usleep(200_000)
        }
    }

    static func hittable(_ query: XCUIElementQuery) -> XCUIElement? {
        guard query.firstMatch.exists else { return nil }
        return query.allElementsBoundByIndex.prefix(10).first { $0.exists && $0.isHittable }
    }

    static func encode(_ s: XCUIElementSnapshot) -> [String: Any] {
        var d: [String: Any] = [
            "type": typeName(s.elementType),
            "frame": [s.frame.origin.x, s.frame.origin.y, s.frame.size.width, s.frame.size.height].map { Double($0) },
        ]
        if !s.label.isEmpty { d["label"] = s.label }
        if !s.identifier.isEmpty { d["id"] = s.identifier }
        if !s.title.isEmpty { d["title"] = s.title }
        if let v = s.value { let t = "\(v)"; if !t.isEmpty { d["value"] = t } }
        if let p = s.placeholderValue, !p.isEmpty { d["placeholder"] = p }
        if !s.isEnabled { d["enabled"] = false }
        if s.isSelected { d["selected"] = true }
        if s.hasFocus { d["focused"] = true }
        if !s.children.isEmpty { d["children"] = s.children.map(encode) }
        return d
    }

    static func typeName(_ t: XCUIElement.ElementType) -> String {
        switch t {
        case .any: "Any"
        case .other: "Other"
        case .application: "Application"
        case .group: "Group"
        case .window: "Window"
        case .sheet: "Sheet"
        case .drawer: "Drawer"
        case .alert: "Alert"
        case .dialog: "Dialog"
        case .button: "Button"
        case .radioButton: "RadioButton"
        case .radioGroup: "RadioGroup"
        case .checkBox: "CheckBox"
        case .disclosureTriangle: "DisclosureTriangle"
        case .popUpButton: "PopUpButton"
        case .comboBox: "ComboBox"
        case .menuButton: "MenuButton"
        case .toolbarButton: "ToolbarButton"
        case .popover: "Popover"
        case .keyboard: "Keyboard"
        case .key: "Key"
        case .navigationBar: "NavigationBar"
        case .tabBar: "TabBar"
        case .tabGroup: "TabGroup"
        case .toolbar: "Toolbar"
        case .statusBar: "StatusBar"
        case .table: "Table"
        case .tableRow: "TableRow"
        case .tableColumn: "TableColumn"
        case .outline: "Outline"
        case .outlineRow: "OutlineRow"
        case .browser: "Browser"
        case .collectionView: "CollectionView"
        case .slider: "Slider"
        case .pageIndicator: "PageIndicator"
        case .progressIndicator: "ProgressIndicator"
        case .activityIndicator: "ActivityIndicator"
        case .segmentedControl: "SegmentedControl"
        case .picker: "Picker"
        case .pickerWheel: "PickerWheel"
        case .switch: "Switch"
        case .toggle: "Toggle"
        case .link: "Link"
        case .image: "Image"
        case .icon: "Icon"
        case .searchField: "SearchField"
        case .scrollView: "ScrollView"
        case .scrollBar: "ScrollBar"
        case .staticText: "StaticText"
        case .textField: "TextField"
        case .secureTextField: "SecureTextField"
        case .datePicker: "DatePicker"
        case .textView: "TextView"
        case .menu: "Menu"
        case .menuItem: "MenuItem"
        case .menuBar: "MenuBar"
        case .menuBarItem: "MenuBarItem"
        case .map: "Map"
        case .webView: "WebView"
        case .incrementArrow: "IncrementArrow"
        case .decrementArrow: "DecrementArrow"
        case .timeline: "Timeline"
        case .ratingIndicator: "RatingIndicator"
        case .valueIndicator: "ValueIndicator"
        case .splitGroup: "SplitGroup"
        case .splitter: "Splitter"
        case .relevanceIndicator: "RelevanceIndicator"
        case .colorWell: "ColorWell"
        case .helpTag: "HelpTag"
        case .matte: "Matte"
        case .dockItem: "DockItem"
        case .ruler: "Ruler"
        case .rulerMarker: "RulerMarker"
        case .grid: "Grid"
        case .levelIndicator: "LevelIndicator"
        case .cell: "Cell"
        case .layoutArea: "LayoutArea"
        case .layoutItem: "LayoutItem"
        case .handle: "Handle"
        case .stepper: "Stepper"
        case .tab: "Tab"
        case .touchBar: "TouchBar"
        case .statusItem: "StatusItem"
        @unknown default: "Type\(t.rawValue)"
        }
    }
}
