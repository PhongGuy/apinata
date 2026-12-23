//! What lets a scenario end a connection: a body that stops partway, and the socket wrapper
//! that tells it when its bytes have left, resets the connection when asked and gives up on a
//! client that stops reading.

use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use http_body_util::Full;
use hyper::body::{Body, Bytes, Frame, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::Sleep;

/// How long a cut may wait for its bytes to be flushed before the connection is ended
/// anyway, so a client that never reads cannot hold it open.
pub(super) const CUT_WAIT: Duration = Duration::from_secs(5);

/// How long a write may go without the client taking a single byte before the connection is
/// ended. Longer than the head wait, since giving up here throws away an answer asked for.
pub(super) const WRITE_WAIT: Duration = Duration::from_secs(60);

/// One connection's fault state, shared by its socket wrapper and the bodies it sends.
#[derive(Default)]
pub(super) struct ConnFault {
    reset: AtomicBool,
    unread: AtomicBool,
    flush: Mutex<Flush>,
    cut_started: Notify,
}

#[derive(Default)]
struct Flush {
    done: bool,
    waiter: Option<Waker>,
}

impl ConnFault {
    pub fn new() -> Arc<Self> {
        Arc::new(ConnFault::default())
    }

    /// Makes the connection end with a reset, whenever and however its socket is dropped.
    pub fn arm_reset(&self) {
        self.reset.store(true, Ordering::Relaxed);
    }

    /// Whether the connection was ended because the client stopped reading its answer.
    pub fn unread(&self) -> bool {
        self.unread.load(Ordering::Relaxed)
    }

    fn flush(&self) -> std::sync::MutexGuard<'_, Flush> {
        self.flush.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Resolves [`CUT_WAIT`] after a body on this connection began a cut, and never before
    /// one does. The connection's task races it against serving: hyper stops polling a body
    /// while too much is unflushed, so the body cannot keep this deadline itself.
    pub async fn cut_overdue(&self) {
        self.cut_started.notified().await;
        tokio::time::sleep(CUT_WAIT).await;
    }

    /// Called by the socket wrapper once everything written so far has left hyper's buffer.
    pub fn flushed(&self) {
        let waiter = {
            let mut flush = self.flush();
            flush.done = true;
            flush.waiter.take()
        };
        if let Some(waiter) = waiter {
            waiter.wake();
        }
    }
}

/// The accepted socket, reporting each completed flush and resetting on drop when armed.
/// The drop hook also runs when the server stops, so a planned reset is never a clean close.
pub(super) struct FaultIo {
    stream: TcpStream,
    fault: Arc<ConnFault>,
    write_wait: Duration,
    /// The clock a stalled write runs against; kept between stalls and reset, not rebuilt.
    stall: Option<Pin<Box<Sleep>>>,
    stalled: bool,
}

impl FaultIo {
    pub fn new(stream: TcpStream, fault: Arc<ConnFault>, write_wait: Duration) -> Self {
        FaultIo {
            stream,
            fault,
            write_wait,
            stall: None,
            stalled: false,
        }
    }

    /// Runs the write wait around one write: a write the system cannot take starts the clock,
    /// any byte taken stops it, and once it runs out the write fails so the connection ends.
    /// Only writes start it, so a delay or an idle keep-alive never does.
    fn timed(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        match written {
            Poll::Pending => {
                let deadline = tokio::time::Instant::now() + self.write_wait;
                let stall = match &mut self.stall {
                    Some(stall) if self.stalled => stall,
                    Some(stall) => {
                        stall.as_mut().reset(deadline);
                        stall
                    }
                    None => self
                        .stall
                        .insert(Box::pin(tokio::time::sleep_until(deadline))),
                };
                self.stalled = true;
                // Polled on every stall, so the latest waker is the one woken.
                if stall.as_mut().poll(cx).is_ready() {
                    self.fault.unread.store(true, Ordering::Relaxed);
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the client stopped reading the answer",
                    )));
                }
                Poll::Pending
            }
            Poll::Ready(Ok(n)) if n > 0 => {
                self.stalled = false;
                written
            }
            other => other,
        }
    }
}

impl Drop for FaultIo {
    fn drop(&mut self) {
        if self.fault.reset.load(Ordering::Relaxed) {
            // Zero linger turns the close into a reset; if it cannot be set the close is clean.
            let _ = self.stream.set_zero_linger();
        }
    }
}

impl AsyncRead for FaultIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for FaultIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.timed(cx, written)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.timed(cx, written)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    // hyper flushes the socket only once its own buffer is empty, so a finished flush means
    // every byte handed over so far is with the system.
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let flushed = Pin::new(&mut self.stream).poll_flush(cx);
        if matches!(flushed, Poll::Ready(Ok(()))) {
            self.fault.flushed();
        }
        flushed
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// The connection was ended on purpose.
#[derive(Debug)]
pub(super) struct Dropped;

impl std::fmt::Display for Dropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection ended by a mock scenario")
    }
}

impl std::error::Error for Dropped {}

/// A body that promises all of `body` but sends only its first `keep` bytes, then fails so
/// the connection ends. It fails only after those bytes and the head were flushed, since an
/// error would throw away whatever was still buffered; [`ConnFault::cut_overdue`] bounds
/// that wait.
pub(super) struct CutBody {
    body: Bytes,
    keep: usize,
    conn: Arc<ConnFault>,
    started: bool,
}

impl CutBody {
    pub fn new(body: Bytes, keep: usize, conn: Arc<ConnFault>) -> Self {
        CutBody {
            keep: keep.min(body.len()),
            body,
            conn,
            started: false,
        }
    }
}

impl Body for CutBody {
    type Data = Bytes;
    type Error = Dropped;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Dropped>>> {
        let this = self.get_mut();
        if !this.started {
            // The head is buffered by now, so only a flush from here on covers it; one seen
            // earlier belonged to a previous answer on this connection.
            this.started = true;
            this.conn.flush().done = false;
            this.conn.cut_started.notify_one();
            if this.keep > 0 {
                return Poll::Ready(Some(Ok(Frame::data(this.body.slice(..this.keep)))));
            }
        }
        let mut flush = this.conn.flush();
        if flush.done {
            return Poll::Ready(Some(Err(Dropped)));
        }
        flush.waiter = Some(cx.waker().clone());
        Poll::Pending
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.body.len() as u64)
    }
}

/// What the mock answers with: the whole body, or one a scenario cuts short.
pub(super) enum MockBody {
    Whole(Full<Bytes>),
    Cut(CutBody),
}

impl Body for MockBody {
    type Data = Bytes;
    type Error = Dropped;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Dropped>>> {
        match self.get_mut() {
            MockBody::Whole(body) => Pin::new(body)
                .poll_frame(cx)
                .map(|frame| frame.map(|f| f.map_err(|e: Infallible| match e {}))),
            MockBody::Cut(body) => Pin::new(body).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            MockBody::Whole(body) => body.is_end_stream(),
            MockBody::Cut(_) => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            MockBody::Whole(body) => body.size_hint(),
            MockBody::Cut(body) => body.size_hint(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt as _;
    use tokio::time::{Instant, timeout};

    fn cut(keep: usize) -> (Arc<ConnFault>, CutBody) {
        let conn = ConnFault::new();
        let body = CutBody::new(Bytes::from_static(b"0123456789"), keep, Arc::clone(&conn));
        (conn, body)
    }

    async fn first(body: &mut CutBody) -> Bytes {
        let frame = timeout(Duration::from_secs(1), body.frame()).await;
        let frame = frame.expect("a frame at once").expect("not the end");
        frame.expect("no error yet").into_data().expect("data")
    }

    const LONG: Duration = Duration::from_secs(3600);

    #[tokio::test(start_paused = true)]
    async fn the_wait_for_a_cut_runs_out_five_seconds_after_it_starts_and_not_before() {
        let (conn, mut body) = cut(4);
        let idle = timeout(LONG, conn.cut_overdue()).await;
        assert!(idle.is_err(), "overdue with no cut started");
        assert_eq!(first(&mut body).await, "0123");
        let from = Instant::now();
        conn.cut_overdue().await;
        let waited = from.elapsed();
        assert!(
            waited >= CUT_WAIT && waited < CUT_WAIT + Duration::from_millis(50),
            "{waited:?}"
        );
        // The body itself only ever ends on a flush; the connection's task ends the wait.
        assert!(timeout(LONG, body.frame()).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_cut_ends_as_soon_as_its_bytes_are_flushed() {
        let (conn, mut body) = cut(4);
        assert_eq!(first(&mut body).await, "0123");
        let waiting = tokio::spawn(async move {
            let from = Instant::now();
            (body.frame().await, from.elapsed())
        });
        tokio::task::yield_now().await;
        conn.flushed();
        let (ended, waited) = waiting.await.unwrap();
        assert!(matches!(ended, Some(Err(Dropped))), "{ended:?}");
        assert!(waited < Duration::from_secs(1), "{waited:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_flush_from_before_the_body_started_does_not_end_it() {
        let (conn, mut body) = cut(4);
        conn.flushed();
        assert_eq!(first(&mut body).await, "0123");
        let early = timeout(Duration::from_secs(1), body.frame()).await;
        assert!(early.is_err(), "the earlier flush counted");
    }

    #[tokio::test(start_paused = true)]
    async fn a_cut_at_zero_sends_no_frame_and_waits_for_the_head_to_be_flushed() {
        let (conn, mut body) = cut(0);
        let early = timeout(Duration::from_secs(1), body.frame()).await;
        assert!(early.is_err(), "ended before the head was flushed");
        conn.flushed();
        let ended = timeout(Duration::from_millis(1), body.frame()).await;
        assert!(matches!(ended, Ok(Some(Err(Dropped)))), "{ended:?}");
    }

    #[test]
    fn a_cut_body_promises_its_whole_length() {
        let (_conn, body) = cut(4);
        assert_eq!(body.size_hint().exact(), Some(10));
        assert!(!body.is_end_stream());
    }
}
