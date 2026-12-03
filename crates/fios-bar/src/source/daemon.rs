//! The client of `fiosd`, the fast-ios daemon, over its Unix socket.
//!
//! GPUI owns the main thread, so this source runs a current-thread tokio
//! runtime on a thread of its own. Actions reach it through a channel;
//! events leave through the [`EventSink`], which the app drains on the main
//! thread. Nothing here blocks GPUI.
//!
//! Status: the socket protocol (`fios-proto`) is being written now. This
//! source already owns the connection lifecycle: it connects, reports
//! [`Connection`] changes, reconnects with backoff when the daemon goes
//! away, and stops on request. Decoding the daemon's events into
//! [`crate::model`] types and encoding [`BarAction`]s are the two `TODO`s
//! below; everything above them (state, views) is already driven by the
//! same events the fixture source sends.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use super::{ActionError, ActionId, BarAction, BarEvent, BarSource, Connection, EventSink};

/// The daemon's socket: `FASTIOS_SOCKET`, else `fiosd.sock` in the state
/// folder (`FASTIOS_STATE_DIR`, else `~/Library/Application Support/fast-ios`).
/// The same rule as `fios_host::paths::daemon_socket`.
pub fn socket_path() -> PathBuf {
    if let Ok(p) = std::env::var("FASTIOS_SOCKET")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    crate::settings::state_dir().join("fiosd.sock")
}

enum Command {
    Start(EventSink),
    Perform(ActionId, BarAction),
    Stop,
}

/// A [`BarSource`] backed by `fiosd`.
pub struct DaemonSource {
    commands: mpsc::UnboundedSender<Command>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl DaemonSource {
    /// Starts the client thread for the daemon at [`socket_path`].
    pub fn new() -> Self {
        Self::at(socket_path())
    }

    /// Starts the client thread for the daemon at `socket`.
    pub fn at(socket: PathBuf) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = thread::Builder::new()
            .name("fiosd-client".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        tracing::error!("could not start the daemon client runtime: {e}");
                        return;
                    }
                };
                runtime.block_on(run(socket, rx));
            })
            .map_err(|e| tracing::error!("could not start the daemon client thread: {e}"))
            .ok();
        Self { commands: tx, thread: Mutex::new(handle) }
    }
}

impl Default for DaemonSource {
    fn default() -> Self {
        Self::new()
    }
}

impl BarSource for DaemonSource {
    fn name(&self) -> &'static str {
        "fiosd"
    }

    fn start(&self, sink: EventSink) {
        let _ = self.commands.send(Command::Start(sink));
    }

    fn perform(&self, id: ActionId, action: BarAction) {
        let _ = self.commands.send(Command::Perform(id, action));
    }

    fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
        let handle = self.thread.lock().ok().and_then(|mut slot| slot.take());
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(10);

/// The client loop: wait for the sink, then connect, read, and reconnect.
async fn run(socket: PathBuf, mut commands: mpsc::UnboundedReceiver<Command>) {
    let sink = loop {
        match commands.recv().await {
            Some(Command::Start(sink)) => break sink,
            Some(Command::Perform(id, _)) => {
                tracing::debug!("action {id:?} before start; dropped");
            }
            Some(Command::Stop) | None => return,
        }
    };
    let mut retry = RETRY_FIRST;
    sink.send(BarEvent::Connection(Connection::Connecting));
    loop {
        match UnixStream::connect(&socket).await {
            Ok(stream) => {
                retry = RETRY_FIRST;
                tracing::info!("connected to fiosd at {}", socket.display());
                sink.send(BarEvent::Connection(Connection::Connected));
                match session(stream, &sink, &mut commands).await {
                    SessionEnd::Stop => return,
                    SessionEnd::Disconnected(reason) => {
                        tracing::info!("fiosd connection ended: {reason}");
                        sink.send(BarEvent::Connection(Connection::Unavailable(reason)));
                    }
                }
            }
            Err(e) => {
                tracing::debug!("fiosd not reachable at {}: {e}", socket.display());
                sink.send(BarEvent::Connection(Connection::Unavailable(unreachable_reason(&socket, &e))));
            }
        }
        // Wait before reconnecting, answering actions meanwhile.
        let wait = tokio::time::sleep(retry);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                command = commands.recv() => match command {
                    Some(Command::Perform(id, action)) => refuse(&sink, id, &action, "fast-ios is not running."),
                    Some(Command::Start(_)) => {}
                    Some(Command::Stop) | None => return,
                },
            }
        }
        retry = (retry * 2).min(RETRY_MAX);
        if sink.is_closed() {
            return;
        }
    }
}

enum SessionEnd {
    Stop,
    Disconnected(String),
}

async fn session(
    stream: UnixStream,
    sink: &EventSink,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> SessionEnd {
    let (read, _write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => {
                    // TODO(fios-proto): decode the daemon's event and send the
                    // matching BarEvent (Snapshot, Simulator, Memory, Savings,
                    // Lease, Helper, Claude, ActionProgress, ActionFinished).
                    tracing::trace!("fiosd: {line}");
                }
                Ok(None) => return SessionEnd::Disconnected("fiosd closed the connection.".into()),
                Err(e) => return SessionEnd::Disconnected(format!("Reading from fiosd failed: {e}")),
            },
            command = commands.recv() => match command {
                // TODO(fios-proto): encode the action as a request on `_write`
                // and keep `id` to match the daemon's replies.
                Some(Command::Perform(id, action)) => {
                    refuse(sink, id, &action, "This version of the menu bar app cannot send that to fiosd yet.");
                }
                Some(Command::Start(_)) => {}
                Some(Command::Stop) | None => return SessionEnd::Stop,
            },
        }
    }
}

fn refuse(sink: &EventSink, id: ActionId, action: &BarAction, why: &str) {
    tracing::debug!("refusing {action:?}: {why}");
    sink.send(BarEvent::ActionFinished {
        id,
        outcome: Err(ActionError {
            message: why.to_string(),
            next_step: Some("Run `fast-ios on` in Terminal, then try again.".into()),
        }),
    });
}

fn unreachable_reason(socket: &Path, error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
            "fiosd is not running, so there is nothing to read the simulators from.".to_string()
        }
        _ => format!("Could not reach fiosd at {}: {error}", socket.display()),
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::*;
    use crate::source::channel;

    #[test]
    fn socket_path_follows_the_environment_rule() {
        // Only checks the file name: the environment is shared between tests.
        assert!(socket_path().to_string_lossy().ends_with(".sock"));
    }

    #[test]
    fn missing_daemon_is_reported_and_actions_are_refused() {
        let dir = std::env::temp_dir().join(format!("fios-bar-test-{}", std::process::id()));
        let source = DaemonSource::at(dir.join("absent.sock"));
        let (sink, mut rx) = channel();
        source.start(sink);
        futures::executor::block_on(async {
            assert_eq!(rx.next().await, Some(BarEvent::Connection(Connection::Connecting)));
            match rx.next().await {
                Some(BarEvent::Connection(Connection::Unavailable(reason))) => assert!(reason.contains("fiosd")),
                other => panic!("unexpected {other:?}"),
            }
        });
        source.perform(ActionId(9), BarAction::Refresh);
        futures::executor::block_on(async {
            match rx.next().await {
                Some(BarEvent::ActionFinished { id, outcome: Err(_) }) => assert_eq!(id, ActionId(9)),
                other => panic!("unexpected {other:?}"),
            }
        });
        source.stop();
    }

    #[test]
    fn connects_to_a_listening_socket() {
        let dir = std::env::temp_dir().join(format!("fios-bar-sock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fiosd.sock");
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let source = DaemonSource::at(path.clone());
        let (sink, mut rx) = channel();
        source.start(sink);
        let (_conn, _) = listener.accept().unwrap();
        futures::executor::block_on(async {
            assert_eq!(rx.next().await, Some(BarEvent::Connection(Connection::Connecting)));
            assert_eq!(rx.next().await, Some(BarEvent::Connection(Connection::Connected)));
        });
        source.stop();
        let _ = std::fs::remove_file(&path);
    }
}
