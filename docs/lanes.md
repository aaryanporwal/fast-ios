# Lanes: many copies of one app in one simulator

A lane is one running copy of your app, with its own screen, state and
input. Several run at once in one simulator, so each agent or test takes a
lane instead of a whole simulator. For what a lane cannot do, lease a
simulator ([when](#when-to-lease-instead)).

```bash
fast-ios lane start build/MyApp.app --count 4   # leases the lanes simulator the first time
fast-ios lane list
fast-ios lane tap  --lane l-1a2b3c4d --id incrementButton
fast-ios lane type --lane l-1a2b3c4d "Ada"
fast-ios lane tree --lane l-1a2b3c4d
fast-ios lane shot --lane l-1a2b3c4d --out /tmp/l1.png
fast-ios lane stop --all
```

No change to the app, its project or its build. Every subcommand takes
`--json` and is also an MCP tool (`lane_start`, `lane_shot` and so on).

Per agent, a lane uses 20x to 80x less memory than a lease (about 37 MB) and
takes a screenshot in 0.09 s. It uses private UIKit API and turns on app
accessibility in the simulator while it runs; read the caveats before you
rely on it.

<details>
<summary><b>The lanes simulator</b>: which simulator lanes run in, and when it is released</summary>

**The lanes simulator.** Without `--sim`, the first `lane start` leases one
simulator through the lease manager (owner `fast-ios lanes`, TTL 2 h, made
light for the app when you pass a `.app`) and records it. Every later
`lane start` reuses it while that lease holds and the simulator runs, so
one command is enough. When the last lane stops, fast-ios releases the
lease; the simulator stays running in the pool, so the next `lane start`
gets one back in about a second. The lease is bound like any lease: it
also ends when the process that started the first lane exits (its shell or
agent) or after 2 h. `--sim <udid>` uses a booted simulator of your own
instead. Lanes work in the default device set only.

</details>

<details>
<summary><b>When to lease instead</b>: alerts, push, deep links, widgets, keyboard, Metal, gestures</summary>

## When to lease instead

Use `fast-ios lease` (then `fast-ios shot --udid`) or `fast-ios run` when
the task needs:

- system alerts and permission prompts
- push notifications
- URL opens and deep links
- app extensions and widgets
- the software keyboard (`lane type` does not need it)
- Metal or video content (not captured in a lane screenshot)
- swipes and holds (`fast-ios shot --swipe`, `--hold`), pinches
- a separate Keychain or data container per copy (lanes share them)
- app kinds not tested in a lane: Flutter, React Native, Unity, games

If an app does not show a window in a lane within 60 s, `lane start` stops
that copy and fails with the exact `lease` and `shot` commands (`nextStep`
in JSON, a `Next:` line in text). For an app that looks like Flutter, React
Native or Unity (by the frameworks in its bundle), `lane start` still
starts it but adds a `warning` with the same commands.

</details>

<details>
<summary><b>What a lane costs</b>: memory, time to first window, screenshot speed</summary>

## What a lane costs

**In short:** per agent, a lane uses 20x to 80x less memory than a lease
(732 MB / 37 MB to 2,961 MB / 37 MB), is ready 1.3x to 7.5x sooner than a
lease that must start a simulator (7.5 s / 5.6 s, 42 s / 5.6 s; a lease from
a booted pool simulator is faster, 1.0 s), and takes a screenshot 19x faster
than `simctl io screenshot` (1.7 s / 0.09 s) and 81x faster than a repeat
`fast-ios shot` (7.3 s / 0.09 s). Lanes use private UIKit API and turn on app
accessibility in the simulator while they run.

Measured on 4 December 2026: Apple M5 (Mac17,2), macOS 27.2.1, Xcode 27.2,
iOS 27.0 runtime, a small SwiftUI app (`com.example.myapp`). Method and raw
output: [bench/2026-12-04-lanes.md](bench/2026-12-04-lanes.md).

| | A lane | A fast-ios lease (Rust daemon, light simulator) |
|---|---|---|
| Memory | 26–30 MB per lane (`footprint`); 4 lanes added 111 MB to the simulator total. Plus 8.7–8.9 MB per lane for its `simctl spawn` process on the Mac (measured 4 December, UIKit run below). About 37 MB per lane in all | 732 MB to 2,961 MB per simulator, idle |
| Ready | 3.3–5.6 s to first window, on a booted simulator (SwiftUI app); 1.7–2.8 s (UIKit apps) | 1.0 s from a booted pool simulator; 7.5–42 s when one must start |
| 4 at once | 3.4–6.6 s for all four | 4 simulators |
| Screenshot | 0.09 s (`lane shot`) | 7.3 s (`fast-ios shot`, repeat); 1.7 s (`simctl io screenshot`, iPad) |
| Tap, type, tree | in-process, no xcodebuild | `fast-ios shot` runs an XCTest session (10.9 s first shot on a warm simulator, 35 s on a new one) |

Clean memory run, iPhone 18 Pro lease, default state folder: 2,961 MB idle
(two readings a minute apart), 3,072 MB with 4 lanes (two readings), 2,965 MB
a minute after `lane stop --all`.

The first `lane start` for an app on a simulator also compiles the agent
(about 6 s, once per fast-ios version) and runs one calibration launch
(about 7 s, once per app and simulator; see below).

</details>

<details>
<summary><b>How it works</b>: <code>simctl spawn</code>, an injected agent, an offscreen window</summary>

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
   `AppSceneDelegate`, or the class in the Info.plist scene manifest.
   An app without a scene manifest (UIKit app delegate only) never gets
   `application(_:didFinishLaunchingWithOptions:)` in a spawned process,
   because UIKit waits for SpringBoard to give it a scene. For those, the
   agent waits 1 s, makes the scene, calls `willFinishLaunching` and
   `didFinishLaunching` itself, and attaches the window the delegate made.
4. `lane shot` draws that window with `CALayer.render(in:)`. `tree` walks
   the accessibility elements. `tap` focuses a text field, sends a
   control's actions, or calls `accessibilityActivate` on the element at
   the point. `type` calls `insertText` on the first responder.
5. Each lane has its own `HOME`, `CFFIXED_USER_HOME` and `TMPDIR` under
   `<state folder>/lanes/<id>/home`, so defaults and files never mix.
   `lane stop` deletes that folder. It signals the app only if the agent
   answers on the lane's socket with the saved pid, so a stale lane after a
   reboot never kills an unrelated process.

</details>

<details>
<summary><b>Calibration</b>: matching a real launch's safe area</summary>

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

</details>

<details>
<summary><b>Caveats</b>: what a lane changes outside itself, and what it cannot do</summary>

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
- **Gestures.** `tap` is a tap. There is no swipe, scroll or long press in a lane
  yet; `fast-ios shot --swipe` and `--hold` do them on a whole simulator.

- **Each lane keeps a `simctl spawn` process on the Mac** (8.7–8.9 MB
  each, measured). Killing it kills the lane (tested). Starting the app in
  the background from `/bin/sh` inside the simulator, so `simctl` could
  exit, did not work: the app never loaded (tested).
- **A lane that starts but never shows a window** is stopped after 60 s,
  and its folder removed (tested with an app whose delegate makes no
  window). Before this change, such a copy kept running unseen.

**Scope tested**

- One SwiftUI app with a form, on an iPad Pro 11-inch and an iPhone 18 Pro
  simulator, iOS 27.0.
- Two UIKit apps with the same form, compiled with `swiftc`, on an iPhone
  18 Pro simulator, iOS 27.0, 4 December 2026: one with a scene delegate
  (Info.plist scene manifest), one with an app delegate only. Both started
  2 copies, took taps by id, focus and typing, and each copy kept its own
  state (`lane tree`: lane 1 "Count: 2", lane 2 "Hello, Ada"). The scene
  app worked as it was. The app-delegate app first failed: no window within
  60 s, because `didFinishLaunching` never ran; it works with the launch
  path described in How it works. Screenshot fidelity against
  `simctl io screenshot` was not measured for the UIKit apps.
- Not tested: Flutter, React Native, Unity, games, apps with several
  windows.
- Lanes kept running for 233 s while another app was in front.

</details>
