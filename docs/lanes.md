# Lanes: many copies of one app in one simulator

A lane is one running copy of your app, with its own screen, its own state
and its own input. Several lanes run at once in one booted simulator. Each
agent (or each test) takes a lane instead of a whole simulator.

```bash
UDID=$(fast-ios lease --app build/MyApp.app --json | jq -r .udid)
fast-ios lane start build/MyApp.app --sim "$UDID" --count 4
fast-ios lane list
fast-ios lane tap  --lane l-1a2b3c4d --id incrementButton
fast-ios lane type --lane l-1a2b3c4d "Ada"
fast-ios lane tree --lane l-1a2b3c4d
fast-ios lane shot --lane l-1a2b3c4d --out /tmp/l1.png
fast-ios lane stop --all
```

No change to the app, its project or its build. Every subcommand takes
`--json`. `lane` is a hidden command for now: it is not in `fast-ios help`.

## What a lane costs

Measured on 4 December 2026: Apple M5 (Mac17,2), macOS 27.2.1, Xcode 27.2,
iOS 27.0 runtime, a small SwiftUI app (`com.example.myapp`). Method and raw
output: [bench/2026-12-04-lanes.md](bench/2026-12-04-lanes.md).

| | A lane | A fast-ios lease (Rust daemon, light simulator) |
|---|---|---|
| Memory | 26–30 MB per lane (`footprint`); 4 lanes added 111 MB to the simulator total | 732 MB to 2,961 MB per simulator, idle |
| Ready | 3.3–5.6 s to first window, on a booted simulator | 1.0 s from a booted pool simulator; 7.5–42 s when one must start |
| 4 at once | 3.4–6.6 s for all four | 4 simulators |
| Screenshot | 0.09 s (`lane shot`) | 7.3 s (`fast-ios shot`, repeat); 1.7 s (`simctl io screenshot`, iPad) |
| Tap, type, tree | in-process, no xcodebuild | `fast-ios shot` runs an XCTest session (10.9 s first shot on a warm simulator, 35 s on a new one) |

Clean memory run, iPhone 18 Pro lease, default state folder: 2,961 MB idle
(two readings a minute apart), 3,072 MB with 4 lanes (two readings), 2,965 MB
a minute after `lane stop --all`.

The first `lane start` for an app on a simulator also compiles the agent
(about 6 s, once per fast-ios version) and runs one calibration launch
(about 7 s, once per app and simulator; see below).

## How it works

1. `simctl spawn` starts the app's executable from its installed bundle.
   A spawned process is not managed by RunningBoard, so it is never
   suspended when another app is in front. (Apps started with
   `simctl launch` are suspended within seconds.)
2. `DYLD_INSERT_LIBRARIES` loads the agent, `libfios_lane.dylib`
   (source: `crates/fios-lane/agent/lane.m`, compiled on first use into
   the fast-ios cache folder).
3. The agent asks UIKit for a window scene that SpringBoard does not
   know about (the private `_unassociatedWindowSceneForScreen:create:`)
   and connects the app's own scene delegate to it: SwiftUI's
   `AppSceneDelegate`, the class in the Info.plist scene manifest, or the
   app delegate's window for apps without scenes.
4. `lane shot` draws that window with `CALayer.render(in:)`. `tree` walks
   the accessibility elements. `tap` focuses a text field, sends a
   control's actions, or calls `accessibilityActivate` on the element at
   the point. `type` calls `insertText` on the first responder.
5. Each lane has its own `HOME`, `CFFIXED_USER_HOME` and `TMPDIR` under
   `<state folder>/lanes/<id>/home`, so defaults and files never mix.
   `lane stop` deletes that folder. It signals the app only if the agent
   answers on the lane's socket with the saved pid, so a stale lane after a
   reboot never kills an unrelated process.

## Calibration

A lane's scene has no status bar, so UIKit gives it a top safe area of 0.
Without a fix, content sits higher than in a real launch (22 pt on an
iPad). The first `lane start` for an app on a simulator launches the app
once with `simctl launch`, reads its real top safe area (32 pt on an iPad
Pro 11-inch, 62 pt on an iPhone 18 Pro, iOS 27.0), terminates it, and
caches the value in `<state folder>/lanes/calibration.json`. Every lane
then adds that inset back.

With calibration, a lane screenshot matched `simctl io screenshot` of the
same screen in all but 0.016% of pixels (iPad) and 0.008% (iPhone), by
more than 8 of 255 in any channel, outside the status bar. The difference
on the iPad is the corner glyph that only the real screen draws.

## Caveats

Read these before you rely on lanes.

**Changes outside the lane**

- **App accessibility is turned on for the whole simulator.** The agent
  calls `_AXSApplicationAccessibilitySetEnabled(1)` so `tree` and `tap` see
  SwiftUI elements. That writes `ApplicationAccessibilityEnabled = 1` in the
  simulator's `com.apple.Accessibility` domain, for every app, and it stays
  after the lane exits (tested: 0 before, 1 during and after). fast-ios
  saves the old value before the first lane and puts it back when the last
  lane on that simulator stops (tested: back to 0). A lane killed some
  other way leaves it on until the next `lane stop`.
- **Calibration takes the screen.** The calibration launch brings the app
  to the front for a few seconds, with the app's real data container, and
  then terminates it. It uses `simctl launch --terminate-running-process`,
  so a launched copy of the app that is already running is killed.
- **`simctl launch` prints the wrong pid while lanes run.** It reports a
  lane's pid, not the new process's. The real launch still happens, and
  `simctl terminate` stops the launched copy, not the lanes (tested).

**Not drawn or not reachable in a lane**

- **The software keyboard** never appears in a lane (tested: a focused text
  field shows a caret and no keyboard). `lane type` does not need it.
- **The status bar** is not drawn; the space for it is.
- **System alerts and permission prompts**, push notifications, URL opens
  and universal links go to SpringBoard and the front app, not to a lane
  (expected from how they are routed; not tested).
- **App extensions, widgets and multiple windows** run outside the lane's
  scene (not tested).
- **Metal and video layers** (`CAMetalLayer`, `AVPlayerLayer`) are not
  captured by `CALayer.render(in:)`; they draw blank or stale in
  `lane shot` (known limit of the API; not tested here).
- **Data in the app's own container** (Core Data stores, files under
  `Library/Application Support` written by path from the container rather
  than `HOME`) is still shared between lanes and with launched copies.
  Keychain items and the app group container are shared too.
- **Gestures.** `tap` is a tap. There is no swipe, scroll or long press yet.

**Scope tested**

- One SwiftUI app with a form, on an iPad Pro 11-inch and an iPhone 18 Pro
  simulator, iOS 27.0. UIKit apps with scene delegates and apps without
  scenes have code paths but were not tested.
- Lanes kept running for 233 s while another app was in front.
