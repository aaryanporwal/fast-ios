//! The event bus: one broadcast channel, numbered events, and a ring of
//! recent events so a reconnecting subscriber can resume where it left off.
//!
//! Slow subscribers never slow the daemon down: `tokio::sync::broadcast`
//! drops the oldest events for a receiver that falls behind and reports how
//! many it missed; the server turns that into an [`Event::Lagged`] for that
//! subscriber, who resynchronises from a snapshot.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use fios_proto::event::{Event, EventEnvelope, EventFilter};
use tokio::sync::broadcast;

/// Events kept for resuming subscribers.
pub const DEFAULT_REPLAY: usize = 1024;
/// Events a subscriber may fall behind before it lags.
pub const DEFAULT_CAPACITY: usize = 4096;

#[derive(Clone)]
pub struct EventBus {
    inner: Arc<Inner>,
}

struct Inner {
    tx: broadcast::Sender<Arc<EventEnvelope>>,
    state: Mutex<State>,
    clock: crate::context::HostContext,
}

struct State {
    seq: u64,
    ring: VecDeque<Arc<EventEnvelope>>,
    ring_size: usize,
}

/// What a resuming subscriber gets back.
#[derive(Debug, Clone, PartialEq)]
pub struct Replay {
    pub events: Vec<Arc<EventEnvelope>>,
    /// Events after `since` no longer buffered.
    pub missed: Option<u64>,
    pub last_seq: u64,
}

impl EventBus {
    pub fn new(host: crate::context::HostContext) -> Self {
        Self::with_sizes(host, DEFAULT_CAPACITY, DEFAULT_REPLAY)
    }

    pub fn with_sizes(host: crate::context::HostContext, capacity: usize, replay: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self {
            inner: Arc::new(Inner {
                tx,
                state: Mutex::new(State { seq: 0, ring: VecDeque::with_capacity(replay), ring_size: replay }),
                clock: host,
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Numbers, stamps, buffers and broadcasts an event. Returns its number.
    pub fn publish(&self, event: Event) -> u64 {
        // The lock covers numbering and sending, so receivers see events in
        // sequence order.
        let mut st = self.state();
        st.seq += 1;
        let env = Arc::new(EventEnvelope { seq: st.seq, at: self.inner.clock.now(), event });
        if st.ring_size > 0 {
            if st.ring.len() == st.ring_size {
                st.ring.pop_front();
            }
            st.ring.push_back(env.clone());
        }
        tracing::debug!(seq = env.seq, kind = ?env.event.kind(), "event");
        let _ = self.inner.tx.send(env);
        st.seq
    }

    /// The newest sequence number (0 before the first event).
    pub fn last_seq(&self) -> u64 {
        self.state().seq
    }

    /// A receiver for events published from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<EventEnvelope>> {
        self.inner.tx.subscribe()
    }

    /// A receiver plus the buffered events after `since` that match
    /// `filter`, taken atomically: nothing published in between is lost or
    /// delivered twice (drop live events with `seq <= replay.last_seq`).
    pub fn subscribe_from(
        &self,
        since: Option<u64>,
        filter: &EventFilter,
    ) -> (broadcast::Receiver<Arc<EventEnvelope>>, Replay) {
        let st = self.state();
        let rx = self.inner.tx.subscribe();
        let last_seq = st.seq;
        let Some(since) = since else {
            return (rx, Replay { events: Vec::new(), missed: None, last_seq });
        };
        let oldest = st.ring.front().map(|e| e.seq).unwrap_or(last_seq + 1);
        let missed = if since + 1 < oldest && since < last_seq { Some(oldest - since - 1) } else { None };
        let events = st.ring.iter().filter(|e| e.seq > since && filter.matches(&e.event)).cloned().collect();
        (rx, Replay { events, missed, last_seq })
    }

    pub fn receivers(&self) -> usize {
        self.inner.tx.receiver_count()
    }

    /// A filtered stream of events: the buffered ones after `since` first,
    /// then live ones, with lag turned into [`Event::Lagged`]. What the
    /// server forwards to a subscriber and what in-process mounts read.
    pub fn stream(&self, since: Option<u64>, filter: EventFilter) -> (EventStream, StreamStart) {
        let (rx, replay) = self.subscribe_from(since, &filter);
        let start =
            StreamStart { last_seq: replay.last_seq, replayed: replay.events.len() as u64, missed: replay.missed };
        let stream =
            EventStream { rx, replay: replay.events.into(), filter, skip_through: replay.last_seq, bus: self.clone() };
        (stream, start)
    }
}

/// Where an [`EventStream`] starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamStart {
    pub last_seq: u64,
    /// Buffered events the stream yields first.
    pub replayed: u64,
    /// Events after `since` that are no longer buffered.
    pub missed: Option<u64>,
}

/// See [`EventBus::stream`].
pub struct EventStream {
    rx: broadcast::Receiver<Arc<EventEnvelope>>,
    replay: VecDeque<Arc<EventEnvelope>>,
    filter: EventFilter,
    skip_through: u64,
    bus: EventBus,
}

impl EventStream {
    /// The next event. A synthetic `Lagged` event has `seq` 0: it is for
    /// this subscriber only.
    pub async fn next(&mut self) -> Option<Arc<EventEnvelope>> {
        if let Some(e) = self.replay.pop_front() {
            return Some(e);
        }
        loop {
            match self.rx.recv().await {
                Ok(e) => {
                    if e.seq <= self.skip_through || !self.filter.matches(&e.event) {
                        continue;
                    }
                    return Some(e);
                }
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "a subscriber fell behind");
                    return Some(Arc::new(EventEnvelope {
                        seq: 0,
                        at: self.bus.inner.clock.now(),
                        event: Event::Lagged { missed },
                    }));
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

/// A publisher handle for engines: cheap to clone, `Send + Sync`.
#[derive(Clone)]
pub struct EventSink {
    bus: Option<EventBus>,
}

impl EventSink {
    pub fn new(bus: EventBus) -> Self {
        Self { bus: Some(bus) }
    }

    /// A sink that drops everything (for tests and one-off engine calls).
    pub fn discard() -> Self {
        Self { bus: None }
    }

    pub fn emit(&self, event: Event) {
        if let Some(b) = &self.bus {
            b.publish(event);
        }
    }

    pub fn log(&self, level: fios_proto::event::LogLevel, message: impl Into<String>, udid: Option<&str>) {
        let message = message.into();
        match level {
            fios_proto::event::LogLevel::Error => tracing::error!(udid, "{message}"),
            fios_proto::event::LogLevel::Warn => tracing::warn!(udid, "{message}"),
            fios_proto::event::LogLevel::Info => tracing::info!(udid, "{message}"),
        }
        self.emit(Event::Log { level, message, udid: udid.map(str::to_string) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fios_proto::event::LogLevel;

    fn log(n: u64) -> Event {
        Event::Log { level: LogLevel::Info, message: format!("{n}"), udid: None }
    }

    #[tokio::test]
    async fn numbers_events_and_replays() {
        let bus = EventBus::with_sizes(Default::default(), 16, 4);
        for i in 0..6 {
            bus.publish(log(i));
        }
        assert_eq!(bus.last_seq(), 6);
        // Ring holds 3..=6; resuming after 4 replays 5 and 6.
        let (_, r) = bus.subscribe_from(Some(4), &EventFilter::default());
        assert_eq!(r.events.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![5, 6]);
        assert_eq!(r.missed, None);
        // Resuming after 1: 2 is gone.
        let (_, r) = bus.subscribe_from(Some(1), &EventFilter::default());
        assert_eq!(r.missed, Some(1));
        assert_eq!(r.events.len(), 4);
        // Up to date: nothing to replay.
        let (mut rx, r) = bus.subscribe_from(Some(6), &EventFilter::default());
        assert!(r.events.is_empty() && r.missed.is_none());
        bus.publish(log(7));
        assert_eq!(rx.recv().await.unwrap().seq, 7);
    }

    #[tokio::test]
    async fn streams_replay_filter_and_report_lag() {
        let bus = EventBus::with_sizes(Default::default(), 2, 8);
        bus.publish(log(1));
        bus.publish(Event::SimulatorBooted { udid: "A".into(), name: "a".into() });
        let filter = EventFilter { kinds: vec![fios_proto::event::EventKind::SimulatorBooted], udid: None };
        let (mut s, start) = bus.stream(Some(0), filter);
        assert_eq!(start, StreamStart { last_seq: 2, replayed: 1, missed: None });
        assert_eq!(s.next().await.unwrap().seq, 2);
        for i in 0..4 {
            bus.publish(log(i));
        }
        let lag = s.next().await.unwrap();
        assert_eq!(lag.seq, 0);
        assert!(matches!(lag.event, Event::Lagged { .. }));
        bus.publish(Event::SimulatorBooted { udid: "B".into(), name: "b".into() });
        // The receiver may lag again while the buffer is full; the event
        // after that is B.
        let next = loop {
            let e = s.next().await.unwrap();
            if !matches!(e.event, Event::Lagged { .. }) {
                break e;
            }
        };
        assert_eq!(next.event.udid(), Some("B"));
    }

    #[tokio::test]
    async fn slow_receivers_lag_instead_of_blocking() {
        let bus = EventBus::with_sizes(Default::default(), 2, 0);
        let mut rx = bus.subscribe();
        for i in 0..5 {
            bus.publish(log(i));
        }
        match rx.recv().await {
            Err(broadcast::error::RecvError::Lagged(n)) => assert_eq!(n, 3),
            other => panic!("{other:?}"),
        }
        assert_eq!(rx.recv().await.unwrap().seq, 4);
    }
}
