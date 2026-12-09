//! The commands as functions that return their JSON output types. The MCP
//! tools and `--json` both call these; nothing here writes to stdout.

use std::sync::Mutex;

use fios_core::capability_map::CapabilityRule;
use fios_core::model::SlimProfile;
use fios_core::output::{
    MeasureOutput, MeasuredProcess, OffOutput, ProfileOutput, ProfileSummary, SimulatorRef, SimulatorStatus,
    SlimOutput, StatusOutput,
};
use fios_core::{FiosError, SCHEMA_VERSION, catalog, keep_names, profile};

use crate::{disabled_store, learned, measure, simctl, slimmer, state_store};

pub use fios_core::output::catalog;

/// The profile `slim` and `watch` use: from `app`, else `full`, else the
/// last derived profile, else the full catalog. `keep` adds labels.
pub fn resolve_profile(
    app: Option<&str>,
    keep: &[String],
    full: bool,
    strict: bool,
) -> Result<(SlimProfile, Vec<&'static CapabilityRule>), FiosError> {
    keep_names::validate(keep)?;
    if let Some(app) = app {
        let facts = fios_inspect::inspect(&fios_inspect::locate_app(app)?)?;
        return Ok(profile::derive(&facts, keep, strict, &learned::for_app(&facts)));
    }
    if full {
        return Ok((profile::full(keep), Vec::new()));
    }
    if let Some(saved) = state_store::load().default_profile {
        return Ok((profile::with_kept(&saved, keep), Vec::new()));
    }
    Ok((profile::full(keep), Vec::new()))
}

/// `status`: every available simulator of the device set.
pub async fn status() -> Result<StatusOutput, FiosError> {
    let devices: Vec<_> = simctl::list_devices().await?.into_iter().filter(|d| d.is_available).collect();
    let state = state_store::load();
    let booted: Vec<String> = devices.iter().filter(|d| d.is_booted()).map(|d| d.udid.clone()).collect();
    let mem = measure::many(&booted).await;
    let rows = devices
        .iter()
        .map(|d| {
            let off = disabled_store::disabled_labels(&d.udid).iter().filter(|l| catalog::is_slimmable(l)).count();
            let m = mem.get(&d.udid);
            SimulatorStatus {
                udid: d.udid.clone(),
                name: d.name.clone(),
                runtime: d.runtime_name(),
                runtime_identifier: d.runtime_identifier.clone(),
                device_type: d.device_type_identifier.clone(),
                state: d.state.clone(),
                slim: off > 0,
                disabled_count: off,
                profile_name: state
                    .devices
                    .get(&d.udid)
                    .map(|r| r.profile_name.clone())
                    .or_else(|| (off > 0).then(|| "set outside fast-ios".to_string())),
                processes: m.map(|m| m.processes),
                memory_bytes: m.map(|m| m.bytes),
                lease: None,
                environment: None,
                idle_seconds: None,
            }
        })
        .collect();
    Ok(StatusOutput::new(simctl::device_set(), rows))
}

/// `profile`: what the app needs and the profile derived from it.
pub fn profile(app: &str, keep: &[String]) -> Result<ProfileOutput, FiosError> {
    keep_names::validate(keep)?;
    let facts = fios_inspect::inspect(&fios_inspect::locate_app(app)?)?;
    let (profile, matches) = profile::derive(&facts, keep, false, &learned::for_app(&facts));
    Ok(ProfileOutput::new(&facts, profile, &matches))
}

/// `slim`: applies the resolved profile to one simulator. A profile derived
/// from an app becomes the default for later runs.
pub async fn slim(
    simulator: &str,
    app: Option<&str>,
    keep: &[String],
    full: bool,
    boot: bool,
    strict: bool,
) -> Result<SlimOutput, FiosError> {
    slim_with_log(simulator, app, keep, full, boot, strict, &|_| {}).await
}

/// [`slim`], also sending each line of the output's `log` to `progress` as
/// it happens.
pub async fn slim_with_log(
    simulator: &str,
    app: Option<&str>,
    keep: &[String],
    full: bool,
    boot: bool,
    strict: bool,
    progress: crate::Log<'_>,
) -> Result<SlimOutput, FiosError> {
    let device = simctl::resolve(simulator).await?;
    let (profile, _) = resolve_profile(app, keep, full, strict)?;
    if app.is_some() && profile.app_path.is_some() {
        let saved = profile.clone();
        state_store::update(move |s| s.default_profile = Some(saved))?;
    }
    let log = LogCollector::default();
    let result = slimmer::slim(&device, &profile, boot, &|l| {
        log.append(l);
        progress(l);
    })
    .await?;
    Ok(SlimOutput {
        schema_version: SCHEMA_VERSION,
        simulator: SimulatorRef::from(&device),
        profile: ProfileSummary::from(&profile),
        disabled: result.change.disabled,
        reenabled: result.change.reenabled,
        booted: result.booted,
        verified: result.not_honoured.as_ref().is_some_and(Vec::is_empty),
        not_honoured: result.not_honoured.unwrap_or_default(),
        log: log.lines(),
    })
}

/// `off`: restores stock on one simulator.
pub async fn off(simulator: &str, boot: bool) -> Result<OffOutput, FiosError> {
    off_with_log(simulator, boot, &|_| {}).await
}

/// [`off`], also sending each line of the output's `log` to `progress` as
/// it happens.
pub async fn off_with_log(simulator: &str, boot: bool, progress: crate::Log<'_>) -> Result<OffOutput, FiosError> {
    let device = simctl::resolve(simulator).await?;
    let log = LogCollector::default();
    let result = slimmer::restore(&device, boot, &|l| {
        log.append(l);
        progress(l);
    })
    .await?;
    Ok(OffOutput {
        schema_version: SCHEMA_VERSION,
        simulator: SimulatorRef::from(&device),
        already_stock: result.change.is_empty(),
        reenabled: result.change.reenabled,
        booted: result.booted,
        log: log.lines(),
    })
}

/// `measure`: every process of one booted simulator.
pub async fn measure(simulator: &str) -> Result<MeasureOutput, FiosError> {
    let device = simctl::resolve(simulator).await?;
    let procs = measure::detailed(&device.udid).await?;
    Ok(MeasureOutput {
        schema_version: SCHEMA_VERSION,
        simulator: SimulatorRef::from(&device),
        process_count: procs.len(),
        total_bytes: procs.iter().map(|p| p.bytes).sum(),
        processes: procs.into_iter().map(|p| MeasuredProcess { pid: p.pid, name: p.name, bytes: p.bytes }).collect(),
    })
}

/// Collects [`crate::Log`] lines from a slim or restore run.
#[derive(Debug, Default)]
pub struct LogCollector {
    lines: Mutex<Vec<String>>,
}

impl LogCollector {
    pub fn append(&self, line: &str) {
        self.lines.lock().unwrap_or_else(|e| e.into_inner()).push(line.to_string());
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeMac, fake_udid, ready, state_lock};

    fn list_json(udid: &str, state: &str) -> String {
        format!(
            r#"{{"devices":{{"com.apple.CoreSimulator.SimRuntime.iOS-27-0":[{{"udid":"{udid}","name":"Test iPhone","state":"{state}","isAvailable":true,"deviceTypeIdentifier":"com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro"}}]}}}}"#
        )
    }

    #[tokio::test]
    async fn slim_then_off_a_shut_down_simulator() {
        let _g = state_lock().await;
        ready();
        let udid = fake_udid();
        let json = list_json(&udid, "Shutdown");
        let fake =
            FakeMac::new(
                move |args| {
                    if args.contains(&"list".to_string()) { (0, json.clone()) } else { (0, String::new()) }
                },
            );
        let out = fake.run(slim(&udid, None, &["photos".into()], true, false, false)).await.unwrap();
        assert_eq!(out.profile.name, "full");
        assert!(!out.booted && !out.verified && out.not_honoured.is_empty());
        assert_eq!(out.disabled.len(), out.profile.disable_count);
        assert!(out.log[0].starts_with("Wrote "));

        let st = fake.run(status()).await.unwrap();
        let row = st.simulators.iter().find(|r| r.udid == udid).unwrap();
        assert!(row.slim);
        assert_eq!(row.profile_name.as_deref(), Some("full"));
        assert_eq!(row.runtime, "iOS 27.0");

        let off_out = fake.run(off(&udid, false)).await.unwrap();
        assert!(!off_out.already_stock);
        assert_eq!(off_out.reenabled.len(), out.disabled.len());
        let again = fake.run(off(&udid, false)).await.unwrap();
        assert!(again.already_stock);
        disabled_store::remove(&udid);
    }

    #[test]
    fn unknown_keep_name_is_a_usage_error() {
        let e = resolve_profile(None, &["not-a-service-name".into()], true, false).unwrap_err();
        assert_eq!(e.code(), "usage");
    }

    #[test]
    fn collector_keeps_order() {
        let c = LogCollector::default();
        c.append("a");
        c.append("b");
        assert_eq!(c.lines(), ["a", "b"]);
    }
}
