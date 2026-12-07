# Install

Back to the [README](../README.md).

You need macOS 15 or newer, Xcode, and an iOS 18.5 or newer simulator
runtime. To compile from source you also need Rust from
[rustup](https://rustup.rs); `rust-toolchain.toml` pins the version, and
rustup installs it on the first build.

**One line in Terminal (recommended).** Paste this; it installs the menu-bar
app and the `fast-ios` command with no security warning:

```bash
curl -fsSL https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh | bash
```

What [`packaging/install.sh`](../packaging/install.sh) does:

1. Downloads the latest release zip of `fast-ios.app` from GitHub with `curl`.
   macOS does not mark files fetched with `curl` as downloaded, so it shows no
   "Not Opened" warning. The script never removes that mark from anything.
2. Puts `fast-ios.app` in `/Applications` (or `~/Applications` if that needs a
   password), replacing an older copy by rename.
3. Links the `fast-ios` command into the first writable folder of
   `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin`, unless another
   install of the command is already there. If that folder is
   `~/.local/bin` and it isn't on your PATH yet, adds one line marked
   `# added by fast-ios` to `~/.zprofile` (`~/.bash_profile` for bash), so a
   new Terminal window finds `fast-ios`. `FASTIOS_NO_MODIFY_PATH=1` skips
   that.
4. Restarts fast-ios's background helper if it runs from that link, so it
   picks up the new version.
5. Opens the app, which walks you through setup.

It asks for no password. `FASTIOS_FROM_SOURCE=1` builds the app from source
with Rust (`cargo xtask bundle --arch native`, which needs Xcode too)
instead of downloading it; `FASTIOS_SRC=<folder>` builds a checkout you
already have.

**Homebrew, for developers.** Builds fast-ios from source with Rust on
your Mac, also with no warning, and installs both the command and the
menu-bar app. The build needs full Xcode selected (the menu-bar app's Metal
shaders are compiled with `xcrun metal`); Homebrew installs Rust for it:

```bash
brew install aaryanporwal/fast-ios/fast-ios
```

Homebrew cannot put apps in `/Applications` or open them, so the menu-bar app
stays at `$(brew --prefix)/opt/fast-ios/fast-ios.app` and there is no tiger in
the menu bar until you open it once:

```bash
open "$(brew --prefix)/opt/fast-ios/fast-ios.app"
```

`fast-ios` reminds you while it is not open. To find it in Spotlight and
Launchpad, add an alias to Applications (it survives upgrades):

```bash
osascript -e "tell application \"Finder\" to make alias file to POSIX file \"$(brew --prefix)/opt/fast-ios/fast-ios.app\" at POSIX file \"/Applications\""
```

`brew upgrade fast-ios` updates both the command and the app.

**Or download the app.** Open the DMG from the
[latest release](https://github.com/aaryanporwal/fast-ios/releases/latest) and
drag fast-ios to Applications. The release zip and the DMG come from
`cargo xtask bundle` and `cargo xtask dmg` in the release workflow, which
signs and notarizes them with Apple only when the project's signing
secrets are set.

**Why the DMG isn't notarized yet.** fast-ios is free and open source.
Notarizing an app means paying Apple for a developer account, and that
will happen once fast-ios has enough users. Until then the DMG is not
notarized, and macOS blocks it at the first open; the source is all here
to read. The one-line install above avoids the warning. With the DMG,
macOS shows **“fast-ios” Not Opened** the first time, with the buttons
Move to Trash and Done:

1. Click **Done**. Never Move to Trash: that deletes the app.
2. Open System Settings, then Privacy & Security.
3. Scroll down to Security. Next to "“fast-ios” was blocked to protect your
   Mac.", click **Open Anyway**, then confirm.

<!-- SCREENSHOT SLOT: site/public/open-anyway.webp (that Security row, macOS 27.0.1). -->

If that is more than you want, use the one-line install above instead.

**Like it?** fast-ios is free and open source. A
[star on GitHub](https://github.com/aaryanporwal/fast-ios) helps others find
it, and [sponsoring](https://github.com/sponsors/aaryanporwal) keeps it
going. If a coding agent installs fast-ios for you, it asks you this once
when it is done and can star the repository for you, only if you say yes
([what it does](agents.md#after-you-install-fast-ios-for-someone-ask-once-for-a-star)).

## Update

The menu-bar app checks GitHub for a newer release about 20 seconds after it
opens and every 6 hours after that. When one is out, **Update to x.y.z**
appears next to Quit (and in Options > Updates). One click runs
`fast-ios update` for you: the app closes, the new version installs, and
the app opens again. The output goes to
`~/Library/Application Support/fast-ios/update.log`. Options > Updates >
Check for Updates checks now; untick **Check Automatically** to stop the
background checks. A copy built from a checkout says a release is out but
cannot install it.

The new app is downloaded with curl, as on a first install, so it is not
marked as downloaded and macOS does not show its "Not Opened" warning.

From Terminal:

```bash
fast-ios update --check   # is a newer release out? Changes nothing.
fast-ios update           # move to it
```

`fast-ios update` asks GitHub for the newest release and updates the way
fast-ios was installed:

- **The one-line install or the DMG** (the command inside `fast-ios.app`):
  runs the install script again for the folder the app is in. It replaces
  the app by rename, restarts the background helper on the new version, and
  reopens the menu-bar app if it was open.
- **Homebrew:** runs `brew upgrade aaryanporwal/fast-ios/fast-ios` (the
  command and the menu-bar app), then moves the background helper to the
  new version (Homebrew deletes the old version's folder, which the helper
  ran from). If you update from the menu bar, the app reopens on the new
  version by itself; after `fast-ios update` in Terminal, quit it and open
  it again.
- **Built from a checkout:** it cannot update itself and says so; `git pull`
  and build again (see below), or use the one-line install.

After an update, if the fast-ios plugin is installed in Claude Code, it is
moved to the same release too (`claude plugin marketplace update fast-ios`,
then `claude plugin update fast-ios@fast-ios`). Claude Code loads it in
its next session.

Your settings, leases and simulators are kept. With `--json` it prints
`current`, `latest`, `updateAvailable`, `installedWith` (`app`, `homebrew`
or `other`), `updated` and `version`, and the installer's own output goes
to stderr.

## Build from source

From a checkout of this repository:

```bash
cargo build --release               # the command: target/release/fast-ios
cargo xtask bundle --arch native    # the app with the command inside: target/bundle/fast-ios.app
```

`cargo build` with no flags leaves out the menu-bar app; `cargo xtask
bundle` builds both and signs the app ad hoc unless `SIGN_IDENTITY` is
set. Building the menu-bar app needs full Xcode selected (`xcode-select`),
not only the Command Line Tools: it compiles Metal shaders. Everything
else about building and checking: [development.md](development.md).

To remove fast-ios: [uninstall.md](uninstall.md).
