//! A backend for tools whose engine is not wired in yet: every tool answers
//! with an `internal` error that says so. The server, its schemas,
//! validation, concurrency, cancellation and resources all work with it.

use fios_core::FiosError;
use serde_json::Value;

use crate::args::*;
use crate::backend::{ToolBackend, ToolContext, ToolResult};

/// Every tool fails with "not available in this build yet".
#[derive(Clone, Copy, Debug, Default)]
pub struct NotReady;

/// The error a tool without an engine returns.
pub fn not_ready(tool: &str) -> FiosError {
    FiosError::with_next_step(
        "internal",
        format!("`{tool}` is not available in this build of fast-ios yet."),
        "Use a released fast-ios for this command until this build supports it.",
    )
}

macro_rules! not_ready {
    ($($method:ident: $Args:ty),* $(,)?) => {
        $(
            async fn $method(&self, _args: $Args, _cx: ToolContext) -> ToolResult<Value> {
                Err(not_ready(stringify!($method)))
            }
        )*
    };
}

impl ToolBackend for NotReady {
    type Status = Value;
    type Profile = Value;
    type Slim = Value;
    type Off = Value;
    type Measure = Value;
    type Catalog = Value;
    type Lease = Value;
    type Release = Value;
    type Leases = Value;
    type Fold = Value;
    type Heal = Value;
    type Repairs = Value;
    type Shot = Value;
    type Run = Value;
    type Apps = Value;
    type Pool = Value;
    type Doctor = Value;

    not_ready!(
        status: StatusArgs,
        profile: ProfileArgs,
        slim: SlimArgs,
        off: OffArgs,
        measure: MeasureArgs,
        catalog: CatalogArgs,
        lease: LeaseArgs,
        release: ReleaseArgs,
        leases: LeasesArgs,
        fold: FoldArgs,
            heal: HealArgs,
        repairs: RepairsArgs,
        shot: ShotArgs,
        run: RunArgs,
        apps: AppsArgs,
        pool: PoolArgs,
        doctor: DoctorArgs,
    );
}
