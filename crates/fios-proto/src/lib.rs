//! The fiosd socket protocol, shared by the daemon (`fast-ios daemon`) and
//! its clients: the CLI, the stdio MCP bridge and the menu bar app.
//!
//! # Wire format
//!
//! One JSON object per line ("NDJSON") over the Unix socket at
//! `fios_host::paths::daemon_socket()`. See [`frame`] for why.
//!
//! # A session
//!
//! ```text
//! client → {"type":"hello","protocol":1,"minProtocol":1,"client":{…}}
//! daemon → {"type":"welcome","protocol":1,"daemonVersion":"1.0.0",…}
//! client → {"type":"request","id":1,"request":{"method":"status","params":{}}}
//! daemon → {"type":"response","id":1,"reply":{"ok":{"method":"status","result":{…}}}}
//! client → {"type":"request","id":2,"request":{"method":"subscribe","params":{}}}
//! daemon → {"type":"response","id":2,"reply":{"ok":{"method":"subscribed","result":{"subscription":2,…}}}}
//! daemon → {"type":"event","subscription":2,"event":{"seq":41,"at":"…","event":{"type":"simulator_booted",…}}}
//! client → {"type":"cancel","id":3}
//! ```
//!
//! - The first message each way is the handshake ([`Hello`], [`Welcome`]).
//!   The daemon refuses an incompatible client with [`ServerMessage::Rejected`]
//!   and closes the connection.
//! - Requests carry a client-chosen `id`; replies, progress and the events
//!   of a subscription carry it back. Requests run concurrently: replies can
//!   arrive in any order.
//! - [`ClientMessage::Cancel`] (or closing the connection) drops the work:
//!   the daemon drops the request's future, which kills the tools it runs.
//!   A cancelled request is answered with error code `cancelled`.
//! - Everything a connection holds (leases bound to it, subscriptions) ends
//!   when it closes.
//!
//! # Versions
//!
//! [`PROTOCOL_VERSION`] changes only when a message changes incompatibly.
//! Adding a request, a response, an event or an optional field does not
//! change it: unknown events decode as [`Event::Unknown`], unknown requests
//! are answered with an error, and unknown fields are ignored.
#![forbid(unsafe_code)]

pub mod error;
pub mod event;
pub mod frame;
pub mod handshake;
pub mod message;
pub mod mirror;
pub mod request;
pub mod response;
pub mod schema;
pub mod view;

pub use error::ErrorBody;
pub use event::{Event, EventEnvelope, EventKind};
pub use handshake::{ClientInfo, ClientKind, Hello, Welcome};
pub use message::{ClientMessage, Progress, Reply, ServerMessage};
pub use request::Request;
pub use response::{Output, Response};
pub use view::{BoundTo, LeaseView, SimulatorView, WorldSnapshot};

/// The protocol this build speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// The oldest protocol this build still accepts from the other side.
pub const MIN_PROTOCOL_VERSION: u32 = 1;

/// This crate's version, which is the fast-ios release (one workspace version).
pub const BINARY_VERSION: &str = env!("CARGO_PKG_VERSION");
