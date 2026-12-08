//! Events of an MCP session and the bounded, masking log that keeps them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use tokio::sync::watch;

use crate::session_log::Redactor;
use crate::ws::event::{DISPLAY_CAP, EVENT_OVERHEAD};

/// Which side an event belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpDirection {
    /// A message the client sent.
    Outgoing,
    /// A message the server sent.
    Incoming,
    /// A lifecycle note, not a message.
    Info,
}

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpEventKind {
    /// The connection started; `data` is the shown URL.
    Connecting,
    /// Initialize finished; `data` is the server's name and version.
    Connected,
    /// A JSON-RPC message was sent.
    Sent {
        /// The request or notification method; `None` for a response.
        method: Option<String>,
    },
    /// A response arrived, or a request from the server.
    Received {
        /// The server request's method; `None` for a response.
        method: Option<String>,
    },
    /// The server sent a notification.
    Notification {
        /// The notification's method.
        method: String,
    },
    /// A server request was answered with "method not found".
    Refused {
        /// The refused request's method.
        method: String,
    },
    /// A stdout line that is not an MCP message; `data` is the line.
    Stdout,
    /// A line the server wrote to stderr; `data` is the line, masked and cut.
    Stderr,
    /// Something failed; `data` says what.
    Error,
    /// The session ended.
    Closed,
}

/// One entry of the session log. `data` is masked and cut for display; `size` is the wire size.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpEvent {
    /// Position in the session, counting from 0.
    pub seq: u64,
    /// When it happened.
    pub at: SystemTime,
    /// Which side it belongs to.
    pub direction: McpDirection,
    /// What happened.
    pub kind: McpEventKind,
    /// The message or note as text, masked and cut to the display cap.
    pub data: String,
    /// The message's size on the wire in bytes.
    pub size: u64,
    /// Whether `data` was cut.
    pub truncated: bool,
}

/// Events read from the log, with the count of evicted ones the reader missed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpBatch {
    /// The retained events at or after the requested seq.
    pub events: Vec<McpEvent>,
    /// How many events at or after the requested seq were evicted.
    pub dropped: u64,
}

// Both types are non-exhaustive, so other crates build them through these.
impl McpEvent {
    /// An event with every field given.
    #[must_use]
    pub fn new(
        seq: u64,
        at: SystemTime,
        direction: McpDirection,
        kind: McpEventKind,
        data: String,
        size: u64,
        truncated: bool,
    ) -> McpEvent {
        McpEvent {
            seq,
            at,
            direction,
            kind,
            data,
            size,
            truncated,
        }
    }
}

impl McpBatch {
    /// A batch of `events` with `dropped` evicted ones before them.
    #[must_use]
    pub fn new(events: Vec<McpEvent>, dropped: u64) -> McpBatch {
        McpBatch { events, dropped }
    }
}

/// The retained events and their bookkeeping, behind the log's lock.
struct Ring {
    events: VecDeque<McpEvent>,
    bytes: usize,
    next_seq: u64,
    /// Set by the `Closed` event, after which the ring takes nothing more.
    closed: bool,
}

/// A bounded log of masked events, shared between the session task and its handles.
pub(crate) struct McpLog {
    ring: Mutex<Ring>,
    max_events: usize,
    max_bytes: usize,
    /// Every sensitive value learned so far, in the order learned.
    hidden: Mutex<Vec<String>>,
    /// The mask built from `hidden`, swapped whole so masking never holds a lock.
    mask: Mutex<Arc<Redactor>>,
    /// The next seq and whether the log is closed, published after every append for waiters.
    tick: watch::Sender<(u64, bool)>,
}

/// The bytes an event holds against the byte bound.
fn event_bytes(event: &McpEvent) -> usize {
    event.data.len() + EVENT_OVERHEAD
}

impl McpLog {
    /// An empty log keeping at most `max_events` events and `max_bytes` bytes of them.
    pub(crate) fn new(max_events: usize, max_bytes: usize) -> McpLog {
        McpLog {
            ring: Mutex::new(Ring {
                events: VecDeque::new(),
                bytes: 0,
                next_seq: 0,
                closed: false,
            }),
            max_events,
            max_bytes,
            hidden: Mutex::new(Vec::new()),
            mask: Mutex::new(Arc::new(Redactor::none())),
            tick: watch::Sender::new((0, false)),
        }
    }

    /// A receiver of the log's `(next seq, closed)` state.
    pub(crate) fn subscribe(&self) -> watch::Receiver<(u64, bool)> {
        self.tick.subscribe()
    }

    /// Adds `values` (empties skipped, duplicates ignored) to what every later event is masked with.
    pub(crate) fn learn(&self, values: &[String]) {
        let mut hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        let before = hidden.len();
        for value in values {
            if !value.is_empty() && !hidden.contains(value) {
                hidden.push(value.clone());
            }
        }
        if hidden.len() != before {
            let mask = Arc::new(Redactor::new(&hidden));
            *self.mask.lock().unwrap_or_else(PoisonError::into_inner) = mask;
        }
    }

    /// The mask in force now.
    pub(crate) fn mask(&self) -> Arc<Redactor> {
        Arc::clone(&self.mask.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Masks `data`, cuts it to `DISPLAY_CAP` on a char boundary, stamps it now and appends it,
    /// evicting the oldest while over either bound but always keeping the newest. Returns the
    /// seq, or `None` once a `Closed` event is in.
    pub(crate) fn record(
        &self,
        direction: McpDirection,
        kind: McpEventKind,
        data: String,
        size: u64,
    ) -> Option<u64> {
        // Mask before the cut and with no lock held, so a secret on the cut is never half
        // shown and a huge message never blocks readers.
        let mut data = self.mask().redact(&data);
        let truncated = data.len() > DISPLAY_CAP;
        if truncated {
            data.truncate(data.floor_char_boundary(DISPLAY_CAP));
            // truncate keeps the allocation, so a cut 16 MiB message would pin all of it.
            data.shrink_to_fit();
        }
        let mut ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        if ring.closed {
            return None;
        }
        ring.closed = kind == McpEventKind::Closed;
        let seq = ring.next_seq;
        ring.next_seq += 1;
        let event = McpEvent {
            seq,
            at: SystemTime::now(),
            direction,
            kind,
            data,
            size,
            truncated,
        };
        ring.bytes += event_bytes(&event);
        ring.events.push_back(event);
        while ring.events.len() > 1
            && (ring.events.len() > self.max_events || ring.bytes > self.max_bytes)
        {
            if let Some(old) = ring.events.pop_front() {
                ring.bytes -= event_bytes(&old);
            }
        }
        // Published under the ring lock so a waiter never sees state ahead of the ring.
        self.tick.send_replace((ring.next_seq, ring.closed));
        Some(seq)
    }

    /// Events with seq at least `seq`; `dropped` counts the evicted ones at or after `seq`.
    pub(crate) fn since(&self, seq: u64) -> McpBatch {
        let ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        // Retained events are contiguous, so the oldest one's seq is `next_seq - len`.
        let oldest = ring.next_seq - ring.events.len() as u64;
        let skip = seq.saturating_sub(oldest) as usize;
        McpBatch {
            events: ring.events.iter().skip(skip).cloned().collect(),
            dropped: oldest.saturating_sub(seq),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::event::{DISPLAY_CAP, EVENT_OVERHEAD};

    fn received() -> McpEventKind {
        McpEventKind::Received { method: None }
    }

    #[test]
    fn a_learned_value_is_masked_and_the_wire_size_kept() {
        let log = McpLog::new(10, 1 << 20);
        log.learn(&["s3cr3t-t0ken-value".to_owned(), String::new()]);
        log.record(
            McpDirection::Incoming,
            received(),
            "a s3cr3t-t0ken-value b".to_owned(),
            22,
        );
        let e = &log.since(0).events[0];
        assert_eq!(
            (e.data.as_str(), e.size, e.truncated),
            ("a [redacted] b", 22, false)
        );
    }

    #[test]
    fn the_ring_keeps_the_newest_within_the_event_bound() {
        let log = McpLog::new(3, 1 << 20);
        for n in 0..5 {
            log.record(McpDirection::Info, McpEventKind::Error, format!("e{n}"), 2);
        }
        let batch = log.since(0);
        let seqs: Vec<u64> = batch.events.iter().map(|e| e.seq).collect();
        assert_eq!((seqs, batch.dropped), (vec![2, 3, 4], 2));
    }

    #[test]
    fn the_ring_keeps_the_newest_within_the_byte_bound() {
        let log = McpLog::new(100, 2 * (EVENT_OVERHEAD + 10));
        for _ in 0..3 {
            log.record(
                McpDirection::Info,
                McpEventKind::Error,
                "0123456789".to_owned(),
                10,
            );
        }
        assert_eq!(log.since(0).events.len(), 2);
    }

    #[test]
    fn data_past_the_display_cap_is_cut_and_marked() {
        let log = McpLog::new(10, 64 << 20);
        let big = "é".repeat(DISPLAY_CAP);
        log.record(
            McpDirection::Incoming,
            received(),
            big.clone(),
            big.len() as u64,
        );
        let e = &log.since(0).events[0];
        assert!(e.truncated);
        assert!(e.data.len() <= DISPLAY_CAP);
        assert_eq!(e.size, big.len() as u64);
    }

    #[test]
    fn nothing_is_recorded_after_closed() {
        let log = McpLog::new(10, 1 << 20);
        assert_eq!(
            log.record(McpDirection::Info, McpEventKind::Closed, String::new(), 0),
            Some(0)
        );
        assert_eq!(
            log.record(
                McpDirection::Info,
                McpEventKind::Error,
                "late".to_owned(),
                4
            ),
            None
        );
        assert_eq!(log.since(0).events.len(), 1);
    }
}
