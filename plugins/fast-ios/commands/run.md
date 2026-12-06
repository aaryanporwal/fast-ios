---
description: Open your iOS app on a light simulator and show a screenshot (builds it first if needed)
argument-hint: "[project folder or .app] [deep link]"
allowed-tools: Bash(fast-ios:*), Bash(/Applications/fast-ios.app/Contents/MacOS/fast-ios:*), Bash(command -v:*), Bash(ls:*), Bash(xcodebuild -list:*), Read
---

The user wants to see their iOS app running, with as little work for them as
possible. They may not be a developer: talk in plain words, say what you are
doing in one short line per step, and never ask them to run a command you
can run yourself.

Arguments (may be empty): $ARGUMENTS
If an argument is a folder or a `.app`, use it as the app. If one looks like
a URL (`myapp://...`), open it as a deep link with `--url`. With no folder,
use the current folder.

1. **fast-ios installed?** Run `command -v fast-ios`. If nothing prints, try
   `ls /Applications/fast-ios.app/Contents/MacOS/fast-ios ~/Applications/fast-ios.app/Contents/MacOS/fast-ios ~/.local/bin/fast-ios 2>/dev/null`
   and, if it lists one, use that full path wherever these steps say
   `fast-ios`. If neither finds it, stop and tell the user to install it with this command, then run
   `/fast-ios:run` again:

   ```bash
   curl -fsSL https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh | bash
   ```

2. **Run the app.** Run `fast-ios run --json` (add `--app <folder or .app>`
   and `--url <link>` from the arguments). It finds the newest simulator
   build in the project, gets a light simulator, installs and opens the app,
   and prints JSON with `udid` and the app path. Keep both.

3. **No build yet?** If step 2 fails because no built app was found, build
   it once with `--build`, which runs the command only when no stored build
   matches:
   - Expo or React Native (`package.json` with `expo` or `react-native`, and
     an `ios/` folder): `fast-ios run --json --build "<command>"` with an
     `xcodebuild` command for the workspace in `ios/`. If there is no `ios/`
     folder, run `npx expo prebuild --platform ios` first and say so.
   - Xcode project (`*.xcworkspace` or `*.xcodeproj`): pick the app scheme
     from `xcodebuild -list`, then
     `fast-ios run --json --build "xcodebuild -workspace <ws> -scheme <scheme> -destination 'generic/platform=iOS Simulator' -derivedDataPath build build"`
     (use `-project <proj>` when there is no workspace).
   Builds take minutes: tell the user before you start. If the build fails,
   show the last error lines and stop.

4. **Memory short?** If `fast-ios run` exits with code 2
   (`memory_pressure`), do not start a simulator another way. Read
   `nextStep` in the JSON and tell the user, in one or two sentences, which
   simulators use the memory and what they can close. Offer to retry with
   `--wait-for-memory 5m`.

5. **Screenshot.** Run
   `fast-ios shot --app <app path from step 2> --udid <udid> --max-width 400 --json`
   (add `--url` if given). Open the PNG from `screenshot` with the Read tool
   so you see it, describe in one sentence what is on screen, and give the
   user the PNG path.

6. **Finish.** Tell the user the app is open on a light simulator, and that
   the simulator goes back to the pool when this session ends or with
   `fast-ios release <udid>`. Do not release it yourself: they may want to
   keep using it.

Never run `xcrun simctl boot`, `simctl create`, `fast-ios on`, `fast-ios off`
or `fast-ios slim` here: they start full simulators or change simulators
other people use.
