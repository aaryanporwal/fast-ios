//! The command table: per-command `--help`, the grouped `fast-ios help`,
//! the long usage text (`help --json`), the shell completions and the option
//! check all read it. Texts are the Swift fast-ios's, byte for byte.

use std::sync::OnceLock;

/// One option of a command.
#[derive(Debug, Clone)]
pub struct Opt {
    pub flag: &'static str,
    /// Name of the value, or None for a boolean flag.
    pub value: Option<&'static str>,
    pub help: String,
}

/// One command.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub name: &'static str,
    pub synopsis: &'static str,
    pub summary: &'static str,
    pub details: String,
    pub options: Vec<Opt>,
    pub examples: Vec<&'static str>,
    /// What the first positional argument completes to: "simulator", "file", or None.
    pub positional: Option<&'static str>,
}

fn opt(flag: &'static str, value: &'static str, help: impl Into<String>) -> Opt {
    Opt { flag, value: Some(value), help: help.into() }
}

fn flag(flag: &'static str, help: impl Into<String>) -> Opt {
    Opt { flag, value: None, help: help.into() }
}

pub const SIMULATOR_NOTE: &str = "<simulator> is a UDID, a unique simulator name, or \"booted\".";

/// Options every command takes, in help order.
pub fn global() -> Vec<Opt> {
    vec![
        opt("--set", "path", "Use a custom CoreSimulator device set."),
        flag("--json", "Print JSON on stdout (errors too)."),
        flag("--help", "Show help for the command."),
        flag("--no-color", "Plain text, no colour (also NO_COLOR=1)."),
    ]
}

/// What `simctl privacy` grants, "all" aside, sorted (the `--grant` help).
pub const GRANTABLE: [&str; 12] = [
    "calendar",
    "contacts",
    "contacts-limited",
    "location",
    "location-always",
    "media-library",
    "microphone",
    "motion",
    "photos",
    "photos-add",
    "reminders",
    "siri",
];

/// One line for help texts about `--grant`.
pub fn grant_help_line() -> String {
    format!(
        "Grantable: {}, or all. Not grantable (the app still asks): notifications, camera, speech, tracking. Bluetooth needs no grant on the simulator.",
        GRANTABLE.join(", ")
    )
}

fn keep() -> Opt {
    opt(
        "--keep",
        "category|label",
        "Keep a service on (repeatable): a category ID such as widgets, a category name, or a service label. All of them: `fast-ios catalog`.",
    )
}

fn grant() -> Opt {
    opt(
        "--grant",
        "permission",
        format!("Grant before launch so no prompt appears (repeatable). {}", grant_help_line()),
    )
}

fn app() -> Opt {
    opt("--app", "app|folder", "Built .app, DerivedData folder, Build/Products or project folder.")
}

/// The app cache options of `run` and `shot` (for a project folder).
#[rustfmt::skip]
fn cache_options() -> Vec<Opt> {
    vec![
        opt("--build", "command", "On an app cache miss, run this command in the project folder to build the app, store it, and install it. Agents missing on the same app wait for one build."),
        opt("--built-app", "path", "Where --build writes the .app, relative to the project. Default: the newest simulator build in the project."),
        opt("--configuration", "name", "Build configuration, part of the app fingerprint. Default Debug."),
        opt("--variant", "text", "Extra text for the fingerprint, for builds that differ in a way the files do not show (a scheme, a command-line setting)."),
        opt("--build-timeout", "duration", "How long to wait for another agent's build of the same app. Default 20m."),
    ]
}

/// Every documented command, in help order.
pub fn commands() -> &'static [CommandSpec] {
    static TABLE: OnceLock<Vec<CommandSpec>> = OnceLock::new();
    TABLE.get_or_init(build)
}

/// The documented command called `name`.
pub fn find(name: &str) -> Option<&'static CommandSpec> {
    commands().iter().find(|c| c.name == name)
}

#[rustfmt::skip]
fn build() -> Vec<CommandSpec> {
    vec![
        CommandSpec { name: "lane", synopsis: "fast-ios lane start|list|shot|tree|tap|type|stop [...]",
                    summary: "Try this first: run copies of your app in one shared simulator, each with its own screen, state and input.",
                    details: "The first choice for checking an app. `lane start <app.app | bundle id> [--count N]` starts copies of the app; with no --sim, fast-ios leases one simulator for lanes the first time and every later `lane start` reuses it. Each copy is the app's own executable with an agent injected, its own HOME, and an offscreen window that is never suspended. Then `shot [--out file.png]`, `tree`, `tap <x> <y>` or `tap --id <identifier>` / `--label <label>`, and `type <text>` act on one lane (--lane <id>, or the only one running). `stop [--lane <id> | --all]`; when the last lane stops, the lanes simulator is released. No app code changes. Lease a whole simulator (`fast-ios lease`, then `fast-ios shot`) instead for system alerts and permission prompts, push, URL opens, extensions and widgets, the software keyboard, Metal or video content, gestures beyond tap, a separate Keychain or data container, and app kinds not tested in a lane (Flutter, React Native, Unity). See docs/lanes.md.".into(),
                    options: vec![opt("--sim", "udid", "With start: a booted simulator of your own. Default: the lanes simulator, leased on first use and then reused."),
                              opt("--count", "n", "With start: how many copies to start at once, 1 to 32. Default: 1."),
                              opt("--lane", "id", "The lane to act on. Default: the only one running."),
                              opt("--out", "path", "With shot: where to write the PNG. Default: screen.png in the lane folder."),
                              opt("--id", "identifier", "With tap: the accessibility identifier to tap."),
                              opt("--label", "label", "With tap: the accessibility label to tap."),
                              flag("--all", "With stop: stop every lane.")],
                    examples: vec!["fast-ios lane start build/MyApp.app --count 4",
                               "fast-ios lane tap --lane l-1a2b3c4d --id incrementButton",
                               "fast-ios lane shot --lane l-1a2b3c4d --out /tmp/l1.png",
                               "fast-ios lane stop --all"],
                    positional: Some("subcommand") },
        CommandSpec { name: "run", synopsis: "fast-ios run [--app <app|folder>] [--url <url>] [--keep <category|label>]... [--headless]",
                    summary: "Open your app on a light simulator (finds the app, starts the simulator, installs, launches).",
                    details: "Borrows a simulator from the fast-ios pool (a free running one, else a stopped one, else a new one), makes it light for the app, installs and opens the app. In a terminal it then opens the Simulator window on it. Without --app it finds the newest simulator build for the project in the current folder (Xcode DerivedData, ios/build, build/) and says which one. App cache: in a project folder with a stored app (`fast-ios apps`) or with --build, it first computes the project's fingerprint and reuses the stored app when it matches (Expo: native code only, so JavaScript changes still match), so a worktree with unchanged native code skips the compile. A new simulator starts only while the Mac has memory for it. When memory pressure is above normal, or too little memory is free, run frees what it can (idle pool simulators, Metro and xcodebuild left by agents that exited) and waits in a first-come line for memory or a released simulator, up to 5 minutes (--wait-for-memory; 0 stops at once), saying why about every 20 s. If memory stays short it stops with exit code 2: it says why, lists the running simulators (name, UDID, memory, who holds it, which apps run) and the largest apps, and gives the choices: reuse a running simulator (--simulator), start anyway (--max-pressure warning), or shut one down. With --json the error code is memory_pressure. The lease ends after --ttl, when the calling process exits, or with `fast-ios release <udid>`. With --mac there is no simulator: run compiles the project with Mac Catalyst and opens it as a Mac app, for what the Simulator cannot do, such as Metal ray tracing. It needs no Apple account and changes no project file; every library in the app must support Mac Catalyst. Push, app groups, iCloud and other entitlements are left out. What the app prints goes to a log file, and stdout is the process ID: `kill <pid>` stops the app.".into(),
                    options: vec![app(),
                              opt("--url", "url", "Open this URL after launch (deep link)."),
                              keep(),
                              grant(),
                              opt("--runtime", "id|name", "Runtime, such as \"iOS 27.0\". Default: newest iOS."),
                              opt("--device-type", "id|name", "Device type. Default: newest iPhone Pro."),
                              opt("--ttl", "duration", "Lease length: 90s, 30m, 2h. Default 30m."),
                              opt("--simulator", "udid", "Use this simulator instead of leasing (one you created)."),
                              opt("--env", "name", "Prefer a simulator already signed in to this app environment, such as staging, and record the one used as signed in to it."),
                              flag("--mac", "Compile the app with Mac Catalyst and open it on this Mac, without a simulator. For Metal ray tracing. Takes --app (project folder, .xcodeproj, .xcworkspace or a built Mac .app), --scheme, --configuration, --no-launch and --headless (open behind other windows)."),
                              opt("--scheme", "name", "With --mac: the Xcode scheme to compile. Default: the only one, or the one named like the project."),
                              flag("--no-launch", "Install only."),
                              flag("--headless", "Do not open the Simulator window. Always headless with --json or when not in a terminal."),
                              opt("--max-pressure", "normal|warning", "Start a new simulator even at this memory pressure. Default normal."),
                              opt("--wait-for-memory", "duration", "Wait up to this long for a simulator while memory is short, freeing what it can and printing a line about every 20 s, then stop with exit code 2. Default 5m; 0 stops at once."),
                              opt("--timeout", "duration", "Old name for --wait-for-memory."),
                              flag("--verbose", "Also show file paths and counts while it works.")].into_iter().chain(cache_options()).collect(),
                    examples: vec!["cd ~/code/MyApp && fast-ios run",
                               "fast-ios run --build \"xcodebuild -scheme MyApp -destination 'generic/platform=iOS Simulator' -derivedDataPath build build\"",
                               "fast-ios run --app build/Build/Products/Debug-iphonesimulator/MyApp.app --url myapp://settings",
                               "UDID=$(fast-ios run --json | jq -r .udid)",
                               "fast-ios run --mac    # as a Mac app, for ray tracing",
                               "fast-ios run --wait-for-memory 0    # stop at once instead of waiting for memory"],
                    positional: None },
        CommandSpec { name: "slim", synopsis: "fast-ios slim <simulator> [--app <app|folder>] [--keep <category|label>]... [--full] [--boot]",
                    summary: "Make one simulator light for an app (an advanced form of `fast-ios on`).",
                    details: format!("{}{}", "Turns off every service the app does not need. A stopped simulator is changed at once and starts light. A running one is changed in place, without a restart, when only services go off; when a service must come back on, it is stopped, changed and started again (30 s to 3 min). Without --app: the last app's light set, or --full (every service fast-ios knows off). ", SIMULATOR_NOTE),
                    options: vec![app(), keep(),
                              flag("--full", "Turn off the whole catalog when no app is given."),
                              flag("--strict", "Keep only what the app declares, not what its libraries link; pair with heal."),
                              flag("--boot", "Boot a shut-down simulator afterwards.")],
                    examples: vec!["fast-ios slim booted --app ~/Library/Developer/Xcode/DerivedData/MyApp-abc",
                               "fast-ios slim 4FB5BF30-DBDB-4F07-960E-26C048C38B39 --full --boot",
                               "fast-ios slim booted --app MyApp.app --keep widgets"],
                    positional: Some("simulator") },
        CommandSpec { name: "on", synopsis: "fast-ios on [--dry-run]",
                    summary: "Keep every simulator light from now on.",
                    details: "Starts a small background helper that makes new simulators light before their first start and turns a service back on when an app turns out to need it. Every simulator becomes light now: stopped ones at once, running ones in place, without a restart (about 15 s each; your apps keep running). Run it again any time a simulator shows as full. Nothing is deleted. If another tool (simslim) already makes your simulators light, fast-ios on stops and tells you what to do. `fast-ios off` undoes all of it.".into(),
                    options: vec![flag("--dry-run", "Say what would change, and change nothing."),
                              flag("--verbose", "Also show the helper's name, file and log.")],
                    examples: vec!["fast-ios on --dry-run", "fast-ios on"], positional: None },
        CommandSpec { name: "off", synopsis: "fast-ios off [<simulator>] [--boot] [--dry-run]",
                    summary: "Undo fast-ios on: every simulator back to full, no background helper.",
                    details: format!("{}{}", "With no simulator: stops and removes the helper and makes every simulator full again. Stopped ones are full at once; running ones are not restarted and are fully back to normal after their next start. With a simulator: makes only that one full; a running one is restarted if anything changes. Nothing is deleted. ", SIMULATOR_NOTE),
                    options: vec![flag("--boot", "With a simulator: start it afterwards if it is stopped."),
                              flag("--dry-run", "With no simulator: say what would change, and change nothing."),
                              flag("--verbose", "Also show what was removed.")],
                    examples: vec!["fast-ios off", "fast-ios off booted"], positional: Some("simulator") },
        CommandSpec { name: "update", synopsis: "fast-ios update [--check]",
                    summary: "Update fast-ios to the newest release, the same way it was installed.",
                    details: "Asks GitHub for the newest release. An app install (the install script or the DMG) runs the install script again, which replaces the app in its folder and restarts the background helper. A Homebrew install runs `brew upgrade aaryanporwal/fast-ios/fast-ios` and moves the background helper to the new version. A copy built from a checkout cannot update itself; the command says what to do instead. Your settings and simulators are kept.".into(),
                    options: vec![flag("--check", "Only say whether a newer release is out, and change nothing.")],
                    examples: vec!["fast-ios update --check", "fast-ios update"], positional: None },
        CommandSpec { name: "uninstall", synopsis: "fast-ios uninstall [--dry-run]",
                    summary: "Remove every trace of fast-ios: turn it off, delete its files, and say what is left for you.",
                    details: "Runs `fast-ios off` (every simulator back to full, the background helper removed), then deletes fast-ios's settings folder, its cache and its log. It lists what only you can remove: the app and the `fast-ios` command link. Simulators are never deleted.".into(),
                    options: vec![flag("--dry-run", "List what would be removed, and change nothing.")],
                    examples: vec!["fast-ios uninstall --dry-run", "fast-ios uninstall"], positional: None },
        CommandSpec { name: "profile", synopsis: "fast-ios profile <app|folder> [--keep <category|label>]...",
                    summary: "Show which services the app needs, and why. Changes nothing.",
                    details: "Reads Info.plist, entitlements and linked frameworks. A folder may be DerivedData, Build/Products or the project folder (newest simulator .app wins).".into(),
                    options: vec![keep()], examples: vec!["fast-ios profile ~/Library/Developer/Xcode/DerivedData/MyApp-abc"], positional: Some("file") },
        CommandSpec { name: "status", synopsis: "fast-ios status",
                    summary: "List simulators: running or not, light or full, memory, who holds each, and agents waiting for one.",
                    details: "Each pool simulator shows who holds it and for how long (or how long it has been free) and the app environment it is signed in to. Below the list: requests waiting for a simulator, in order, and while memory is low what fast-ios is doing about it. With --verbose, also the light set each one has (\"general\": the set for simulators whose app fast-ios does not know yet; \"auto: MyApp.app\": made for that app), its process count and its UDID.".into(),
                    options: vec![flag("--verbose", "Also show the light set, process count and UDID.")], examples: vec!["fast-ios status", "fast-ios status --json | jq '.simulators[] | select(.state == \"Booted\")'"],
                    positional: None },
        CommandSpec { name: "measure", synopsis: "fast-ios measure <simulator>",
                    summary: "How many processes a running simulator has and how much memory they use.",
                    details: SIMULATOR_NOTE.into(), options: vec![], examples: vec!["fast-ios measure booted"], positional: Some("simulator") },
        CommandSpec { name: "watch", synopsis: "fast-ios watch [--app <app|folder>] [--full]",
                    summary: "Make each new simulator light before its first start, in this terminal until Ctrl-C (`on` does this in the background).",
                    details: "Watches the default device set and Xcode's testing set (or --set). Simulators that exist already are never touched.".into(),
                    options: vec![app(), flag("--full", "Turn off the whole catalog."),
                              flag("--strict", "Keep only what the app declares; pair with --heal."),
                              opt("--heal", "bundle id|app", "Also heal every simulator it made light as it starts, for this app.")],
                    examples: vec!["fast-ios watch --app ~/code/MyApp", "fast-ios watch --set ~/sims --full --json"], positional: None },
        CommandSpec { name: "catalog", synopsis: "fast-ios catalog",
                    summary: "Every service fast-ios may turn off, by category, with what breaks.",
                    details: "".into(), options: vec![], examples: vec!["fast-ios catalog --json | jq '.categories[] | {id, downside}'"], positional: None },
        CommandSpec { name: "bench", synopsis: "fast-ios bench [--only full,fast-ios,simslim] [--settle 180] [--app <app>]",
                    summary: "Compare full, fast-ios and simslim on throwaway simulators it creates and deletes.",
                    details: "Creates one simulator at a time in a private device set and deletes it afterwards. Measures the make-light command, fresh simulator to light-and-ready, cold boot to ready, processes and memory after --settle seconds, and CLI start-up. simslim is measured when it is on PATH (or --simslim). Takes about 5 minutes per variant. Close other simulators first: memory pressure marks results noisy.".into(),
                    options: vec![opt("--only", "list", "Comma-separated variants. Default: full,fast-ios,simslim."),
                              opt("--settle", "seconds", "Wait after the cold boot before measuring. Default 180."),
                              opt("--repeat", "n", "Fresh simulators per variant; timings are medians. Default 1."),
                              opt("--scenario", "boot|app|all|parallel|shot|build", "boot: make light and start. app: time to the app running. parallel: N agents run at once. shot: first and next shot, with and without the tree (uses one throwaway simulator in the default set). build: a compile with --build against an app cache hit, and the fingerprint's cost (no simulator). app, parallel and shot need --app; build needs --project and --build. Default boot."),
                              opt("--project", "folder", "Build scenario: the project folder."),
                              opt("--build", "command", "Build scenario: the command that compiles the app. Make it a clean compile (such as a fresh -derivedDataPath) to measure a cold one."),
                              opt("--built-app", "path", "Build scenario: where the build writes the .app, relative to the project."),
                              opt("--configuration", "name", "Build scenario: build configuration. Default Debug."),
                              opt("--agents", "n", "Parallel scenario: concurrent `fast-ios run` calls. Default 3."),
                              flag("--inject-fault", "Parallel scenario: agent 1's first boot hangs past 1 s, to exercise replacement."),
                              opt("--app", "app|folder", "Bench fast-ios's auto-profile for this app instead of --full."),
                              opt("--runtime", "id|name", "Runtime. Default: newest iOS."),
                              opt("--device-type", "id|name", "Device type. Default: newest iPhone Pro."),
                              opt("--runs", "n", "Runs per CLI start-up measurement. Default 10."),
                              opt("--simslim", "path", "simslim binary. Default: from PATH.")],
                    examples: vec!["fast-ios bench", "fast-ios bench --only full,fast-ios --settle 60 --json > bench.json"], positional: None },
        CommandSpec { name: "template", synopsis: "fast-ios template [--build | --remove] [--runtime <id>] [--device-type <id>]",
                    summary: "List, build or remove the light templates new pool simulators are copied from.",
                    details: "A template is a shut-down simulator that finished its first boot with every catalog service off. `lease` and `run` clone it instead of creating a simulator, which skips first-boot setup. The first cold lease builds one in the background when memory allows. Templates never get an app. FASTIOS_TEMPLATE=off turns them off.".into(),
                    options: vec![flag("--build", "Build the template now (one boot)."),
                              flag("--remove", "Delete the template."),
                              opt("--runtime", "id|name", "Runtime. Default: newest with an iPhone Pro."),
                              opt("--device-type", "id|name", "Device type. Default: newest iPhone Pro.")],
                    examples: vec!["fast-ios template", "fast-ios template --build", "fast-ios template --remove --runtime \"iOS 27.0\""],
                    positional: None },
        CommandSpec { name: "pool", synopsis: "fast-ios pool [--size N] [--idle 30m] [--delete-after 1d] [--app <app|folder>]",
                    summary: "Keep N light simulators running and free, so `run` and `lease` start instantly.",
                    details: "Boots only while memory allows (the same admission as lease) and stops short with the reason. The size persists; released leases are kept warm up to it. A free one is shut down when memory gets short (pressure not normal, or less free memory than a new simulator needs), after --idle without use, or when more than N are free. Only simulators fast-ios created and nobody leases are ever shut down. While `fast-ios on` is on, a stopped one it created that nobody leased or started for --delete-after is deleted, with its apps and data; rename a simulator to keep it. --size 0 shuts down every idle pool simulator. Without --size, shows the settings and each pool simulator.".into(),
                    options: vec![opt("--size", "n", "Free booted simulators to keep (0 to 8)."),
                              app(), flag("--full", "Turn off the whole catalog."),
                              opt("--runtime", "id|name", "Runtime."),
                              opt("--device-type", "id|name", "Device type."),
                              opt("--max-pressure", "normal|warning", "Highest pressure at which a boot may start."),
                              opt("--timeout", "duration", "Wait for memory per boot. Default 60s."),
                              opt("--idle", "duration", "Shut down a free running one after this long unused. Default 30m. Persists."),
                              opt("--delete-after", "days|never", "Delete a stopped one fast-ios created after this long unused. Default 1d. Persists.")],
                    examples: vec!["fast-ios pool --size 1 --app ~/code/MyApp", "fast-ios pool --idle 10m", "fast-ios pool --delete-after never", "fast-ios pool --size 0"], positional: None },
        CommandSpec { name: "doctor", synopsis: "fast-ios doctor",
                    summary: "Check Xcode, runtimes, a conflicting simslim agent, memory and disk; print a fix for each problem.",
                    details: "Read-only. Exit code 1 when a check fails (warnings do not fail).".into(),
                    options: vec![], examples: vec!["fast-ios doctor"], positional: None },
        CommandSpec { name: "lease", synopsis: "fast-ios lease [--app <app|folder>] [--ttl 30m] [--json]",
                    summary: "Borrow a light, running simulator from the shared pool (for scripts and agents).",
                    details: "To see, tap and type in an app, try `fast-ios lane start <app>` first: a copy of the app in one shared simulator, no simulator of your own. Lease a whole simulator for system alerts and permission prompts, push, URL opens, extensions and widgets, the software keyboard, Metal or video content, gestures beyond tap, a separate Keychain or data container, apps not tested in a lane (Flutter, React Native, Unity), or your own tools (xcodebuild test, simctl).".into(),
                    options: vec![app(), keep(), opt("--ttl", "duration", "Lease length. Default 30m."),
                              opt("--runtime", "id|name", "Runtime."),
                              opt("--device-type", "id|name", "Device type."),
                              opt("--max-pressure", "normal|warning", "Start a new simulator even at this memory pressure. Default normal."),
                              opt("--udid", "simulator", "Lease this simulator and no other; wait in line while another agent holds it."),
                              opt("--env", "name", "Prefer a simulator already signed in to this app environment, such as staging."),
                              opt("--wait-for-memory", "duration", "Wait up to this long for a simulator while memory is short, freeing what it can and printing a line about every 20 s, then stop with exit code 2. Default 5m; 0 stops at once."),
                              opt("--timeout", "duration", "Old name for --wait-for-memory.")],
                    examples: vec!["UDID=$(fast-ios lease --app MyApp.app --json | jq -r .udid)",
                               "fast-ios lease --env staging --json   # reuse a simulator signed in to staging",
                               "fast-ios lease --udid \"$UDID\"       # wait for this simulator"], positional: None },
        CommandSpec { name: "release", synopsis: "fast-ios release <udid> [--shutdown]",
                    summary: "End a lease.", details: "".into(),
                    options: vec![flag("--shutdown", "Shut the simulator down too.")],
                    examples: vec!["fast-ios release $UDID"], positional: Some("simulator") },
        CommandSpec { name: "leases", synopsis: "fast-ios leases", summary: "List leases, the pool and the queue.",
                    details: "".into(), options: vec![], examples: vec!["fast-ios leases --json"], positional: None },
        CommandSpec { name: "shot", synopsis: "fast-ios shot --app <app|folder> [--udid <simulator>] [--url <url>] [--wait <seconds|text>] [--max-width <px>] [--grant <permission>]... [--no-relaunch] [--tap <label|id>]... [--swipe <direction>]... [--hold <label|id|x,y>]... [--fresh] [--clean-status-bar] [--jpeg] [--frame]",
                    summary: "Install (if changed) and open the app, then save a screenshot and what is on screen (the accessibility tree).",
                    details: "Uses --udid, else a booted light simulator, else starts a stopped iPhone light. Waits until the screen settles (a small spinner is ignored) or until --wait text appears. The first tree on a simulator takes about 6 s while a test runner starts; it stays up for 5 minutes (FASTIOS_SHOT_IDLE) and later trees take about 1 s. The tree needs the default device set: with --set you get the screenshot only. Pass --udid with a simulator you created. --tap, --swipe and --hold run in the order you write them. After one that finds nothing, the later ones are skipped, the shot is still taken and the output says so (`taps` and `steps` with --json).".into(),
                    options: vec![app(),
                              opt("--udid", "simulator", "Simulator to use: UDID, unique name or \"booted\"."),
                              opt("--url", "url", "Open this deep link after launch (taps Open on iOS's \"Open in …?\" prompt)."),
                              opt("--wait", "seconds|text", "A number: longest wait for the screen to settle (default 6). Text: wait for it in a label or identifier (default 20 s)."),
                              opt("--timeout", "seconds", "Overrides the wait time."),
                              opt("--out", "dir", "Folder for the PNG. Default $TMPDIR/fast-ios-shots."),
                              opt("--max-width", "px", "Shrink the PNG to at most this width, such as 400."),
                              opt("--scale", "0-1", "Shrink the PNG by this factor, such as 0.33."),
                              grant(),
                              flag("--no-relaunch", "Leave a running app as it is instead of restarting it. A new build is still installed, which ends the old one."),
                              opt("--tap", "label|id", "Tap this before the screenshot (repeatable, in order): an element's label or identifier, or a system alert's button such as Allow. Waits for each up to the wait time."),
                              opt("--swipe", "direction", "Swipe up, down, left or right (repeatable): \"up\", \"left on Photos\", or from point to point, \"200,700 to 200,200\"."),
                              opt("--hold", "label|id|x,y", "Hold a finger down for 1 s, or longer (repeatable): \"Brake\", \"200,700 for 3\". Also saves a picture taken while the finger is down."),
                              flag("--fresh", "Remove the installed app and its data first, for a first-run screen. Keychain items stay on the simulator."),
                              flag("--clean-status-bar", "Show 9:41, full battery and full signal for this shot, then clear every status bar override."),
                              flag("--jpeg", "Save a JPEG instead of a PNG."),
                              flag("--frame", "Put the screen inside the device's frame, with rounded corners, on a transparent background (white with --jpeg)."),
                              flag("--no-tree", "Screenshot only."),
                              flag("--no-session", "Do not keep the tree runner up after this shot.")].into_iter().chain(cache_options()).collect(),
                    examples: vec!["fast-ios shot --app MyApp.app --udid \"$UDID\" --json",
                               "fast-ios shot --app MyApp.app --udid \"$UDID\" --wait \"Sign in\" --max-width 400",
                               "fast-ios shot --app MyApp.app --udid \"$UDID\" --url myapp://settings --grant photos",
                               "fast-ios shot --app MyApp.app --udid \"$UDID\" --no-relaunch --tap Continue --wait \"Welcome\"",
                               "fast-ios shot --app MyApp.app --udid \"$UDID\" --no-relaunch --swipe up --hold \"Brake for 2\"",
                               "fast-ios shot --app MyApp.app --udid \"$UDID\" --fresh --clean-status-bar --jpeg --out ~/Desktop/shots"],
                    positional: None },
        CommandSpec { name: "fold", synopsis: "fast-ios fold <simulator> [closed|half-open|open] [--angle <0-180>] [--orientation <orientation>]",
                    summary: "Fold, unfold or turn an iPhone Duo simulator, or see how it is folded.",
                    details: "Works on a running simulator, with no window open, and returns once the right screen is lit: the outer one while closed, the inner one while open. With only a simulator it changes nothing and says how it is folded. `shot` then photographs the lit screen. A Duo leased from the pool always starts closed and upright. Folding uses a private part of the simulator, so a new Xcode can break it.".into(),
                    options: vec![opt("--angle", "0-180", "The hinge in degrees instead of a position: 0 is closed, 180 is open."),
                              opt("--orientation", "orientation", "How the device is held: portrait, landscape-left, landscape-right or upside-down.")],
                    examples: vec!["UDID=$(fast-ios lease --device-type \"iPhone Duo\" --json | jq -r .udid)",
                               "fast-ios fold \"$UDID\" open",
                               "fast-ios fold \"$UDID\" open --orientation landscape-left",
                               "fast-ios fold \"$UDID\" --json   # how it is folded now"],
                    positional: Some("simulator") },
        CommandSpec { name: "apps", synopsis: "fast-ios apps [why <project> | add <app> --project <folder> | clear [<fingerprint>]]",
                    summary: "The app cache: built apps that `run` and `shot` reuse when the project's native code is unchanged.",
                    details: "Each stored app is keyed by a fingerprint of what it is built from. An Expo project with @expo/fingerprint installed and a Debug build: native inputs only (ios/, native modules, config plugins, app config), so a JavaScript change keeps the fingerprint. Any other project: every file in the git repository, so only identical sources match (another worktree at the same commit). Both add the Xcode version, configuration, Mac architecture, --variant and .env files. With no word: list stored apps. why: say whether the project matches a stored app, and which inputs differ. add: store a built simulator .app. clear: remove one stored app, or all. Stored in ~/Library/Caches/fast-ios/apps (FASTIOS_CACHE_DIR moves it), at most 10 GB (FASTIOS_APP_CACHE_GB); the least recently used go first.".into(),
                    options: vec![opt("--project", "folder", "add: the project folder the app was built from. Default: the current folder."),
                              opt("--configuration", "name", "add and why: build configuration. add reads it from the app's folder (Debug-iphonesimulator) when it can."),
                              opt("--variant", "text", "add and why: the same --variant as run."),
                              opt("--build-seconds", "seconds", "add: how long the build took, so a later reuse can say what it saved.")],
                    examples: vec!["fast-ios apps",
                               "fast-ios apps add ios/build/Build/Products/Debug-iphonesimulator/MyApp.app --project .",
                               "fast-ios apps why .",
                               "fast-ios apps clear"],
                    positional: None },
        CommandSpec { name: "heal", synopsis: "fast-ios heal <simulator> --app <bundle id|.app> [--seconds N] [--cooldown 30] [--max-repairs 10]",
                    summary: "Watch the app's log; when it fails to reach a service fast-ios turned off, turn that service on live and remember it.",
                    details: format!("{}{}", "No restart: the service is enabled and loaded in the running simulator, and every later profile for the app keeps it. Runs until Ctrl-C unless --seconds. With --json, one event per line (healing, repaired, ignored, cap-reached, stopped). ", SIMULATOR_NOTE),
                    options: vec![opt("--app", "bundle id|.app", "The app to watch: an installed bundle id or a built .app."),
                              opt("--seconds", "n", "Stop after this many seconds."),
                              opt("--cooldown", "seconds", "Ignore the same service for this long after a repair. Default 30."),
                              opt("--max-repairs", "n", "Most services to turn on in one run. Default 10.")],
                    examples: vec!["fast-ios heal booted --app com.example.MyApp",
                               "fast-ios heal \"$UDID\" --app MyApp.app --seconds 60 --json"],
                    positional: Some("simulator") },
        CommandSpec { name: "repairs", synopsis: "fast-ios repairs [--udid <udid>] [--bundle-id <id>]",
                    summary: "List the services heal turned on, and what each app learned.",
                    details: "Read-only. Learned services are kept in every later profile for that app.".into(),
                    options: vec![opt("--udid", "udid", "Only repairs on this simulator."),
                              opt("--bundle-id", "id", "Only repairs for this app."),
                              opt("--limit", "n", "Most repairs to list. Default 100.")],
                    examples: vec!["fast-ios repairs", "fast-ios repairs --bundle-id com.example.MyApp --json"],
                    positional: None },
        CommandSpec { name: "mcp", synopsis: "fast-ios mcp", summary: "MCP server over stdio for AI coding agents.",
                    details: format!("Tools: {}. Add to .mcp.json: {{\"mcpServers\": {{\"fast-ios\": {{\"command\": \"fast-ios\", \"args\": [\"mcp\"]}}}}}}", crate::tools::names().join(", ")),
                    options: vec![], examples: vec!["claude mcp add --scope user fast-ios -- fast-ios mcp"], positional: None },
        CommandSpec { name: "completions", synopsis: "fast-ios completions <zsh|fish|bash>",
                    summary: "Print a shell completion script.", details: "".into(),
                    options: vec![], examples: vec!["fast-ios completions zsh > ~/.zfunc/_fast-ios",
                                            "fast-ios completions fish > ~/.config/fish/completions/fast-ios.fish",
                                            "fast-ios completions bash > /opt/homebrew/etc/bash_completion.d/fast-ios"],
                    positional: None },

    ]
}
