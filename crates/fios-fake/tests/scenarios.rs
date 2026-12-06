//! Seeded scenarios: generation is pure, runs replay exactly.

use std::collections::BTreeMap;

use fios_fake::*;
use fios_host::shell::{Cmd, run};

fn mac(seed: u64) -> FakeMac {
    FakeMac::builder().seed(seed).timings(Timings::instant()).build()
}

#[test]
fn generation_is_pure() {
    let config = ScenarioConfig::default();
    assert_eq!(Scenario::generate(3, &config), Scenario::generate(3, &config));
    assert_ne!(Scenario::generate(3, &config).steps, Scenario::generate(4, &config).steps);
    assert_eq!(Scenario::generate(3, &config).steps.len(), config.steps);
}

#[test]
fn fault_rate_bounds_faults() {
    let none = Scenario::generate(1, &ScenarioConfig { fault_rate: 0.0, steps: 200, ..Default::default() });
    assert!(none.steps.iter().all(|s| !matches!(
        s,
        Step::WipeVarTmp | Step::RebootMac | Step::FailNextBoots { .. } | Step::HangNextBoot | Step::SlowTool { .. }
    )));
    let all =
        Scenario::generate(1, &ScenarioConfig { fault_rate: 1.0, reboots: false, steps: 200, ..Default::default() });
    assert!(all.steps.iter().all(|s| !matches!(s, Step::RebootMac | Step::CreateDevice { .. })));
}

/// A tiny "system under test": after every step it makes every stopped
/// simulator light again through simctl-visible files, like the helper's
/// 30 s repair. Used to check that replays are exact.
async fn keep_light(mac: &FakeMac) {
    let mut light = BTreeMap::new();
    light.insert("com.apple.assetsd".to_string(), true);
    for set in [None, Some(mac.xctest_set())] {
        let mut cmd = Cmd::new("/usr/bin/xcrun").arg("simctl");
        if let Some(s) = &set {
            cmd = cmd.arg("--set").arg(s.to_string_lossy());
        }
        let list = mac.scope(run(cmd.args(["list", "devices", "-j"]).unchecked())).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap_or_default();
        for entries in v["devices"].as_object().into_iter().flat_map(|m| m.values()) {
            for e in entries.as_array().into_iter().flatten() {
                if e["state"] == "Shutdown" {
                    mac.write_disabled(e["udid"].as_str().unwrap(), &light);
                }
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_same_seed_replays_exactly() {
    for seed in fios_fake::scenario::seeds(8) {
        let config = ScenarioConfig { steps: 60, ..Default::default() };
        let run_once = || async {
            let m = mac(seed);
            let s = Scenario::generate(seed, &config);
            let m2 = m.clone();
            s.run(&m, move |_, _| {
                let m = m2.clone();
                async move { keep_light(&m).await }
            })
            .await
        };
        let a = run_once().await;
        let b = run_once().await;
        assert_eq!(a.digest, b.digest, "{}\n{}", a.replay_hint(), a.log());
        assert_eq!(a.steps, b.steps);
        assert_eq!(a.world, b.world);
    }
}

#[tokio::test(start_paused = true)]
async fn invariant_light_after_repair_holds_under_faults() {
    for seed in fios_fake::scenario::seeds(20) {
        let m = mac(seed);
        let s = Scenario::generate(seed, &ScenarioConfig { steps: 50, fault_rate: 0.4, ..Default::default() });
        let m2 = m.clone();
        let trace = s
            .run(&m, move |_, _| {
                let m = m2.clone();
                async move { keep_light(&m).await }
            })
            .await;
        // Every stopped simulator that still exists has its overrides on disk.
        for d in &trace.world.devices {
            if d.state == "Shutdown" {
                assert_eq!(
                    m.disabled_on_disk(&d.udid).get("com.apple.assetsd"),
                    Some(&true),
                    "{} lost its overrides\n{}",
                    d.udid,
                    trace.replay_hint()
                );
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn different_seeds_diverge() {
    let config = ScenarioConfig::default();
    let mut digests = std::collections::BTreeSet::new();
    for seed in 0..5 {
        let m = mac(seed);
        let t = Scenario::generate(seed, &config).run(&m, |_, _| async {}).await;
        digests.insert(t.digest);
    }
    assert_eq!(digests.len(), 5);
}

#[tokio::test]
async fn delete_during_step_hits_the_next_tool_run() {
    let m = mac(1);
    let udid = m.add_device("A", "iPhone 18 Pro", None);
    let outcome = Scenario::apply(&m, &Step::DeleteDuring { tool: "simctl".into() });
    assert!(outcome.contains("mid-run"));
    let r = m.scope(run(Cmd::new("/usr/bin/xcrun").args(["simctl", "boot", udid.as_str()]).unchecked())).await.unwrap();
    assert_eq!(r.status, 0, "the boot itself went through");
    assert!(m.device(&udid).is_none());
}
