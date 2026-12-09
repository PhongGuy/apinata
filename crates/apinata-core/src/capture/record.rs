//! Recording: a tee that keeps a capped copy of each body under a shared byte budget, and
//! the finisher that decodes, redacts and stores each exchange.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use tokio::sync::oneshot;

use super::redact::{Side, is_line_stream, redact, size_only};
use super::server::Events;
use super::upstream::BoxError;
use super::{CaptureEvent, CaptureLimit, CapturedExchange};
use crate::export::HarExchange;

/// The shared record: its caps, the bytes held against `max_bytes`, and the stored exchanges.
pub(crate) struct Recorder {
    body_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    taken: AtomicUsize,
    used: AtomicUsize,
    entries_warned: AtomicBool,
    bytes_warned: AtomicBool,
    stored: Mutex<Vec<HarExchange>>,
    dirty: AtomicBool,
    events: Events,
    writing: Mutex<()>,
}

impl Recorder {
    pub(crate) fn new(
        body_bytes: usize,
        max_entries: usize,
        max_bytes: usize,
        events: Events,
    ) -> Recorder {
        Recorder {
            body_bytes,
            max_entries,
            max_bytes,
            taken: AtomicUsize::new(0),
            used: AtomicUsize::new(0),
            entries_warned: AtomicBool::new(false),
            bytes_warned: AtomicBool::new(false),
            stored: Mutex::new(Vec::new()),
            dirty: AtomicBool::new(false),
            events,
            writing: Mutex::new(()),
        }
    }

    /// Claims an entry and reserves `head` bytes. `None`, with a once-only `Limit(Entries)`
    /// or `Limit(Bytes)` event, when either cap is reached.
    pub(crate) fn begin(self: &Arc<Self>, head: usize) -> Option<Slot> {
        let claimed = self
            .taken
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < self.max_entries).then_some(n + 1)
            });
        if claimed.is_err() {
            self.warn(CaptureLimit::Entries);
            return None;
        }
        if !self.reserve(head) {
            // The exchange is not recorded, so its entry goes back.
            self.taken.fetch_sub(1, Ordering::SeqCst);
            self.warn(CaptureLimit::Bytes);
            return None;
        }
        Some(Slot {
            recorder: Arc::clone(self),
            held: head,
            done: false,
        })
    }

    /// The recorded exchanges, redacted, in the order they finished.
    pub(crate) fn entries(&self) -> Vec<HarExchange> {
        self.stored
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// True once per change: `finish` sets the flag and this clears it.
    pub(crate) fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::SeqCst)
    }

    /// Fires an event from outside the recorder, such as a failed autosave.
    pub(crate) fn emit(&self, event: CaptureEvent) {
        (self.events)(event);
    }

    /// Flags the record as changed again, after a write that failed.
    pub(crate) fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::SeqCst);
    }

    /// One HAR write at a time: held from building the document until its file is in place,
    /// so an older document never lands over a newer one.
    pub(crate) fn write_turn(&self) -> std::sync::MutexGuard<'_, ()> {
        self.writing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The recorded exchanges as one HAR document.
    pub(crate) fn har(&self) -> String {
        crate::export::har_log(&self.entries())
    }

    // Holds `n` more bytes against the budget, all or nothing.
    fn reserve(&self, n: usize) -> bool {
        self.used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                used.checked_add(n).filter(|&total| total <= self.max_bytes)
            })
            .is_ok()
    }

    fn release(&self, n: usize) {
        let _ = self
            .used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                Some(used.saturating_sub(n))
            });
    }

    // Each cap is announced once, however often it stops an exchange.
    fn warn(&self, limit: CaptureLimit) {
        let flag = match limit {
            CaptureLimit::Entries => &self.entries_warned,
            CaptureLimit::Bytes => &self.bytes_warned,
        };
        if !flag.swap(true, Ordering::SeqCst) {
            (self.events)(CaptureEvent::Limit(limit));
        }
    }
}

/// One claimed entry, finished once its bodies are copied. Dropped unfinished, it gives
/// back its entry and the head bytes it holds.
pub(crate) struct Slot {
    recorder: Arc<Recorder>,
    held: usize,
    done: bool,
}

impl Slot {
    /// `body` with a capped, budgeted copy; the receiver gets the copy when the body ends,
    /// errors or is dropped. A copy nobody receives gives its bytes back.
    pub(crate) fn tee<B>(&self, body: B) -> (Tee<B>, oneshot::Receiver<Copied>) {
        let (tx, rx) = oneshot::channel();
        let tee = Tee {
            inner: body,
            copy: Copied {
                bytes: Vec::new(),
                seen: 0,
                cut: false,
                over_budget: false,
                budget: Some(Budget(Arc::clone(&self.recorder))),
            },
            recorder: Arc::clone(&self.recorder),
            tx: Some(tx),
        };
        (tee, rx)
    }

    /// Holds `n` more head bytes for this exchange; false, with a once-only `Limit(Bytes)`
    /// event, when the budget cannot take them.
    pub(crate) fn hold(&mut self, n: usize) -> bool {
        if !self.recorder.reserve(n) {
            self.recorder.warn(CaptureLimit::Bytes);
            return false;
        }
        self.held += n;
        true
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if !self.done {
            self.recorder.release(self.held);
            self.recorder.taken.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Slot {
    /// Decodes each copied body per its side's `Content-Encoding`, applies cut notes,
    /// size-only reasons and `redact`, stores the result, then fires `Exchange`.
    pub(crate) async fn finish(
        mut self,
        mut x: HarExchange,
        request: Option<Copied>,
        response: Option<Copied>,
        error: Option<String>,
    ) {
        for (side, copy) in [(Side::Request, request), (Side::Response, response)] {
            if let Some(copy) = copy {
                self.recorder.settle(&mut x, side, copy).await;
            }
        }
        let exchange = redact(x);
        self.recorder
            .stored
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(exchange.clone());
        self.recorder.mark_dirty();
        // Stored, the exchange keeps its entry and head bytes for good.
        self.done = true;
        (self.recorder.events)(CaptureEvent::Exchange(CapturedExchange { exchange, error }));
    }
}

impl Recorder {
    // Puts one side's copy into `x`: size only when the budget ran out or the coding cannot
    // be decoded, else the decoded bytes, held against the budget in place of the copy.
    async fn settle(&self, x: &mut HarExchange, side: Side, copy: Copied) {
        let (headers, word) = match side {
            Side::Request => (&x.request_headers, "request"),
            Side::Response => (&x.response_headers, "response"),
        };
        let coding = headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("content-encoding"))
            .map(|(_, v)| v.clone());
        let (seen, cut) = (copy.seen, copy.cut);
        // The full length goes in first, so every later note reports it, not the kept part.
        if cut || copy.over_budget {
            *size_of(x, side) = Some(seen);
        }
        if copy.over_budget {
            self.warn(CaptureLimit::Bytes);
            return size_only(x, side, "the capture reached its byte limit");
        }
        let decoded = if copy.bytes.is_empty() && !copy.cut {
            Ok((Vec::new(), false))
        } else {
            decode(coding.as_deref(), &copy.bytes, self.body_bytes).await
        };
        // Dropping the copy gives its bytes back; the decoded body is held in their place.
        drop(copy);
        let Ok((body, decode_cut)) = decoded else {
            *size_of(x, side) = Some(seen);
            return size_only(x, side, "its content encoding could not be decoded");
        };
        // Without a content type only a body that parses as JSON is redacted, and a cut one
        // never parses, so it would be kept raw with its credentials.
        let typed = headers_of(x, side)
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-type"));
        if (cut || decode_cut) && !typed {
            *size_of(x, side) = Some(seen);
            return size_only(x, side, "it is cut and has no content type to redact it by");
        }
        // A cut streamed body usually ends mid-line, and that line cannot be redacted; the
        // complete lines before it can, so only the partial line is dropped.
        let mut body = body;
        let at_line = (cut || decode_cut) && is_line_stream(headers_of(x, side));
        if at_line {
            let Some(end) = body.iter().rposition(|&b| b == b'\n') else {
                *size_of(x, side) = Some(seen);
                return size_only(x, side, "it is cut inside its first line");
            };
            body.truncate(end + 1);
        }
        if !self.reserve(body.len()) {
            *size_of(x, side) = Some(seen);
            self.warn(CaptureLimit::Bytes);
            return size_only(x, side, "the capture reached its byte limit");
        }
        let kept = body.len();
        let line = if at_line {
            ", at its last complete line"
        } else {
            ""
        };
        if cut {
            x.notes.push(format!(
                "The {word} body is cut to {kept} bytes of {seen}{line}."
            ));
        } else if decode_cut {
            x.notes.push(format!(
                "The {word} body is cut to {kept} bytes{line}; it decodes to more."
            ));
        }
        match side {
            Side::Request => x.request_body = body,
            Side::Response => x.response_body = body,
        }
    }
}

fn headers_of(x: &HarExchange, side: Side) -> &[(String, String)] {
    match side {
        Side::Request => &x.request_headers,
        Side::Response => &x.response_headers,
    }
}

fn size_of(x: &mut HarExchange, side: Side) -> &mut Option<u64> {
    match side {
        Side::Request => &mut x.request_size,
        Side::Response => &mut x.response_size,
    }
}

/// What a tee kept of one body. Its bytes are held against the budget until it is dropped.
#[derive(Debug, Default)]
pub(crate) struct Copied {
    pub(crate) bytes: Vec<u8>,
    /// Every byte that passed, kept or not.
    pub(crate) seen: u64,
    /// Bytes passed beyond `body_bytes`.
    pub(crate) cut: bool,
    /// The byte budget ran out, so nothing of this body is kept.
    pub(crate) over_budget: bool,
    budget: Option<Budget>,
}

impl Drop for Copied {
    fn drop(&mut self) {
        if let Some(Budget(recorder)) = &self.budget {
            recorder.release(self.bytes.len());
        }
    }
}

// The recorder a copy's bytes are held against.
struct Budget(Arc<Recorder>);

impl std::fmt::Debug for Budget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Budget")
    }
}

/// A body passed through unchanged while a copy of it is kept.
pub(crate) struct Tee<B> {
    inner: B,
    copy: Copied,
    recorder: Arc<Recorder>,
    tx: Option<oneshot::Sender<Copied>>,
}

impl<B> Tee<B> {
    // Keeps what fits under `body_bytes`; once the budget refuses a slice, the copy gives
    // its bytes back and keeps only the count.
    fn push(&mut self, data: &[u8]) {
        let copy = &mut self.copy;
        copy.seen += data.len() as u64;
        let room = self.recorder.body_bytes.saturating_sub(copy.bytes.len());
        let take = room.min(data.len());
        if take < data.len() {
            copy.cut = true;
        }
        if copy.over_budget || take == 0 {
            return;
        }
        if self.recorder.reserve(take) {
            copy.bytes.extend_from_slice(&data[..take]);
        } else {
            self.recorder.release(copy.bytes.len());
            copy.bytes = Vec::new();
            copy.over_budget = true;
        }
    }

    // A copy the receiver no longer waits for comes back here and is dropped, which gives
    // its bytes back.
    fn send(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(std::mem::take(&mut self.copy));
        }
    }
}

impl<B> Drop for Tee<B> {
    fn drop(&mut self) {
        self.send();
    }
}

impl<B> Body for Tee<B>
where
    B: Body<Data = Bytes> + Unpin,
    B::Error: Into<BoxError>,
{
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        let this = &mut *self;
        match ready!(Pin::new(&mut this.inner).poll_frame(cx)) {
            Some(Ok(frame)) => {
                if let Some(data) = frame.data_ref() {
                    this.push(data);
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Some(Err(e)) => {
                this.send();
                Poll::Ready(Some(Err(e.into())))
            }
            None => {
                this.send();
                Poll::Ready(None)
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Decodes `bytes` under `coding` up to `cap` output bytes: `(decoded, cut)`, or `Err` for
/// size only.
pub(crate) async fn decode(
    coding: Option<&str>,
    bytes: &[u8],
    cap: usize,
) -> Result<(Vec<u8>, bool), ()> {
    use async_compression::tokio::bufread::{
        BrotliDecoder, DeflateDecoder, GzipDecoder, ZlibDecoder, ZstdDecoder,
    };
    use tokio::io::{AsyncRead, AsyncReadExt as _};

    let coding = coding.map(|c| c.trim().to_ascii_lowercase());
    // Servers send `deflate` both zlib-wrapped, as the spec says, and raw; the header tells.
    let zlib = matches!(bytes, [cmf, flg, ..]
        if cmf & 0x0f == 8 && (u16::from(*cmf) << 8 | u16::from(*flg)) % 31 == 0);
    let mut reader: Pin<Box<dyn AsyncRead + Send + '_>> = match coding.as_deref() {
        None | Some("identity") => Box::pin(bytes),
        Some("gzip" | "x-gzip") => Box::pin(GzipDecoder::new(bytes)),
        Some("deflate") if zlib => Box::pin(ZlibDecoder::new(bytes)),
        Some("deflate") => Box::pin(DeflateDecoder::new(bytes)),
        Some("br") => Box::pin(BrotliDecoder::new(bytes)),
        Some("zstd") => {
            let mut zstd = ZstdDecoder::new(bytes);
            zstd.multiple_members(true);
            Box::pin(zstd)
        }
        Some(_) => return Err(()),
    };
    // One byte past the cap tells a cut body from one that fits exactly.
    let mut out = Vec::new();
    (&mut reader)
        .take(cap as u64 + 1)
        .read_to_end(&mut out)
        .await
        .map_err(|_| ())?;
    let cut = out.len() > cap;
    out.truncate(cap);
    Ok((out, cut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{CaptureEvent, CaptureLimit};
    use async_compression::tokio::bufread::{BrotliEncoder, ZstdEncoder};
    use bytes::Bytes;
    use http_body_util::{BodyExt as _, Full};
    use std::io::Write as _;
    use std::sync::Arc;
    use tokio::io::AsyncReadExt as _;

    fn flate(kind: &str, data: &[u8]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
        match kind {
            "gzip" => {
                let mut e = GzEncoder::new(Vec::new(), Compression::default());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            }
            "zlib" => {
                let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            }
            _ => {
                let mut e = DeflateEncoder::new(Vec::new(), Compression::default());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            }
        }
    }

    #[tokio::test]
    async fn each_known_coding_decodes() {
        let text = b"hello hello hello";
        let mut br = Vec::new();
        BrotliEncoder::new(&text[..])
            .read_to_end(&mut br)
            .await
            .unwrap();
        let mut zstd = Vec::new();
        ZstdEncoder::new(&text[..])
            .read_to_end(&mut zstd)
            .await
            .unwrap();
        for (coding, bytes) in [
            (Some("gzip"), flate("gzip", text)),
            (Some("X-GZIP"), flate("gzip", text)),
            (Some("deflate"), flate("zlib", text)),
            (Some("deflate"), flate("raw", text)),
            (Some("br"), br),
            (Some("zstd"), zstd),
            (Some("identity"), text.to_vec()),
            (None, text.to_vec()),
        ] {
            assert_eq!(
                decode(coding, &bytes, 1024).await,
                Ok((text.to_vec(), false)),
                "{coding:?}"
            );
        }
    }

    #[tokio::test]
    async fn decoding_stops_at_the_cap() {
        let packed = flate("gzip", &[b'a'; 100_000]);
        assert_eq!(
            decode(Some("gzip"), &packed, 10).await,
            Ok((vec![b'a'; 10], true)),
            "cut"
        );
    }

    #[tokio::test]
    async fn unknown_codings_lists_and_garbage_are_size_only() {
        let cut = flate("gzip", b"hello")[..8].to_vec();
        for (coding, bytes) in [
            (Some("compress"), b"x".to_vec()),
            (Some("gzip, br"), b"x".to_vec()),
            (Some("gzip"), b"not gzip".to_vec()),
            (Some("gzip"), cut),
        ] {
            assert_eq!(decode(coding, &bytes, 1024).await, Err(()), "{coding:?}");
        }
    }

    #[tokio::test]
    async fn the_tee_keeps_a_capped_copy_and_passes_every_byte() {
        let recorder = Arc::new(Recorder::new(
            4,
            10,
            1 << 20,
            Arc::new(|_: CaptureEvent| {}),
        ));
        let slot = recorder.begin(0).unwrap();
        let (tee, copy) = slot.tee(Full::new(Bytes::from_static(b"abcdefgh")));
        let passed = tee.collect().await.unwrap().to_bytes();
        assert_eq!(passed.as_ref(), b"abcdefgh", "all bytes pass");
        let copy = copy.await.unwrap();
        assert_eq!(
            (copy.bytes.as_slice(), copy.seen, copy.cut),
            (&b"abcd"[..], 8, true),
            "capped copy"
        );
    }

    #[tokio::test]
    async fn a_dropped_tee_still_reports_its_copy() {
        let recorder = Arc::new(Recorder::new(
            1024,
            10,
            1 << 20,
            Arc::new(|_: CaptureEvent| {}),
        ));
        let slot = recorder.begin(0).unwrap();
        let (mut tee, copy) = slot.tee(Full::new(Bytes::from_static(b"abc")));
        let _ = tee.frame().await;
        drop(tee);
        assert_eq!(
            copy.await.unwrap().bytes,
            b"abc",
            "the copy survives the drop"
        );
    }

    #[tokio::test]
    async fn a_cut_body_without_a_content_type_is_recorded_as_its_size() {
        const T: &str = "S3cr3t-T0ken-value";
        let recorder = Arc::new(Recorder::new(
            100,
            10,
            1 << 20,
            Arc::new(|_: CaptureEvent| {}),
        ));
        let slot = recorder.begin(0).unwrap();
        // The request is cut by the tee, the response only once it is decoded.
        let request = format!(r#"{{"password":"{T}","pad":"{}"}}"#, "a".repeat(200));
        let response = flate(
            "gzip",
            format!(r#"{{"token":"{T}","pad":"{}"}}"#, "b".repeat(5000)).as_bytes(),
        );
        assert!(response.len() < 100, "compressed fits the cap");
        let (tee, request_copy) = slot.tee(Full::new(Bytes::from(request.clone())));
        tee.collect().await.unwrap();
        let (tee, response_copy) = slot.tee(Full::new(Bytes::from(response)));
        tee.collect().await.unwrap();
        let mut x = HarExchange::new("POST", "http://api.test/");
        x.response_headers = vec![("Content-Encoding".into(), "gzip".into())];
        slot.finish(x, request_copy.await.ok(), response_copy.await.ok(), None)
            .await;
        let stored = recorder.entries();
        let text = crate::export::har_log(&stored);
        assert!(!text.contains(T), "{text}");
        assert!(stored[0].request_body.is_empty(), "request size only");
        assert_eq!(
            stored[0].request_size,
            Some(request.len() as u64),
            "full length"
        );
        assert!(stored[0].response_body.is_empty(), "response size only");
    }

    #[tokio::test]
    async fn an_abandoned_exchange_gives_back_its_entry_and_every_byte() {
        let recorder = Arc::new(Recorder::new(1024, 1, 100, Arc::new(|_: CaptureEvent| {})));
        let slot = recorder.begin(10).unwrap();
        // One copy is delivered but never read; the other's receiver is gone before it ends.
        let (tee, unread) = slot.tee(Full::new(Bytes::from_static(&[b'a'; 30])));
        tee.collect().await.unwrap();
        drop(unread);
        let (tee, gone) = slot.tee(Full::new(Bytes::from_static(&[b'b'; 30])));
        drop(gone);
        tee.collect().await.unwrap();
        drop(slot);
        assert!(
            recorder.begin(100).is_some(),
            "the entry and all bytes are free"
        );
    }

    #[tokio::test]
    async fn entries_and_head_bytes_are_capped_with_one_limit_event_each() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let recorder = Arc::new(Recorder::new(
            1024,
            1,
            100,
            Arc::new(move |e: CaptureEvent| sink.lock().unwrap().push(e)),
        ));
        // The first slot is held, since a dropped one gives its entry back.
        let first = recorder.begin(10);
        assert!(first.is_some(), "first entry");
        assert!(recorder.begin(10).is_none(), "entry cap");
        assert!(recorder.begin(10).is_none(), "still capped");
        let big = Arc::new(Recorder::new(1024, 10, 100, Arc::new(|_: CaptureEvent| {})));
        assert!(big.begin(101).is_none(), "head over the byte budget");
        let limits: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                CaptureEvent::Limit(l) => Some(*l),
                _ => None,
            })
            .collect();
        assert_eq!(limits, [CaptureLimit::Entries], "one event");
    }

    const SECRET: &str = "S3cr3t-T0ken-value";

    // Records one response with `content_type` and optional `coding` under a body cap of
    // `cap` bytes, and gives back the stored exchange.
    async fn record_response(
        cap: usize,
        content_type: &str,
        coding: Option<&str>,
        body: Vec<u8>,
    ) -> HarExchange {
        let recorder = Arc::new(Recorder::new(
            cap,
            10,
            1 << 20,
            Arc::new(|_: CaptureEvent| {}),
        ));
        let slot = recorder.begin(0).unwrap();
        let (tee, copy) = slot.tee(Full::new(Bytes::from(body)));
        tee.collect().await.unwrap();
        let mut x = HarExchange::new("GET", "http://api.test/stream");
        x.response_headers = vec![("Content-Type".into(), content_type.into())];
        if let Some(coding) = coding {
            x.response_headers
                .push(("Content-Encoding".into(), coding.into()));
        }
        slot.finish(x, None, copy.await.ok(), None).await;
        recorder.entries().remove(0)
    }

    fn assert_no_secret(x: &HarExchange) {
        let text = crate::export::har_log(std::slice::from_ref(x));
        // A fragment catches a secret split across the cut as well as a whole one.
        assert!(!text.contains(&SECRET[..4]), "{text}");
    }

    #[tokio::test]
    async fn a_cut_ndjson_body_keeps_its_complete_lines_redacted() {
        let body = format!(
            "{{\"id\":1,\"token\":\"{SECRET}\"}}\n{{\"id\":2}}\n{{\"id\":3,\"token\":\"{SECRET}\"}}\n"
        );
        // The cut lands inside the third line's secret, splitting it.
        let cap = body.rfind(SECRET).unwrap() + 4;
        let x = record_response(cap, "application/x-ndjson", None, body.clone().into_bytes()).await;
        assert_no_secret(&x);
        assert_eq!(
            String::from_utf8_lossy(&x.response_body),
            "{\"id\":1,\"token\":\"[redacted]\"}\n{\"id\":2}\n",
            "complete lines kept"
        );
        assert_eq!(x.response_size, Some(body.len() as u64), "full length");
        assert!(
            x.notes
                .iter()
                .any(|n| n.starts_with("The response body is cut to")),
            "{:?}",
            x.notes
        );
    }

    #[tokio::test]
    async fn a_secret_inside_the_dropped_partial_line_never_reaches_the_record() {
        let body = format!(
            "{{\"id\":1}}\n{{\"password\":\"{SECRET}\",\"pad\":\"{}\"}}\n",
            "p".repeat(200)
        );
        // The cut lands in the padding, after the whole secret.
        let cap = body.find("ppp").unwrap() + 10;
        let x = record_response(cap, "application/jsonl", None, body.into_bytes()).await;
        assert_no_secret(&x);
        assert_eq!(x.response_body, b"{\"id\":1}\n", "partial line dropped");
    }

    #[tokio::test]
    async fn a_cut_event_stream_keeps_its_complete_data_lines_redacted() {
        let body = format!(
            "event: a\ndata: {{\"token\":\"{SECRET}\",\"n\":1}}\n\ndata: {{\"access_token\":\"{SECRET}\",\"n\":2}}\n\n"
        );
        let cap = body.rfind(SECRET).unwrap() + 6;
        let x = record_response(cap, "text/event-stream", None, body.into_bytes()).await;
        assert_no_secret(&x);
        assert_eq!(
            String::from_utf8_lossy(&x.response_body),
            "event: a\ndata: {\"token\":\"[redacted]\",\"n\":1}\n\n",
            "first event kept"
        );
    }

    #[tokio::test]
    async fn a_streamed_body_cut_while_decoding_keeps_its_complete_lines() {
        let line = format!(
            "{{\"token\":\"{SECRET}\",\"pad\":\"{}\"}}\n",
            "z".repeat(40)
        );
        let body = line.repeat(100);
        let gzipped = flate("gzip", body.as_bytes());
        // The compressed body fits the cap; only its decoded form is cut, mid-line.
        let cap = line.len() * 3 + 20;
        assert!(gzipped.len() < cap, "compressed fits the cap");
        let x = record_response(cap, "application/x-ndjson", Some("gzip"), gzipped).await;
        assert_no_secret(&x);
        let kept = format!(
            "{{\"token\":\"[redacted]\",\"pad\":\"{}\"}}\n",
            "z".repeat(40)
        );
        assert_eq!(
            String::from_utf8_lossy(&x.response_body),
            kept.repeat(3),
            "three whole lines"
        );
        assert!(
            x.notes
                .iter()
                .any(|n| n.starts_with("The response body is cut to")),
            "{:?}",
            x.notes
        );
    }

    #[tokio::test]
    async fn a_streamed_body_cut_inside_its_first_line_is_recorded_as_its_size() {
        let body = format!(
            "{{\"token\":\"{SECRET}\",\"pad\":\"{}\"}}\n",
            "q".repeat(200)
        );
        let x = record_response(60, "application/x-ndjson", None, body.clone().into_bytes()).await;
        assert_no_secret(&x);
        assert!(x.response_body.is_empty(), "size only");
        assert_eq!(x.response_size, Some(body.len() as u64), "full length");
        assert!(
            x.notes.iter().any(|n| n.contains("is not recorded")),
            "{:?}",
            x.notes
        );
    }
}
