//! The thread a live source runs on: a current-thread tokio runtime with a
//! `LocalSet`, so actions can run as local tasks next to the source's loop.
//! GPUI's main thread only sends commands into a channel; it never waits.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::thread;

use fios_host::shell::{self, Spawner};
use tokio::sync::mpsc;

use super::{ActionId, BarAction, EventSink};

/// What the UI asks a live source.
pub(crate) enum Command {
    Start(EventSink),
    Perform(ActionId, BarAction),
    Stop,
}

pub(crate) type Commands = mpsc::UnboundedReceiver<Command>;

/// A source's thread and the channel into it.
pub(crate) struct Worker {
    commands: mpsc::UnboundedSender<Command>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Worker {
    /// Starts `name` running `body` with the command channel. `spawner`
    /// answers every tool the source runs (tests pass a fake).
    pub(crate) fn spawn<F, Fut>(name: &str, spawner: Option<Arc<dyn Spawner>>, body: F) -> Self
    where
        F: FnOnce(Commands) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + 'static,
    {
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        tracing::error!("could not start the source runtime: {e}");
                        return;
                    }
                };
                let local = tokio::task::LocalSet::new();
                let spawner = spawner.unwrap_or_else(shell::current);
                local.block_on(&runtime, shell::with_spawner(spawner, body(rx)));
            })
            .map_err(|e| tracing::error!("could not start the source thread: {e}"))
            .ok();
        Self { commands: tx, thread: Mutex::new(handle) }
    }

    pub(crate) fn start(&self, sink: EventSink) {
        let _ = self.commands.send(Command::Start(sink));
    }

    pub(crate) fn perform(&self, id: ActionId, action: BarAction) {
        let _ = self.commands.send(Command::Perform(id, action));
    }

    /// Asks the loop to end and waits for the thread.
    pub(crate) fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
        let handle = self.thread.lock().ok().and_then(|mut slot| slot.take());
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

/// Waits for `Start`. Actions sent before it are dropped (the app starts
/// the source before any view exists). None: stop.
pub(crate) async fn wait_for_start(commands: &mut Commands) -> Option<EventSink> {
    loop {
        match commands.recv().await {
            Some(Command::Start(sink)) => return Some(sink),
            Some(Command::Perform(id, _)) => tracing::debug!("action {id:?} before start; dropped"),
            Some(Command::Stop) | None => return None,
        }
    }
}

/// Runs `task` next to the source's loop, with the same spawner (task-local
/// values do not reach a spawned task on their own).
pub(crate) fn spawn_task<F: Future<Output = ()> + 'static>(task: F) {
    let spawner = shell::current();
    tokio::task::spawn_local(shell::with_spawner(spawner, task));
}
