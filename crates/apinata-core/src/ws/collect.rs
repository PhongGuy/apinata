//! When collecting a WebSocket session's events stops, and why it stopped.

use std::time::Duration;

use crate::ws::event::ClosedBy;

/// The stops that end a collection; the first one reached wins. With none set,
/// collection runs until the session closes or the caller cancels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WsStops {
    /// Stop after this many received messages.
    pub count: Option<usize>,
    /// Stop after this long without a received message.
    pub idle: Option<Duration>,
    /// Stop after this long in total.
    pub max: Option<Duration>,
}

impl WsStops {
    /// No stop: collection runs until a close or the cancel.
    pub fn new() -> WsStops {
        WsStops::default()
    }

    /// Stop after the `n`-th received message.
    pub fn count(mut self, n: usize) -> WsStops {
        self.count = Some(n);
        self
    }

    /// Stop after `gap` without a received message.
    pub fn idle(mut self, gap: Duration) -> WsStops {
        self.idle = Some(gap);
        self
    }

    /// Stop once `total` has passed since collection began.
    pub fn max(mut self, total: Duration) -> WsStops {
        self.max = Some(total);
        self
    }
}

/// Why a collection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WsEnd {
    /// The count stop was reached.
    Count,
    /// The idle stop was reached.
    Idle,
    /// The total time limit was reached.
    MaxTime,
    /// The session closed, with the close frame's code and reason if one came.
    Closed {
        /// The close code, or `None` when no close frame carried one.
        code: Option<u16>,
        /// The close reason, empty when none was given.
        reason: String,
        /// Which side ended the session.
        by: ClosedBy,
    },
    /// The caller cancelled the collection.
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_start_empty_and_build_up() {
        assert_eq!(WsStops::new(), WsStops::default());
        assert_eq!(
            (
                WsStops::new().count,
                WsStops::new().idle,
                WsStops::new().max
            ),
            (None, None, None)
        );
        let s = WsStops::new()
            .count(3)
            .idle(Duration::from_secs(2))
            .max(Duration::from_secs(9));
        assert_eq!(
            (s.count, s.idle, s.max),
            (
                Some(3),
                Some(Duration::from_secs(2)),
                Some(Duration::from_secs(9))
            )
        );
    }
}
