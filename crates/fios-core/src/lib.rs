//! Pure fast-ios logic. No processes, no async, no host access: everything
//! here runs (and is tested) on any OS in milliseconds.
//!
//! Wave 0 holds the shared foundation: [`json`] (Swift-compatible output),
//! [`error`] (the one error type) and [`model`] (state and lease formats).
//! The catalog, capability map, profiles and the disabled.plist merge join
//! it as modules.
#![forbid(unsafe_code)]

pub mod error;
pub mod json;
pub mod model;

pub use error::{FiosError, Result};
pub use json::date::Date;
pub use json::{JsonValue, SCHEMA_VERSION};
