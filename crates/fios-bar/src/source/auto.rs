//! The source the app uses: the daemon when it answers, else direct mode.
//!
//! At start it tries the socket (a missing socket fails at once; a busy
//! daemon gets 250 ms). Without a daemon it runs [`super::direct`], trying
//! the socket again on every 5-second poll, and moves to the daemon as soon
//! as it answers and no direct action is running. When the daemon goes
//! away it drops back to direct mode at once, so the list keeps updating.
//! `FASTIOS_DAEMON=off` keeps it in direct mode.
//!
//! `FASTIOS_DAEMON=require` never works directly, as with the CLI: it runs
//! the daemon-only session of [`super::daemon`], which shows why the daemon
//! cannot be reached in the list area, refuses simulator actions with the
//! next step `fast-ios on`, and connects as soon as the daemon answers.

use std::path::PathBuf;
use std::sync::Arc;

use fios_daemon::client::{Client, ClientOptions, DaemonPolicy};
use fios_host::shell::Spawner;

use super::daemon::{self, SessionEnd};
use super::direct::{self, DirectEnd};
use super::worker::{Commands, Worker, wait_for_start};
use super::{ActionId, BarAction, BarEvent, BarSource, Connection, EventSink};

/// Daemon or direct, whichever works, switching as the daemon comes and goes.
pub struct AutoSource {
    worker: Worker,
}

impl AutoSource {
    /// The daemon at the standard socket, with `FASTIOS_DAEMON`'s policy.
    pub fn new() -> Self {
        Self::at(daemon::socket_path(), DaemonPolicy::from_environment())
    }

    /// The daemon at `socket`, with `policy`.
    pub fn at(socket: PathBuf, policy: DaemonPolicy) -> Self {
        Self::with_spawner(socket, policy, None)
    }

    /// As [`AutoSource::at`], with `spawner` answering every tool direct mode
    /// and the local actions run (tests pass a fake).
    pub fn with_spawner(socket: PathBuf, policy: DaemonPolicy, spawner: Option<Arc<dyn Spawner>>) -> Self {
        let opts = daemon::client_options(socket).policy(policy);
        Self { worker: Worker::spawn("fast-ios-source", spawner, move |commands| run(opts, commands)) }
    }
}

impl Default for AutoSource {
    fn default() -> Self {
        Self::new()
    }
}

impl BarSource for AutoSource {
    fn name(&self) -> &'static str {
        "auto"
    }

    fn start(&self, sink: EventSink) {
        self.worker.start(sink);
    }

    fn perform(&self, id: ActionId, action: BarAction) {
        self.worker.perform(id, action);
    }

    fn stop(&self) {
        self.worker.stop();
    }
}

async fn run(opts: ClientOptions, mut commands: Commands) {
    if opts.policy == DaemonPolicy::Require {
        return daemon::run(opts, commands).await;
    }
    let Some(sink) = wait_for_start(&mut commands).await else { return };
    sink.send(BarEvent::Connection(Connection::Connecting));
    let probe = (opts.policy != DaemonPolicy::Off).then_some(&opts);
    let mut client = match probe {
        Some(opts) => Client::connect(opts).await.ok(),
        None => None,
    };
    loop {
        let c = match client.take() {
            Some(c) => c,
            None => match direct::run(&sink, &mut commands, probe).await {
                DirectEnd::Stop => return,
                DirectEnd::Daemon(c) => c,
            },
        };
        tracing::info!("using fiosd");
        match daemon::session(c, &sink, &mut commands).await {
            SessionEnd::Stop => return,
            SessionEnd::Disconnected(reason) => tracing::info!("fiosd went away ({reason}); working without it"),
        }
        if sink.is_closed() {
            return;
        }
    }
}
