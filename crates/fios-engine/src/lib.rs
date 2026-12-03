//! The engine behind every front end.
//!
//! - [`direct`]: `DirectBackend`, the MCP [`fios_mcp::backend::ToolBackend`]
//!   over the engine crates in this process. `fast-ios mcp` and the CLI's
//!   `--json` tool path use it when no daemon runs.
//! - [`daemon`]: `FiosEngine`, the [`fios_daemon::Engine`] the daemon runs:
//!   requests, the world scan, new devices, pool trim, lease reaping,
//!   memory samples and healing, over the same engine crates.
#![forbid(unsafe_code)]

pub mod daemon;
pub mod direct;
