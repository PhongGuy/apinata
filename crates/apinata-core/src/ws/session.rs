//! The handle a shell holds on a live WebSocket session.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::error::ResolveError;
use crate::request::RequestFile;
use crate::ws::event::{
    EventRing, RING_BYTES, RING_EVENTS, WsBatch, WsDirection, WsEventKind, WsState,
};
use crate::ws::target::WsOutgoing;

/// The largest incoming message or frame a session accepts.
#[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
const MAX_INCOMING: usize = 16 << 20;

/// Bounds of a session: how much of its event log is kept and how long a send may take.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WsOptions {
    max_events: usize,
    max_bytes: usize,
    send_wait: Duration,
}

impl WsOptions {
    /// Keeps 10,000 events or 32 MiB, and gives a send 10 seconds.
    pub fn new() -> WsOptions {
        WsOptions {
            max_events: RING_EVENTS,
            max_bytes: RING_BYTES,
            send_wait: Duration::from_secs(10),
        }
    }

    /// Keeps at most `max_events` events and `max_bytes` bytes of them.
    pub fn ring(mut self, max_events: usize, max_bytes: usize) -> WsOptions {
        self.max_events = max_events;
        self.max_bytes = max_bytes;
        self
    }

    /// Closes the connection when a send takes longer than `wait`.
    pub fn send_timeout(mut self, wait: Duration) -> WsOptions {
        self.send_wait = wait;
        self
    }
}

impl Default for WsOptions {
    fn default() -> WsOptions {
        WsOptions::new()
    }
}

/// Why a session operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WsError {
    /// The connection is gone.
    #[error("the WebSocket connection is closed")]
    Closed,
    /// A send outlasted the send timeout, which ends the connection.
    #[error("the send did not finish within {ms} ms, so the connection was closed")]
    TimedOut {
        /// The timeout in milliseconds.
        ms: u64,
    },
    /// The message could not be resolved.
    #[error(transparent)]
    Resolve(#[from] ResolveError),
}

/// What the handle asks of the task that owns the socket.
pub(crate) enum Command {
    #[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
    Send {
        outgoing: WsOutgoing,
        reply: oneshot::Sender<Result<u64, WsError>>,
    },
    Close,
}

/// The state the socket task writes and every handle reads.
pub(crate) struct Shared {
    ring: Mutex<EventRing>,
    state: Mutex<WsState>,
    /// Bumped on every record and state change, so waiters wake.
    version: watch::Sender<u64>,
}

impl Shared {
    /// An open session with an empty ring bounded by `options`.
    #[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
    pub(crate) fn new(options: &WsOptions) -> Arc<Shared> {
        Arc::new(Shared {
            ring: Mutex::new(EventRing::new(options.max_events, options.max_bytes)),
            state: Mutex::new(WsState::Open),
            version: watch::Sender::new(0),
        })
    }

    /// Records an event stamped now and returns its seq.
    #[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
    pub(crate) fn record(
        &self,
        direction: WsDirection,
        kind: WsEventKind,
        data: String,
        size: u64,
    ) -> u64 {
        self.record_at(SystemTime::now(), direction, kind, data, size)
    }

    /// Records an event stamped `at` and returns its seq.
    #[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
    pub(crate) fn record_at(
        &self,
        at: SystemTime,
        direction: WsDirection,
        kind: WsEventKind,
        data: String,
        size: u64,
    ) -> u64 {
        let seq = self
            .ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(at, direction, kind, data, size);
        self.bump();
        seq
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
    pub(crate) fn set_state(&self, state: WsState) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
        self.bump();
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    fn state(&self) -> WsState {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
    fn bump(&self) {
        self.version.send_modify(|v| *v = v.wrapping_add(1));
    }
}

/// A live WebSocket connection: send messages, close it, and read its event log.
#[non_exhaustive]
pub struct WsSession {
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    changes: tokio::sync::Mutex<watch::Receiver<u64>>,
    #[expect(dead_code, reason = "the connect task reads it")]
    file: RequestFile,
}

impl std::fmt::Debug for WsSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsSession")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl WsSession {
    /// Sends `message` and returns the seq of its `Sent` event.
    ///
    /// Fails with [`WsError::Closed`] when the connection is gone, and with
    /// [`WsError::TimedOut`] when the send outlasted the send timeout.
    pub async fn send(&self, message: WsOutgoing) -> Result<u64, WsError> {
        let (reply, answer) = oneshot::channel();
        let command = Command::Send {
            outgoing: message,
            reply,
        };
        self.commands
            .send(command)
            .await
            .map_err(|_| WsError::Closed)?;
        answer.await.unwrap_or(Err(WsError::Closed))
    }

    /// Closes the connection and returns once it is closed; at once if it already is.
    pub async fn close(&self) {
        // Subscribe before asking, so the task's state change cannot slip past unseen.
        let mut rx = self.shared.subscribe();
        if self.commands.send(Command::Close).await.is_err() {
            return;
        }
        while self.state() != WsState::Closed {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// The retained events with seq at least `seq`, and how many of those were evicted.
    pub fn events_since(&self, seq: u64) -> WsBatch {
        self.shared
            .ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .since(seq)
    }

    /// Wakes on any record or state change since the last return; at once once Closed.
    /// Waiters on one handle serialise: each call holds the handle's receiver until it returns.
    pub async fn changed(&self) {
        let mut rx = self.changes.lock().await;
        // Once closed nothing more can happen, so a waiter must not sleep forever.
        if self.state() == WsState::Closed {
            rx.borrow_and_update();
            return;
        }
        let _ = rx.changed().await;
    }

    /// The connection's lifecycle state.
    pub fn state(&self) -> WsState {
        self.shared.state()
    }
}

/// The handle over `shared`; its change receiver is subscribed here, before any task runs.
#[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
pub(crate) fn handle(
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    file: RequestFile,
) -> WsSession {
    let changes = tokio::sync::Mutex::new(shared.subscribe());
    WsSession {
        shared,
        commands,
        changes,
        file,
    }
}

/// Incoming messages and frames capped at 16 MiB.
#[cfg_attr(not(test), expect(dead_code, reason = "the socket task calls it"))]
pub(crate) fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_INCOMING))
        .max_frame_size(Some(MAX_INCOMING))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::event::{WsDirection, WsEvent, WsEventKind};

    fn ws_file() -> RequestFile {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("w.yml");
        let text = "info:\n  name: w\n  type: websocket\nwebsocket:\n  url: ws://127.0.0.1:1/\n";
        std::fs::write(&path, text).expect("write");
        RequestFile::load(&path).expect("loads")
    }

    fn received(shared: &Shared, data: &str) -> u64 {
        let kind = WsEventKind::Received { binary: false };
        shared.record(
            WsDirection::Incoming,
            kind,
            data.to_owned(),
            data.len() as u64,
        )
    }

    fn outgoing(data: &str) -> WsOutgoing {
        WsOutgoing::new(None, "text".to_owned(), data.to_owned(), Vec::new())
    }

    /// A handle with no socket task: the test plays the task through the receiver.
    fn detached(options: &WsOptions) -> (WsSession, Arc<Shared>, mpsc::Receiver<Command>) {
        let shared = Shared::new(options);
        let (commands, rx) = mpsc::channel(16);
        (handle(Arc::clone(&shared), commands, ws_file()), shared, rx)
    }

    #[test]
    fn options_default_to_the_spec_bounds_and_a_ten_second_send() {
        let o = WsOptions::new();
        assert_eq!(
            (o.max_events, o.max_bytes, o.send_wait),
            (RING_EVENTS, RING_BYTES, Duration::from_secs(10))
        );
        let o = WsOptions::default()
            .ring(3, 99)
            .send_timeout(Duration::from_millis(5));
        assert_eq!(
            (o.max_events, o.max_bytes, o.send_wait),
            (3, 99, Duration::from_millis(5))
        );
    }

    #[test]
    fn incoming_messages_and_frames_are_capped_at_16_mib() {
        let config = ws_config();
        assert_eq!(
            (config.max_message_size, config.max_frame_size),
            (Some(16 << 20), Some(16 << 20))
        );
    }

    #[tokio::test]
    async fn events_since_reads_the_ring_with_the_option_bounds() {
        let (s, shared, _rx) = detached(&WsOptions::new().ring(3, 1 << 20));
        for n in 0..5 {
            received(&shared, &n.to_string());
        }
        let all = s.events_since(0);
        assert_eq!((all.events.len(), all.dropped), (3, 2));
        assert_eq!(s.events_since(4).events[0].data, "4");
        assert_eq!(s.state(), WsState::Open);
    }

    #[tokio::test]
    async fn record_at_keeps_the_given_time() {
        let (s, shared, _rx) = detached(&WsOptions::new());
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(7);
        shared.record_at(
            at,
            WsDirection::Info,
            WsEventKind::Connecting,
            "ws://x/".to_owned(),
            0,
        );
        let events: Vec<WsEvent> = s.events_since(0).events;
        assert_eq!((events[0].at, events[0].seq), (at, 0));
    }

    #[tokio::test]
    async fn changed_wakes_on_an_event_and_returns_at_once_once_closed() {
        let (s, shared, _rx) = detached(&WsOptions::new());
        let waiter = async {
            s.changed().await;
            s.events_since(0).events.len()
        };
        let (n, _) = tokio::join!(waiter, async {
            tokio::task::yield_now().await;
            received(&shared, "a")
        });
        assert_eq!(n, 1);
        shared.set_state(WsState::Closed);
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(1), s.changed())
                .await
                .expect("returns at once once closed");
        }
    }

    #[tokio::test]
    async fn send_hands_the_message_to_the_task_and_returns_its_reply() {
        let (s, _shared, mut rx) = detached(&WsOptions::new());
        let task = tokio::spawn(async move {
            match rx.recv().await {
                Some(Command::Send { outgoing, reply }) => {
                    let _ = reply.send(Ok(7));
                    outgoing.data().to_owned()
                }
                _ => panic!("expected a send"),
            }
        });
        assert_eq!(s.send(outgoing("hi")).await, Ok(7));
        assert_eq!(task.await.expect("task"), "hi");
    }

    #[tokio::test]
    async fn without_a_task_send_is_closed_and_close_returns_at_once() {
        let (s, _shared, rx) = detached(&WsOptions::new());
        drop(rx);
        assert_eq!(s.send(outgoing("hi")).await, Err(WsError::Closed));
        tokio::time::timeout(Duration::from_secs(1), s.close())
            .await
            .expect("close returns at once");
    }

    #[tokio::test]
    async fn close_waits_for_the_task_to_report_closed() {
        let (s, shared, mut rx) = detached(&WsOptions::new());
        tokio::spawn(async move {
            if let Some(Command::Close) = rx.recv().await {
                tokio::task::yield_now().await;
                shared.set_state(WsState::Closed);
            }
        });
        tokio::time::timeout(Duration::from_secs(1), s.close())
            .await
            .expect("closed");
        assert_eq!(s.state(), WsState::Closed);
    }
}
