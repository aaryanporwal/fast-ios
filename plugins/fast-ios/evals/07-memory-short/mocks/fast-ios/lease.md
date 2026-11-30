---
error: true
---

{"schemaVersion":1,"error":{"code":"memory_pressure","reason":"memory","waitedSeconds":0,"memory":{"availableMB":2410,"pressure":"warning","totalMB":16384},"message":"No simulator was started: macOS reports memory pressure as warning (2410 MB free), and fast-ios starts a new simulator only at normal pressure.","simulators":[{"name":"iPhone 17 Pro","udid":"90503035-3451-4241-9D3E-334F943A4329","memoryMB":2240,"leasedBy":null,"fromPool":false,"appsRunning":["com.example.other"]}],"largestApps":[{"name":"Google Chrome","memoryMB":6120},{"name":"Docker","memoryMB":4096}],"nextStep":"Close an app you do not need (Google Chrome uses 6120 MB), or reuse the running simulator iPhone 17 Pro: fast-ios run --simulator 90503035-3451-4241-9D3E-334F943A4329. Or start a new one anyway with --max-pressure warning, or wait with --wait-for-memory 5m."}}
