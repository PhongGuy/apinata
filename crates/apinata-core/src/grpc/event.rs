//! Events of a gRPC call and the bounded log that keeps them.

use std::collections::VecDeque;
use std::time::SystemTime;

use crate::resolve::Warning;
use crate::ws::event::{DISPLAY_CAP, EVENT_OVERHEAD, warnings_bytes};

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GrpcEventKind {
    /// The call started; `data` holds the shown URL and the method.
    Connecting,
    /// The server's response headers arrived.
    Headers {
        /// The response metadata.
        metadata: Vec<(String, String)>,
    },
    /// A message was sent; `data` holds its JSON.
    Sent {
        /// The message's position in the call, counting from 0.
        index: u64,
        /// The hidden characters the message held that the call had not reported yet.
        warnings: Vec<Warning>,
    },
    /// A message arrived; `data` holds its JSON.
    Received,
    /// The call ended with a status; `data` holds `NAME` or `NAME: message`.
    Trailers {
        /// The gRPC status code.
        status: i32,
        /// The status message.
        message: String,
        /// The trailing metadata.
        metadata: Vec<(String, String)>,
    },
    /// Something failed; `data` says what.
    Error,
}

/// One entry of the call log. `data` is cut for display; `size` is the wire size.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrpcEvent {
    /// Position in the call, counting from 0.
    pub seq: u64,
    /// When it happened.
    pub at: SystemTime,
    /// What happened.
    pub kind: GrpcEventKind,
    /// The payload as text, cut to the display cap.
    pub data: String,
    /// The payload's size on the wire in bytes.
    pub size: u64,
    /// Whether `data` was cut.
    pub truncated: bool,
}

/// Events read from a log, with the count of evicted ones the reader missed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrpcBatch {
    /// The retained events at or after the requested seq.
    pub events: Vec<GrpcEvent>,
    /// How many events at or after the requested seq were evicted.
    pub dropped: u64,
}

// Both types are non-exhaustive, so other crates build them through these.
impl GrpcEvent {
    /// An event with every field given.
    #[must_use]
    pub fn new(
        seq: u64,
        at: SystemTime,
        kind: GrpcEventKind,
        data: String,
        size: u64,
        truncated: bool,
    ) -> GrpcEvent {
        GrpcEvent {
            seq,
            at,
            kind,
            data,
            size,
            truncated,
        }
    }
}

impl GrpcBatch {
    /// A batch of `events` with `dropped` evicted ones before them.
    #[must_use]
    pub fn new(events: Vec<GrpcEvent>, dropped: u64) -> GrpcBatch {
        GrpcBatch { events, dropped }
    }
}

/// The canonical name of a gRPC status code: `OK` for 0 through `UNAUTHENTICATED` for 16,
/// and `UNKNOWN` for any code outside that range.
#[must_use]
pub fn grpc_status_name(code: i32) -> &'static str {
    match code {
        0 => "OK",
        1 => "CANCELLED",
        3 => "INVALID_ARGUMENT",
        4 => "DEADLINE_EXCEEDED",
        5 => "NOT_FOUND",
        6 => "ALREADY_EXISTS",
        7 => "PERMISSION_DENIED",
        8 => "RESOURCE_EXHAUSTED",
        9 => "FAILED_PRECONDITION",
        10 => "ABORTED",
        11 => "OUT_OF_RANGE",
        12 => "UNIMPLEMENTED",
        13 => "INTERNAL",
        14 => "UNAVAILABLE",
        15 => "DATA_LOSS",
        16 => "UNAUTHENTICATED",
        _ => "UNKNOWN",
    }
}

/// Retains the newest events of a call within an event-count and a byte bound.
pub(crate) struct GrpcLog {
    events: VecDeque<GrpcEvent>,
    bytes: usize,
    next_seq: u64,
    max_events: usize,
    max_bytes: usize,
    /// Set by the call's terminal event, after which the log takes nothing more.
    ended: bool,
}

/// The bytes an event holds against the log's byte bound.
fn event_bytes(event: &GrpcEvent) -> usize {
    let metadata: &[(String, String)] = match &event.kind {
        GrpcEventKind::Headers { metadata } | GrpcEventKind::Trailers { metadata, .. } => metadata,
        _ => &[],
    };
    let metadata: usize = metadata.iter().map(|(n, v)| n.len() + v.len()).sum();
    let message = match &event.kind {
        GrpcEventKind::Trailers { message, .. } => message.len(),
        GrpcEventKind::Sent { warnings, .. } => warnings_bytes(warnings),
        _ => 0,
    };
    event.data.len() + EVENT_OVERHEAD + metadata + message
}

impl GrpcLog {
    pub(crate) fn new(max_events: usize, max_bytes: usize) -> GrpcLog {
        GrpcLog {
            events: VecDeque::new(),
            bytes: 0,
            next_seq: 0,
            max_events,
            max_bytes,
            ended: false,
        }
    }

    /// Cuts `data` to `DISPLAY_CAP` on a char boundary (setting `truncated`), assigns the next
    /// seq, appends, then evicts the oldest while over either bound, always keeping the newest.
    /// A push with `last` set latches the log: every later push is dropped and returns `None`.
    pub(crate) fn push(
        &mut self,
        at: SystemTime,
        kind: GrpcEventKind,
        mut data: String,
        size: u64,
        last: bool,
    ) -> Option<u64> {
        if self.ended {
            return None;
        }
        self.ended = last;
        let truncated = data.len() > DISPLAY_CAP;
        if truncated {
            data.truncate(data.floor_char_boundary(DISPLAY_CAP));
            // truncate keeps the allocation, so a cut large message would pin all of it.
            data.shrink_to_fit();
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        let event = GrpcEvent {
            seq,
            at,
            kind,
            data,
            size,
            truncated,
        };
        self.bytes += event_bytes(&event);
        self.events.push_back(event);
        while self.events.len() > 1
            && (self.events.len() > self.max_events || self.bytes > self.max_bytes)
        {
            if let Some(old) = self.events.pop_front() {
                self.bytes -= event_bytes(&old);
            }
        }
        Some(seq)
    }

    /// Events with seq at least `seq`; `dropped` counts the evicted ones at or after `seq`.
    pub(crate) fn since(&self, seq: u64) -> GrpcBatch {
        // Retained events are contiguous, so the oldest one's seq is `next_seq - len`.
        let oldest = self.next_seq - self.events.len() as u64;
        let skip = seq.saturating_sub(oldest) as usize;
        GrpcBatch {
            events: self.events.iter().skip(skip).cloned().collect(),
            dropped: oldest.saturating_sub(seq),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::event::{DISPLAY_CAP, EVENT_OVERHEAD};

    fn push(log: &mut GrpcLog, kind: GrpcEventKind, data: &str, last: bool) -> Option<u64> {
        log.push(
            SystemTime::now(),
            kind,
            data.to_owned(),
            data.len() as u64,
            last,
        )
    }

    #[test]
    fn events_take_consecutive_seqs_and_read_back_from_a_seq() {
        let mut log = GrpcLog::new(10, 1 << 20);
        assert_eq!(
            push(&mut log, GrpcEventKind::Connecting, "u", false),
            Some(0)
        );
        assert_eq!(
            push(
                &mut log,
                GrpcEventKind::Sent {
                    index: 0,
                    warnings: Vec::new()
                },
                "{}",
                false
            ),
            Some(1)
        );
        assert_eq!(
            push(&mut log, GrpcEventKind::Received, "{}", false),
            Some(2)
        );
        let batch = log.since(1);
        let seqs: Vec<u64> = batch.events.iter().map(|e| e.seq).collect();
        assert_eq!((seqs, batch.dropped), (vec![1, 2], 0));
    }

    #[test]
    fn the_oldest_events_are_evicted_past_the_count_bound() {
        let mut log = GrpcLog::new(2, 1 << 20);
        for _ in 0..3 {
            push(&mut log, GrpcEventKind::Received, "{}", false);
        }
        let batch = log.since(0);
        let seqs: Vec<u64> = batch.events.iter().map(|e| e.seq).collect();
        assert_eq!((seqs, batch.dropped), (vec![1, 2], 1));
    }

    #[test]
    fn metadata_weighs_against_the_byte_bound() {
        let mut log = GrpcLog::new(100, 2 * EVENT_OVERHEAD + 10);
        let metadata = vec![("x-big".to_owned(), "v".repeat(20))];
        push(&mut log, GrpcEventKind::Headers { metadata }, "", false);
        push(&mut log, GrpcEventKind::Received, "y", false);
        let seqs: Vec<u64> = log.since(0).events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [1]);
    }

    #[test]
    fn a_status_message_weighs_against_the_byte_bound() {
        let mut log = GrpcLog::new(100, 2 * EVENT_OVERHEAD + 10);
        push(&mut log, GrpcEventKind::Received, "y", false);
        let end = GrpcEventKind::Trailers {
            status: 13,
            message: "m".repeat(20),
            metadata: Vec::new(),
        };
        push(&mut log, end, "", true);
        let seqs: Vec<u64> = log.since(0).events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [1]);
    }

    #[test]
    fn the_newest_event_is_kept_even_when_it_alone_is_over_the_bound() {
        let mut log = GrpcLog::new(10, 1);
        push(&mut log, GrpcEventKind::Received, "a long reply", false);
        assert_eq!(log.since(0).events.len(), 1);
    }

    #[test]
    fn nothing_is_kept_after_the_last_event() {
        let mut log = GrpcLog::new(10, 1 << 20);
        let end = GrpcEventKind::Trailers {
            status: 0,
            message: String::new(),
            metadata: Vec::new(),
        };
        assert_eq!(push(&mut log, end, "OK", true), Some(0));
        assert_eq!(push(&mut log, GrpcEventKind::Received, "{}", false), None);
        assert_eq!(log.since(0).events.len(), 1);
    }

    #[test]
    fn data_past_the_display_cap_is_cut_on_a_char_boundary() {
        let mut log = GrpcLog::new(10, 64 << 20);
        let data = format!("a{}", "é".repeat(DISPLAY_CAP / 2));
        log.push(SystemTime::now(), GrpcEventKind::Received, data, 7, false);
        let event = &log.since(0).events[0];
        assert!(event.truncated);
        assert!(event.data.len() <= DISPLAY_CAP);
        assert_eq!(event.size, 7);
    }

    #[test]
    fn status_names_follow_the_grpc_codes() {
        let names: Vec<&str> = [0, 1, 2, 4, 5, 10, 14, 16, 17, -1]
            .map(grpc_status_name)
            .to_vec();
        assert_eq!(
            names,
            [
                "OK",
                "CANCELLED",
                "UNKNOWN",
                "DEADLINE_EXCEEDED",
                "NOT_FOUND",
                "ABORTED",
                "UNAVAILABLE",
                "UNAUTHENTICATED",
                "UNKNOWN",
                "UNKNOWN"
            ]
        );
    }
}
