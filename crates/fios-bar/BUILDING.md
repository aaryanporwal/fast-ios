# Building and checking FastIOSBar

`fios-bar` is the fast-ios menu bar app, drawn with GPUI
(`gpui-pre` 0.3.15) and gpui-component 0.12.0. It replaces the SwiftUI app
of fast-ios 0.4.2 and below; where this file compares with "the Swift app",
it means the menu bar app of the 0.4.2 release.

## Toolchain

gpui-pre 0.3.15 needs Rust 1.100 or newer (`rust-version = "1.100"` in
`Cargo.toml`); older compilers fail in `gpui-pre-macros`.

```sh
rustup toolchain install 1.100.1
cargo +1.100.1 build -p fios-bar --release
```

On macOS the build compiles GPUI's Metal shaders with `xcrun metal`, so full
Xcode (not only the Command Line Tools) must be selected:
`sudo xcode-select -s /Applications/Xcode.app`.

On Linux, install the X11/Wayland and font development packages GPUI needs
(`libxkbcommon-x11-dev libwayland-dev libvulkan-dev libfontconfig-dev
libxcb1-dev` and friends). There is no menu bar item on Linux: the panel opens
in a normal window.

<details>
<summary><b>The app bundle</b>: <code>cargo xtask bundle --arch native</code></summary>

## The app bundle

`cargo run` starts the bare binary. The real app, `fast-ios.app` with
`Contents/MacOS/FastIOSBar`, the `fast-ios` command beside it, the icons
from `packaging/app/` and its Info.plist (`LSUIElement`, bundle id
`dev.fast-ios.app`), comes from `cargo xtask bundle --arch native`
(`target/bundle/fast-ios.app`; see `docs/development.md`). The Homebrew
formula (`packaging/homebrew/fast-ios.rb`) assembles the same bundle in its
prefix.

</details>

<details>
<summary><b>Running</b>: fixtures, the daemon, direct mode, and flags</summary>

## Running

```sh
cargo +1.100.1 run -p fios-bar -- --fixture sample --open-menu
```

Where the data comes from (`src/source/`):

- `--fixture <name>`: canned states, no daemon, no simulators touched.
- Otherwise `fiosd` over its socket (`FASTIOS_SOCKET`, else `fiosd.sock` in
  `FASTIOS_STATE_DIR`, else `~/Library/Application Support/fast-ios`) when it
  answers: handshake as `kind: bar`, one subscription to every event, and
  requests for the actions.
- Without a daemon, direct mode: the engine crates in this process, reading
  the simulators every 5 seconds as the Swift app did. Each poll also tries
  the socket, and the app moves to the daemon as soon as it answers (and
  back to direct mode when it goes away). `FASTIOS_DAEMON=off` stays direct.
- `FASTIOS_DAEMON=require`: the daemon alone, as for the CLI. While it does
  not answer, the list area says why ("fiosd is not running, …"), simulator
  actions are refused with the next step `fast-ios on`, and the app keeps
  trying the socket (backing off up to 10 seconds) and connects when it
  answers. It never reads the simulators itself.

The helper switch runs `fast-ios on` / `off` (the command line tool beside
the app binary, else `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`,
PATH); the Mac check runs `fast-ios doctor --json` plus the Xcode licence
check; Connect Claude Code runs `claude plugin …`. These are the same in
every mode.

Logging goes to stderr: `FASTIOSBAR_LOG=debug`.

Debug flags (lines for scripts go to stderr as `fastiosbar …`):

| Flag | Effect |
| --- | --- |
| `--fixture <name>` | Canned state: `loading empty error banner sample in-use long settling turning-full turning-light conflict paused measuring offline demo first-launch checks-fail login-approval finished`. Fixtures never write settings. |
| `--appearance light\|dark` | Pin the theme. |
| `--open-menu` | Open the panel after 1.5 s; prints `panel-window N` and `status-rect x,y,w,h`. |
| `--keep-open` | Clicks elsewhere and focus changes do not close the panel. |
| `--label-snapshots <dir>` / `--label-dir <dir>` | After 4 s write `label-<mode>-<light\|dark>.png`; prints `label <path>`. |
| `--onboarding` | Show the first-launch window; prints `onboarding-window N`. |
| `--no-intro` | Open the first-launch window without the tiger intro (a fixture or a later page skips it too). |
| `--onboarding-page <n>` | Open it at page 0, 1 or 2 (the Swift app's page 3 maps to 1). |
| `--show-window` | The panel in a normal window; prints `window N` and `icon-visible …`. |
| `--self-test` | Click through onboarding and the panel on canned data, then quit. Prints each step and `self-test passed`; exit code 0 only when all worked. |
| `--claude-working` | The Connect Claude Code progress row. |

Environment: `FASTIOSBAR_PICK=<path>` answers "Light for an App…" without the
file dialog; `FASTIOSBAR_DEBUG=1` logs what reopening the app does;
`FASTIOS_BIN_DIR` replaces the folders the command line tool is linked into.

</details>

<details>
<summary><b>Checks that run anywhere</b></summary>

## Checks that run anywhere

```sh
cargo +1.100.1 test -p fios-bar
cargo +1.100.1 test -p gpui-status-item --features login-item
cargo xtask smoke --bin target/debug/FastIOSBar   # the real app; on Linux under xvfb-run
cargo +1.100.1 clippy -p fios-bar -p gpui-status-item --all-targets -- -D warnings
cargo +1.100.1 check -p gpui-status-item --features gpui,login-item --target aarch64-apple-darwin
```

`cargo check -p fios-bar --target aarch64-apple-darwin` from Linux stops in
`gpui-pre-apple`, whose build script compiles Metal shaders only on a Mac host.
Placing an empty `shaders.metallib` in that crate's `OUT_DIR` lets the check
finish; it then passes, including clippy. On a Mac this is not needed.

</details>

<details>
<summary><b>Settings</b>: <code>bar.json</code></summary>

## Settings

Stored as JSON in `bar.json` in the state folder (`menuBarShows`,
`onboardingDone`, `quitExplained`). On first run the values are taken from the
Swift app's defaults (`defaults read dev.fast-ios.app …`).

</details>

<details>
<summary><b>To verify on a Mac</b>: the checklist of behaviours Linux cannot see</summary>

## To verify on a Mac

None of these can be seen from Linux. Each is a behaviour the Swift app had.

Status item and popup:

1. The tiger shows in the menu bar as a template image (black on a light menu
   bar, white on dark), crisp on Retina; in "Memory Saved" mode the figure
   follows it in the menu bar font with steady digits. A `cargo run` build
   (no app bundle) shows the same tiger, in the menu bar and in the panel's
   switch row.
2. Clicking the tiger opens the panel directly under it, centred, 6 pt below
   the bottom of the menu bar (not of the shorter button), with rounded
   corners, a hairline border and a shadow that follows the corners. The
   item stays highlighted while it is open.
3. Clicking the tiger again closes it (and does not reopen it). Escape, a click
   on the desktop or in another app, and switching apps close it too.
   `--keep-open` keeps it open through all but the tiger and Escape.
4. Near the right edge of the screen the panel stays 8 pt inside it.
5. On a second display, the panel opens on the display whose menu bar was
   clicked, under the item.
6. On a notched MacBook display the panel clears the taller menu bar. With a
   crowded menu bar that hides the tiger under the notch, opening fast-ios again
   from Finder or Spotlight shows the panel in a normal window
   (`FASTIOSBAR_DEBUG=1` prints `icon-visible=false`).
7. Expanding a row grows the panel downwards with its top edge fixed, and the
   rows below appear in the same frame (no gap at the old bottom edge); the
   list scrolls past 470 pt with an overlay scroll bar while it scrolls
   (`--fixture long`); the panel never runs off the bottom of the screen.
8. After closing, Activity Monitor shows the memory of the panel's window
   released (the window is dropped on every close).
9. "Light for an App…" shows the open dialog in front of the panel, and the
   panel stays open while it is up.
10. Arrow keys move the selection, Return or Space opens a row, Command-Q asks
    or quits.
11. The More menu, the Options menu and the row context menu (Copy UDID) open
    inside the panel and are not clipped.

Theme:

12. The panel follows the system appearance when it opens and while it is
    open (toggle Dark Mode in System Settings), and uses the accent colour
    from System Settings > Appearance (try Purple and Graphite; on Yellow the
    text on accent buttons is black). `--appearance` pins it.

App and system:

13. No Dock icon; opening the app again while it runs shows the panel (or the
    window when the icon is hidden), or brings the onboarding to the front.
14. Onboarding: first launch without `bar.json` or Swift defaults shows it;
    Finish turns the helper on, links `fast-ios` into
    `/opt/homebrew/bin`, `/usr/local/bin` or `~/.local/bin` (bundled builds
    only), and, when chosen, registers the login item. macOS shows its
    "Background item added" notice; with approval pending the done page offers
    "Open Login Items".
15. "Open Login Items" (the paused-helper notice and the onboarding) opens
    System Settings at Login Items & Extensions.
16. Quit with the helper on asks once (in the footer) and remembers the answer;
    "Turn Off and Quit" quits after the helper is off.
17. Side by side with the Swift app (the fast-ios 0.4.2 release from
    GitHub), see "Fixes from the first Mac run" below for the heights,
    weights and sizes to compare.
18. `--label-snapshots /tmp/labels` writes six PNGs that look like the real
    item.
19. `--open-menu` prints a `panel-window` number that `screencapture -l` can
    capture, and a `status-rect` matching the item.

### Fixes from the first Mac run

Measure heights with `screencapture -l <panel-window>` (the PNG is twice
the height in points on Retina) or Accessibility Inspector.

20. Tall panels paint at once. `--fixture long --open-menu` and
    `--fixture banner --open-menu`: the whole panel (taller than 420 pt) is
    drawn in the first frame you see, with no blank or missing lower part,
    not even for a moment; quit and reopen several times (the popup reopens
    at its last height, so also try `--fixture empty` first, then
    `--fixture long`). Expand and collapse rows: the panel follows within a
    frame. Cause and fix: the popup resized its `NSWindow` from inside a GPUI
    update, so GPUI's resize callback could not run and the window kept
    laying out at its opening height (420 pt) until some later event made
    it read its bounds again. `fit_window_height` now tells the window its
    bounds changed itself, and the height measured in `open_window`'s first
    layout is applied before the first frame is presented. With
    `FASTIOSBAR_LOG=debug`, GPUI logs "handling resize for window" errors on
    each resize; they are expected and harmless (the skipped callback).
21. Heights against 0.4.2, same fixture texts, helper on, no Claude Code
    row: `--fixture empty` 244 pt, `--fixture error` 330 pt,
    `--fixture loading` 349 pt (the port is computed to 348 to 349). Every
    text in the panel now sits on SwiftUI's line height for its size (10 pt
    on 12, 11 on 13.5, 12 on 14.5, 13 on 16, 15 on 18), the empty and error
    symbols have the Swift symbol frames (33 and 30.5 pt), the error
    message is 10 pt monospaced as `.caption.monospaced()`, and the
    buttons are regular push buttons (20 pt). If a height is still off,
    note which state and by how much.
22. Loading (`--fixture loading`): no words at all, only grey bars, the
    the section title included; three rows of a grey circle, two
    stacked bars and a short bar at the right, under a two-line header
    placeholder, as the Swift app's redacted list.
23. Weights and sizes: "No simulators yet" and "Can't read your simulators"
    are bold (`.headline` is bold on macOS); "Keep simulators light", row
    names, notice and banner titles are medium; section titles and the
    "No simulators running" header semibold. "Copy Details", "Try Again" and
    "Open Simulator" are as big as 0.4.2's (13 pt titles, 20 pt tall), "Try
    Again" in the accent colour. The gear in the footer is no bigger than
    0.4.2's `gearshape` (about 12 pt across).
24. Blur: the panel shows the menu material, like 0.4.2's window and the
    system's own menus. Put a colourful window or wallpaper behind it: the
    colours show through blurred, in light and dark mode, and the material's
    corners match the panel's rounded border with nothing square behind
    them. With "Reduce transparency" on (Accessibility > Display) the panel
    is a solid menu colour. `--appearance dark` on a light system shows the
    dark material. How: the popup is a non-opaque window with a clear
    background and an `NSVisualEffectView` (material `.menu`, behind-window
    blending, always active, rounded mask image) under GPUI's view; the
    panel surface itself is clear, and so is gpui-component's `Root`
    background (`theme.tokens.background`), which otherwise paints the
    whole window opaque over the material.

</details>
