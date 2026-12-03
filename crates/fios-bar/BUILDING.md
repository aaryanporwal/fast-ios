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

## The app bundle

`cargo run` starts the bare binary. The real app, `fast-ios.app` with
`Contents/MacOS/FastIOSBar`, the `fast-ios` command beside it, the icons
from `packaging/app/` and its Info.plist (`LSUIElement`, bundle id
`dev.fast-ios.app`), comes from `cargo xtask bundle --arch native`
(`target/bundle/fast-ios.app`; see `docs/development.md`). The Homebrew
formula (`packaging/homebrew/fast-ios.rb`) assembles the same bundle in its
prefix.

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
| `--fixture <name>` | Canned state: `loading empty error banner sample long settling turning-full turning-light conflict paused measuring offline demo checks-fail login-approval finished`. Fixtures never write settings. |
| `--appearance light\|dark` | Pin the theme. |
| `--open-menu` | Open the panel after 1.5 s; prints `panel-window N` and `status-rect x,y,w,h`. |
| `--keep-open` | Clicks elsewhere and focus changes do not close the panel. |
| `--label-snapshots <dir>` / `--label-dir <dir>` | After 4 s write `label-<mode>-<light\|dark>.png`; prints `label <path>`. |
| `--onboarding` | Show the first-launch window; prints `onboarding-window N`. |
| `--onboarding-page <n>` | Open it at page 0, 1 or 2 (the Swift app's page 3 maps to 1). |
| `--show-window` | The panel in a normal window; prints `window N` and `icon-visible …`. |
| `--claude-working` | The Connect Claude Code progress row. |

Environment: `FASTIOSBAR_PICK=<path>` answers "Light for an App…" without the
file dialog; `FASTIOSBAR_DEBUG=1` logs what reopening the app does;
`FASTIOS_BIN_DIR` replaces the folders the command line tool is linked into.

## Checks that run anywhere

```sh
cargo +1.100.1 test -p fios-bar
cargo +1.100.1 test -p gpui-status-item --features login-item
cargo +1.100.1 clippy -p fios-bar -p gpui-status-item --all-targets -- -D warnings
cargo +1.100.1 check -p gpui-status-item --features gpui,login-item --target aarch64-apple-darwin
```

`cargo check -p fios-bar --target aarch64-apple-darwin` from Linux stops in
`gpui-pre-apple`, whose build script compiles Metal shaders only on a Mac host.
Placing an empty `shaders.metallib` in that crate's `OUT_DIR` lets the check
finish; it then passes, including clippy. On a Mac this is not needed.

## Settings

Stored as JSON in `bar.json` in the state folder (`menuBarShows`,
`onboardingDone`, `quitExplained`). On first run the values are taken from the
Swift app's defaults (`defaults read dev.fast-ios.app …`).

## To verify on a Mac

None of these can be seen from Linux. Each is a behaviour the Swift app had.

Status item and popup:

1. The tiger shows in the menu bar as a template image (black on a light menu
   bar, white on dark), crisp on Retina; in "Memory Saved" mode the figure
   follows it in the menu bar font with steady digits. A `cargo run` build
   (no app bundle) shows the SF Symbol `pawprint` instead, filled while a
   light simulator runs, and the same paw in the panel's switch row, as the
   Swift app did when run outside its bundle.
2. Clicking the tiger opens the panel directly under it, centred, 6 pt below
   the bottom of the menu bar (not of the shorter button), with rounded
   corners, a hairline border and a shadow that follows the corners. Behind
   the panel the desktop is blurred like a menu, and the blur is clipped to
   the same corners. The item stays highlighted while it is open.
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
7. Expanding a row grows the panel downwards with its top edge fixed; the list
   scrolls past 470 pt with an overlay scroll bar while it scrolls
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
    GitHub): the empty panel and the error panel are the same height (244
    and 330 pt with the Swift app's texts), titles are as heavy, and the
    loading placeholders are visible grey bars.
18. `--label-snapshots /tmp/labels` writes six PNGs that look like the real
    item.
19. `--open-menu` prints a `panel-window` number that `screencapture -l` can
    capture, and a `status-rect` matching the item.
