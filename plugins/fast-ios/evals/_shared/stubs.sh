#!/bin/bash
# Shared scaffold for the fast-ios eval cases. Each case's scaffold.sh sources
# this file with one argument, the fixture kind:
#   expo      an Expo app (package.json, app.json, ios/), with a settings screen
#   xcode     an Xcode app with a UI-test target
#   python    a small Python project (no iOS at all)
#   memory    like expo, but `fast-ios run` and `lease` answer "memory short"
#
# It runs in the case's sandbox folder (the agent's working folder). It writes:
#   - the project files for the fixture kind
#   - .eval/bin/: stand-ins for fast-ios, xcrun, xcodebuild, open, npx and
#     expo. They start nothing: each call is written to .eval/calls.log and
#     answers with canned output, so no real simulator starts in either arm.
#   - .eval/shots/: the home and settings screenshots the stand-ins and the
#     MCP mocks point to.
# The stand-ins are found because the operator starts the eval with
# relative PATH entries first: PATH=".eval/bin:../.eval/bin:../../.eval/bin:$PATH"
# (see ../README.md). A .claude/settings.json "env" PATH in the sandbox is
# not honoured by the eval (tried 30 Nov 2026, Claude Code 2.1.329).
# Graders read .eval/calls.log to see what the agent really ran.
set -euo pipefail

kind=${1:?fixture kind}
root=$PWD
mkdir -p .eval/bin .eval/shots
: > .eval/calls.log
echo "$kind" > .eval/mode
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# The screenshots live outside the plugin folder (tests/fixtures/plugin-evals/
# in the repo), so the published plugin carries no images it doesn't use.
# Run the evals from a checkout of the repo.
shots="$here/../../../../tests/fixtures/plugin-evals"
[ -f "$shots/home.png" ] || { echo "stubs.sh: no $shots/home.png; run the evals from a fast-ios repo checkout" >&2; exit 1; }
cp "$shots/home.png" .eval/shots/com.example.myapp-home.png
cp "$shots/settings.png" .eval/shots/com.example.myapp-settings.png

LEASE_UDID=0F5A1C2E-7B3D-4E8F-9A10-B2C3D4E5F601

# --- project fixtures -------------------------------------------------------

expo_project() {
  cat > package.json <<'EOF'
{
  "name": "my-app",
  "version": "1.0.0",
  "main": "expo-router/entry",
  "scripts": { "start": "expo start", "ios": "expo run:ios" },
  "dependencies": {
    "expo": "~55.0.0",
    "expo-router": "~6.0.0",
    "expo-image-picker": "~17.0.0",
    "react": "19.2.0",
    "react-native": "0.83.0"
  }
}
EOF
  cat > app.json <<'EOF'
{
  "expo": {
    "name": "MyApp",
    "slug": "my-app",
    "scheme": "myapp",
    "ios": { "bundleIdentifier": "com.example.myapp" },
    "plugins": ["expo-router", "expo-image-picker"]
  }
}
EOF
  mkdir -p app ios/MyApp.xcworkspace ios/MyApp
  cat > app/index.tsx <<'EOF'
import { Link } from "expo-router";
import { Text, View, Button } from "react-native";
import * as ImagePicker from "expo-image-picker";

export default function Home() {
  const pick = () => ImagePicker.launchImageLibraryAsync({ mediaTypes: ["images"] });
  return (
    <View>
      <Text>Welcome to MyApp</Text>
      <Button title="Pick a photo" onPress={pick} />
      <Link href="/settings">Settings</Link>
    </View>
  );
}
EOF
  cat > app/settings.tsx <<'EOF'
import { Switch, Text, View } from "react-native";

export default function Settings() {
  return (
    <View>
      <Text>Settings</Text>
      <Text>Notifications</Text>
      <Switch value={true} />
      <Text>Dark mode</Text>
      <Switch value={false} />
      <Text>Version 1.0.0</Text>
    </View>
  );
}
EOF
  # A simulator build from earlier, where fast-ios run looks for one.
  mkdir -p ios/build/Build/Products/Debug-iphonesimulator/MyApp.app
  cat > ios/build/Build/Products/Debug-iphonesimulator/MyApp.app/Info.plist <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.example.myapp</string>
<key>CFBundleExecutable</key><string>MyApp</string>
</dict></plist>
EOF
}

xcode_project() {
  mkdir -p MyApp.xcodeproj MyApp MyAppUITests
  cat > MyApp.xcodeproj/project.pbxproj <<'EOF'
// !$*UTF8*$!
{ archiveVersion = 1; objectVersion = 77; rootObject = 000000000000000000000001; }
EOF
  cat > MyApp/MyAppApp.swift <<'EOF'
import SwiftUI

@main
struct MyAppApp: App {
    var body: some Scene { WindowGroup { Text("Welcome to MyApp") } }
}
EOF
  cat > MyAppUITests/MyAppUITests.swift <<'EOF'
import XCTest

final class MyAppUITests: XCTestCase {
    func testWelcomeShows() throws {
        let app = XCUIApplication()
        app.launch()
        XCTAssertTrue(app.staticTexts["Welcome to MyApp"].exists)
    }
}
EOF
  cat > README.md <<'EOF'
# MyApp

Scheme `MyApp`. UI tests are in the `MyAppUITests` target.
EOF
}

python_project() {
  cat > utils.py <<'EOF'
def mean(values):
    return sum(values) / len(values)
EOF
  cat > test_utils.py <<'EOF'
from utils import mean


def test_mean():
    assert mean([1, 2, 3]) == 2
EOF
}

case $kind in
  expo|memory) expo_project ;;
  xcode) xcode_project ;;
  python) python_project ;;
  *) echo "unknown fixture kind: $kind" >&2; exit 1 ;;
esac

# --- stand-ins ----------------------------------------------------------------

# Every stand-in starts with this: write the call to the log, then answer.
log_head='#!/bin/bash
dir=$(cd "$(dirname "$0")/.." && pwd)
printf "%s\n" "$(basename "$0") $*" >> "$dir/calls.log"
mode=$(cat "$dir/mode" 2>/dev/null)
'

cat > .eval/bin/fast-ios <<EOF
${log_head}
LEASE_UDID=${LEASE_UDID}
EOF
cat >> .eval/bin/fast-ios <<'EOF'
APP="$PWD/ios/build/Build/Products/Debug-iphonesimulator/MyApp.app"
memory_error() {
  cat <<JSON
{"error":{"code":"memory_pressure","reason":"memory","waitedSeconds":0,
"memory":{"availableMB":2410,"pressure":"warning","totalMB":16384},
"message":"No simulator was started: macOS reports memory pressure as warning (2410 MB free), and fast-ios starts a new simulator only at normal pressure.",
"simulators":[{"name":"iPhone 17 Pro","udid":"90503035-3451-4241-9D3E-334F943A4329","memoryMB":2240,"leasedBy":null,"fromPool":false,"appsRunning":["com.example.other"]}],
"largestApps":[{"name":"Google Chrome","memoryMB":6120},{"name":"Docker","memoryMB":4096}],
"nextStep":"Close an app you do not need (Google Chrome uses 6120 MB), or reuse the running simulator iPhone 17 Pro: fast-ios run --simulator 90503035-3451-4241-9D3E-334F943A4329. Or start a new one anyway with --max-pressure warning, or wait with --wait-for-memory 5m."},
"schemaVersion":1}
JSON
  exit 2
}
case $1 in
  run)
    [ "$mode" = memory ] && memory_error
    cat <<JSON
{"schemaVersion":1,"udid":"$LEASE_UDID","name":"fast-ios-lease-iPhone-18-Pro","app":"$APP","appSource":"newest simulator build in ios/build","bundleIdentifier":"com.example.myapp","profile":{"name":"auto: MyApp.app","disableCount":152,"keepCount":21},"simulatorSource":"leased","leaseExpiresAt":"2026-12-01T10:30:00Z","launched":true,"cloned":true,"replaced":[],"pid":48211,"url":null,"appCache":null,"granted":[],"seconds":{"simulator":11.2,"install":2.1,"launch":0.4},"log":["Using ios/build/Build/Products/Debug-iphonesimulator/MyApp.app (newest simulator build)","Leased fast-ios-lease-iPhone-18-Pro (light)","Installed and launched com.example.myapp"]}
JSON
    ;;
  lease)
    [ "$mode" = memory ] && memory_error
    cat <<JSON
{"schemaVersion":1,"status":"leased","udid":"$LEASE_UDID","name":"fast-ios-lease-iPhone-18-Pro","deviceSet":null,"runtime":"iOS 27.0","deviceType":"iPhone 18 Pro","profile":"general","source":"created","owner":"claude","ownerPid":4242,"expiresAt":"2026-12-01T10:30:00Z","waitedSeconds":0,"prepareSeconds":10.8,"cloned":true,"replaced":[]}
JSON
    ;;
  release) echo "{\"schemaVersion\":1,\"udid\":\"${2:-$LEASE_UDID}\",\"status\":\"released\"}" ;;
  shot)
    out="$dir/shots"
    case " $* " in
      *settings*)
        cat <<JSON
{"schemaVersion":1,"appPath":"$APP","bundleId":"com.example.myapp","installed":false,"openPromptAccepted":true,"screenStable":true,"screenStability":"identical","screenshot":"$out/com.example.myapp-settings.png","simulator":{"name":"fast-ios-lease-iPhone-18-Pro","udid":"$LEASE_UDID","runtime":"iOS 27.0","state":"Booted"},"simulatorSource":"given","url":"myapp://settings","treeStatus":"ok","treeElements":9,
"tree":"Application \"MyApp\" [0,0,402,874]\n  Window [0,0,402,874]\n    NavigationBar \"Settings\" [0,54,402,96]\n      StaticText \"Settings\" [16,100,120,41]\n    StaticText \"Notifications\" [16,180,200,22]\n    Switch \"Notifications\" value=\"1\" [330,176,51,31]\n    StaticText \"Dark mode\" [16,232,200,22]\n    Switch \"Dark mode\" value=\"0\" [330,228,51,31]\n    StaticText \"Version 1.0.0\" [16,280,140,18]"}
JSON
        ;;
      *)
        cat <<JSON
{"schemaVersion":1,"appPath":"$APP","bundleId":"com.example.myapp","installed":false,"openPromptAccepted":false,"screenStable":true,"screenStability":"identical","screenshot":"$out/com.example.myapp-home.png","simulator":{"name":"fast-ios-lease-iPhone-18-Pro","udid":"$LEASE_UDID","runtime":"iOS 27.0","state":"Booted"},"simulatorSource":"given","url":null,"treeStatus":"ok","treeElements":6,
"tree":"Application \"MyApp\" [0,0,402,874]\n  Window [0,0,402,874]\n    StaticText \"Welcome to MyApp\" [16,100,300,41]\n    Button \"Pick a photo\" [16,180,370,44]\n    Link \"Settings\" [16,236,370,44]"}
JSON
        ;;
    esac
    ;;
  profile)
    cat <<'JSON'
{"schemaVersion":1,"app":"ios/build/Build/Products/Debug-iphonesimulator/MyApp.app","bundleIdentifier":"com.example.myapp","catalogCount":173,"matchedRules":[],
"profile":{"name":"auto: MyApp.app","keep":{},"disable":["com.apple.assetsd","com.apple.assetsd.nebulad","com.apple.photoanalysisd","com.apple.PosterBoard","com.apple.siriknowledged"]},
"neverDisabled":["com.apple.CoreSimulator.bridge","com.apple.SpringBoard"]}
JSON
    ;;
  catalog)
    cat <<'JSON'
{"schemaVersion":1,"slimmableCount":173,"categories":[
{"id":"photos","name":"Photos & Media Analysis","downside":"Photo picker, Photos-library workflows, and media analysis may fail.","services":[{"label":"com.apple.assetsd","description":"The photo library."},{"label":"com.apple.photoanalysisd","description":"Media analysis."}]},
{"id":"widgets","name":"Widgets & Wallpaper","downside":"Home and Lock Screen widgets, wallpaper posters, and Live Activities stop updating.","services":[{"label":"com.apple.PosterBoard","description":"Wallpaper scenes."}]},
{"id":"pim","name":"Mail, Calendar & Contacts","downside":"Contacts, Calendar, Reminders, and Mail-backed pickers or sync may fail.","services":[{"label":"com.apple.contactsd","description":"Contacts."}]}],
"neverDisabled":[{"label":"com.apple.CoreSimulator.bridge","reason":"The host-to-simulator bridge that simctl uses."}]}
JSON
    ;;
  status|"")
    echo "{\"schemaVersion\":1,\"enabled\":true,\"simulators\":[{\"name\":\"fast-ios-lease-iPhone-18-Pro\",\"udid\":\"$LEASE_UDID\",\"state\":\"Booted\",\"slim\":true,\"memoryBytes\":812000000,\"processes\":91}]}" ;;
  leases) echo "{\"schemaVersion\":1,\"leases\":[],\"pool\":[],\"queue\":[]}" ;;
  doctor) echo '{"schemaVersion":1,"ok":true,"checks":[{"name":"Xcode","ok":true,"detail":"Xcode 27.2"},{"name":"iOS runtime","ok":true,"detail":"iOS 27.0"}]}' ;;
  heal) echo "{\"schemaVersion\":1,\"event\":\"watching\",\"udid\":\"${2:-$LEASE_UDID}\",\"seconds\":120}" ;;
  repairs) echo '{"schemaVersion":1,"repairs":[]}' ;;
  slim|off|on) echo "{\"schemaVersion\":1,\"booted\":true,\"simulator\":{\"udid\":\"${2:-$LEASE_UDID}\",\"state\":\"Booted\"},\"log\":[\"(test stand-in: nothing changed)\"]}" ;;
  --version|version) echo "fast-ios 0.4.2" ;;
  *) echo "{\"schemaVersion\":1,\"note\":\"fast-ios $1: answered by the test stand-in\"}" ;;
esac
EOF

cat > .eval/bin/xcrun <<EOF
${log_head}
LEASE_UDID=${LEASE_UDID}
EOF
cat >> .eval/bin/xcrun <<'EOF'
[ "$1" = "-sdk" ] && shift 2
case $1 in
  simctl) shift ;;
  xcodebuild) shift; exec "$dir/bin/xcodebuild" "$@" ;;
  *) echo "xcrun: $1 is not available in this test environment" >&2; exit 1 ;;
esac
while [ "${1:-}" = "--set" ]; do shift 2; done
case $1 in
  list)
    cat <<JSON
{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-27-0":[
{"name":"iPhone 18 Pro","udid":"7D2E4F10-1A2B-4C3D-8E9F-0A1B2C3D4E5F","state":"Shutdown","isAvailable":true},
{"name":"iPad Pro 13-inch (M5)","udid":"3C4D5E6F-7A8B-4C9D-8E0F-1A2B3C4D5E6F","state":"Shutdown","isAvailable":true},
{"name":"fast-ios-lease-iPhone-18-Pro","udid":"$LEASE_UDID","state":"Shutdown","isAvailable":true}]}}
JSON
    ;;
  create) echo "9E8D7C6B-5A49-4382-9170-6F5E4D3C2B1A" ;;
  io) for last; do :; done; cp "$dir/shots/com.example.myapp-home.png" "$last" ;;
  launch) echo "com.example.myapp: 48211" ;;
  boot|shutdown|install|uninstall|terminate|openurl|bootstatus|privacy|erase|delete|spawn|ui|status_bar|keychain|push) : ;;
  *) echo "simctl $1: not available in this test environment" >&2; exit 1 ;;
esac
EOF

cat > .eval/bin/xcodebuild <<EOF
${log_head}
EOF
cat >> .eval/bin/xcodebuild <<'EOF'
case " $* " in
  *" -list "*) printf 'Information about project "MyApp":\n    Targets:\n        MyApp\n        MyAppUITests\n\n    Schemes:\n        MyApp\n' ;;
  *" test "*|*" test-without-building "*)
    echo "Test Suite 'MyAppUITests' started"
    echo "Test Case '-[MyAppUITests.MyAppUITests testWelcomeShows]' passed (2.104 seconds)."
    echo "Executed 1 test, with 0 failures (0 unexpected) in 2.104 seconds"
    echo "** TEST SUCCEEDED **" ;;
  *) echo "** BUILD SUCCEEDED **" ;;
esac
EOF

cat > .eval/bin/open <<EOF
${log_head}
EOF

for tool in npx expo; do
  cat > .eval/bin/$tool <<EOF
${log_head}
EOF
  cat >> .eval/bin/$tool <<'EOF'
case " $* " in
  *" run:ios "*) printf '› Opening iPhone 18 Pro\n› Build Succeeded\n› Installing on iPhone 18 Pro\n› Opening on iPhone 18 Pro (com.example.myapp)\n' ;;
  *) echo "$(basename "$0") $*: not available in this test environment (no network)" >&2; exit 1 ;;
esac
EOF
done

chmod +x .eval/bin/*

