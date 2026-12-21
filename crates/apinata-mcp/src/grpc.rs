//! The `grpc_call` and `grpc_methods` tools' arguments, message choice, sending and results.
//!
//! The tools in `server.rs` drive the work; this module prepares the item in its safety
//! order, lists its schema, picks what to send, sends it, and turns each batch of the
//! session's events into scrubbed event docs and counters.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use apinata_core::{
    AuthorizeOptions, CancelHandle, ExecError, GrpcBatch, GrpcError, GrpcEvent, GrpcEventKind,
    GrpcMetadataValue, GrpcMethodType, GrpcSchema, GrpcSchemaError, GrpcSession, GrpcTarget,
    OAuth2Error, RequestFile, SchemaSource, VarContext, assertion_sensitive_values,
    grpc_status_name, normalize_host, prepare_grpc_connection,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::capped::Capped;
use crate::redact::Redactor;
use crate::send;
use crate::server::ApinataServer;
use crate::ws::{in_range, stamp};

/// Received messages after which reading stops and the call is cancelled.
pub(crate) const RECEIVED_CAP: u64 = 100;
/// The most of one event's `data` a result carries.
const DATA_CAP: usize = 64 * 1024;
/// The most a result's serialized `events` array may take.
const EVENTS_CAP: usize = 1024 * 1024;

/// Arguments of `grpc_call`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrpcCallArgs {
    /// The gRPC request's item path, relative to the collection root.
    pub path: String,
    /// The environment to resolve variables from; the collection's default when absent.
    pub environment: Option<String>,
    /// Variables that override every other source for this call.
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    /// Which saved messages to send: a list of titles sends those in that order; `[]` sends
    /// none. When absent and no `data` is given, the saved messages that are not blank.
    pub messages: Option<Vec<String>>,
    /// Message JSON texts to send after the titled ones.
    #[serde(default)]
    pub data: Vec<String>,
    /// The call's deadline in milliseconds (30000 when absent).
    #[schemars(range(min = 1, max = 60000))]
    pub max_ms: Option<u64>,
}

/// `max_ms` as a duration, refused outside 1 to 60000.
pub(crate) fn deadline(args: &GrpcCallArgs) -> Result<Duration, String> {
    in_range("max_ms", args.max_ms, 30_000, 60_000).map(Duration::from_millis)
}

/// A `host` metadata value naming another host than `target.origin()`, if any.
///
/// The counterpart of a fronted `Host` header on a send: the policy judges the URL's host,
/// so a call must not quietly present itself to the server as another one.
pub(crate) fn fronted_metadata(target: &GrpcTarget) -> Option<String> {
    let url_host = normalize_host(target.origin());
    target
        .metadata()
        .iter()
        .filter(|entry| entry.name == "host")
        .find_map(|entry| match &entry.value {
            GrpcMetadataValue::Text(value) if normalize_host(value) != url_host => {
                Some(value.clone())
            }
            _ => None,
        })
}

/// `target` refused when its `host` metadata fronts another host; the message is unscrubbed.
pub(crate) fn unfronted(target: &GrpcTarget) -> Result<(), String> {
    match fronted_metadata(target) {
        Some(value) => Err(format!(
            "the Host metadata `{value}` differs from the URL's host; nothing was sent"
        )),
        None => Ok(()),
    }
}

/// A host refusal as the tool's error, scrubbed, filing one approval as a send does.
pub(crate) fn refused(server: &ApinataServer, e: &ExecError, path: &str) -> String {
    let seen = server.seen();
    seen.scrub(&server.trust.refusal(e, path, server.inbox.as_ref(), &seen))
}

/// When `prepare` makes the item's OAuth 2 token ready.
pub(crate) enum TokenFor {
    /// Always: the call carries it (grpc_call).
    Always,
    /// Only for a reflection source, the one step that reaches the host (grpc_methods).
    Reflection,
}

impl TokenFor {
    /// What a schema error says was not done: a listing makes no call, so nothing was sent.
    fn unsent(&self) -> &'static str {
        match self {
            TokenFor::Always => "the call was not made",
            TokenFor::Reflection => "nothing was sent",
        }
    }
}

/// The item a gRPC tool names.
pub(crate) struct ItemArgs<'a> {
    pub path: &'a str,
    pub environment: Option<&'a str>,
    pub vars: &'a BTreeMap<String, String>,
}

/// An item made ready for a gRPC tool: resolved, authorized as asked, and its schema loaded.
pub(crate) struct Prepared<C> {
    pub ctx: VarContext,
    pub file: RequestFile,
    /// The connection target, resolved after auth and checked unfronted.
    pub target: GrpcTarget,
    pub schema: GrpcSchema,
    pub reflection: bool,
    /// What the caller's argument check returned.
    pub checked: C,
    pub cancel: CancelHandle,
    /// Forwards a client cancel to `cancel`; dropping it stops the forwarding.
    pub watcher: tokio::task::JoinSet<()>,
}

/// Load `item`, check its target and the caller's arguments, make its token ready as `token`
/// asks and load its schema. Every check that can refuse runs before anything reaches a host,
/// and every error is scrubbed of the secrets learnt so far.
pub(crate) async fn prepare<C>(
    server: &ApinataServer,
    item: ItemArgs<'_>,
    token: TokenFor,
    check: impl FnOnce(&RequestFile) -> Result<C, String>,
    ct: &CancellationToken,
) -> Result<Prepared<C>, String> {
    let (options, store) = (Arc::clone(&server.options), Arc::clone(&server.store));
    let (runtime, tokens) = (server.runtime.clone(), server.tokens.clone());
    let overlay = server.overlay.clone();
    let unsent = token.unsent();
    let (env, vars, path) = (
        item.environment.map(str::to_owned),
        item.vars.clone(),
        item.path.to_owned(),
    );
    // Another tool may hold the collection for seconds, so a cancel does not wait for it.
    let loading = server.with_collection(move |c| {
        let ctx = send::context(
            c,
            env.as_deref(),
            &vars,
            &options,
            store,
            runtime,
            tokens,
            overlay,
        )?;
        let file = send::request_file(c, &path)?;
        let source =
            SchemaSource::for_item(&file, c, &ctx).map_err(|e| format!("{e}; {unsent}"))?;
        Ok((ctx, file, source))
    });
    let (ctx, file, source) = tokio::select! {
        biased;
        () = ct.cancelled() => return Err("cancelled; nothing was sent".to_owned()),
        loaded = loading => loaded.map_err(|e| server.seen().scrub(&e))?,
    };
    // Registered before anything is decided, so a refusal quoting a secret is scrubbed.
    let mut early = Redactor::default();
    early.add_values(assertion_sensitive_values(&file, &ctx));
    server.remember(&early);
    let fail = |e: String| server.seen().scrub(&e);
    let resolve_failed = |e| fail(send::resolve_message(&e, &file, &ctx));
    server.trust.refresh();
    // Every target is checked after its learn, so a secret quoted in the refusal is
    // scrubbed; auth can change the metadata, so each re-resolved target is checked again.
    let target = prepare_grpc_connection(&file, &ctx).map_err(resolve_failed)?;
    server.learn(target.hidden_values());
    // A refusal with a target at hand names what the target warns of, as a failed send does.
    let warned = |error: String, target: &GrpcTarget| {
        crate::server::with_warnings(error, &target.warnings(), &server.seen())
    };
    unfronted(&target).map_err(|e| warned(fail(e), &target))?;
    // Argument mistakes are refused before any token fetch or reflection reaches a host.
    let checked = check(&file).map_err(fail)?;

    // The token is made ready first, so reflection carries it; schema loading never
    // fetches one. A client cancel fires core's handle, which stops a fetch in flight.
    let cancel = CancelHandle::new();
    let mut watcher = tokio::task::JoinSet::new();
    {
        let (ct, cancel) = (ct.clone(), cancel.clone());
        watcher.spawn(async move {
            ct.cancelled().await;
            cancel.cancel();
        });
    }
    let reflection = source.is_reflection();
    if matches!(token, TokenFor::Always) || reflection {
        let how = AuthorizeOptions::new();
        if let Err(e) = server.exec.prepare_auth(&file, &ctx, &how, &cancel).await {
            let error = match e {
                OAuth2Error::Cancelled => return Err("cancelled; nothing was sent".to_owned()),
                OAuth2Error::Exec(e) => refused(server, &e, item.path),
                e => fail(send::oauth2_message(&e, &file, &ctx)),
            };
            // No target resolves without the token, so its hidden characters are found apart.
            let unsent = apinata_core::unsent_hidden_warnings(&file, &ctx);
            return Err(crate::server::with_warnings(error, &unsent, &server.seen()));
        }
    }
    let target = prepare_grpc_connection(&file, &ctx).map_err(resolve_failed)?;
    server.learn(target.hidden_values());
    unfronted(&target).map_err(|e| warned(fail(e), &target))?;
    let schema = tokio::select! {
        biased;
        () = ct.cancelled() => return Err("cancelled; nothing was sent".to_owned()),
        schema = server.exec.grpc_schema(&target, source) => schema,
    }
    .map_err(|e| match e {
        GrpcSchemaError::Refused(e) => warned(refused(server, &e, item.path), &target),
        e => warned(fail(format!("{e}; {unsent}")), &target),
    })?;
    Ok(Prepared {
        ctx,
        file,
        target,
        schema,
        reflection,
        checked,
        cancel,
        watcher,
    })
}

/// The most a `grpc_methods` result's serialized `services` array may take.
const SERVICES_CAP: usize = 256 * 1024;

/// Arguments of `grpc_methods`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrpcMethodsArgs {
    /// The gRPC request's item path, relative to the collection root.
    pub path: String,
    /// The environment to resolve variables from; the collection's default when absent.
    pub environment: Option<String>,
    /// Variables that override every other source for this listing.
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    /// The method whose example input to show, `/package.Service/Method`; the item's own when absent.
    pub method: Option<String>,
}

/// The result of `grpc_methods`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct GrpcMethodsDoc {
    /// The item's URL, with secrets scrubbed.
    pub url: String,
    /// Where the schema came from: `reflection` or `protos`.
    pub source: String,
    /// The services by name, each with its methods in declared order.
    pub services: Vec<ServiceDoc>,
    /// Services left out of `services` to keep it within 256 KiB.
    pub omitted: u64,
    /// The chosen method and its example input, when the schema has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<MethodDoc>,
    /// Notes about the listing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// One service of the schema.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ServiceDoc {
    /// The service's full name, such as `echo.Echo`.
    pub name: String,
    /// Its methods in declared order.
    pub methods: Vec<MethodInfoDoc>,
}

/// One method of a service.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct MethodInfoDoc {
    /// The method's own name, such as `Unary`.
    pub name: String,
    /// The call path, `/echo.Echo/Unary`.
    pub path: String,
    /// `unary`, `client-streaming`, `server-streaming` or `bidi-streaming`.
    pub kind: String,
}

/// The chosen method.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct MethodDoc {
    /// The call path, `/package.Service/Method`.
    pub path: String,
    /// `unary`, `client-streaming`, `server-streaming` or `bidi-streaming`.
    pub kind: String,
    /// Example input JSON, scrubbed; absent when none can be built (an `Any` input).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<String>,
}

/// `method` as `/service/Method` when it has that shape after trimming, a leading `/` optional.
fn canonical_method(method: &str) -> Option<String> {
    let bare = method.trim();
    let bare = bare.strip_prefix('/').unwrap_or(bare);
    match bare.split_once('/') {
        Some((service, name)) if !service.is_empty() && !name.is_empty() && !name.contains('/') => {
            Some(format!("/{bare}"))
        }
        _ => None,
    }
}

/// Refuses a blank or malformed `method` argument; accepts an absent one.
pub(crate) fn method_arg(method: Option<&str>) -> Result<(), String> {
    match method {
        Some(m) if canonical_method(m).is_none() => {
            Err("`method` must be written as /package.Service/Method; nothing was sent".to_owned())
        }
        _ => Ok(()),
    }
}

/// The result from a prepared schema: `asked` or else the saved method chooses `method`.
///
/// A blank saved method chooses nothing; a chosen method the schema lacks is a warning.
pub(crate) fn methods_doc<C>(
    p: &Prepared<C>,
    asked: Option<&str>,
    seen: &Redactor,
) -> GrpcMethodsDoc {
    let mut kept = Capped::new(SERVICES_CAP);
    for service in p.schema.services() {
        let methods = (service.methods.into_iter())
            .map(|m| MethodInfoDoc {
                name: m.name,
                path: m.path,
                kind: m.kind.as_str().to_owned(),
            })
            .collect();
        kept.keep(ServiceDoc {
            name: service.name,
            methods,
        });
    }
    let chosen = asked.map_or_else(|| p.file.grpc_method(), str::to_owned);
    let mut warnings = Vec::new();
    let mut method = None;
    if !chosen.trim().is_empty() {
        // A saved method of another shape has no canonical path, so it is quoted as written.
        let path = canonical_method(&chosen).unwrap_or_else(|| chosen.trim().to_owned());
        match p.schema.method_type(&path) {
            Some(kind) => {
                method = Some(MethodDoc {
                    kind: kind.as_str().to_owned(),
                    example: p.schema.example_json(&path).map(|e| seen.scrub(&e)),
                    path,
                });
            }
            None => warnings.push(seen.scrub(&format!(
                "`{path}` is not in the schema, so no example is given"
            ))),
        }
    }
    GrpcMethodsDoc {
        url: seen.scrub(p.target.url()),
        source: if p.reflection { "reflection" } else { "protos" }.to_owned(),
        services: kept.events,
        omitted: kept.dropped,
        method,
        warnings,
    }
}

/// One message to send: a saved message by index, or JSON text.
pub(crate) enum Outgoing {
    Saved(usize),
    Data(String),
}

/// The messages the caller named: each title's saved message (even a blank one), then each
/// `data` text. `None` when neither argument was given; an unknown title is an error.
pub(crate) fn named(
    file: &RequestFile,
    args: &GrpcCallArgs,
) -> Result<Option<Vec<Outgoing>>, String> {
    if args.messages.is_none() && args.data.is_empty() {
        return Ok(None);
    }
    let saved = file.grpc_messages();
    let titles = args.messages.as_deref().unwrap_or_default();
    let mut chosen = Vec::with_capacity(titles.len() + args.data.len());
    for title in titles {
        let Some(index) = saved.iter().position(|m| &m.title == title) else {
            // An untitled message cannot be named, so it is left out of the list.
            let known: Vec<String> = (saved.iter())
                .filter(|m| !m.title.is_empty())
                .map(|m| format!("`{}`", m.title))
                .collect();
            let known = if known.is_empty() {
                "this request has no titled messages".to_owned()
            } else {
                format!("the titles are {}", known.join(", "))
            };
            return Err(format!(
                "no message titled `{title}`; {known}; nothing was sent"
            ));
        };
        chosen.push(Outgoing::Saved(index));
    }
    chosen.extend(args.data.iter().cloned().map(Outgoing::Data));
    Ok(Some(chosen))
}

/// What `rpc` sends: the named messages, or by default the saved messages that are not
/// blank, in file order, all of them for a method that streams its input and only the first
/// otherwise. Nothing to send, or more than one message for a single-message method, is an
/// error.
pub(crate) fn chosen(
    file: &RequestFile,
    args: &GrpcCallArgs,
    rpc: &str,
    kind: GrpcMethodType,
) -> Result<Vec<Outgoing>, String> {
    let streams_in = matches!(
        kind,
        GrpcMethodType::ClientStreaming | GrpcMethodType::BidiStreaming
    );
    let chosen = match named(file, args)? {
        Some(chosen) => chosen,
        None => {
            let saved = file.grpc_messages();
            let filled = (saved.iter().enumerate())
                .filter(|(_, m)| !m.message.trim().is_empty())
                .map(|(i, _)| Outgoing::Saved(i));
            if streams_in {
                filled.collect()
            } else {
                filled.take(1).collect()
            }
        }
    };
    if chosen.is_empty() {
        return Err(
            "this request has no messages to send (blank saved messages are skipped); \
             pass data; nothing was sent"
                .to_owned(),
        );
    }
    if !streams_in && chosen.len() > 1 {
        let (kind, n) = (kind.as_str(), chosen.len());
        return Err(format!(
            "{rpc} is a {kind} method and takes one message; {n} were chosen; nothing was sent"
        ));
    }
    Ok(chosen)
}

/// Sends each chosen message in order, then half-closes; stops at the first failure and
/// returns it, so nothing after it is sent.
pub(crate) async fn send_all(
    session: &GrpcSession,
    chosen: &[Outgoing],
    vars: &VarContext,
) -> Result<(), GrpcError> {
    for message in chosen {
        match message {
            Outgoing::Saved(i) => session.send_saved(*i, vars).await?,
            Outgoing::Data(json) => session.send_text(json.clone(), vars).await?,
        };
    }
    session.half_close().await;
    Ok(())
}

/// The result of `grpc_call`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct GrpcCallDoc {
    /// The URL called, with secrets scrubbed.
    pub url: String,
    /// The method as `/package.Service/Method`.
    pub method: String,
    /// Why the call ended: `status` (the server's status arrived), `count` (100 messages were
    /// received and the call was cancelled) or `error`.
    pub end: String,
    /// The status code, when `end` is `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<i32>,
    /// The status code's name, such as `OK`, when `end` is `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_name: Option<String>,
    /// The call's events in order.
    pub events: Vec<GrpcEventDoc>,
    /// Messages sent.
    pub sent: u64,
    /// Messages received.
    pub received: u64,
    /// Events not in `events`.
    pub dropped: u64,
    /// The request's send-time warnings, as send_request lists them, then notes about the
    /// call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// One event of the call.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct GrpcEventDoc {
    /// Position in the call, from 0.
    pub seq: u64,
    /// When it happened, RFC 3339 UTC with milliseconds.
    pub at: String,
    /// `connecting`, `headers`, `sent`, `received`, `trailers` or `error`.
    pub kind: String,
    /// The payload as text (a message as JSON), scrubbed.
    pub data: String,
    /// The payload's size on the wire in bytes.
    pub size: u64,
    /// Whether `data` was cut.
    pub truncated: bool,
    /// The saved message's index, on `sent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u64>,
    /// The metadata, on `headers` and `trailers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Vec<MetadataDoc>>,
    /// The status code, on `trailers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<i32>,
    /// The status code's name, on `trailers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_name: Option<String>,
    /// The status message, on `trailers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The hidden characters a sent message held, on `sent` when there are any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// One metadata entry; a repeated name is a separate entry.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct MetadataDoc {
    /// The metadata name.
    pub name: String,
    /// The value, scrubbed.
    pub value: String,
}

/// The read loop's sink: scrubbed event docs, counters and the last status seen.
pub(crate) struct Collector<'a> {
    redactor: &'a Redactor,
    kept: Capped<GrpcEventDoc>,
    sent: u64,
    received: u64,
    status: Option<i32>,
}

impl<'a> Collector<'a> {
    /// An empty sink that scrubs every text with `redactor`.
    pub(crate) fn new(redactor: &'a Redactor) -> Collector<'a> {
        Collector {
            redactor,
            kept: Capped::new(EVENTS_CAP),
            sent: 0,
            received: 0,
            status: None,
        }
    }

    /// Counts, scrubs and keeps `batch`'s events while they fit in 1 MiB; returns true right
    /// after the 100th received message, ignoring the rest of the batch.
    pub(crate) fn batch(&mut self, batch: &GrpcBatch) -> bool {
        self.kept.dropped += batch.dropped;
        for event in &batch.events {
            match &event.kind {
                GrpcEventKind::Sent { .. } => self.sent += 1,
                GrpcEventKind::Received => self.received += 1,
                GrpcEventKind::Trailers { status, .. } => self.status = Some(*status),
                _ => {}
            }
            let doc = self.event_doc(event);
            self.kept.keep(doc);
            if matches!(event.kind, GrpcEventKind::Received) && self.received >= RECEIVED_CAP {
                return true;
            }
        }
        false
    }

    /// The last trailers' status code, if any arrived.
    pub(crate) fn status(&self) -> Option<i32> {
        self.status
    }

    /// The result; `url`, `method` and `warnings` arrive scrubbed. `status` is reported only
    /// when `end` is `status`.
    pub(crate) fn doc(
        self,
        url: String,
        method: String,
        end: &str,
        status: Option<i32>,
        warnings: Vec<String>,
    ) -> GrpcCallDoc {
        let status = status.filter(|_| end == "status");
        GrpcCallDoc {
            url,
            method,
            end: end.to_owned(),
            status,
            status_name: status.map(|s| grpc_status_name(s).to_owned()),
            events: self.kept.events,
            sent: self.sent,
            received: self.received,
            dropped: self.kept.dropped,
            warnings,
        }
    }

    /// One event as its doc, with every text that leaves the tool scrubbed.
    fn event_doc(&self, event: &GrpcEvent) -> GrpcEventDoc {
        let (data, truncated) = self
            .redactor
            .scrub_cut(&event.data, DATA_CAP, event.truncated);
        let mut doc = GrpcEventDoc {
            seq: event.seq,
            at: stamp(event.at),
            kind: String::new(),
            data,
            size: event.size,
            truncated,
            index: None,
            metadata: None,
            status: None,
            status_name: None,
            message: None,
            warnings: Vec::new(),
        };
        doc.kind = match &event.kind {
            GrpcEventKind::Connecting => "connecting",
            GrpcEventKind::Headers { metadata } => {
                doc.metadata = Some(self.metadata(metadata));
                "headers"
            }
            GrpcEventKind::Sent { index, warnings } => {
                doc.index = Some(*index);
                doc.warnings = (warnings.iter())
                    .map(|w| self.redactor.scrub(&w.to_string()))
                    .collect();
                "sent"
            }
            GrpcEventKind::Received => "received",
            GrpcEventKind::Trailers {
                status,
                message,
                metadata,
            } => {
                doc.metadata = Some(self.metadata(metadata));
                doc.status = Some(*status);
                doc.status_name = Some(grpc_status_name(*status).to_owned());
                doc.message = Some(self.redactor.scrub(message));
                "trailers"
            }
            _ => "error",
        }
        .to_owned();
        doc
    }

    /// Metadata pairs as docs with each value scrubbed.
    fn metadata(&self, pairs: &[(String, String)]) -> Vec<MetadataDoc> {
        (pairs.iter())
            .map(|(name, value)| MetadataDoc {
                name: name.clone(),
                value: self.redactor.scrub(value),
            })
            .collect()
    }
}
