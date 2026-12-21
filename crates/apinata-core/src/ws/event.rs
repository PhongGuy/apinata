//! Events of a WebSocket session and the bounded ring that keeps them.

use std::collections::VecDeque;
use std::fmt::Write;
use std::time::SystemTime;

use crate::resolve::Warning;
use crate::session_log::{REDACTED, Redactor};

/// Which side an event belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WsDirection {
    /// A message the client sent.
    Outgoing,
    /// A message the server sent.
    Incoming,
    /// A lifecycle note, not a message.
    Info,
}

/// Who ended the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClosedBy {
    /// The client closed it.
    Client,
    /// The server closed it.
    Server,
    /// The connection broke without a close handshake.
    Dropped,
}

/// The lifecycle state of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WsState {
    /// Messages can be sent.
    Open,
    /// A close was started and has not finished.
    Closing,
    /// The socket is gone.
    Closed,
}

/// Why a Socket.IO session ended, named as Socket.IO names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SioDisconnect {
    /// The server disconnected the namespace.
    ServerDisconnect,
    /// The client disconnected on purpose.
    ClientDisconnect,
    /// The transport closed.
    TransportClose,
    /// The transport failed.
    TransportError,
    /// The server stopped answering pings.
    PingTimeout,
    /// A packet could not be parsed.
    ParseError,
}

impl SioDisconnect {
    /// The reason as Socket.IO spells it, such as `io server disconnect`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            SioDisconnect::ServerDisconnect => "io server disconnect",
            SioDisconnect::ClientDisconnect => "io client disconnect",
            SioDisconnect::TransportClose => "transport close",
            SioDisconnect::TransportError => "transport error",
            SioDisconnect::PingTimeout => "ping timeout",
            SioDisconnect::ParseError => "parse error",
        }
    }

    /// True for the four reasons that are not a deliberate disconnect.
    #[must_use]
    pub fn is_error(self) -> bool {
        !matches!(
            self,
            SioDisconnect::ServerDisconnect | SioDisconnect::ClientDisconnect
        )
    }
}

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WsEventKind {
    /// The handshake started.
    Connecting,
    /// The handshake succeeded.
    Opened {
        /// The handshake's HTTP status.
        status: u16,
        /// The handshake reply's headers.
        headers: Vec<(String, String)>,
        /// The negotiated subprotocol, if any.
        protocol: Option<String>,
    },
    /// A message was sent.
    Sent {
        /// The saved message's title, if it came from one.
        title: Option<String>,
        /// The message's declared type, such as `text` or `json`.
        message_type: String,
        /// The hidden characters the message held that the session had not reported yet.
        warnings: Vec<Warning>,
    },
    /// A message arrived.
    Received {
        /// Whether the frame was binary.
        binary: bool,
    },
    /// The connection closed.
    Closed {
        /// The close code, if one was exchanged.
        code: Option<u16>,
        /// The close reason.
        reason: String,
        /// Who ended it.
        by: ClosedBy,
    },
    /// Something failed; `data` says what.
    Error,
    /// The Socket.IO namespace connected; `data` is the namespace.
    Connected {
        /// The session id the server assigned.
        sid: String,
    },
    /// The server refused the namespace connection.
    ConnectError {
        /// The refusal's message.
        message: String,
    },
    /// An event was emitted; `data` is its arguments as JSON.
    Emitted {
        /// The saved message's title, if it came from one.
        title: Option<String>,
        /// The event name.
        event: String,
        /// The id the server is asked to acknowledge with, if any.
        ack_id: Option<u64>,
        /// The hidden characters the event held that the session had not reported yet.
        warnings: Vec<Warning>,
    },
    /// An event arrived; `data` is its arguments as JSON.
    Event {
        /// The event name.
        event: String,
        /// The start of the arguments, masked and cut.
        args_preview: String,
        /// Whether the server asked for an acknowledgement.
        ack_requested: bool,
        /// How many binary attachments came with it.
        attachments: usize,
    },
    /// The server acknowledged an emitted event.
    Ack {
        /// The acknowledgement id.
        id: u64,
        /// The seq of the emitted event it answers.
        of_seq: u64,
    },
    /// No acknowledgement came in time.
    AckTimedOut {
        /// The acknowledgement id.
        id: u64,
        /// The seq of the emitted event it was for.
        of_seq: u64,
    },
    /// The session ended while an acknowledgement was still awaited.
    AckUnanswered {
        /// The acknowledgement id.
        id: u64,
        /// The seq of the emitted event it was for.
        of_seq: u64,
    },
    /// The Socket.IO session ended.
    Disconnected {
        /// Why it ended.
        reason: SioDisconnect,
    },
}

/// One entry of the session log. `data` is cut for display; `size` is the wire size.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WsEvent {
    /// Position in the session, counting from 0.
    pub seq: u64,
    /// When it happened.
    pub at: SystemTime,
    /// Which side it belongs to.
    pub direction: WsDirection,
    /// What happened.
    pub kind: WsEventKind,
    /// The payload as text, cut to the display cap.
    pub data: String,
    /// The payload's size on the wire in bytes.
    pub size: u64,
    /// Whether `data` was cut.
    pub truncated: bool,
}

/// Events read from a ring, with the count of evicted ones the reader missed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WsBatch {
    /// The retained events at or after the requested seq.
    pub events: Vec<WsEvent>,
    /// How many events at or after the requested seq were evicted.
    pub dropped: u64,
}

// Both types are non-exhaustive, so other crates build them through these.
impl WsEvent {
    /// An event with every field given.
    #[must_use]
    pub fn new(
        seq: u64,
        at: SystemTime,
        direction: WsDirection,
        kind: WsEventKind,
        data: String,
        size: u64,
        truncated: bool,
    ) -> WsEvent {
        WsEvent {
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

impl WsBatch {
    /// A batch of `events` with `dropped` evicted ones before them.
    #[must_use]
    pub fn new(events: Vec<WsEvent>, dropped: u64) -> WsBatch {
        WsBatch { events, dropped }
    }
}

pub(crate) const DISPLAY_CAP: usize = 1 << 20;
pub(crate) const RING_EVENTS: usize = 10_000;
pub(crate) const RING_BYTES: usize = 32 << 20;
/// Counted per event beside its data and header bytes.
pub(crate) const EVENT_OVERHEAD: usize = 64;
/// Longest Socket.IO event name, sid and title kept.
pub(crate) const NAME_CAP: usize = 256;
/// Longest argument preview and connect-error message kept.
pub(crate) const PREVIEW_CAP: usize = 256;

/// `text` cut to at most `cap` bytes on a char boundary.
pub(crate) fn cut(text: &str, cap: usize) -> String {
    text[..text.floor_char_boundary(cap)].to_owned()
}

/// Retains the newest events within an event-count and a byte bound.
pub(crate) struct EventRing {
    events: VecDeque<WsEvent>,
    bytes: usize,
    next_seq: u64,
    dropped: u64,
    max_events: usize,
    max_bytes: usize,
    /// Set by the `Closed` event, after which the ring takes nothing more.
    closed: bool,
}

/// The bytes an event holds against the ring's byte bound.
fn event_bytes(event: &WsEvent) -> usize {
    let headers = match &event.kind {
        WsEventKind::Opened { headers, .. } => headers.iter().map(|(n, v)| n.len() + v.len()).sum(),
        WsEventKind::Connected { sid } => sid.len(),
        WsEventKind::ConnectError { message } => message.len(),
        WsEventKind::Sent { warnings, .. } => warnings_bytes(warnings),
        WsEventKind::Emitted {
            title,
            event,
            warnings,
            ..
        } => title.as_ref().map_or(0, String::len) + event.len() + warnings_bytes(warnings),
        WsEventKind::Event {
            event,
            args_preview,
            ..
        } => event.len() + args_preview.len(),
        _ => 0,
    };
    event.data.len() + EVENT_OVERHEAD + headers
}

/// The bytes a sent message's warnings hold, counted as shown.
pub(crate) fn warnings_bytes(warnings: &[Warning]) -> usize {
    warnings.iter().map(|w| w.to_string().len()).sum()
}

impl EventRing {
    pub(crate) fn new(max_events: usize, max_bytes: usize) -> EventRing {
        EventRing {
            events: VecDeque::new(),
            bytes: 0,
            next_seq: 0,
            dropped: 0,
            max_events,
            max_bytes,
            closed: false,
        }
    }

    /// Cuts `data` to `DISPLAY_CAP` on a char boundary (setting `truncated`), assigns the next
    /// seq, appends, then evicts the oldest while over either bound, always keeping the newest.
    /// Once a `Closed` event is in, every later push is dropped and returns `None`.
    pub(crate) fn push(
        &mut self,
        at: SystemTime,
        direction: WsDirection,
        kind: WsEventKind,
        mut data: String,
        size: u64,
    ) -> Option<u64> {
        if self.closed {
            return None;
        }
        self.closed = matches!(kind, WsEventKind::Closed { .. });
        let truncated = data.len() > DISPLAY_CAP;
        if truncated {
            data.truncate(data.floor_char_boundary(DISPLAY_CAP));
            // truncate keeps the allocation, so a cut 16 MiB message would pin all of it.
            data.shrink_to_fit();
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        let event = WsEvent {
            seq,
            at,
            direction,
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
                self.dropped += 1;
            }
        }
        Some(seq)
    }

    /// Events with seq at least `seq`; `dropped` counts the evicted ones at or after `seq`.
    pub(crate) fn since(&self, seq: u64) -> WsBatch {
        // Retained events are contiguous, so the oldest one's seq is `next_seq - len`.
        let oldest = self.next_seq - self.events.len() as u64;
        let skip = seq.saturating_sub(oldest) as usize;
        WsBatch {
            events: self.events.iter().skip(skip).cloned().collect(),
            dropped: oldest.saturating_sub(seq),
        }
    }

    /// Every eviction so far.
    #[cfg(test)]
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// Lowercase hex pairs joined by spaces, of at most `DISPLAY_CAP / 3 + 1` bytes, with every
/// value `mask` finds in the raw bytes shown as one `[redacted]` in place of its pairs.
pub(crate) fn hex_preview(bytes: &[u8], mask: &Redactor) -> String {
    let take = bytes.len().min(DISPLAY_CAP / 3 + 1);
    // Spans come from the whole payload, so a value the preview cuts short is still caught.
    let mut spans = mask.byte_spans(bytes).into_iter().peekable();
    let mut out = String::with_capacity(take * 3);
    let mut i = 0;
    while i < take {
        if !out.is_empty() {
            out.push(' ');
        }
        if let Some(span) = spans.next_if(|span| span.start == i) {
            out.push_str(REDACTED);
            i = span.end;
            continue;
        }
        let _ = write!(out, "{:02x}", bytes[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_fill_every_field() {
        let at = SystemTime::UNIX_EPOCH;
        let e = WsEvent::new(
            4,
            at,
            WsDirection::Incoming,
            WsEventKind::Received { binary: false },
            "x".into(),
            9,
            true,
        );
        assert_eq!(
            (e.seq, e.at, e.size, e.truncated, e.data.as_str()),
            (4, at, 9, true, "x")
        );
        let b = WsBatch::new(vec![e.clone()], 2);
        assert_eq!((b.events, b.dropped), (vec![e], 2));
    }

    fn push(ring: &mut EventRing, data: &str) -> Option<u64> {
        let kind = WsEventKind::Received { binary: false };
        let size = data.len() as u64;
        ring.push(
            SystemTime::UNIX_EPOCH,
            WsDirection::Incoming,
            kind,
            data.to_owned(),
            size,
        )
    }

    fn seqs(batch: &WsBatch) -> Vec<u64> {
        batch.events.iter().map(|e| e.seq).collect()
    }

    #[test]
    fn seqs_count_from_zero_and_since_returns_the_tail() {
        let mut ring = EventRing::new(10, 1 << 20);
        let pushed = (
            push(&mut ring, "a"),
            push(&mut ring, "b"),
            push(&mut ring, "c"),
        );
        assert_eq!(pushed, (Some(0), Some(1), Some(2)));
        assert_eq!(seqs(&ring.since(0)), vec![0, 1, 2]);
        assert_eq!(seqs(&ring.since(2)), vec![2]);
        assert_eq!(ring.since(3), WsBatch::default());
    }

    #[test]
    fn the_oldest_events_go_first_and_are_counted() {
        let mut ring = EventRing::new(3, 1 << 20);
        for d in ["a", "b", "c", "d", "e"] {
            push(&mut ring, d);
        }
        let all = ring.since(0);
        assert_eq!((seqs(&all), all.dropped), (vec![2, 3, 4], 2));
        assert_eq!(ring.since(1).dropped, 1);
        assert_eq!(ring.since(3).dropped, 0);
        assert_eq!(ring.dropped(), 2);
    }

    #[test]
    fn the_byte_bound_drops_too_but_keeps_the_newest() {
        let mut ring = EventRing::new(100, 2 * (EVENT_OVERHEAD + 10));
        for _ in 0..3 {
            push(&mut ring, "0123456789");
        }
        assert_eq!(seqs(&ring.since(0)), vec![1, 2]);
        let mut tiny = EventRing::new(100, 1);
        push(&mut tiny, "over the bound on its own");
        assert_eq!(seqs(&tiny.since(0)), vec![0]);
    }

    #[test]
    fn the_default_bounds_keep_ten_thousand_events() {
        let mut ring = EventRing::new(RING_EVENTS, RING_BYTES);
        for _ in 0..10_005 {
            push(&mut ring, "x");
        }
        let all = ring.since(0);
        assert_eq!(
            (all.events.len(), all.dropped, all.events[0].seq),
            (10_000, 5, 5)
        );
    }

    #[test]
    fn a_cut_event_gives_back_the_capacity_of_the_text_it_dropped() {
        let mut ring = EventRing::new(10, RING_BYTES);
        let kind = WsEventKind::Received { binary: false };
        let mut big = String::with_capacity(8 * DISPLAY_CAP);
        big.push_str(&"a".repeat(2 * DISPLAY_CAP));
        ring.push(SystemTime::UNIX_EPOCH, WsDirection::Incoming, kind, big, 1);
        // `since` hands out clones, which are tight, so read the stored event.
        let e = &ring.events[0];
        assert!(
            e.data.capacity() <= e.data.len() + 64,
            "{}",
            e.data.capacity()
        );
    }

    #[test]
    fn data_is_cut_for_display_on_a_char_boundary_and_size_stays_the_wire_size() {
        let mut ring = EventRing::new(10, RING_BYTES);
        let kind = WsEventKind::Received { binary: false };
        let long = "a".repeat(DISPLAY_CAP + 5);
        ring.push(
            SystemTime::UNIX_EPOCH,
            WsDirection::Incoming,
            kind,
            long,
            99,
        );
        let e = &ring.since(0).events[0];
        assert_eq!((e.data.len(), e.truncated, e.size), (DISPLAY_CAP, true, 99));
        let wide = format!("a{}", "é".repeat(DISPLAY_CAP / 2));
        push(&mut ring, &wide);
        let e = &ring.since(1).events[0];
        assert_eq!((e.data.len(), e.truncated), (DISPLAY_CAP - 1, true));
        push(&mut ring, "short");
        assert!(!ring.since(2).events[0].truncated);
    }

    #[test]
    fn binary_previews_as_spaced_hex_and_a_long_payload_comes_out_truncated() {
        let none = Redactor::none();
        assert_eq!(hex_preview(&[0xde, 0xad, 0x01], &none), "de ad 01");
        assert_eq!(hex_preview(&[], &none), "");
        let mut ring = EventRing::new(10, RING_BYTES);
        let payload = vec![0xab; DISPLAY_CAP];
        let kind = WsEventKind::Received { binary: true };
        let size = payload.len() as u64;
        ring.push(
            SystemTime::UNIX_EPOCH,
            WsDirection::Incoming,
            kind,
            hex_preview(&payload, &none),
            size,
        );
        let e = &ring.since(0).events[0];
        assert_eq!((e.truncated, e.size), (true, DISPLAY_CAP as u64));
        assert!(e.data.len() <= DISPLAY_CAP);
    }

    #[test]
    fn socketio_text_fields_count_against_the_byte_bound() {
        let at = SystemTime::UNIX_EPOCH;
        let bytes = |kind: WsEventKind, data: &str| {
            event_bytes(&WsEvent::new(
                0,
                at,
                WsDirection::Info,
                kind,
                data.to_owned(),
                0,
                false,
            ))
        };
        let event = WsEventKind::Event {
            event: "e".repeat(200),
            args_preview: "p".repeat(100),
            ack_requested: false,
            attachments: 0,
        };
        assert_eq!(bytes(event, &"d".repeat(10)), 10 + EVENT_OVERHEAD + 300);
        let emitted = WsEventKind::Emitted {
            title: Some("t".repeat(5)),
            event: "e".repeat(7),
            ack_id: None,
            warnings: Vec::new(),
        };
        assert_eq!(bytes(emitted, ""), EVENT_OVERHEAD + 12);
        let refused = WsEventKind::ConnectError {
            message: "m".repeat(9),
        };
        assert_eq!(bytes(refused, ""), EVENT_OVERHEAD + 9);
        let connected = WsEventKind::Connected { sid: "s".repeat(4) };
        assert_eq!(bytes(connected, "/chat"), 5 + EVENT_OVERHEAD + 4);
    }

    #[test]
    fn disconnect_reasons_read_as_socketio_names_and_split_by_outcome() {
        use SioDisconnect::*;
        let table = [
            (ServerDisconnect, "io server disconnect", false),
            (ClientDisconnect, "io client disconnect", false),
            (TransportClose, "transport close", true),
            (TransportError, "transport error", true),
            (PingTimeout, "ping timeout", true),
            (ParseError, "parse error", true),
        ];
        for (reason, text, error) in table {
            assert_eq!((reason.as_str(), reason.is_error()), (text, error));
        }
    }

    #[test]
    fn cut_keeps_a_char_boundary() {
        assert_eq!(cut("abc", 2), "ab");
        assert_eq!(cut(&"é".repeat(3), 3), "é");
        assert_eq!(cut("short", 256), "short");
    }
}
