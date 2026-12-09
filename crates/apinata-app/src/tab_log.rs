//! A tab's bounded copy of one session's events, shared by the gRPC and MCP tabs.

use std::collections::VecDeque;

use crate::ws_log::{LOG_BYTES, LOG_EVENTS};

/// An event a [`TabLog`] keeps, read from the core in batches of [`TabEvent::Batch`].
pub trait TabEvent: Clone {
    /// What one read of the session returns.
    type Batch;
    /// The event's place in its session, counting from 0.
    fn seq(&self) -> u64;
    /// Bytes of the event's data, counted against the byte cap.
    fn data_len(&self) -> usize;
    /// The batch's events and the count the session's ring dropped before them.
    fn split(batch: &Self::Batch) -> (&[Self], u64);
}

/// The newest events of the tab's current session.
#[derive(Debug)]
pub struct TabLog<E> {
    rows: VecDeque<E>,
    bytes: usize,
    next_seq: u64,
    dropped: u64,
    appended: u64,
    evicted: u64,
    max_events: usize,
    max_bytes: usize,
}

impl<E: TabEvent> Default for TabLog<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: TabEvent> TabLog<E> {
    /// A log with the same caps as the WebSocket log.
    pub fn new() -> Self {
        Self::with_caps(LOG_EVENTS, LOG_BYTES)
    }

    /// A log that keeps at most `max_events` events and `max_bytes` bytes of their data.
    pub fn with_caps(max_events: usize, max_bytes: usize) -> Self {
        TabLog {
            rows: VecDeque::new(),
            bytes: 0,
            next_seq: 0,
            dropped: 0,
            appended: 0,
            evicted: 0,
            max_events,
            max_bytes,
        }
    }

    /// The seq to read the session's events from next.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Appends the batch's events not yet held, then evicts the oldest past the caps.
    pub fn absorb(&mut self, batch: &E::Batch) {
        let (events, dropped) = E::split(batch);
        self.dropped += dropped;
        // A batch may repeat events an earlier read already returned; only newer seqs count.
        for event in events {
            if event.seq() < self.next_seq {
                continue;
            }
            self.next_seq = event.seq() + 1;
            self.bytes += event.data_len();
            self.rows.push_back(event.clone());
            self.appended += 1;
        }
        // The newest event stays even when it alone is over the byte cap.
        while self.rows.len() > self.max_events
            || (self.bytes > self.max_bytes && self.rows.len() > 1)
        {
            let Some(old) = self.rows.pop_front() else {
                break;
            };
            self.bytes -= old.data_len();
            self.dropped += 1;
            self.evicted += 1;
        }
    }

    /// Empties the log to read a new session from seq 0.
    pub fn restart(&mut self) {
        self.clear();
        self.next_seq = 0;
    }

    /// Empties the shown rows and the dropped count; the read cursor stays so old events do not
    /// return.
    pub fn clear(&mut self) {
        self.evicted += self.rows.len() as u64;
        self.rows.clear();
        self.bytes = 0;
        self.dropped = 0;
    }

    /// Every kept event, oldest first.
    pub fn events(&self) -> impl ExactSizeIterator<Item = &E> {
        self.rows.iter()
    }

    /// The kept event at row `ix`, oldest first.
    pub fn get(&self, ix: usize) -> Option<&E> {
        self.rows.get(ix)
    }

    /// Events lost to the session's ring or to this log's caps.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Events ever appended; with [`TabLog::evicted`] it numbers rows across evictions.
    pub fn appended(&self) -> u64 {
        self.appended
    }

    /// Events ever removed from the front, by the caps, Clear or a new session.
    pub fn evicted(&self) -> u64 {
        self.evicted
    }
}
