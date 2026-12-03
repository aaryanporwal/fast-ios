//! fiosd: owns every simulator, lease and repair; serves the socket and MCP over HTTP.
//!
//! `fast-ios daemon` runs [`server::run`] under a LaunchAgent
//! ([`launchd`]). It keeps the world in memory ([`world`]), rebuilt at start
//! from disk and simctl, and serves clients over a Unix socket speaking
//! [`fios_proto`]. The simulator work itself is behind the [`Engine`] trait;
//! [`MemoryEngine`] implements it in memory until the engine crates do.
//!
//! - [`server`]: accept loop, connections, requests, cancellation,
//!   connection-scoped leases, graceful shutdown.
//! - [`bus`]: numbered events with replay and lag handling.
//! - [`world`]: the world model and the background jobs the Swift helper ran.
//! - [`watch`]: new device folders via FSEvents/inotify.
//! - [`client`]: connect, request, subscribe, reconnect, direct mode.
//! - [`mount`]: the hook for MCP over Streamable HTTP.
//! - [`launchd`]: the LaunchAgent plist and install/upgrade.
//! - [`context`]: re-applying the host (real or fake) to spawned tasks.

#![forbid(unsafe_code)]

pub mod bus;
pub mod client;
pub mod config;
pub mod context;
pub mod engine;
pub mod launchd;
pub mod mount;
pub mod server;
pub mod stub;
pub mod watch;
pub mod world;

pub use bus::{EventBus, EventSink, EventStream};
pub use client::{
    Client, ClientOptions, Connection, DaemonPolicy, NoDaemon, Subscriber, SubscriberItem, connect_or_direct,
};
pub use config::DaemonConfig;
pub use context::HostContext;
pub use engine::{ConnectionInfo, Cx, EndedLease, Engine, MemoryReading, NewDevice, WorldScan};
pub use mount::{DaemonHandle, HttpMount, LocalConnection};
pub use server::{Exit, StopSignal, run, serve};
pub use stub::MemoryEngine;
pub use world::{Schedule, WorldHandle};
