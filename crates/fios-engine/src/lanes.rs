//! The lane tools (`lane_start` … `lane_stop`) for any backend.
//!
//! Lanes are processes on this Mac, driven over their own sockets, so every
//! backend runs them here in the calling process (fios-lane). Only the
//! simulator behind `lane_start` without `simulator` comes from the backend:
//! one lease, owned by [`LANE_OWNER`], shared by every later `lane_start`
//! and released when the last lane stops.

use std::path::PathBuf;

use serde_json::{Value, json};

use fios_core::{FiosError, Result};
use fios_mcp::args::{LaneCall, LaneStartArgs, LeaseArgs, LeasesArgs, ReleaseArgs};
use fios_mcp::backend::{ToolBackend, ToolContext};

/// The owner of the simulator fast-ios leases for lanes.
pub const LANE_OWNER: &str = "fast-ios lanes";
/// How long that lease lasts unless the last lane stops first.
const LANE_TTL: &str = "2h";

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value> {
    fios_core::json::to_value(v).map_err(FiosError::from)
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Runs one lane tool call. `backend` leases and releases the shared
/// lanes simulator.
pub async fn call<B: ToolBackend>(backend: &B, call: LaneCall, cx: ToolContext) -> Result<Value> {
    if cx.device_set.as_deref().is_some_and(|s| !s.is_empty()) {
        return Err(FiosError::invalid(
            "Lanes work in the default device set only. Run the lane tools without a device set.",
        ));
    }
    let v = fios_core::SCHEMA_VERSION;
    let pick = |id: &Option<String>| fios_lane::find(id.as_deref());
    match call {
        LaneCall::Start(args) => start(backend, args, cx).await,
        LaneCall::List(_) => {
            let lanes: Vec<Value> = fios_lane::list().iter().map(fios_lane::to_json).collect();
            Ok(json!({"schemaVersion": v, "lanes": lanes, "sharedSimulator": fios_lane::shared_simulator()}))
        }
        LaneCall::Shot(a) => {
            let lane = pick(&a.lane)?;
            let out = a.out.map(PathBuf::from).unwrap_or_else(|| PathBuf::from(&lane.dir).join("screen.png"));
            let mut r = fios_lane::shot(&lane, &out).await?;
            finish(&mut r, &lane.id);
            Ok(r)
        }
        LaneCall::Tree(a) => {
            let lane = pick(&a.lane)?;
            let elements = fios_lane::tree(&lane).await?;
            Ok(json!({"schemaVersion": v, "lane": lane.id, "elements": elements}))
        }
        LaneCall::Tap(a) => {
            let lane = pick(&a.lane)?;
            let point = match (a.x, a.y) {
                (Some(x), Some(y)) => Some((x, y)),
                (None, None) => None,
                _ => return Err(FiosError::invalid("lane_tap needs both x and y, or id or label.")),
            };
            let query = a.id.or(a.label);
            if point.is_none() && query.is_none() {
                return Err(FiosError::invalid("lane_tap needs id, label, or x and y."));
            }
            let mut r = fios_lane::tap(&lane, point, query.as_deref()).await?;
            finish(&mut r, &lane.id);
            Ok(r)
        }
        LaneCall::Type(a) => {
            let lane = pick(&a.lane)?;
            if a.text.is_empty() {
                return Err(FiosError::invalid("lane_type needs the text to type."));
            }
            let mut r = fios_lane::type_text(&lane, &a.text).await?;
            finish(&mut r, &lane.id);
            Ok(r)
        }
        LaneCall::Stop(a) => {
            let lanes = if a.all { fios_lane::list() } else { vec![pick(&a.lane)?] };
            for l in &lanes {
                fios_lane::stop(l).await;
            }
            let released = release_if_idle(backend, &cx).await;
            let ids: Vec<&str> = lanes.iter().map(|l| l.id.as_str()).collect();
            Ok(json!({"schemaVersion": v, "stopped": ids, "released": released}))
        }
    }
}

/// The agent's reply as tool output: drops `ok`, adds the lane and the
/// schema version.
fn finish(r: &mut Value, lane: &str) {
    if let Some(m) = r.as_object_mut() {
        m.remove("ok");
        m.insert("schemaVersion".into(), json!(fios_core::SCHEMA_VERSION));
        m.insert("lane".into(), json!(lane));
    }
}

async fn start<B: ToolBackend>(backend: &B, args: LaneStartArgs, cx: ToolContext) -> Result<Value> {
    let count = match args.count {
        None => 1,
        Some(n) if (1..=32).contains(&n) => n as usize,
        Some(n) => return Err(FiosError::invalid(format!("count must be a number from 1 to 32, not {n}."))),
    };
    let (udid, source) = match args.simulator.as_deref() {
        Some(sim) => {
            let dev = fios_sim::simctl::resolve(sim).await?;
            if dev.state != "Booted" {
                return Err(FiosError::with_next_step(
                    "simulatorNotBooted",
                    format!("{} is {}, and a lane needs a booted simulator", dev.udid, dev.state),
                    "Leave out the simulator, and fast-ios leases one for lanes.",
                ));
            }
            (dev.udid, "given")
        }
        None => shared_simulator(backend, &args.app, &cx).await?,
    };
    cx.progress.step(format!("Starting {count} lane(s) on {udid}"));
    let lanes = fios_lane::start_many(&udid, &args.app, count).await;
    let lanes = match lanes {
        Ok(l) => l,
        Err(e) => {
            // A lease taken just now for nothing is given back.
            if source == "leased" {
                release_if_idle(backend, &cx).await;
            }
            return Err(e);
        }
    };
    let failed = (lanes.len() < count).then(|| format!("{} of {count} copies did not start", count - lanes.len()));
    let warning = fios_lane::untested_kind(&args.app).map(|kind| {
        format!(
            "This looks like {kind}, a kind of app not tested in a lane. If its screen is wrong or it does not answer: {}",
            fios_lane::lease_fallback(&args.app)
        )
    });
    Ok(json!({
        "schemaVersion": fios_core::SCHEMA_VERSION,
        "simulator": udid,
        "simulatorSource": source,
        "lanes": lanes.iter().map(fios_lane::to_json).collect::<Vec<_>>(),
        "warning": warning,
        "failed": failed,
    }))
}

/// The lanes simulator: the recorded one while its lease is held and it
/// runs, else a new lease.
async fn shared_simulator<B: ToolBackend>(backend: &B, app: &str, cx: &ToolContext) -> Result<(String, &'static str)> {
    if let Some(udid) = fios_lane::shared_simulator() {
        if held(backend, &udid, cx).await && fios_sim::simctl::resolve(&udid).await.is_ok_and(|d| d.state == "Booted") {
            return Ok((udid, "shared"));
        }
        fios_lane::clear_shared_simulator();
    }
    cx.progress.step("Leasing a simulator for lanes");
    let is_app = app.ends_with(".app") || std::path::Path::new(app).is_dir();
    let lease = LeaseArgs {
        app: is_app.then(|| app.to_string()),
        owner: Some(LANE_OWNER.into()),
        ttl: Some(LANE_TTL.into()),
        ..Default::default()
    };
    let r = to_value(&backend.lease(lease, cx.clone()).await?)?;
    if str_of(&r, "status") != "leased" || str_of(&r, "udid").is_empty() {
        let message = match str_of(&r, "message") {
            "" => "No simulator could be leased for lanes.".to_string(),
            m => m.to_string(),
        };
        let next = match str_of(&r, "nextStep") {
            "" => "Pass a booted simulator with --sim <udid>.".to_string(),
            n => format!("{n} Or pass a booted simulator with --sim <udid>."),
        };
        return Err(FiosError::with_next_step("laneNoSimulator", message, next));
    }
    let udid = str_of(&r, "udid").to_string();
    fios_lane::set_shared_simulator(&udid);
    Ok((udid, "leased"))
}

/// The lease on `udid` is held by [`LANE_OWNER`] and its owner is alive.
async fn held<B: ToolBackend>(backend: &B, udid: &str, cx: &ToolContext) -> bool {
    let Ok(out) = backend.leases(LeasesArgs::default(), cx.clone()).await else { return false };
    let Ok(r) = to_value(&out) else { return false };
    r.get("leases").and_then(Value::as_array).is_some_and(|rows| {
        rows.iter().any(|row| {
            str_of(row, "udid") == udid
                && str_of(row, "owner") == LANE_OWNER
                && row.get("ownerAlive").and_then(Value::as_bool) != Some(false)
        })
    })
}

/// Releases the lanes simulator when no lane runs on it; returns its UDID
/// when it was released.
async fn release_if_idle<B: ToolBackend>(backend: &B, cx: &ToolContext) -> Option<String> {
    let udid = fios_lane::shared_simulator()?;
    if fios_lane::list().iter().any(|l| l.udid == udid && l.alive()) {
        return None;
    }
    fios_lane::clear_shared_simulator();
    let args = ReleaseArgs { udid: udid.clone(), ..Default::default() };
    backend.release(args, cx.clone()).await.ok()?;
    Some(udid)
}
