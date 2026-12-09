//! When collecting a WebSocket session's events stops, and why it stopped.

use std::collections::BTreeSet;
use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

use crate::ws::event::{ClosedBy, WsBatch, WsEventKind, WsState};
use crate::ws::session::WsSession;

/// The stops that end a collection; the first one reached wins. With none set,
/// collection runs until the session closes or the caller cancels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WsStops {
    /// Stop after this many received messages or events.
    pub count: Option<usize>,
    /// Stop after this long without a received message or event, held while a Socket.IO
    /// ack is pending. Pair it with `max`: an `Ack` row the event log drops never releases
    /// the hold, so idle alone would then wait until the session closes.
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

    /// Stop after `gap` without a received message; pair it with [`WsStops::max()`], as the
    /// `idle` field says.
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

impl WsSession {
    /// Hands `sink` every batch from seq 0 on until a stop, `cancel` resolving, or a `Closed`
    /// event (`WsEnd::Closed` with its code, reason and side). On any other end it closes the
    /// session politely, then hands `sink` only the remaining `Closed`, `Error`, `AckTimedOut` and
    /// `AckUnanswered` events.
    pub async fn collect(
        &self,
        stops: WsStops,
        mut sink: impl FnMut(&WsBatch),
        cancel: impl Future<Output = ()>,
    ) -> WsEnd {
        tokio::pin!(cancel);
        let started = Instant::now();
        let mut last = started;
        let (mut next, mut received) = (0u64, 0usize);
        // Acks asked for and not yet answered or timed out; while any is pending, idle waits.
        let mut pending = BTreeSet::new();
        // Subscribed before the first drain, so every record after it wakes this loop.
        let mut changes = self.subscribe();
        let max_at = stops.max.map(|d| started + d);
        let end = loop {
            if stops.count == Some(0) {
                break WsEnd::Count;
            }
            // Read the clock before draining: anything recorded before a deadline passed is in
            // this batch, so the sink gets it before the deadline ends the collection.
            let now = Instant::now();
            // Read the state before the events: a task records Closed before it marks the state,
            // so a Closed state with no Closed event in this batch means the task died.
            let gone = self.state() == WsState::Closed;
            let mut batch = self.events_since(next);
            // `dropped` counts evictions at or after `next`, so step past them too.
            next = batch
                .events
                .last()
                .map_or(next + batch.dropped, |e| e.seq + 1);
            let mut stop = None;
            let mut fresh = false;
            for (i, e) in batch.events.iter().enumerate() {
                match &e.kind {
                    WsEventKind::Received { .. } | WsEventKind::Event { .. } => {
                        received += 1;
                        fresh = true;
                        if stops.count.is_some_and(|n| received >= n) {
                            stop = Some((i, WsEnd::Count));
                            break;
                        }
                    }
                    WsEventKind::Closed { code, reason, by } => {
                        let end = WsEnd::Closed {
                            code: *code,
                            reason: reason.clone(),
                            by: *by,
                        };
                        stop = Some((i, end));
                        break;
                    }
                    WsEventKind::Emitted {
                        ack_id: Some(id), ..
                    } => {
                        pending.insert(*id);
                    }
                    // An ack outcome restarts the idle clock but is not a received message.
                    WsEventKind::Ack { id, .. } | WsEventKind::AckTimedOut { id, .. } => {
                        fresh |= pending.remove(id);
                    }
                    _ => {}
                }
            }
            if let Some((i, _)) = &stop {
                batch.events.truncate(i + 1);
                next = batch.events[*i].seq + 1;
            }
            if !batch.events.is_empty() || batch.dropped > 0 {
                sink(&batch);
            }
            if fresh {
                last = Instant::now();
            }
            if let Some((_, end)) = stop {
                break end;
            }
            if gone {
                break WsEnd::Closed {
                    code: None,
                    reason: String::new(),
                    by: ClosedBy::Dropped,
                };
            }
            // Max time wins a tie with idle; idle cannot pass while messages keep arriving.
            if max_at.is_some_and(|at| now >= at) {
                break WsEnd::MaxTime;
            }
            if !fresh && pending.is_empty() && stops.idle.is_some_and(|d| now >= last + d) {
                break WsEnd::Idle;
            }
            let due = stops
                .idle
                .filter(|_| pending.is_empty())
                .map(|d| last + d)
                .into_iter()
                .chain(max_at)
                .min();
            let wait = async {
                match due {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            // Cancel first, then the deadline, so a flood of changes cannot starve either. A
            // deadline only wakes the loop: the next pass drains before deciding to stop.
            tokio::select! {
                biased;
                () = &mut cancel => break WsEnd::Cancelled,
                () = wait => {}
                _ = changes.changed() => {}
            }
        };
        if !matches!(end, WsEnd::Closed { .. }) {
            self.close().await;
            // Only why the session ended matters now, plus any ack outcome, ending at its Closed
            // event.
            let mut tail = self.events_since(next);
            tail.events.retain(|e| {
                matches!(
                    e.kind,
                    WsEventKind::Closed { .. }
                        | WsEventKind::Error
                        | WsEventKind::AckTimedOut { .. }
                        | WsEventKind::AckUnanswered { .. }
                )
            });
            if let Some(i) = tail
                .events
                .iter()
                .position(|e| matches!(e.kind, WsEventKind::Closed { .. }))
            {
                tail.events.truncate(i + 1);
            }
            tail.dropped = 0;
            if !tail.events.is_empty() {
                sink(&tail);
            }
        }
        end
    }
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
