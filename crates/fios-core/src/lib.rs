//! Pure fast-ios logic. No processes, no async, no host access: everything
//! here runs (and is tested) on any OS in milliseconds.
//!
//! # Public API
//!
//! Foundation:
//! - [`json`]: Swift-compatible JSON (`to_string`, `to_string_pretty`,
//!   `date`), [`SCHEMA_VERSION`].
//! - [`error`]: [`FiosError`] and [`Result`]; `FiosError::Boot` carries a
//!   [`sim_health::BootFailure`].
//! - [`model`]: `SimDevice`, `SlimProfile`, `FastIosState`, `DeviceRecord`,
//!   `LearnedService`, `SimMeasurement`, the lease formats, `MemoryStatus`,
//!   `AdmissionPolicy`.
//!
//! Services and profiles:
//! - [`catalog`]: `categories()`, `category(id)`, `descriptions()`,
//!   `description(label)`, `slimmable()`, `managed()`, `is_slimmable`,
//!   `is_managed`, `categories_containing(label)` (data: `data/catalog.toml`).
//! - [`never_disable`]: `labels()`, `is_protected(label)`, `reason(label)`
//!   (data: `data/never-disable.toml`).
//! - [`capability_map`]: `Trigger`, `CapabilityRule`, `rules()` (data:
//!   `data/capabilities.toml`).
//! - [`keep_names`]: `labels_for`, `expand`, `validate`, `unknown_message`.
//! - [`profile`]: `AppFacts`, `full`, `derive`, `build`, `add_kept`,
//!   `with_kept`.
//! - [`disabled_store`]: the disabled.plist merge: `merge`, `pending`,
//!   `Change`, `entries`, `disabled_labels`, `safe_disable`, `dictionary`.
//!
//! Pure halves of engine features (the IO halves are in fios-sim):
//! - [`service_map`]: `ServiceMap` (Mach service -> label).
//! - [`privacy`]: `SERVICES`, `NOT_COVERED`, `ALL_EXPANDED`, `validate`,
//!   `expand`, `help_line`.
//! - [`sim_health`]: `BootFailure`, `Replacement`, `boot_timeout`,
//!   `default_base`, `should_delete`.
//! - [`savings`]: `Observation`, `is_really_full`, `Saving`, `saving_for`,
//!   `Total`, `total`, `FullBaseline`, `BaselineSource`, `BaselineStore`.
//! - [`memory_advice`]: `MemoryAdvice`, `Inputs`, `build`, `judge`,
//!   `sentence`, `RunningSimulator`, `AppMemory`, helpers.
//!
//! Text:
//! - [`units`]: `duration`, `parse_duration`, `fmt1`, `tenths`, `hundredths`.
//!
//! Output:
//! - [`output`]: the JSON output types of `status`, `profile`, `slim`,
//!   `off`, `measure`, `catalog` and `watch`, and `output::catalog()`.
#![forbid(unsafe_code)]

pub mod capability_map;
pub mod catalog;
pub mod disabled_store;
pub mod error;
pub mod json;
pub mod keep_names;
pub mod memory_advice;
pub mod model;
pub mod never_disable;
pub mod output;
pub mod privacy;
pub mod profile;
pub mod savings;
pub mod service_map;
pub mod sim_health;
pub mod units;

pub use error::{FiosError, Result};
pub use json::date::Date;
pub use json::{JsonValue, SCHEMA_VERSION};
