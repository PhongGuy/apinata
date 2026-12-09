//! The event list of a session tool's result, kept under a byte cap.

use serde::Serialize;

/// Event docs kept while their serialized array stays within a cap; the rest are counted.
pub(crate) struct Capped<T> {
    pub(crate) events: Vec<T>,
    /// The serialized size of `events`: the opening bracket, then each doc with the comma or
    /// closing bracket after it.
    bytes: usize,
    /// Docs not kept, plus whatever the caller adds for events it never saw.
    pub(crate) dropped: u64,
    cap: usize,
}

impl<T: Serialize> Capped<T> {
    /// An empty list whose serialized array may take at most `cap` bytes.
    pub(crate) fn new(cap: usize) -> Capped<T> {
        Capped {
            events: Vec::new(),
            bytes: 1,
            dropped: 0,
            cap,
        }
    }

    /// Keeps `doc` when the array with it stays within the cap, else counts it as dropped.
    pub(crate) fn keep(&mut self, doc: T) {
        let len = serde_json::to_vec(&doc).map_or(usize::MAX, |v| v.len());
        match self.bytes.checked_add(len + 1) {
            Some(total) if total <= self.cap => {
                self.bytes = total;
                self.events.push(doc);
            }
            _ => self.dropped += 1,
        }
    }
}
