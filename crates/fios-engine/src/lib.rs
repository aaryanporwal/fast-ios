//! The engine behind every front end.
//!
//! - [`direct`]: `DirectBackend`, the MCP [`fios_mcp::backend::ToolBackend`]
//!   over the engine crates in this process. `fast-ios mcp` and the CLI's
//!   `--json` tool path use it when no daemon runs.
//! - [`daemon`]: `FiosEngine`, the [`fios_daemon::Engine`] the daemon runs:
//!   requests, the world scan, new devices, pool trim, lease reaping,
//!   memory samples and healing, over the same engine crates.
//! - [`remote`]: `DaemonBackend`, the MCP tools as requests to the running
//!   daemon over one connection (leases end with the MCP server), and
//!   `serve_stdio`, the `fast-ios mcp` entry that falls back to direct mode.
//! - [`lanes`]: the lane tools for either backend; lanes run in this
//!   process, and only their shared simulator is leased through the backend.
//! - [`mount`]: `McpHttp`, the daemon's MCP over Streamable HTTP mount, each
//!   session bound to its own in-process daemon connection.
#![forbid(unsafe_code)]

pub mod daemon;
pub mod direct;
pub mod lanes;
pub mod mount;
pub mod remote;
