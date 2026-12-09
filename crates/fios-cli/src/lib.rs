//! The fast-ios command-line tool: the command table, help, completions,
//! option checks, styling, output, error reporting, and one handler per
//! command. Engine work goes through [`engine`].
#![forbid(unsafe_code)]

pub mod app;
pub mod args;
pub mod commands;
pub mod completions;
pub mod context;
pub mod engine;
pub mod errors;
pub mod help;
pub mod hidden;
pub mod optcheck;
pub mod output;
pub mod spec;
pub mod style;
pub mod suggest;
pub mod tools;
pub mod usage;

/// The version `fast-ios --version` prints.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
