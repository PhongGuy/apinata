//! The handle a shell holds on a live gRPC call, and the task that runs the call.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use prost::Message as _;
use prost_reflect::{DynamicMessage, MessageDescriptor};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::DropGuard;
use tonic::client::Grpc;
use tonic::metadata::{AsciiMetadataValue, BinaryMetadataValue, MetadataKey, MetadataMap};

use crate::cancel::CancelHandle;
use crate::context::VarContext;
use crate::error::ResolveError;
use crate::execute::deadline::Deadline;
use crate::execute::{ExecError, Executor, SendTag};
use crate::grpc::codec::{JsonCodec, message_from_json, message_to_json, takes_object};
use crate::grpc::event::{GrpcBatch, GrpcEventKind, GrpcLog, grpc_status_name};
use crate::grpc::schema::GrpcSchema;
use crate::grpc::target::{
    GrpcMetadataValue, GrpcOutgoing, GrpcTarget, grpc_message, outgoing_text,
};
use crate::grpc::transport::ExecService;
use crate::hidden_place::{HiddenFinding, HiddenSink, LabelMask, label_secrets};
use crate::loopback::CALLBACK_TIMEOUT;
use crate::oauth2::{AuthorizeOptions, OAuth2Error};
use crate::request::RequestFile;
use crate::resolve::{Warning, effective_oauth2};
use crate::session_log::Redactor;
use crate::ws::event::{RING_BYTES, RING_EVENTS};

/// The largest reply message a call accepts.
const MAX_REPLY: usize = 4 << 20;

/// How many sent messages may wait for the connection before a send waits too.
const OUTBOX: usize = 16;

/// How long a call without a deadline waits for its OAuth 2 token: long enough for a browser
/// sign-in's own wait, but an unanswering token endpoint cannot hold the call forever.
const AUTH_CAP: Duration = CALLBACK_TIMEOUT.saturating_add(Duration::from_secs(60));

/// What a call is checked against, and how much of its event log is kept.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct GrpcOptions {
    schema: GrpcSchema,
    max_events: usize,
    max_bytes: usize,
    deadline: Option<Duration>,
    cancel: CancelHandle,
    authorize: AuthorizeOptions,
}

impl GrpcOptions {
    /// Calls against `schema`, keeping 10,000 events or 32 MiB.
    pub fn new(schema: GrpcSchema) -> GrpcOptions {
        GrpcOptions {
            schema,
            max_events: RING_EVENTS,
            max_bytes: RING_BYTES,
            deadline: None,
            cancel: CancelHandle::new(),
            authorize: AuthorizeOptions::default(),
        }
    }

    /// How the call may obtain its OAuth 2 token when it starts; interactive grants go through
    /// `how`'s authorizer.
    pub fn authorize(mut self, how: AuthorizeOptions) -> GrpcOptions {
        self.authorize = how;
        self
    }

    /// Bounds the whole call, from the start of `call_grpc`; sent as `grpc-timeout`. `None`
    /// (the default) leaves it unbounded.
    pub fn deadline(mut self, deadline: Option<Duration>) -> GrpcOptions {
        self.deadline = deadline;
        self
    }

    /// The handle that cancels the call; [`GrpcSession::cancel`] uses it. A fresh one by
    /// default.
    pub fn cancel_handle(mut self, handle: CancelHandle) -> GrpcOptions {
        self.cancel = handle;
        self
    }

    /// Keeps at most `max_events` events and `max_bytes` bytes of them.
    pub fn ring(mut self, max_events: usize, max_bytes: usize) -> GrpcOptions {
        self.max_events = max_events;
        self.max_bytes = max_bytes;
        self
    }
}

/// Where a call is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GrpcState {
    /// Messages can still be sent.
    Open,
    /// The request stream is closed; replies may still arrive.
    HalfClosed,
    /// The call is over.
    Ended,
}

/// Why a call could not start or a message could not be sent.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum GrpcError {
    /// The schema has no such method.
    #[error("the schema has no method {method}")]
    UnknownMethod {
        /// The method as `/package.Service/Method`.
        method: String,
    },
    /// A metadata name or value cannot go on the wire.
    #[error("`{name}` is not valid gRPC metadata")]
    InvalidMetadata {
        /// The metadata name.
        name: String,
    },
    /// A text metadata value holds a character past ASCII.
    #[error(
        "the value of `{name}` has a non-ASCII character, and gRPC text metadata must be ASCII"
    )]
    NonAsciiMetadata {
        /// The metadata name.
        name: String,
    },
    /// The request stream is closed.
    #[error("the request stream is closed, so no more messages can be sent")]
    HalfClosed,
    /// The call is over.
    #[error("the gRPC call has ended")]
    Ended,
    /// The message did not fit the method's input type; the text is masked.
    #[error("{message}")]
    Message {
        /// Why, with every sensitive value masked.
        message: String,
    },
    /// The message could not be resolved.
    #[error(transparent)]
    Resolve(#[from] ResolveError),
    /// The deadline, or with none set the time allowed for fetching a token, passed before the
    /// call could start.
    #[error("the time allowed ran out before the call started")]
    DeadlineExceeded,
    /// The OAuth 2 token could not be obtained when the call started; nothing connected.
    #[error(transparent)]
    OAuth2(#[from] OAuth2Error),
    /// Re-resolving after the token fetch gave another origin (a dynamic variable re-rolled),
    /// so the call was refused rather than sent somewhere the caller never saw.
    #[error(
        "the address of `{name}` changed while its token was fetched, so the call was not started"
    )]
    OriginChanged {
        /// The item's name.
        name: String,
    },
    /// Re-resolving after the token fetch gave other `host` metadata (a token or dynamic
    /// variable it is built from changed), so the call was refused rather than presented as a
    /// host the caller never checked.
    #[error(
        "the `host` metadata of `{name}` changed while its token was fetched, so the call was not started"
    )]
    HostMetadataChanged {
        /// The item's name.
        name: String,
    },
}

/// The state the call task writes and the handle reads.
struct Shared {
    log: Mutex<GrpcLog>,
    state: Mutex<GrpcState>,
    /// Bumped on every record and state change, so waiters wake.
    version: watch::Sender<u64>,
    /// Every sensitive value the target or a message has carried.
    hidden: Mutex<Vec<String>>,
    /// The mask built from `hidden`, swapped whole so masking never holds a lock.
    mask: Mutex<Arc<Redactor>>,
    /// The executor error that ended the call, kept typed so a caller can route a refusal.
    exec_failure: Mutex<Option<ExecError>>,
    /// Messages logged as sent and received, counted as logged since the ring evicts events.
    sent: AtomicU64,
    received: AtomicU64,
    /// The masked status and message of the logged trailers.
    status: Mutex<Option<(i32, String)>>,
    /// The masked text of the latest logged `Error` event.
    last_error: Mutex<Option<String>>,
    /// The hidden characters the call's messages held, so each is reported once.
    reported: Mutex<HiddenSink>,
}

impl Shared {
    fn new(options: &GrpcOptions) -> Arc<Shared> {
        Arc::new(Shared {
            log: Mutex::new(GrpcLog::new(options.max_events, options.max_bytes)),
            state: Mutex::new(GrpcState::Open),
            version: watch::Sender::new(0),
            hidden: Mutex::new(Vec::new()),
            mask: Mutex::new(Arc::new(Redactor::none())),
            exec_failure: Mutex::new(None),
            sent: AtomicU64::new(0),
            received: AtomicU64::new(0),
            status: Mutex::new(None),
            last_error: Mutex::new(None),
            reported: Mutex::new(HiddenSink::default()),
        })
    }

    /// Every value learnt so far that can stand for a secret inside a name.
    fn label_secrets(&self) -> Vec<String> {
        let hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        label_secrets(&[], &hidden)
    }

    /// The warnings a sent message shows for `found`: masked against every value learnt so
    /// far, and only what the call has not reported before.
    fn message_warnings(&self, found: &[HiddenFinding]) -> Vec<Warning> {
        if found.is_empty() {
            return Vec::new();
        }
        let secrets = self.label_secrets();
        (self.reported.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .note_message(found, &secrets)
    }

    /// Adds `values` (empties skipped, duplicates ignored) to what every later event is masked with.
    fn learn(&self, values: &[String]) {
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

    fn mask(&self) -> Arc<Redactor> {
        Arc::clone(&self.mask.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Records an event stamped now and returns its seq; `None` once the call has ended.
    /// `last` marks the terminal event, after which nothing more is kept.
    fn record(&self, kind: GrpcEventKind, data: &str, size: u64, last: bool) -> Option<u64> {
        // Mask before the log cuts the display, so a secret on the cut is never half shown.
        let mask = self.mask();
        let shown = |metadata: Vec<(String, String)>| -> Vec<(String, String)> {
            metadata
                .into_iter()
                .map(|(name, value)| {
                    let value = mask.redact_header(&name, &value);
                    (name, value)
                })
                .collect()
        };
        let kind = match kind {
            GrpcEventKind::Headers { metadata } => GrpcEventKind::Headers {
                metadata: shown(metadata),
            },
            GrpcEventKind::Trailers {
                status,
                message,
                metadata,
            } => GrpcEventKind::Trailers {
                status,
                message: mask.redact(&message),
                metadata: shown(metadata),
            },
            other => other,
        };
        let data = mask.redact(data);
        // What a run reports is taken as events are kept, before the ring can drop them.
        let tally = match &kind {
            GrpcEventKind::Sent { .. } => Tally::Sent,
            GrpcEventKind::Received => Tally::Received,
            GrpcEventKind::Trailers {
                status, message, ..
            } => Tally::Status(*status, message.clone()),
            GrpcEventKind::Error => Tally::Error(data.clone()),
            _ => Tally::None,
        };
        let seq = self
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(SystemTime::now(), kind, data, size, last);
        if seq.is_some() {
            match tally {
                Tally::Sent => drop(self.sent.fetch_add(1, Ordering::Relaxed)),
                Tally::Received => drop(self.received.fetch_add(1, Ordering::Relaxed)),
                Tally::Status(code, message) => {
                    *self.status.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some((code, message));
                }
                Tally::Error(text) => {
                    *self
                        .last_error
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(text);
                }
                Tally::None => {}
            }
            self.bump();
        }
        seq
    }

    /// Moves to `state`; `Ended` is final.
    fn set_state(&self, state: GrpcState) {
        let mut now = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if *now != GrpcState::Ended {
            *now = state;
        }
        drop(now);
        self.bump();
    }

    fn state(&self) -> GrpcState {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.version.send_modify(|v| *v = v.wrapping_add(1));
    }
}

/// What a kept event adds to the run's counts.
enum Tally {
    Sent,
    Received,
    Status(i32, String),
    Error(String),
    None,
}

/// The request stream's sending end and the count of messages sent through it.
struct Outbox {
    sender: Option<mpsc::Sender<DynamicMessage>>,
    sent: u64,
}

/// A live gRPC call: send messages, close the request stream, and read its event log.
/// Dropping the handle ends the call.
#[non_exhaustive]
pub struct GrpcSession {
    shared: Arc<Shared>,
    /// Held only briefly, so `half_close` never waits behind a send stuck on a full stream.
    outbox: Mutex<Outbox>,
    /// Held across a whole send, so messages are logged and queued in one order.
    send_order: tokio::sync::Mutex<()>,
    changes: tokio::sync::Mutex<watch::Receiver<u64>>,
    file: RequestFile,
    input: MessageDescriptor,
    streams_input: bool,
    cancel: CancelHandle,
    task: tokio::task::AbortHandle,
}

impl std::fmt::Debug for GrpcSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrpcSession")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl Drop for GrpcSession {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Executor {
    /// Opens `target`'s method from `options`' schema and returns once its OAuth 2 token, if
    /// any, is in hand, without waiting for the connection, which runs in its own task. The
    /// log starts with `Connecting` (data: the shown URL, a space and the method).
    ///
    /// Fails with [`GrpcError::UnknownMethod`] when the schema lacks the method,
    /// [`GrpcError::InvalidMetadata`] when a metadata entry cannot go on the wire,
    /// [`GrpcError::OAuth2`] when the token cannot be obtained or the cancel handle fires
    /// first, and [`GrpcError::DeadlineExceeded`] when the deadline leaves no time or passes
    /// while the token is fetched; nothing is sent then. A deadline passing later ends the call
    /// with DEADLINE_EXCEEDED.
    pub async fn call_grpc(
        &self,
        target: &GrpcTarget,
        options: GrpcOptions,
    ) -> Result<GrpcSession, GrpcError> {
        // A connection-only target is refused before any token fetch, so nothing goes out.
        if !target.has_method() {
            return Err(GrpcError::Resolve(ResolveError::GrpcNoMethod));
        }
        let deadline = Deadline::after(options.deadline);
        let original = target;
        let authorized = self.authorize_call(target, &options, deadline).await?;
        let target = authorized.as_ref().unwrap_or(target);
        let method =
            options
                .schema
                .method(target.rpc())
                .ok_or_else(|| GrpcError::UnknownMethod {
                    method: target.rpc().to_owned(),
                })?;
        let path =
            http::uri::PathAndQuery::try_from(target.path()).map_err(|_| GrpcError::Message {
                message: "the call's path is not a valid HTTP/2 path".to_owned(),
            })?;
        // The request stream reads the handle's queue; dropping the sender half-closes it.
        let (sender, queue) = mpsc::channel::<DynamicMessage>(OUTBOX);
        let messages = futures_util::stream::unfold(queue, |mut queue| async move {
            queue.recv().await.map(|message| (message, queue))
        });
        let mut request = tonic::Request::new(messages);
        add_metadata(request.metadata_mut(), target)?;
        // The server learns the time left now, so it can give up when the client does.
        if let Some(left) = deadline.remaining() {
            if left.is_zero() {
                return Err(GrpcError::DeadlineExceeded);
            }
            request.set_timeout(left);
        }

        let shared = Shared::new(&options);
        // The call's values join the pre-authorization target's, so the hidden set never shrinks.
        if authorized.is_some() {
            shared.learn(&original.hidden_values());
        }
        shared.learn(&target.hidden_values());
        let shown = format!("{} {}", target.url(), target.rpc());
        shared.record(GrpcEventKind::Connecting, &shown, 0, false);
        let changes = tokio::sync::Mutex::new(shared.version.subscribe());

        // The guard exists before the task does, so even a task dropped unpolled marks Ended.
        // The connection keeps polling the request stream after the reply side is dropped, so
        // the stream is reset when the call task ends by any path, or the server's outlives it.
        let (stream_stop, stream_guard) = options.cancel.child_until_dropped();
        let ended = EndedOnExit {
            shared: Arc::clone(&shared),
            _request_stream: stream_guard,
        };
        let grpc = Grpc::new(ExecService::new(self, target, stream_stop))
            .max_decoding_message_size(MAX_REPLY);
        let codec = JsonCodec::new(method.output());
        let cancel = options.cancel.clone();
        let task = tokio::spawn(run(ended, deadline, cancel, grpc, request, path, codec));
        Ok(GrpcSession {
            shared,
            outbox: Mutex::new(Outbox {
                sender: Some(sender),
                sent: 0,
            }),
            send_order: tokio::sync::Mutex::new(()),
            changes,
            file: target.file().clone(),
            input: method.input(),
            streams_input: method.is_client_streaming(),
            cancel: options.cancel,
            task: task.abort_handle(),
        })
    }
}

impl Executor {
    /// Makes sure an OAuth 2 target has a usable token in the cache and re-resolves it, so a
    /// refreshed or newly fetched token replaces whatever the caller's target carried. `None`
    /// for any other auth, whose target is used as it is.
    async fn authorize_call(
        &self,
        target: &GrpcTarget,
        options: &GrpcOptions,
        deadline: Deadline,
    ) -> Result<Option<GrpcTarget>, GrpcError> {
        let (file, vars) = (target.file(), target.vars());
        if effective_oauth2(file, vars).is_none() {
            return Ok(None);
        }
        let bound = match deadline.remaining() {
            Some(_) => deadline,
            None => Deadline::after(Some(AUTH_CAP)),
        };
        let tag = SendTag::default();
        // Boxed so the token fetch's state stays off the stack of the whole call path above it.
        let fetch =
            Box::pin(self.prepare_auth_as(file, vars, &options.authorize, &options.cancel, &tag));
        bound
            .run(fetch)
            .await
            .ok_or(GrpcError::DeadlineExceeded)??;
        // Re-resolving re-rolls dynamic variables, so a URL built from one could now point at a
        // host the caller never saw or approved; only the token may differ.
        let fresh = target.re_resolved()?;
        if fresh.origin() != target.origin() {
            return Err(GrpcError::OriginChanged {
                name: file.name().to_owned(),
            });
        }
        // The caller judged the `host` it would present, so a refreshed one must match it.
        if host_metadata(&fresh) != host_metadata(target) {
            return Err(GrpcError::HostMetadataChanged {
                name: file.name().to_owned(),
            });
        }
        Ok(Some(fresh))
    }
}

/// Every `host` metadata value of `target`, in order.
fn host_metadata(target: &GrpcTarget) -> Vec<&GrpcMetadataValue> {
    (target.metadata().iter())
        .filter(|entry| entry.name.eq_ignore_ascii_case("host"))
        .map(|entry| &entry.value)
        .collect()
}

impl GrpcSession {
    /// Sends `message` and returns the seq of its `Sent` event.
    ///
    /// Fails with [`GrpcError::Ended`] once the call is over, [`GrpcError::HalfClosed`] once
    /// the request stream is closed, [`ResolveError::GrpcMessageNotObject`] when the input type
    /// reads only from a JSON object and the message is not one, and [`GrpcError::Message`] when
    /// the JSON does not fit the method's input type otherwise. Both log an `Error` and send
    /// nothing. For a method whose
    /// input does not stream, the first message also closes the request stream.
    pub async fn send(&self, message: GrpcOutgoing) -> Result<u64, GrpcError> {
        if self.state() == GrpcState::Ended {
            return Err(GrpcError::Ended);
        }
        let _order = self.send_order.lock().await;
        let (sender, index) = {
            let outbox = self.outbox();
            let Some(sender) = outbox.sender.clone() else {
                return Err(GrpcError::HalfClosed);
            };
            (sender, outbox.sent)
        };
        self.shared.learn(message.hidden());
        // Only the title is named, as for any other message that does not resolve.
        if takes_object(&self.input) && !message.json().trim_start().starts_with('{') {
            let e = ResolveError::GrpcMessageNotObject {
                index: message.index(),
                title: message.title().to_owned(),
            };
            self.shared
                .record(GrpcEventKind::Error, &e.to_string(), 0, false);
            return Err(GrpcError::Resolve(e));
        }
        let encoded = match message_from_json(&self.input, message.json()) {
            Ok(encoded) => encoded,
            Err(why) => {
                let text = format!(
                    "message `{}` does not fit {}: {why}",
                    message.title(),
                    self.input.full_name()
                );
                // The codec may quote the offending value, so only the masked text leaves.
                let masked = self.shared.mask().redact(&text);
                self.shared.record(GrpcEventKind::Error, &masked, 0, false);
                return Err(GrpcError::Message { message: masked });
            }
        };
        // Sent is logged before the message is queued, so it always precedes the reply.
        let warnings = self.shared.message_warnings(message.found());
        let kind = GrpcEventKind::Sent { index, warnings };
        let size = encoded.encoded_len() as u64;
        let seq = self
            .shared
            .record(kind, message.json(), size, false)
            .ok_or(GrpcError::Ended)?;
        {
            let mut outbox = self.outbox();
            outbox.sent += 1;
            if !self.streams_input && outbox.sender.take().is_some() {
                self.shared.set_state(GrpcState::HalfClosed);
            }
        }
        // The connection may keep the queue's receiver after the call ends, so a send stuck on
        // a full stream gives way to the end rather than waiting on it.
        tokio::select! {
            sent = sender.send(encoded) => sent.map_err(|_| GrpcError::Ended)?,
            () = self.ended() => return Err(GrpcError::Ended),
        }
        Ok(seq)
    }

    /// Resolves saved message `index` (`grpc_message`) and sends it. A resolution failure
    /// sends nothing and, while the call is live, lands as an `Error` event; the hint rides
    /// on the returned error only.
    pub async fn send_saved(&self, index: usize, vars: &VarContext) -> Result<u64, GrpcError> {
        self.send_resolved(grpc_message(&self.file, vars, index), vars)
            .await
    }

    /// Resolves `json` against the call's item (variables expanded) and sends it, titled
    /// `typed`; a failure lands as for [`send_saved`](Self::send_saved).
    pub async fn send_text(&self, json: String, vars: &VarContext) -> Result<u64, GrpcError> {
        self.send_resolved(outgoing_text(&self.file, vars, &json), vars)
            .await
    }

    async fn send_resolved(
        &self,
        resolved: Result<GrpcOutgoing, ResolveError>,
        vars: &VarContext,
    ) -> Result<u64, GrpcError> {
        match resolved {
            Ok(message) => self.send(message).await,
            Err(_) if self.state() == GrpcState::Ended => Err(GrpcError::Ended),
            Err(e) => {
                let e = e.with_hint(|name| vars.undefined_hint(&self.file, name));
                self.shared
                    .record(GrpcEventKind::Error, &e.event_text(), 0, false);
                Err(GrpcError::Resolve(e))
            }
        }
    }

    /// Ends the request stream; idempotent. The reply side runs on to its trailers. A send
    /// already waiting on a full stream still queues its message before the stream closes.
    pub async fn half_close(&self) {
        if self.outbox().sender.take().is_some() {
            self.shared.set_state(GrpcState::HalfClosed);
        }
    }

    fn outbox(&self) -> std::sync::MutexGuard<'_, Outbox> {
        self.outbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The retained events with seq at least `seq`, and how many of those were evicted.
    pub fn events_since(&self, seq: u64) -> GrpcBatch {
        self.shared
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .since(seq)
    }

    /// Wakes on any record or state change since the last return; at once once Ended.
    pub async fn changed(&self) {
        let mut rx = self.changes.lock().await;
        // Once ended nothing more can happen, so a waiter must not sleep forever.
        if self.state() == GrpcState::Ended {
            rx.borrow_and_update();
            return;
        }
        let _ = rx.changed().await;
    }

    /// Returns once the call has ended.
    pub async fn ended(&self) {
        let mut rx = self.shared.version.subscribe();
        while self.state() != GrpcState::Ended {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// Ends a live call with CANCELLED and returns once it has ended; a no-op after the end.
    pub async fn cancel(&self) {
        self.cancel.cancel();
        self.ended().await;
    }

    /// The call's lifecycle state.
    pub fn state(&self) -> GrpcState {
        self.shared.state()
    }

    /// How many messages were logged as sent.
    pub(crate) fn sent_count(&self) -> u64 {
        self.shared.sent.load(Ordering::Relaxed)
    }

    /// How many reply messages were logged.
    pub(crate) fn received_count(&self) -> u64 {
        self.shared.received.load(Ordering::Relaxed)
    }

    /// The status and masked message the call ended with; `None` when no trailers arrived.
    pub(crate) fn final_status(&self) -> Option<(i32, String)> {
        (self.shared.status.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Every value the call hides: the authorized target's, so a token fetched or refreshed
    /// for the call is among them, and those of each message sent so far.
    pub(crate) fn hidden_values(&self) -> Vec<String> {
        (self.shared.hidden.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Adds what the call's messages held to `warnings`, a row's own, masked against every
    /// value the call hides and kept to a row's bound.
    pub(crate) fn hidden_warnings(&self, warnings: &mut Vec<Warning>) {
        let secrets = self.shared.label_secrets();
        (self.shared.reported.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .report(warnings, &LabelMask::new(&secrets));
    }

    /// The masked text of the latest `Error` event, when one was logged.
    pub(crate) fn last_error(&self) -> Option<String> {
        (self.shared.last_error.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The executor error that ended the call, when one did: a refusal or a failed connect.
    /// `None` while the call runs, when the server or a deadline ended it, and when the
    /// connection was lost mid-call (a transport error, not an executor one).
    pub fn exec_failure(&self) -> Option<ExecError> {
        self.shared
            .exec_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Puts the target's metadata on `map`, keeping every entry of a repeated name.
pub(crate) fn add_metadata(map: &mut MetadataMap, target: &GrpcTarget) -> Result<(), GrpcError> {
    for entry in target.metadata() {
        let invalid = || GrpcError::InvalidMetadata {
            name: entry.name.clone(),
        };
        match &entry.value {
            GrpcMetadataValue::Text(text) => {
                let key = MetadataKey::from_bytes(entry.name.as_bytes()).map_err(|_| invalid())?;
                if let Some(refused) = text_value_refusal(&entry.name, text) {
                    return Err(refused);
                }
                let value = AsciiMetadataValue::try_from(text.as_str()).map_err(|_| invalid())?;
                map.append(key, value);
            }
            GrpcMetadataValue::Binary(bytes) => {
                let key = MetadataKey::from_bytes(entry.name.as_bytes()).map_err(|_| invalid())?;
                map.append_bin(key, BinaryMetadataValue::from_bytes(bytes));
            }
        }
    }
    Ok(())
}

/// Why the call would refuse `text` as the value of text metadata `name`, if it would. The
/// parser lets bytes past ASCII through, but gRPC text metadata is ASCII only.
fn text_value_refusal(name: &str, text: &str) -> Option<GrpcError> {
    let name = name.to_owned();
    if !text.is_ascii() {
        return Some(GrpcError::NonAsciiMetadata { name });
    }
    AsciiMetadataValue::try_from(text)
        .is_err()
        .then_some(GrpcError::InvalidMetadata { name })
}

/// The refusal a call would give for a metadata value as written, judged before anything
/// resolves, so an editor can mark it. Placeholders are filled at send time and are left out,
/// so no variable's value is read. A `-bin` value must be base64, which only its whole text can
/// show, so one holding a placeholder is not judged; nor is a name with a placeholder.
pub fn grpc_metadata_value_refusal(name: &str, written: &str) -> Option<GrpcError> {
    let name = name.to_ascii_lowercase();
    if !crate::interpolate::placeholders(&name).is_empty() {
        return None;
    }
    if name.ends_with("-bin") {
        if !crate::interpolate::placeholders(written).is_empty() {
            return None;
        }
        return crate::grpc::target::binary_value(&name, written)
            .err()
            .map(GrpcError::Resolve);
    }
    text_value_refusal(&name, &crate::interpolate::literal_text(written))
}

/// Marks the call Ended and resets its request stream when its task ends by any path, a panic
/// or an abort included, so `ended()` and `changed()` never wait on a task that is gone.
struct EndedOnExit {
    shared: Arc<Shared>,
    _request_stream: DropGuard,
}

impl Drop for EndedOnExit {
    fn drop(&mut self) {
        self.shared.set_state(GrpcState::Ended);
    }
}

/// Runs the call: records the reply's headers, each message, then exactly one terminal
/// event, `Trailers` for any status the call ended with or `Error` for a transport failure.
/// A deadline or cancel ends it as that status and drops the call, which resets the stream.
async fn run<S>(
    ended: EndedOnExit,
    deadline: Deadline,
    cancel: CancelHandle,
    mut grpc: Grpc<ExecService>,
    request: tonic::Request<S>,
    path: http::uri::PathAndQuery,
    codec: JsonCodec,
) where
    S: futures_util::Stream<Item = DynamicMessage> + Send + 'static,
{
    let shared = &ended.shared;
    let outcome = tokio::select! {
        done = cancel.run(call(shared, &mut grpc, request, path, codec)) => match done {
            // A cancel also resets the request stream, so the call can fail with that reset in
            // the same wake-up and win the race; a failure after the cancel is the cancel.
            Some(Err(_)) | None if cancel.is_cancelled() => {
                Err(tonic::Status::cancelled("the call was cancelled"))
            }
            Some(outcome) => outcome,
            None => Err(tonic::Status::cancelled("the call was cancelled")),
        },
        () = deadline.expired() => {
            Err(tonic::Status::deadline_exceeded("the deadline passed"))
        }
    };
    match outcome {
        Ok(trailers) => {
            let kind = GrpcEventKind::Trailers {
                status: 0,
                message: String::new(),
                metadata: shown_metadata(trailers),
            };
            shared.record(kind, "OK", 0, true);
        }
        Err(status) => match transport_failure(&status, &shared.mask()) {
            Some(text) => {
                if let Some(e) = exec_error(&status) {
                    *shared
                        .exec_failure
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(e.clone());
                }
                shared.record(GrpcEventKind::Error, &text, 0, true);
            }
            None => {
                let code = status.code() as i32;
                let name = grpc_status_name(code);
                let data = if status.message().is_empty() {
                    name.to_owned()
                } else {
                    format!("{name}: {}", status.message())
                };
                let kind = GrpcEventKind::Trailers {
                    status: code,
                    message: status.message().to_owned(),
                    metadata: shown_metadata(status.metadata().clone()),
                };
                shared.record(kind, &data, 0, true);
            }
        },
    }
    drop(ended);
}

/// The call up to its OK trailers; any other end is its status.
async fn call<S>(
    shared: &Shared,
    grpc: &mut Grpc<ExecService>,
    request: tonic::Request<S>,
    path: http::uri::PathAndQuery,
    codec: JsonCodec,
) -> Result<MetadataMap, tonic::Status>
where
    S: futures_util::Stream<Item = DynamicMessage> + Send + 'static,
{
    grpc.ready().await.map_err(tonic::Status::from_error)?;
    let (metadata, mut replies, _) = grpc.streaming(request, path, codec).await?.into_parts();
    shared.record(
        GrpcEventKind::Headers {
            metadata: shown_metadata(metadata),
        },
        "",
        0,
        false,
    );
    while let Some(reply) = replies.message().await? {
        let size = reply.encoded_len() as u64;
        shared.record(
            GrpcEventKind::Received,
            &message_to_json(&reply),
            size,
            false,
        );
    }
    Ok(replies.trailers().await?.unwrap_or_default())
}

/// The text of a transport failure under `status`: an executor error's own text, or a lost
/// connection's with its URL redacted. `None` for a status the server or tonic gave.
fn transport_failure(status: &tonic::Status, mask: &Redactor) -> Option<String> {
    if let Some(exec) = exec_error(status) {
        return Some(exec.to_string());
    }
    let mut source = std::error::Error::source(status);
    while let Some(e) = source {
        if let Some(lost) = e.downcast_ref::<reqwest::Error>() {
            let mut text = format!("the connection was lost: {lost}");
            if let Some(url) = lost.url() {
                text = text.replace(url.as_str(), &mask.cut_url(url.as_str()));
            }
            return Some(text);
        }
        source = e.source();
    }
    None
}

/// The executor error somewhere in `status`'s source chain, when the executor ended it.
pub(crate) fn exec_error(status: &tonic::Status) -> Option<&ExecError> {
    let mut source = std::error::Error::source(status);
    while let Some(e) = source {
        if let Some(exec) = e.downcast_ref::<ExecError>() {
            return Some(exec);
        }
        source = e.source();
    }
    None
}

/// Metadata as name and value pairs, the transport's own `grpc-` names left out; a value
/// that is not text is shown lossily.
fn shown_metadata(metadata: MetadataMap) -> Vec<(String, String)> {
    metadata
        .into_headers()
        .iter()
        .filter(|(name, _)| !name.as_str().starts_with("grpc-"))
        .map(|(name, value)| {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            (name.as_str().to_owned(), value)
        })
        .collect()
}
