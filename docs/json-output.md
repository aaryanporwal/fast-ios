# fast-ios JSON output

Every command takes `--json`. stdout is one JSON object (`watch` and `heal`:
one object per line). Every object has `schemaVersion` (now 1); fields are
only added, never renamed or removed, within a version. Fields that can be
unknown are `null`, never missing. Errors are JSON on stdout with exit code 1;
`error.code` is one of `usage`, `invalid_arguments`, `simulator`, `app`,
`command_failed`, `memory_pressure` (no simulator started: the Mac is short
of memory), `queue_timeout` (other agents' simulators were still starting),
`daemon_unavailable` (no daemon answered: `events` without one, or
`FASTIOS_DAEMON=require`), `internal`.
`memory_pressure` and `queue_timeout` exit 2. A refused `lease` is an answer, not an error:
`"status": "refused"` with exit code 2.

Old field names stay, because fields are never renamed within a version:
`"slim": true` means light, a `profile` is the light set for one app
(`"general"` when no app is known), and a `"full"` profile means every
optional service is off. Agents should say light and full to people.

Open a command below for a real sample (15 Nov 2026, iPhone 18 Pro, iOS
27.0, a private device set; long arrays cut, paths shortened, app name and
bundle id replaced with `MyApp.app` and `com.example.myapp`).

<details>
<summary><b>status</b>: every simulator</summary>

`fast-ios status --json`

```json
{
  "deviceSet" : "/path/to/devset",
  "schemaVersion" : 1,
  "simulators" : [
    {
      "deviceType" : "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro",
      "disabledCount" : 155,
      "memoryBytes" : 572194816,
      "name" : "fastios-mcp-test",
      "processes" : 68,
      "profileName" : "auto: MyApp.app",
      "runtime" : "iOS 27.0",
      "runtimeIdentifier" : "com.apple.CoreSimulator.SimRuntime.iOS-27-0",
      "slim" : true,
      "state" : "Booted",
      "udid" : "4FB5BF30-DBDB-4F07-960E-26C048C38B39"
    }
  ]
}
```

</details>

<details>
<summary><b>savings</b>: the memory-saved object in many results</summary>

**`savings`.** The results of `status` (and `fast-ios --json`), `slim`,
`off`, `lease`, `release`, `leases`, `run`, `doctor`, `lane start`,
`lane list` and `lane stop`, and `on --json`, carry what the running
simulators use now and what fast-ios saves. The MCP tools of the same names
return the same field. Unlike other fields it is left out when it cannot
be read (and older releases never send it); it never fails the command. Sample with one light simulator and four lanes in it:

```json
"savings" : {
  "basis" : "measured",
  "estimate" : null,
  "lanes" : { "count" : 4, "savedBytes" : 9277800448, "simulatorsAvoided" : 3 },
  "light" : { "count" : 1, "currentBytes" : 3219128320, "fullBytes" : 10400825344, "savedBytes" : 7181697024, "settling" : false },
  "measured" : 1,
  "running" : 1,
  "savedBytes" : 16459497472,
  "settling" : false,
  "summary" : "Simulators use 3.0 GB now; fast-ios saves about 15.3 GB (6.7 GB by 1 light simulator, 8.6 GB by 4 lanes sharing a simulator instead of 3 more). Without it: 18.3 GB.",
  "usingBytes" : 3219128320,
  "withoutFastIosBytes" : 19678625792
}
```

(Illustrative figures, not one run.) `usingBytes` adds up every running
simulator's processes (phys_footprint), lanes included. `light` compares
each running light simulator with the same simulator full: measured on
this Mac when it ran full, else the same model and iOS version, else the
published estimate (`basis`, `estimate`). `lanes` counts every lane after
the first in a simulator as one simulator not started, at the size the
shared simulator uses now without its lanes; lanes are compared with light
leases, not full simulators, so that part is a floor. `summary` is the same
in one sentence. The CLI prints it as a `Memory:` line (on stderr for
`lease`, `release`, `run` and `lane start`, whose stdout is for scripts).

</details>

<details>
<summary><b>profile</b>: the light set for an app</summary>

`fast-ios profile MyApp.app --json`

```json
{
  "app": ".../Debug-iphonesimulator/MyApp.app",
  "bundleIdentifier": "com.example.myapp",
  "catalogCount": 173,
  "matchedRules": [
    {
      "keep": ["com.apple.assetsd", "com.apple.assetsd.nebulad"],
      "reason": "Photo picker and PHPhotoLibrary read the library through assetsd.",
      "trigger": "Info.plist NSPhotoLibraryUsageDescription"
    }
  ],
  "neverDisabled": ["com.apple.CoreSimulator.bridge", "com.apple.SpringBoard", "com.apple.UserEventAgent-System"],
  "profile": {
    "appPath": ".../Debug-iphonesimulator/MyApp.app",
    "disable": ["com.apple.ClipServices.clipserviced", "com.apple.FamilyControlsAgent", "com.apple.GameController.gamecontrollerd"],
    "keep": {
      "com.apple.amsaccountsd": [
        "links StoreKit.framework: StoreKit purchases and the payment sheet need storekitd and Apple Media Services."
      ]
    },
    "name": "auto: MyApp.app"
  },
  "schemaVersion": 1
}
```

</details>

<details>
<summary><b>slim</b></summary>

`fast-ios slim 4FB5BF30-DBDB-4F07-960E-26C048C38B39 --app MyApp.app --json`

```json
{
  "booted": true,
  "disabled": ["com.apple.ClipServices.clipserviced", "com.apple.FamilyControlsAgent", "com.apple.GameController.gamecontrollerd"],
  "log": [
    "Shutting down fastios-mcp-test to rewrite its launchd overrides…",
    "Wrote 155 disables and 0 re-enables to /private/var/tmp/com.apple.CoreSimulator.SimDevice.4FB5BF30-DBDB-4F07-960E-26C048C38B39/disabled.plist",
    "Booting fastios-mcp-test…"
  ],
  "notHonoured": [],
  "profile": {
    "appPath": ".../Debug-iphonesimulator/MyApp.app",
    "disableCount": 155,
    "keepCount": 18,
    "name": "auto: MyApp.app"
  },
  "reenabled": [],
  "schemaVersion": 1,
  "simulator": {
    "deviceType": "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro",
    "name": "fastios-mcp-test",
    "runtime": "iOS 27.0",
    "runtimeIdentifier": "com.apple.CoreSimulator.SimRuntime.iOS-27-0",
    "state": "Booted",
    "udid": "4FB5BF30-DBDB-4F07-960E-26C048C38B39"
  },
  "verified": true
}
```

</details>

<details>
<summary><b>measure</b></summary>

`fast-ios measure 4FB5BF30-DBDB-4F07-960E-26C048C38B39 --json`

```json
{
  "processCount": 63,
  "processes": [
    { "bytes": 66554544, "name": "SpringBoard", "pid": 21553 },
    { "bytes": 33474552, "name": "diagnosticd", "pid": 21611 }
  ],
  "schemaVersion": 1,
  "simulator": { "deviceType": "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro", "name": "fastios-mcp-test", "runtime": "iOS 27.0", "runtimeIdentifier": "com.apple.CoreSimulator.SimRuntime.iOS-27-0", "state": "Booted", "udid": "4FB5BF30-DBDB-4F07-960E-26C048C38B39" },
  "totalBytes": 490948992
}
```

</details>

<details>
<summary><b>off</b></summary>

`fast-ios off 4FB5BF30-DBDB-4F07-960E-26C048C38B39 --json`

```json
{
  "alreadyStock": false,
  "booted": true,
  "log": [
    "Shutting down fastios-mcp-test to rewrite its launchd overrides…",
    "Wrote 0 disables and 155 re-enables to /private/var/tmp/com.apple.CoreSimulator.SimDevice.4FB5BF30-DBDB-4F07-960E-26C048C38B39/disabled.plist",
    "Booting fastios-mcp-test…"
  ],
  "reenabled": ["com.apple.ClipServices.clipserviced", "com.apple.FamilyControlsAgent", "com.apple.GameController.gamecontrollerd"],
  "schemaVersion": 1,
  "simulator": { "deviceType": "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro", "name": "fastios-mcp-test", "runtime": "iOS 27.0", "runtimeIdentifier": "com.apple.CoreSimulator.SimRuntime.iOS-27-0", "state": "Booted", "udid": "4FB5BF30-DBDB-4F07-960E-26C048C38B39" }
}
```

</details>

<details>
<summary><b>catalog</b></summary>

`fast-ios catalog --json`

```json
{
  "categories": [
    {
      "approxMemoryMB": 675,
      "description": "Home and lock screen posters, widgets, and Live Activities.",
      "downside": "Home and Lock Screen widgets, wallpaper posters, and Live Activities stop updating.",
      "id": "widgets",
      "name": "Widgets & Wallpaper",
      "services": [
        { "description": "Renders Home and Lock Screen wallpaper scenes.", "label": "com.apple.PosterBoard" }
      ]
    }
  ],
  "neverDisabled": [
    { "label": "com.apple.CoreSimulator.bridge", "reason": "The host-to-simulator bridge that simctl uses." }
  ],
  "schemaVersion": 1,
  "slimmableCount": 173
}
```

</details>

<details>
<summary><b>watch</b>, <b>help</b> and <b>events</b> (one line per event)</summary>

`fast-ios watch --full --json` (one line per event; it runs until stopped)

```json
{"disabledCount":null,"event":"watching","message":null,"profile":{"appPath":null,"disableCount":173,"keepCount":0,"name":"full"},"schemaVersion":1,"setFolders":["/path/to/watchset"],"udid":null}
{"disabledCount":173,"event":"slimmed","message":null,"profile":null,"schemaVersion":1,"setFolders":null,"udid":"9FABFD83-7C16-4575-B79A-BFC8724F55FE"}
```

`event` is `watching`, `slimmed`, `skipped` (the new simulator was already
booting) or `error`. `watch` is not an MCP tool, because it never returns.

`fast-ios help --json` prints `{"helpCommands", "jsonCommands", "schemaVersion", "usage"}`.

`fast-ios events --json` prints one object per line for each event of the
daemon, until Ctrl-C: `event` (its kind), `time` (ISO 8601 with
milliseconds, UTC), `seq` (the daemon's event number), then the event's own
fields in camelCase, such as `udid`, `name`, `owner` or `message`. The
kinds are `daemon_started`, `daemon_stopping`, `simulator_appeared`,
`simulator_removed`, `simulator_booted`, `simulator_shut_down`,
`simulator_crashed`, `simulator_changed`, `simulator_slimmed`,
`simulator_made_full`, `repair`, `app_crashed`, `lease_acquired`,
`lease_released`, `lease_renewed`, `lease_queued`, `pool_changed`,
`memory_sample`, `log`, and `lagged` (this reader fell behind and `missed`
events were dropped; read `status` again). Event lines carry no
`schemaVersion`; new kinds and fields may appear. Without a daemon,
`events --json` prints this and exits 1 (`nextStep` is cut; turn the
daemon on with `fast-ios on`):

```json
{
  "error" : {
    "code" : "daemon_unavailable",
    "message" : "The fast-ios daemon is not available: /path/to/state/fiosd.sock: No such file or directory (os error 2)",
    "nextStep" : "…"
  },
  "schemaVersion" : 1
}
```

</details>

<details>
<summary><b>Errors</b>, and <code>run</code> refused for memory</summary>

An error, `fast-ios measure nope --json` (exit code 1):

```json
{
  "error" : {
    "code" : "simulator",
    "message" : "No simulator matches \"nope\"."
  },
  "schemaVersion" : 1
}
```

`fast-ios run --app MyApp.app --json` at memory pressure warning (19 Nov
2026, a 24 GB Mac; it answered in 0.8 s; `message` and `nextStep` are cut;
the app bundle ids are replaced with neutral samples)

```json
{
  "error" : {
    "code" : "memory_pressure",
    "largestApps" : [
      { "memoryMB" : 22312, "name" : "claude" },
      { "memoryMB" : 10981, "name" : "com.apple.Virtualization.VirtualMachine" },
      { "memoryMB" : 8550, "name" : "Google Chrome" }
    ],
    "memory" : { "availableMB" : 3860, "pressure" : "warning", "totalMB" : 24576 },
    "message" : "No simulator was started: macOS reports memory pressure as warning (3860 MB free), and fast-ios starts a new simulator only at normal pressure.\n…",
    "nextStep" : "Reuse a running simulator no agent leases with `--simulator <udid>` (check its apps first), such as iPhone 17 Pro: `fast-ios run --simulator 90503035-3451-4241-9D3E-334F943A4329`. Or start a new one anyway with `--max-pressure warning` … Or wait for memory with `--wait-for-memory 5m` …",
    "reason" : "memory",
    "simulators" : [
      {
        "appsRunning" : [ "com.example.myapp", "com.example.other" ],
        "fromPool" : false,
        "leasedBy" : null,
        "memoryMB" : 2240,
        "name" : "iPhone 17 Pro",
        "udid" : "90503035-3451-4241-9D3E-334F943A4329"
      }
    ],
    "waitedSeconds" : 0
  },
  "schemaVersion" : 1
}
```

</details>

<details>
<summary><b>App cache</b>: <code>appCache</code> in <code>run</code> and <code>shot</code>, and <code>apps</code></summary>

## App cache

`run --json` and `shot --json` have `appCache`: `null` when the cache was
not used (nothing stored for the project and no `--build`), else an object.
`status` is `hit` (a stored app was reused), `built` (this call ran
`--build` and stored the app), `waited` (another agent built it while this
one waited) or `miss` (no stored app matched and nothing was built; the
local build was used). From a real run on 17 Nov 2026, two worktrees of a
sample app started 1 s apart, this is the one that waited:

```json
"appCache": {
  "builtAt": "2026-11-17T10:17:51Z",
  "fingerprint": "0a54fa56d8d0ff0bd9c7cc4c4628fe7d665c31ada2d81b49cdf18eca4e846495",
  "kind": "files",
  "message": "Another agent built this app while this one waited 28.7 s; reusing it.",
  "savedSeconds": 0.8,
  "status": "waited"
}
```

`savedSeconds` is the stored build's time minus what this call spent
(fingerprinting, or waiting); `null` when the build was not timed.

`fast-ios apps --json` (the same run; one of two entries shown, path
shortened). `why` is filled by `apps why <project>`: `fingerprint`, `kind`,
`hit`, `comparedWith`, and the input names in `changed`, `added` and
`removed`.

```json
{
  "action": "list",
  "apps": [
    {
      "app": "/path/to/apps/0a54fa56d8d0ff0bd9c7cc4c4628fe7d665c31ada2d81b49cdf18eca4e846495/SampleXcode.app",
      "appName": "SampleXcode.app",
      "architectures": ["x86_64", "arm64"],
      "buildSeconds": 29.5,
      "builtAt": "2026-11-17T10:17:51Z",
      "bundleIdentifier": "dev.example.samplexcode",
      "configuration": "Debug",
      "fingerprint": "0a54fa56d8d0ff0bd9c7cc4c4628fe7d665c31ada2d81b49cdf18eca4e846495",
      "kind": "files",
      "lastUsedAt": "2026-11-17T10:26:39Z",
      "projectID": "git:3ea10e9cfc13:.",
      "projectName": "sample-xcode-b",
      "sizeBytes": 10264576,
      "storedAt": "2026-11-17T10:17:51Z",
      "variant": null,
      "xcodeVersion": "27.2 (27B52)"
    }
  ],
  "folder": "/path/to/apps",
  "maxBytes": 10737418240,
  "message": "2 stored apps.",
  "schemaVersion": 1,
  "totalBytes": 213372928,
  "why": null
}
```

The real run printed `29.5258709192276` and `0.8002629280090332`; fast-ios
now rounds both to tenths.

</details>

`fast-ios shot` output is in [agents.md](agents.md#shot-see-the-screen-in-one-call).
