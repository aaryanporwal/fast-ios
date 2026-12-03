# Install

Back to the [README](../README.md).

You need macOS 15 or newer, an iOS 18.5 or newer simulator runtime, and, to
compile from source, Swift 6.3 or newer (Xcode 26.6 or newer). The checks before each
push compile and test on the Xcode of the Mac that pushes.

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
   install of the command is already there.
4. Restarts fast-ios's background helper if it runs from that link, so it
   picks up the new version.
5. Opens the app, which walks you through setup.

It asks for no password. `FASTIOS_FROM_SOURCE=1` builds the app from source
with Xcode instead of downloading it.

**Homebrew, for developers.** Builds fast-ios from source on your Mac, also with
no warning, and installs both the command and the menu-bar app:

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
drag fast-ios to Applications. fast-ios is free and not notarized with Apple,
so macOS blocks the first open; the source is all here to read. The first
time, macOS shows **“fast-ios” Not Opened**, with the buttons Move to Trash and
Done:

1. Click **Done**. Never Move to Trash: that deletes the app.
2. Open System Settings, then Privacy & Security.
3. Scroll down to Security. Next to "“fast-ios” was blocked to protect your
   Mac.", click **Open Anyway**, then confirm.

<!-- SCREENSHOT SLOT: site/public/open-anyway.webp (that Security row, macOS 27.0.1). -->

If that is more than you want, use the one-line install above instead.

## Update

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
- **Homebrew:** runs `brew upgrade aaryanporwal/fast-ios/fast-ios`, then
  moves the background helper to the new version (Homebrew deletes the old
  version's folder, which the helper ran from).
- **Built from a checkout:** it cannot update itself and says so; `git pull`
  and build again, or use the one-line install.

Your settings, leases and simulators are kept. With `--json` it prints
`current`, `latest`, `updateAvailable`, `installedWith` (`app`, `homebrew`
or `other`), `updated` and `version`, and the installer's own output goes
to stderr.

To remove fast-ios: [uninstall.md](uninstall.md).
