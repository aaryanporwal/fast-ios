//! `lease`, `release`, `leases`, `pool` and `template` as functions from
//! the tool arguments to the JSON output (Swift's `FastIOSCommands.lease`
//! etc. and the MCP tool bodies). The CLI's `--json` path and the MCP
//! server call these; the device set is the caller's
//! (`fios_sim::simctl::with_device_set`).

use fios_core::FiosError;
use fios_core::model::AdmissionPolicy;
use fios_core::units::parse_duration;
use fios_sim::{Log, commands, simctl};

use crate::manager::{self, LeaseError, LeaseRequest};
use crate::output::{LeaseToolOutput, LeasesToolOutput, ReleaseToolOutput};
use crate::pool::{self, PoolOutput};

/// The `lease` tool's arguments (the MCP `LeaseArgs` without `deviceSet`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeaseInput {
    pub app: Option<String>,
    pub keep: Vec<String>,
    pub full: bool,
    pub runtime: Option<String>,
    pub device_type: Option<String>,
    /// "90s", "30m", "2h".
    pub ttl: Option<String>,
    pub owner: Option<String>,
    pub pid: Option<i64>,
    pub wait_for_memory: Option<String>,
    /// Old name of `wait_for_memory`.
    pub timeout: Option<String>,
    pub need_mb: Option<i64>,
    pub reserve_mb: Option<i64>,
    pub max_pressure: Option<String>,
    pub allow_existing: bool,
    /// Lease this simulator (UDID or name); wait while someone holds it.
    pub udid: Option<String>,
    /// Prefer one signed in to this app environment ("staging").
    pub environment: Option<String>,
}

/// An environment name as given, or None for empty.
pub fn environment_name(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// `waitForMemory`, or its old name `timeout`, in seconds: None when
/// neither is given.
pub fn memory_wait(wait_for_memory: Option<&str>, timeout: Option<&str>) -> Result<Option<f64>, FiosError> {
    let Some(s) = wait_for_memory.or(timeout) else { return Ok(None) };
    match parse_duration(s) {
        Some(t) if t >= 0.0 => Ok(Some(t)),
        _ => Err(FiosError::invalid(format!("waitForMemory must look like 90s, 5m or 1h; got {s}."))),
    }
}

/// Builds the request from the arguments; the CLI's text path uses it too.
pub fn lease_request(a: &LeaseInput) -> Result<LeaseRequest, FiosError> {
    let (profile, _) = commands::resolve_profile(a.app.as_deref(), &a.keep, a.full, false)?;
    let mut req = LeaseRequest::new(profile);
    req.runtime = a.runtime.clone();
    req.device_type = a.device_type.clone();
    if let Some(s) = &a.ttl {
        req.ttl = parse_duration(s).ok_or_else(|| FiosError::invalid("ttl must look like 90s, 30m or 2h."))?;
    }
    if let Some(v) = memory_wait(a.wait_for_memory.as_deref(), a.timeout.as_deref())? {
        req.memory_wait = v;
    }
    req.owner = a.owner.clone();
    req.owner_pid = a.pid.map(|p| p as i32);
    req.policy = AdmissionPolicy::new(a.need_mb, a.reserve_mb, a.max_pressure.clone());
    req.allow_existing = a.allow_existing;
    req.udid = a.udid.clone().filter(|u| !u.is_empty());
    req.environment = environment_name(a.environment.as_deref());
    Ok(req)
}

/// `lease`: a refusal is an answer (status "refused"), not an error.
pub async fn lease(a: &LeaseInput, log: Log<'_>) -> Result<LeaseToolOutput, FiosError> {
    let req = lease_request(a)?;
    match manager::lease(&req, log).await {
        Ok(r) => Ok(LeaseToolOutput::leased(&r)),
        Err(LeaseError::Refused(r)) => Ok(LeaseToolOutput::refused(&r, simctl::device_set())),
        Err(LeaseError::Failed(e)) => Err(e),
    }
}

/// `release`.
pub async fn release(udid: &str, shutdown: bool, log: Log<'_>) -> Result<ReleaseToolOutput, FiosError> {
    let had = manager::release(udid, shutdown, log).await?;
    Ok(ReleaseToolOutput {
        schema_version: fios_core::SCHEMA_VERSION,
        udid: udid.to_string(),
        status: if had { "released" } else { "not-leased" }.into(),
        detail: if had { None } else { crate::store::stopped_lease(udid) },
    })
}

/// `leases`.
pub async fn leases() -> Result<LeasesToolOutput, FiosError> {
    let listing = manager::list().await?;
    Ok(LeasesToolOutput::new(&listing, simctl::device_set()))
}

/// The `pool` tool's arguments (the MCP `PoolArgs` without `deviceSet`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PoolInput {
    pub size: i64,
    pub app: Option<String>,
    pub full: bool,
    pub runtime: Option<String>,
    pub device_type: Option<String>,
    pub max_pressure: Option<String>,
    /// How long each boot may wait, "60s" (default) or "5m".
    pub timeout: Option<String>,
    /// The idle limit, at least "1m".
    pub idle: Option<String>,
}

/// `maxPressure`: "normal" or "warning", else invalid arguments.
pub fn policy_for(max_pressure: Option<&str>) -> Result<AdmissionPolicy, FiosError> {
    match max_pressure {
        None => Ok(AdmissionPolicy::default()),
        Some(p) if p == "normal" || p == "warning" => Ok(AdmissionPolicy::new(None, None, Some(p.to_string()))),
        Some(p) => Err(FiosError::invalid(format!("maxPressure must be normal or warning; got {p}."))),
    }
}

/// `pool`: sets the warm size and boots up to it.
pub async fn pool(a: &PoolInput, log: Log<'_>) -> Result<PoolOutput, FiosError> {
    if !(0..=8).contains(&a.size) {
        return Err(FiosError::invalid("size must be 0 to 8."));
    }
    let (profile, _) = commands::resolve_profile(a.app.as_deref(), &[], a.full, false)?;
    let policy = policy_for(a.max_pressure.as_deref())?;
    let timeout = match &a.timeout {
        None => 60.0,
        Some(t) => parse_duration(t)
            .ok_or_else(|| FiosError::invalid(format!("timeout must look like 60s or 5m; got {t}.")))?,
    };
    let idle_minutes = match &a.idle {
        None => None,
        Some(s) => match parse_duration(s) {
            Some(v) if v >= 60.0 => Some((v / 60.0) as i64),
            _ => return Err(FiosError::invalid(format!("idle must be at least 1m, such as 30m or 2h; got {s}."))),
        },
    };
    pool::set(a.size, &profile, a.runtime.as_deref(), a.device_type.as_deref(), &policy, timeout, idle_minutes, log)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_wait_reads_both_names() {
        assert_eq!(memory_wait(None, None).unwrap(), None);
        assert_eq!(memory_wait(Some("5m"), Some("1m")).unwrap(), Some(300.0));
        assert_eq!(memory_wait(None, Some("90s")).unwrap(), Some(90.0));
        let e = memory_wait(Some("soon"), None).unwrap_err();
        assert_eq!(e.code(), "invalid_arguments");
        assert_eq!(e.to_string(), "waitForMemory must look like 90s, 5m or 1h; got soon.");
        assert!(memory_wait(Some("-1m"), None).is_err());
    }

    #[test]
    fn max_pressure_is_normal_or_warning() {
        assert_eq!(policy_for(Some("warning")).unwrap().max_pressure, "warning");
        assert_eq!(
            policy_for(Some("critical")).unwrap_err().to_string(),
            "maxPressure must be normal or warning; got critical."
        );
    }

    #[tokio::test]
    async fn pool_checks_its_arguments_before_anything() {
        let e = pool(&PoolInput { size: 9, ..Default::default() }, &|_| {}).await.unwrap_err();
        assert_eq!(e.to_string(), "size must be 0 to 8.");
        let e = pool(&PoolInput { size: 1, full: true, idle: Some("30s".into()), ..Default::default() }, &|_| {})
            .await
            .unwrap_err();
        assert_eq!(e.to_string(), "idle must be at least 1m, such as 30m or 2h; got 30s.");
        let e = pool(&PoolInput { size: 1, full: true, timeout: Some("x".into()), ..Default::default() }, &|_| {})
            .await
            .unwrap_err();
        assert_eq!(e.to_string(), "timeout must look like 60s or 5m; got x.");
    }

    #[test]
    fn lease_request_reads_the_arguments() {
        let a = LeaseInput {
            full: true,
            ttl: Some("2h".into()),
            wait_for_memory: Some("5m".into()),
            pid: Some(42),
            need_mb: Some(1000),
            allow_existing: true,
            ..Default::default()
        };
        let r = lease_request(&a).unwrap();
        assert_eq!(r.ttl, 7200.0);
        assert_eq!(r.memory_wait, 300.0);
        assert_eq!(r.owner_pid, Some(42));
        assert_eq!(r.policy.need_mb, 1000);
        assert!(r.allow_existing);
        assert_eq!(r.profile.name, "full");
        let e = lease_request(&LeaseInput { full: true, ttl: Some("long".into()), ..Default::default() }).unwrap_err();
        assert_eq!(e.to_string(), "ttl must look like 90s, 30m or 2h.");
    }
}
