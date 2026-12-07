# Remove fast-ios

Back to the [README](../README.md).

## The short way

```bash
fast-ios uninstall --dry-run   # list what would be removed; changes nothing
fast-ios uninstall
```

`uninstall` runs `fast-ios off` (every simulator back to full, the
background helper removed), then deletes fast-ios's settings folder, its
cache and its log. It then lists what only you can remove, and how: the
app and its login item, and the `fast-ios` command link (steps 2, 4 and 5
below). It never deletes simulators, so the pool simulators (step 3) stay,
and so do the settings an older menu-bar app saved (step 7).

To do it yourself, open the step-by-step version below.

<details>
<summary><b>By hand, step by step</b> (seven steps, each one explained)</summary>

## By hand, step by step

You do every step. Run each command in any folder.

1. Turn fast-ios off:

   ```bash
   fast-ios off
   ```

   Every simulator goes back to full, and the background helper (the
   LaunchAgent `~/Library/LaunchAgents/dev.fast-ios.auto.plist`, which runs
   `fast-ios daemon`) is stopped and deleted. If you skip this, the helper keeps making new simulators light
   after the app is gone.
2. In the menu-bar app, turn off "Open at login", then click Quit. If the
   app is already gone, remove "fast-ios" in System Settings > General >
   Login Items instead. Otherwise macOS keeps a login item that points at
   nothing.
3. Delete the simulators fast-ios created for leases and templates (names
   start with `fast-ios-lease-` or `fast-ios-template-`):

   ```bash
   xcrun simctl list devices --json | jq -r '.devices[][] | select(.name | test("^fast-ios-(lease|template)-")) | .udid' | xargs -n1 xcrun simctl delete
   ```

   This deletes only those simulators; yours keep their names and are not
   touched. Skip it and they stay in Xcode's list, using disk space.
4. Remove the command. If you installed with Homebrew:

   ```bash
   brew uninstall fast-ios
   ```

   Otherwise, remove the link the script or the app made:

   ```bash
   link=$(command -v fast-ios) && [ -L "$link" ] && rm "$link"
   ```

   This removes only a link, never a real file. If the script added the
   link's folder to your PATH, it left one line ending in
   `# added by fast-ios` in `~/.zprofile` (or `~/.bash_profile`). Delete
   that line, or leave it: it only adds `~/.local/bin` to your PATH.
5. Move the app to the Trash: drag `fast-ios` from Applications (or
   `~/Applications`) to the Trash.
6. Delete what fast-ios saved:

   ```bash
   rm -rf ~/Library/Application\ Support/fast-ios ~/Library/Caches/fast-ios ~/Library/Logs/fast-ios.log
   ```

   That is the state folder (light sets, leases, what self-repair learned,
   the menu-bar app's settings in `bar.json`, the daemon's socket), the
   compiled screen-tree reader and the app cache, and the helper's log. Do
   this after step 1: the helper writes to the log while it runs.
7. Delete the settings a menu-bar app from fast-ios 0.4 or earlier saved
   (the current app reads them once, then keeps its own in `bar.json`):

   ```bash
   defaults delete dev.fast-ios.app
   ```

   It answers "Domain 'dev.fast-ios.app' not found" if no such app saved
   any; that is fine.

Left behind on purpose: each simulator's
`/private/var/tmp/com.apple.CoreSimulator.SimDevice.<UDID>/disabled.plist`
belongs to CoreSimulator, and after `fast-ios off` it holds no entries
fast-ios turned off. Screenshots and other temporary files are in the macOS
temporary folder, which macOS clears by itself.

</details>
