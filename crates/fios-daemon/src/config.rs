//! What a daemon instance runs with.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::context::HostContext;
use crate::mount::HttpMount;
use crate::world::Schedule;

#[derive(Clone)]
pub struct DaemonConfig {
    /// The Unix socket (`fios_host::paths::daemon_socket()`).
    pub socket: PathBuf,
    /// Held while the daemon runs, so a second one refuses to start
    /// instead of stealing the socket.
    pub lock: PathBuf,
    /// Device sets the world model watches for new device folders.
    pub watch_sets: Vec<PathBuf>,
    /// Use file-system events (FSEvents/inotify). Off: rescans only.
    pub watch_fs: bool,
    pub schedule: Schedule,
    /// The fast-ios release, reported in the handshake.
    pub version: String,
    /// A client must say hello within this long.
    pub handshake_timeout: Duration,
    /// At shutdown, running requests get this long before they are cancelled.
    pub shutdown_grace: Duration,
    /// Events a subscriber may fall behind before it lags.
    pub event_capacity: usize,
    /// Events kept for resuming subscribers.
    pub event_replay: usize,
    /// The host engine work runs against (the real Mac, or a fake).
    pub host: HostContext,
    /// Extra servers started with the daemon (MCP over HTTP).
    pub mounts: Vec<Arc<dyn HttpMount>>,
}

impl DaemonConfig {
    /// A daemon serving `socket`, with the lock beside it and no watched sets.
    pub fn at(socket: impl Into<PathBuf>) -> Self {
        let socket = socket.into();
        let lock = lock_path_for(&socket);
        Self {
            socket,
            lock,
            watch_sets: Vec::new(),
            watch_fs: true,
            schedule: Schedule::default(),
            version: fios_proto::BINARY_VERSION.to_string(),
            handshake_timeout: Duration::from_secs(5),
            shutdown_grace: Duration::from_secs(10),
            event_capacity: crate::bus::DEFAULT_CAPACITY,
            event_replay: crate::bus::DEFAULT_REPLAY,
            host: HostContext::real(),
            mounts: Vec::new(),
        }
    }

    /// The production configuration: the standard socket, and the default
    /// and XCTest device sets (or only `device_set` when given, as `fast-ios
    /// daemon --set` does).
    pub fn from_environment(device_set: Option<&Path>) -> Self {
        let mut c = Self::at(fios_host::paths::daemon_socket());
        c.watch_sets = match device_set {
            Some(set) => vec![set.to_path_buf()],
            None => vec![fios_host::paths::default_device_set(), fios_host::paths::xctest_device_set()],
        };
        c
    }

    pub fn with_host(mut self, host: HostContext) -> Self {
        self.host = host;
        self
    }

    pub fn with_schedule(mut self, schedule: Schedule) -> Self {
        self.schedule = schedule;
        self
    }

    pub fn with_watch_sets(mut self, sets: Vec<PathBuf>) -> Self {
        self.watch_sets = sets;
        self
    }

    pub fn with_mount(mut self, mount: Arc<dyn HttpMount>) -> Self {
        self.mounts.push(mount);
        self
    }
}

/// `fiosd.lock` in the socket's folder.
pub fn lock_path_for(socket: &Path) -> PathBuf {
    socket.parent().map(|p| p.join("fiosd.lock")).unwrap_or_else(|| PathBuf::from("fiosd.lock"))
}

impl std::fmt::Debug for DaemonConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonConfig")
            .field("socket", &self.socket)
            .field("lock", &self.lock)
            .field("watch_sets", &self.watch_sets)
            .field("watch_fs", &self.watch_fs)
            .field("schedule", &self.schedule)
            .field("version", &self.version)
            .field("mounts", &self.mounts.iter().map(|m| m.name().to_string()).collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}
