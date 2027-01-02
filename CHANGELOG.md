# Changelog

What changed for you, newest first. fast-ios is free and open source; update it
from the menu bar or with `fast-ios update`.

## Unreleased

- `fast-ios run --mac` opens your iPhone app on the Mac itself, so Metal ray tracing works. The Simulator does not have it. It needs no Apple account; every library in the app must support Mac Catalyst.
- The menu bar list now says what each simulator is, such as iPhone 17 Pro on iOS 27.0, and puts its memory first.
- Fixed: simulators an agent has reserved but that are not running were listed as in use. They now have their own section, with an information button that says when a reservation ends.
- A simulator that has been off for 10 minutes is no longer kept reserved, so other agents can use it. `fast-ios` tells the agent why, and how to get another.
- fast-ios now deletes its own old leftovers: a stopped simulator it made for an agent goes, with its apps and data, after a day unused. Yours and Xcode's are never touched. To keep one, rename it; to change the wait, `fast-ios pool --delete-after 7d` or `never`. This runs while `fast-ios on` is on.
- The Stopped list in the menu bar is folded, with a line saying what it is. Click it to open it.

## 1.4.0 (2027-01-01)

- The menu bar list now shows which simulators are in use, by which agent and for how long, and which are free. Ones you opened yourself have their own section.
- Notifications about waiting for a simulator now come from fast-ios, with its icon instead of the Script Editor one, and name the task in plain words. They need the menu bar app running; macOS asks for permission the first time.
- The menu bar app sends one Mac notification when a new version is out. Click it to open the panel and update. To turn it off: Options > Notify Me About New Versions.

## 1.3.0 (2026-12-30)

- Fixed: clicking Update in the menu bar installed the new version but kept the old app running. This also fixes the button in the versions you already have.
- The menu bar app now updates with [Sparkle](https://sparkle-project.org), which many Mac apps use. It shows the progress, and says so if an update fails.
- Fixed: the same Update problem for Homebrew installs.

## 1.2.0 (2026-12-30)

- `shot --swipe up` swipes and `shot --hold "Brake for 2"` holds a finger down, on an element or a point. A hold also saves a picture taken while the finger is down.
- `fast-ios fold <simulator> open` folds and unfolds an iPhone Duo simulator.
- `shot` works on a Duo, and `shot --frame` puts the picture inside the phone's frame. Many older iPhones and every iPad have no frame to use.
- The Update button now appears as soon as a new version is out.
- Fixed: `shot --no-session` failed right after a normal `shot`.

## 1.1.2 (2026-12-30)

- The app and the DMG are signed and notarized by Apple, so macOS no longer blocks the first open.

On 1.1.0? Run `fast-ios update` in Terminal: that version's menu bar panel crashes.

## 1.1.1 (2026-12-29)

- Fixed: the menu bar app no longer quits when you open its panel.
- `shot --no-relaunch --tap "Continue"` taps through an open app, then takes the picture.
- `shot --fresh`, `--clean-status-bar` and `--jpeg` make clean store screenshots.
- `lease` says whether the simulator is light.
- Anonymous usage data now includes how fast-ios was installed. [What is sent, and how to turn it off](https://github.com/aaryanporwal/fast-ios/blob/main/docs/privacy.md).

## 1.1.0 (2026-12-16)

- When memory is low, `run` and `lease` wait in line for up to 5 minutes instead of failing. `--wait-for-memory 0` brings back the instant answer.
- `fast-ios status` and the menu bar show who holds each simulator and why others wait.
- `--env staging` picks a simulator already signed in to staging; `lease --udid` asks for a specific one.
- Mistyped commands get a "did you mean" tip.
- Known problem: the menu bar panel crashes when it opens. Fixed in 1.1.1.

## 1.0.2 (2026-12-07)

- Update fast-ios with one click in the menu bar.
- Delete simulators from the menu bar.
- Leases show the name of the session that holds them.
- Anonymous usage data, which you can turn off in Options or with `fast-ios analytics off`.
- New license: PolyForm Noncommercial 1.0.0 instead of MIT. Commercial use needs a license.

## 1.0.1 (2026-12-06)

- Lanes: run several copies of your app in one simulator, about 37 MB each. Start with `fast-ios lane start`.
- Every command shows how much memory you use and save.
- An agent's leases end when the agent does, even after a crash.
- Rewritten in Rust. Commands and settings stay the same.

## 0.4.2 (2026-11-30)

- `fast-ios on` makes running simulators light without a restart.
- Fixed: simulators stay light after the Mac restarts.
- A Claude Code plugin, with one-click setup in the menu bar app.

## 0.4.1 (2026-11-19)

- When memory is low, `run` and `lease` say so within seconds and list what is using it.

## 0.4.0 (2026-11-18)

- First public release: light iOS simulators from one command, a menu bar app, and tools for coding agents.
