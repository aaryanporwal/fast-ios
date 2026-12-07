# Install

Back to the [README](../README.md). You need macOS 15 or newer, Xcode, and an
iOS 18.5 or newer simulator runtime.

```bash
curl -fsSL https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh | bash
fast-ios on    # every simulator light from now on
```

That installs the menu-bar app and the `fast-ios` command. It asks for no
password and macOS shows no security warning. The app opens and walks you
through setup. The menu-bar app keeps itself up to date.

Other ways to install, and the details, are in the sections below. To remove fast-ios:
[uninstall.md](uninstall.md).

<details>
<summary><b>What the one-line install does</b></summary>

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

`FASTIOS_FROM_SOURCE=1` builds the app from source with Rust
(`cargo xtask bundle --arch native`, which needs Xcode too) instead of
downloading it; `FASTIOS_SRC=<folder>` builds a checkout you already have.

</details>

<details>
<summary><b>Homebrew</b>: <code>brew install aaryanporwal/fast-ios/fast-ios</code> builds from source</summary>

Builds fast-ios from source with Rust on your Mac, also with no warning, and
installs both the command and the menu-bar app. The build needs full Xcode
selected (the menu-bar app's Metal shaders are compiled with `xcrun metal`);
Homebrew installs Rust for it.

Homebrew cannot put apps in `/Applications` or open them, so the menu-bar app
stays at `$(brew --prefix)/opt/fast-ios/fast-ios.app` and there is no tiger in
the menu bar until you open it once (`fast-ios` reminds you while it is not
open):

```bash
open "$(brew --prefix)/opt/fast-ios/fast-ios.app"
```

To find it in Spotlight and Launchpad, add an alias to Applications (it
survives upgrades):

```bash
osascript -e "tell application \"Finder\" to make alias file to POSIX file \"$(brew --prefix)/opt/fast-ios/fast-ios.app\" at POSIX file \"/Applications\""
```

`brew upgrade fast-ios` updates both the command and the app.

</details>

<details>
<summary><b>The DMG</b>, and what to click when macOS says “fast-ios” Not Opened</summary>

Open the DMG from the
[latest release](https://github.com/aaryanporwal/fast-ios/releases/latest) and
drag fast-ios to Applications.

fast-ios is free and open source. Notarizing an app means paying Apple for a
developer account, and that will happen once fast-ios has enough users. Until
then the DMG is not notarized (the source is all here to read), so the first
time macOS shows **“fast-ios” Not Opened** with the buttons Move to Trash and
Done:

1. Click **Done**. Never Move to Trash: that deletes the app.
2. Open System Settings, then Privacy & Security.
3. Scroll down to Security. Next to "“fast-ios” was blocked to protect your
   Mac.", click **Open Anyway**, then confirm.

<!-- SCREENSHOT SLOT: site/public/open-anyway.webp (that Security row, macOS 27.0.1). -->

If that is more than you want, use the one-line install instead. The release
zip and the DMG come from `cargo xtask bundle` and `cargo xtask dmg` in the
release workflow, which signs and notarizes them only when the project's
signing secrets are set.

</details>

<details>
<summary><b>Update</b>: one click in the menu bar, or <code>fast-ios update</code></summary>

## Update

The menu-bar app checks GitHub for a newer release about 20 seconds after it
opens and every 6 hours after that. When one is out, **Update to x.y.z**
appears next to Quit (and in Options > Updates). One click runs
`fast-ios update`: the app closes, the new version installs, and the app
opens again. The output goes to
`~/Library/Application Support/fast-ios/update.log`. Options > Updates >
Check for Updates checks now; untick **Check Automatically** to stop the
background checks. A copy built from a checkout says a release is out but
cannot install it. The new app is downloaded with curl, so macOS shows no
"Not Opened" warning.

```bash
fast-ios update --check   # is a newer release out? Changes nothing.
fast-ios update           # move to it
```

`fast-ios update` updates the way fast-ios was installed:

- **The one-line install or the DMG:** runs the install script again for the
  folder the app is in, restarts the background helper on the new version,
  and reopens the menu-bar app if it was open.
- **Homebrew:** runs `brew upgrade aaryanporwal/fast-ios/fast-ios`, then moves
  the background helper to the new version. From the menu bar the app reopens
  by itself; after `fast-ios update` in Terminal, quit it and open it again.
- **Built from a checkout:** it cannot update itself and says so; `git pull`
  and build again, or use the one-line install.

If the fast-ios plugin is installed in Claude Code, it moves to the same
release too (`claude plugin marketplace update fast-ios`, then
`claude plugin update fast-ios@fast-ios`), loaded in Claude Code's next
session. Settings, leases and simulators are kept. With `--json` it prints
`current`, `latest`, `updateAvailable`, `installedWith` (`app`, `homebrew` or
`other`), `updated` and `version`; the installer's output goes to stderr.

</details>

<details>
<summary><b>Build from source</b>: <code>cargo xtask bundle --arch native</code></summary>

## Build from source

You need Rust from [rustup](https://rustup.rs); `rust-toolchain.toml` pins the
version and rustup installs it on the first build. From a checkout:

```bash
cargo build --release               # the command: target/release/fast-ios
cargo xtask bundle --arch native    # the app with the command inside: target/bundle/fast-ios.app
```

`cargo build` with no flags leaves out the menu-bar app; `cargo xtask bundle`
builds both and signs the app ad hoc unless `SIGN_IDENTITY` is set. The
menu-bar app needs full Xcode selected (`xcode-select`), not only the Command
Line Tools, because it compiles Metal shaders. More:
[development.md](development.md).

</details>

**Like it?** A [star](https://github.com/aaryanporwal/fast-ios) helps others
find fast-ios, and [sponsoring](https://github.com/sponsors/aaryanporwal) keeps
it going. A coding agent that installs it for you asks this once
([what it does](agents.md#after-you-install-fast-ios-for-someone-ask-once-for-a-star)).
