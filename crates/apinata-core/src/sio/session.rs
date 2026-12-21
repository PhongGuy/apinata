//! The Socket.IO socket task: answers pings, records events and ends with a named reason.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{self, Message};

use crate::request::RequestFile;
use crate::sio::codec::{
    CodecError, Eio, Kind, MAX_ATTACHMENT_BYTES, OpenInfo, Packet, decode_eio, decode_sio,
    encode_disconnect, encode_event, fill_placeholders,
};
use crate::sio::target::SioOutgoing;
use crate::subscription::socket::{close, drain};
use crate::ws::event::{ClosedBy, SioDisconnect, WsDirection, WsEventKind, WsState};
use crate::ws::session::{
    ClosedOnExit, Command, Shared, Write, WsError, WsOptions, WsSession, write,
};

/// What the handshake settled for the session: its namespace, timings and ack wait.
pub(crate) struct SioLink {
    pub(crate) namespace: String,
    pub(crate) open: OpenInfo,
    pub(crate) ack_timeout: Duration,
}

/// Spawns the task that owns `ws` after a namespace connect, and returns its handle (`ws::session::handle`).
pub(crate) fn spawn_sio<S>(
    ws: WebSocketStream<S>,
    shared: Arc<Shared>,
    file: RequestFile,
    link: SioLink,
    options: &WsOptions,
) -> WsSession
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // As for WebSocket: the handle subscribes and the guard exists before the task runs.
    let (commands, rx) = mpsc::channel(16);
    let session = crate::ws::session::handle(Arc::clone(&shared), commands, file);
    let closed = ClosedOnExit(shared);
    tokio::spawn(run(ws, closed, rx, link, options.send_wait()));
    session
}

/// What the end does to the socket between `Disconnected` and `Closed`.
enum Action {
    Close(u16),
    Drain,
    Nothing,
}

/// How the session ends: the reason and its detail, the transport action and the `Closed` fields.
struct End {
    reason: SioDisconnect,
    detail: String,
    action: Action,
    code: Option<u16>,
    close_reason: String,
    by: ClosedBy,
}

impl End {
    /// An end that counts as an error and closed nothing with a frame of its own.
    fn error(reason: SioDisconnect, detail: impl Into<String>, action: Action) -> End {
        End {
            reason,
            detail: detail.into(),
            action,
            code: None,
            close_reason: String::new(),
            by: ClosedBy::Dropped,
        }
    }

    fn parse(detail: impl Into<String>) -> End {
        End::error(SioDisconnect::ParseError, detail, Action::Close(1002))
    }

    fn deliberate(reason: SioDisconnect, by: ClosedBy) -> End {
        End {
            reason,
            detail: String::new(),
            action: Action::Close(1000),
            code: Some(1000),
            close_reason: String::new(),
            by,
        }
    }

    fn ping_timeout(open: &OpenInfo) -> End {
        let ms = (open.ping_interval + open.ping_timeout).as_millis();
        let detail = format!("no ping from the server within {ms} ms");
        End::error(SioDisconnect::PingTimeout, detail, Action::Close(1000))
    }

    /// A close cut off a write mid-frame, so no close frame can follow it.
    fn cut_off() -> End {
        End {
            reason: SioDisconnect::ClientDisconnect,
            detail: "the close cut off an unfinished send; no close frame was sent".to_owned(),
            action: Action::Nothing,
            code: None,
            close_reason: String::new(),
            by: ClosedBy::Client,
        }
    }
}

/// What the loop must do after a read.
enum Read {
    Continue,
    Pong,
    End(End),
}

/// A binary packet waiting for its attachments: the packet, the text frame's size, the
/// sizes of the attachments so far, and whether the packet is ignored once they are read.
struct Partial {
    packet: Packet,
    text_len: usize,
    sizes: Vec<usize>,
    total: usize,
    ignored: bool,
}

impl Partial {
    fn new(packet: Packet, text_len: usize, ignored: bool) -> Partial {
        Partial {
            packet,
            text_len,
            sizes: Vec::new(),
            total: 0,
            ignored,
        }
    }
}

/// An acked emit waiting for its ack: the seq of its `Emitted` row, its event and its deadline.
struct Waiting {
    of_seq: u64,
    event: String,
    deadline: Instant,
}

/// The session's acked emits: ids count up from 0, and each waits until its deadline.
struct Acks {
    next: u64,
    pending: BTreeMap<u64, Waiting>,
    timeout: Duration,
}

impl Acks {
    fn earliest(&self) -> Option<Instant> {
        // Ids and deadlines both grow, so the lowest id waits the shortest.
        self.pending.first_key_value().map(|(_, w)| w.deadline)
    }

    /// Records `AckTimedOut` for every emit whose deadline has passed and stops waiting for it.
    fn expire(&mut self, shared: &Shared) {
        let now = Instant::now();
        let ms = self.timeout.as_millis();
        self.pending.retain(|&id, w| {
            if w.deadline > now {
                return true;
            }
            let kind = WsEventKind::AckTimedOut {
                id,
                of_seq: w.of_seq,
            };
            let detail = format!("no ack for {} within {ms} ms", w.event);
            shared.record(WsDirection::Info, kind, detail, 0);
            false
        });
    }
}

/// Owns the socket: answers pings, records events, emits and their acks, refuses raw sends,
/// and ends with one `Disconnected` then one `Closed`.
async fn run<S: AsyncRead + AsyncWrite + Unpin>(
    mut ws: WebSocketStream<S>,
    closed: ClosedOnExit,
    mut commands: mpsc::Receiver<Command>,
    link: SioLink,
    send_wait: Duration,
) {
    let shared = &closed.0;
    let window = link.open.ping_interval + link.open.ping_timeout;
    // The server pings every interval; missing one by more than its timeout ends the session.
    let mut watchdog = Instant::now() + window;
    let mut partial = None;
    let mut queued = VecDeque::new();
    let mut acks = Acks {
        next: 0,
        pending: BTreeMap::new(),
        timeout: link.ack_timeout,
    };
    let end = loop {
        let ack_deadline = acks.earliest();
        tokio::select! {
            command = async {
                match queued.pop_front() {
                    Some(command) => Some(command),
                    None => commands.recv().await,
                }
            } => match command {
                None | Some(Command::Close) => {
                    break client_disconnect(&mut ws, &link, send_wait, &mut commands, &mut queued).await;
                }
                Some(Command::Send { reply, .. }) => {
                    let _ = reply.send(Err(WsError::SocketIoRaw));
                }
                Some(Command::Emit { outgoing, reply }) => {
                    let wrote = emit(&mut ws, shared, &link, send_wait, &mut commands, &mut queued, &mut acks, outgoing).await;
                    match wrote {
                        Emitted::Done(seq) => {
                            let _ = reply.send(seq.ok_or(WsError::Closed));
                        }
                        Emitted::Ended(error, end) => {
                            let _ = reply.send(Err(error));
                            break end;
                        }
                    }
                }
            },
            () = tokio::time::sleep_until(watchdog) => break End::ping_timeout(&link.open),
            () = async {
                match ack_deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => acks.expire(shared),
            next = futures_util::StreamExt::next(&mut ws) => match read(shared, &link, &mut partial, &mut acks, next) {
                Read::Continue => {}
                Read::Pong => {
                    watchdog = Instant::now() + window;
                    if let Some(end) = pong(&mut ws, send_wait, &mut commands, &mut queued).await {
                        break end;
                    }
                }
                Read::End(end) => break end,
            },
        }
    };
    finish(&mut ws, shared, end, &acks).await;
    drop(closed);
}

/// Records `AckUnanswered` for each ack still awaited, then `Disconnected`, performs the
/// end's transport action, then records `Closed`.
async fn finish<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    shared: &Shared,
    end: End,
    acks: &Acks,
) {
    // The map iterates in ascending id order, so the rows follow the emits.
    for (&id, w) in &acks.pending {
        let kind = WsEventKind::AckUnanswered {
            id,
            of_seq: w.of_seq,
        };
        let detail = format!("no ack for {} before the session ended", w.event);
        shared.record(WsDirection::Info, kind, detail, 0);
    }
    let kind = WsEventKind::Disconnected { reason: end.reason };
    shared.record(WsDirection::Info, kind, end.detail, 0);
    match end.action {
        Action::Close(code) => {
            shared.set_state(WsState::Closing);
            close(ws, code).await;
        }
        Action::Drain => drain(ws).await,
        Action::Nothing => {}
    }
    let kind = WsEventKind::Closed {
        code: end.code,
        reason: end.close_reason.clone(),
        by: end.by,
    };
    shared.record(WsDirection::Info, kind, end.close_reason, 0);
}

/// Leaves the namespace with its disconnect packet; the caller then closes the socket.
async fn client_disconnect<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    link: &SioLink,
    send_wait: Duration,
    commands: &mut mpsc::Receiver<Command>,
    queued: &mut VecDeque<Command>,
) -> End {
    let frame = Message::text(encode_disconnect(&link.namespace));
    match write(ws, frame, send_wait, commands, queued).await {
        Write::Done => End::deliberate(SioDisconnect::ClientDisconnect, ClosedBy::Client),
        Write::Interrupted => End::cut_off(),
        // The socket is unusable, so the close frame is skipped too.
        Write::Failed(_) | Write::TimedOut => End {
            detail: "the disconnect packet could not be sent; no close frame was sent".to_owned(),
            ..End::cut_off()
        },
    }
}

/// Answers a server ping; `Some` when the session must end instead.
async fn pong<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    send_wait: Duration,
    commands: &mut mpsc::Receiver<Command>,
    queued: &mut VecDeque<Command>,
) -> Option<End> {
    let wrote = write(ws, Message::text("3"), send_wait, commands, queued).await;
    written(wrote, "the pong", send_wait).map(|(_, end)| end)
}

/// How a write ended for the loop: `None` when done, else the error for the caller and the end.
fn written(wrote: Write, what: &str, send_wait: Duration) -> Option<(WsError, End)> {
    let transport =
        |detail: String| End::error(SioDisconnect::TransportError, detail, Action::Nothing);
    match wrote {
        Write::Done => None,
        Write::Interrupted => Some((WsError::Closed, End::cut_off())),
        Write::Failed(e) => Some((
            WsError::Closed,
            transport(format!("{what} could not be sent: {e}")),
        )),
        Write::TimedOut => {
            let ms = u64::try_from(send_wait.as_millis()).unwrap_or(u64::MAX);
            let end = transport(format!("{what} did not finish within {ms} ms"));
            Some((WsError::TimedOut { ms }, end))
        }
    }
}

/// How an emit ended for the loop.
enum Emitted {
    Done(Option<u64>),
    Ended(WsError, End),
}

/// Writes an emit, records its `Emitted` row and, when it wants an ack, starts its wait.
/// `Done` carries the row's seq, if recorded; `Ended` the caller's error and how the session ends.
#[expect(
    clippy::too_many_arguments,
    reason = "the loop's socket, queue and ack state all take part in one emit"
)]
async fn emit<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    shared: &Shared,
    link: &SioLink,
    send_wait: Duration,
    commands: &mut mpsc::Receiver<Command>,
    queued: &mut VecDeque<Command>,
    acks: &mut Acks,
    outgoing: SioOutgoing,
) -> Emitted {
    shared.learn(outgoing.hidden());
    let id = outgoing.ack().then(|| {
        let id = acks.next;
        acks.next += 1;
        id
    });
    let frame = encode_event(&link.namespace, id, outgoing.event(), outgoing.values());
    let size = frame.len() as u64;
    let wrote = write(ws, Message::text(frame), send_wait, commands, queued).await;
    if let Some((error, end)) = written(wrote, "the emit", send_wait) {
        return Emitted::Ended(error, end);
    }
    let kind = WsEventKind::Emitted {
        title: outgoing.title().map(str::to_owned),
        event: outgoing.event().to_owned(),
        ack_id: id,
        warnings: shared.message_warnings(outgoing.found()),
    };
    let data = outgoing.args().to_owned();
    let seq = shared.record(WsDirection::Outgoing, kind, data, size);
    if let (Some(id), Some(seq)) = (id, seq) {
        let waiting = Waiting {
            of_seq: seq,
            event: outgoing.event().to_owned(),
            deadline: Instant::now() + acks.timeout,
        };
        acks.pending.insert(id, waiting);
    }
    Emitted::Done(seq)
}

/// Reads one frame: records what it carries and says what the loop must do next.
fn read(
    shared: &Shared,
    link: &SioLink,
    partial: &mut Option<Partial>,
    acks: &mut Acks,
    next: Option<Result<Message, tungstenite::Error>>,
) -> Read {
    match next {
        Some(Ok(Message::Text(text))) => read_text(shared, link, partial, acks, text.as_str()),
        Some(Ok(Message::Binary(bytes))) => {
            let Some(mut waiting) = partial.take() else {
                return Read::End(End::parse(
                    "a binary frame arrived with no attachment awaited",
                ));
            };
            waiting.sizes.push(bytes.len());
            waiting.total += bytes.len();
            if waiting.total > MAX_ATTACHMENT_BYTES {
                return Read::End(End::parse("binary attachments over the 16 MiB limit"));
            }
            if waiting.sizes.len() < waiting.packet.attachments {
                *partial = Some(waiting);
                return Read::Continue;
            }
            complete(shared, acks, waiting)
        }
        Some(Ok(Message::Close(frame))) => {
            let (code, reason) = frame.map_or((None, String::new()), |f| {
                (Some(u16::from(f.code)), f.reason.as_str().to_owned())
            });
            Read::End(End {
                code,
                close_reason: reason,
                ..End::error(
                    SioDisconnect::TransportClose,
                    "the server closed the WebSocket connection",
                    Action::Drain,
                )
            })
        }
        Some(Ok(_)) => Read::Continue,
        Some(Err(e)) => Read::End(End::error(
            SioDisconnect::TransportError,
            format!("the connection was lost: {e}"),
            Action::Nothing,
        )),
        None => Read::End(End::error(
            SioDisconnect::TransportError,
            "the connection was lost without a close frame",
            Action::Nothing,
        )),
    }
}

/// Reads one text frame: an Engine.IO packet, which may carry a Socket.IO packet.
fn read_text(
    shared: &Shared,
    link: &SioLink,
    partial: &mut Option<Partial>,
    acks: &mut Acks,
    text: &str,
) -> Read {
    let note = |what: String| {
        shared.record(
            WsDirection::Info,
            WsEventKind::Error,
            format!("ignored {what}"),
            0,
        );
    };
    let ignored = |what: String| {
        note(what);
        Read::Continue
    };
    let message = match decode_eio(text) {
        Ok(Eio::Ping) => return Read::Pong,
        Ok(Eio::Pong | Eio::Upgrade | Eio::Noop) => return Read::Continue,
        Ok(Eio::Close) => {
            let detail = "the server closed the Engine.IO session";
            return Read::End(End::error(
                SioDisconnect::TransportClose,
                detail,
                Action::Close(1000),
            ));
        }
        Ok(Eio::Open(_)) => return ignored("a second Engine.IO open packet".to_owned()),
        Ok(Eio::Message(message)) => message,
        Err(CodecError::Unknown(t)) => {
            return ignored(format!("an unknown Engine.IO packet type {t:?}"));
        }
        Err(CodecError::Malformed(m)) => return Read::End(End::parse(m)),
    };
    // Attachments follow their packet directly, so any packet in between breaks the stream.
    if partial.is_some() {
        return Read::End(End::parse(
            "a packet arrived while binary attachments were awaited",
        ));
    }
    let packet = match decode_sio(message) {
        Ok(packet) => packet,
        Err(CodecError::Unknown(t)) => {
            return ignored(format!("an unknown Socket.IO packet type {t:?}"));
        }
        Err(CodecError::Malformed(m)) => return Read::End(End::parse(m)),
    };
    // An ignored packet's attachments still follow it, so they are read and dropped.
    let mut skip = |what: String, packet: Packet| {
        note(what);
        if packet.attachments > 0 {
            *partial = Some(Partial::new(packet, text.len(), true));
        }
        Read::Continue
    };
    if packet.namespace != link.namespace {
        let what = format!("a packet for namespace {}", packet.namespace);
        return skip(what, packet);
    }
    match packet.kind {
        Kind::Event | Kind::BinaryEvent | Kind::Ack | Kind::BinaryAck => {
            let waiting = Partial::new(packet, text.len(), false);
            if waiting.packet.attachments == 0 {
                return complete(shared, acks, waiting);
            }
            *partial = Some(waiting);
            Read::Continue
        }
        Kind::Disconnect => Read::End(End::deliberate(
            SioDisconnect::ServerDisconnect,
            ClosedBy::Server,
        )),
        Kind::Connect => ignored("a connect packet after connecting".to_owned()),
        Kind::ConnectError => ignored("a connect error after connecting".to_owned()),
    }
}

/// Handles a packet whose attachments have all arrived.
fn complete(shared: &Shared, acks: &mut Acks, waiting: Partial) -> Read {
    if waiting.ignored {
        return Read::Continue;
    }
    match waiting.packet.kind {
        Kind::Ack | Kind::BinaryAck => record_ack(shared, acks, waiting),
        _ => record_event(shared, waiting),
    }
}

/// The args with any placeholders filled; only a binary packet has placeholders, so plain
/// data shaped like one passes through.
fn filled(items: Vec<Value>, attachments: usize, sizes: &[usize]) -> Result<Value, End> {
    let mut args = Value::Array(items);
    if attachments > 0
        && let Err(CodecError::Malformed(m) | CodecError::Unknown(m)) =
            fill_placeholders(&mut args, sizes)
    {
        return Err(End::parse(m));
    }
    Ok(args)
}

/// Matches an ack to its waiting emit and records it; an ack nothing waits for is an error row.
fn record_ack(shared: &Shared, acks: &mut Acks, waiting: Partial) -> Read {
    let Partial {
        packet,
        text_len,
        sizes,
        total,
        ignored: _,
    } = waiting;
    // The codec guarantees an ack carries an id and an array.
    let (Some(id), Some(Value::Array(items))) = (packet.id, packet.data) else {
        return Read::End(End::parse("ack needs an id and an array"));
    };
    let args = match filled(items, packet.attachments, &sizes) {
        Ok(args) => args,
        Err(end) => return Read::End(end),
    };
    match acks.pending.remove(&id) {
        Some(w) => {
            let kind = WsEventKind::Ack {
                id,
                of_seq: w.of_seq,
            };
            let size = (text_len + total) as u64;
            shared.record(WsDirection::Incoming, kind, args.to_string(), size);
        }
        None => {
            let text = format!("ack {id} matches no waiting emit");
            shared.record(WsDirection::Info, WsEventKind::Error, text, 0);
        }
    }
    Read::Continue
}

/// Records a complete event: its name, then the remaining args with placeholders filled.
fn record_event(shared: &Shared, waiting: Partial) -> Read {
    let Partial {
        packet,
        text_len,
        sizes,
        total,
        ignored: _,
    } = waiting;
    // The codec guarantees an array that starts with a string name.
    let Some(Value::Array(mut items)) = packet.data else {
        return Read::End(End::parse(
            "event data must be an array starting with a name",
        ));
    };
    let event = match items.remove(0) {
        Value::String(name) => name,
        _ => {
            return Read::End(End::parse(
                "event data must be an array starting with a name",
            ));
        }
    };
    let args = match filled(items, packet.attachments, &sizes) {
        Ok(args) => args,
        Err(end) => return Read::End(end),
    };
    let kind = WsEventKind::Event {
        event,
        args_preview: String::new(),
        ack_requested: packet.id.is_some(),
        attachments: packet.attachments,
    };
    let size = (text_len + total) as u64;
    shared.record(WsDirection::Incoming, kind, args.to_string(), size);
    Read::Continue
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sio::codec::OpenInfo;
    use crate::ws::collect::{WsEnd, WsStops};
    use crate::ws::event::{ClosedBy, SioDisconnect, WsDirection, WsEvent, WsEventKind, WsState};
    use crate::ws::session::{WsError, ws_config};
    use crate::{Collection, ContextOptions, VarContext};
    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio::io::DuplexStream;
    use tokio::time::Instant;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};

    type Server = WebSocketStream<DuplexStream>;

    const ITEM: &str = "info:\n  name: s\n  type: socketio\nsocketio:\n  url: http://127.0.0.1:1\n  namespace: /chat\n  message:\n    - title: greet\n      selected: true\n      event: hello\n      args: '[\"{{who}}\"]'\n      ack: true\n";

    /// The Socket.IO item, its context, and the directory that holds them.
    fn sio_item() -> (tempfile::TempDir, RequestFile, VarContext) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        std::fs::write(
            dir.path().join("opencollection.yml"),
            "opencollection: \"1.0.0\"\ninfo:\n  name: t\n",
        )
        .expect("root");
        std::fs::write(dir.path().join("s.yml"), ITEM).expect("item");
        let c = Collection::open(dir.path()).expect("opens");
        let options = ContextOptions::new()
            .env_var("who", "me")
            .sensitive_env_var("secret", "s3cret-value-9");
        let vars = VarContext::new(&c, options).expect("context");
        let file = RequestFile::load(dir.path().join("s.yml")).expect("loads");
        (dir, file, vars)
    }

    fn link(interval_s: u64, timeout_s: u64, ack_ms: u64) -> SioLink {
        SioLink {
            namespace: "/chat".to_owned(),
            open: OpenInfo {
                sid: "sid-1".to_owned(),
                ping_interval: Duration::from_secs(interval_s),
                ping_timeout: Duration::from_secs(timeout_s),
            },
            ack_timeout: Duration::from_millis(ack_ms),
        }
    }

    /// A session over an in-memory socket, the server side, and the item's context and directory.
    async fn pair_sio(link: SioLink) -> (WsSession, Server, VarContext, tempfile::TempDir) {
        pair_sio_with(link, 1 << 16, WsOptions::new()).await
    }

    /// As `pair_sio`, over a pipe of `pipe` bytes and with these session options.
    async fn pair_sio_with(
        link: SioLink,
        pipe: usize,
        options: WsOptions,
    ) -> (WsSession, Server, VarContext, tempfile::TempDir) {
        let (client, server) = tokio::io::duplex(pipe);
        let client =
            WebSocketStream::from_raw_socket(client, Role::Client, Some(ws_config())).await;
        let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let (dir, file, vars) = sio_item();
        let s = spawn_sio(client, Shared::new(&options), file, link, &options);
        (s, server, vars, dir)
    }

    async fn bounded<T>(wait: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(60), wait)
            .await
            .expect("finished within 60 s")
    }

    async fn say(server: &mut Server, text: &str) {
        bounded(server.send(Message::text(text.to_owned())))
            .await
            .expect("sent");
    }

    /// The next text frame the client wrote.
    async fn heard(server: &mut Server) -> String {
        loop {
            match bounded(server.next()).await {
                Some(Ok(Message::Text(t))) => return t.as_str().to_owned(),
                Some(Ok(_)) => {}
                other => panic!("no text frame: {other:?}"),
            }
        }
    }

    /// Reads the server side until it ends: every text frame and the close code, if any.
    fn drain_server(mut server: Server) -> tokio::task::JoinHandle<(Vec<String>, Option<u16>)> {
        tokio::spawn(async move {
            let (mut texts, mut code) = (Vec::new(), None);
            while let Some(Ok(m)) = server.next().await {
                match m {
                    Message::Text(t) => texts.push(t.as_str().to_owned()),
                    Message::Close(Some(f)) => code = Some(u16::from(f.code)),
                    _ => {}
                }
            }
            (texts, code)
        })
    }

    async fn until(s: &WsSession, done: impl Fn(&[WsEvent]) -> bool) -> Vec<WsEvent> {
        bounded(async {
            loop {
                let events = s.events_since(0).events;
                if done(&events) {
                    return events;
                }
                s.changed().await;
            }
        })
        .await
    }

    fn closed(events: &[WsEvent]) -> bool {
        matches!(
            events.last().map(|e| &e.kind),
            Some(WsEventKind::Closed { .. })
        )
    }

    fn disconnected(events: &[WsEvent]) -> Option<SioDisconnect> {
        events.iter().find_map(|e| match e.kind {
            WsEventKind::Disconnected { reason } => Some(reason),
            _ => None,
        })
    }

    fn last_close(events: &[WsEvent]) -> (Option<u16>, ClosedBy) {
        match &events.last().expect("an event").kind {
            WsEventKind::Closed { code, by, .. } => (*code, *by),
            other => panic!("last is {other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn pings_are_answered_and_never_logged() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        for _ in 0..3 {
            say(&mut server, "2").await;
            assert_eq!(heard(&mut server).await, "3");
        }
        say(&mut server, "6").await;
        say(&mut server, "3").await;
        say(&mut server, "42/chat,[\"after\"]").await;
        let events = until(&s, |e| !e.is_empty()).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(matches!(&events[0].kind, WsEventKind::Event { event, .. } if event == "after"));
        assert_eq!(s.state(), WsState::Open);
    }

    #[tokio::test(start_paused = true)]
    async fn events_and_server_ack_requests_become_rows() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        let news = "42/chat,[\"news\",{\"a\":1},2]";
        say(&mut server, news).await;
        say(&mut server, "42/chat,5[\"ask\",\"?\"]").await;
        let events = until(&s, |e| e.len() == 2).await;
        assert_eq!(
            events[0].kind,
            WsEventKind::Event {
                event: "news".to_owned(),
                args_preview: "[{\"a\":1},2]".to_owned(),
                ack_requested: false,
                attachments: 0,
            }
        );
        assert_eq!(
            (events[0].direction, events[0].data.as_str(), events[0].size),
            (WsDirection::Incoming, "[{\"a\":1},2]", news.len() as u64)
        );
        assert!(matches!(
            &events[1].kind,
            WsEventKind::Event { event, ack_requested: true, .. } if event == "ask"
        ));
        assert!(
            tokio::time::timeout(Duration::from_secs(5), heard(&mut server))
                .await
                .is_err(),
            "a server ack request is never answered"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn binary_events_wait_for_their_attachments() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        let text = "451-/chat,[\"blob\",{\"_placeholder\":true,\"num\":0},1]";
        say(&mut server, text).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            s.events_since(0).events.is_empty(),
            "nothing before the attachment"
        );
        bounded(server.send(Message::binary(b"abc".to_vec())))
            .await
            .expect("binary");
        let events = until(&s, |e| !e.is_empty()).await;
        assert_eq!(
            events[0].kind,
            WsEventKind::Event {
                event: "blob".to_owned(),
                args_preview: "[{\"_binary\":true,\"size\":3},1]".to_owned(),
                ack_requested: false,
                attachments: 1,
            }
        );
        assert_eq!(events[0].size, text.len() as u64 + 3);
    }

    #[tokio::test(start_paused = true)]
    async fn placeholder_shaped_data_in_a_plain_event_passes_through() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        say(
            &mut server,
            "42/chat,[\"x\",{\"_placeholder\":true,\"num\":0}]",
        )
        .await;
        let events = until(&s, |e| !e.is_empty()).await;
        assert_eq!(
            events[0].data, "[{\"_placeholder\":true,\"num\":0}]",
            "{events:?}"
        );
        assert_eq!(s.state(), WsState::Open);
    }

    #[tokio::test(start_paused = true)]
    async fn an_ignored_binary_packet_skips_its_attachments() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        say(
            &mut server,
            "452-/other,[\"x\",{\"_placeholder\":true,\"num\":0}]",
        )
        .await;
        for _ in 0..2 {
            bounded(server.send(Message::binary(b"ab".to_vec())))
                .await
                .expect("binary");
        }
        say(&mut server, "42/chat,[\"after\"]").await;
        let events = until(&s, |e| e.len() == 2).await;
        assert_eq!(events[0].kind, WsEventKind::Error, "{events:?}");
        assert!(matches!(&events[1].kind, WsEventKind::Event { event, .. } if event == "after"));
        assert_eq!(s.state(), WsState::Open);
    }

    #[tokio::test(start_paused = true)]
    async fn hostile_packets_end_with_a_parse_error() {
        let big = vec![0u8; 9 << 20];
        let cases: Vec<Vec<Message>> = vec![
            vec![Message::text("465-/chat,[\"x\"]")],
            vec![Message::binary(b"stray".to_vec())],
            vec![Message::text("42/chat,[1]")],
            vec![
                Message::text("451-/chat,[\"x\",{\"_placeholder\":true,\"num\":0}]"),
                Message::text("42/chat,[\"early\"]"),
            ],
            vec![
                Message::text("452-/chat,[\"x\"]"),
                Message::binary(big.clone()),
                Message::binary(big.clone()),
            ],
            vec![
                Message::text("452-/other,[\"x\"]"),
                Message::binary(big.clone()),
                Message::binary(big.clone()),
            ],
            vec![
                Message::text("451-/other,[\"x\"]"),
                Message::text("42/chat,[\"early\"]"),
            ],
        ];
        for frames in cases {
            let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
            for frame in frames {
                bounded(server.send(frame)).await.expect("sent");
            }
            let _reader = drain_server(server);
            let events = until(&s, closed).await;
            assert_eq!(
                disconnected(&events),
                Some(SioDisconnect::ParseError),
                "{events:?}"
            );
            assert_eq!(last_close(&events).1, ClosedBy::Dropped);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_types_and_foreign_namespaces_are_error_rows() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        say(&mut server, "9").await;
        say(&mut server, "47/chat,[]").await;
        say(&mut server, "42/other,[\"x\"]").await;
        say(&mut server, "44/chat,{\"message\":\"late\"}").await;
        let events = until(&s, |e| e.len() == 4).await;
        assert!(
            events.iter().all(|e| e.kind == WsEventKind::Error),
            "{events:?}"
        );
        assert!(events[2].data.contains("/other"), "{}", events[2].data);
        assert_eq!(s.state(), WsState::Open);
    }

    #[tokio::test(start_paused = true)]
    async fn the_server_disconnect_ends_normally() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        say(&mut server, "41/chat,").await;
        let reader = drain_server(server);
        let events = until(&s, closed).await;
        assert_eq!(disconnected(&events), Some(SioDisconnect::ServerDisconnect));
        assert_eq!(last_close(&events), (Some(1000), ClosedBy::Server));
        assert_eq!(bounded(reader).await.expect("joined").1, Some(1000));
    }

    #[tokio::test(start_paused = true)]
    async fn transport_ends_are_errors() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        let frame = CloseFrame {
            code: 1001.into(),
            reason: "going".into(),
        };
        bounded(server.close(Some(frame))).await.expect("close");
        let _reader = drain_server(server);
        let events = until(&s, closed).await;
        assert_eq!(disconnected(&events), Some(SioDisconnect::TransportClose));
        assert_eq!(last_close(&events), (Some(1001), ClosedBy::Dropped));

        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        say(&mut server, "1").await;
        let _reader = drain_server(server);
        let events = until(&s, closed).await;
        assert_eq!(disconnected(&events), Some(SioDisconnect::TransportClose));
        assert_eq!(last_close(&events).1, ClosedBy::Dropped);

        let (s, server, ..) = pair_sio(link(25, 20, 10_000)).await;
        drop(server);
        let events = until(&s, closed).await;
        assert_eq!(disconnected(&events), Some(SioDisconnect::TransportError));
        assert_eq!(last_close(&events), (None, ClosedBy::Dropped));
    }

    #[tokio::test(start_paused = true)]
    async fn missed_pings_end_with_a_ping_timeout_and_each_ping_resets_the_watch() {
        let (s, mut server, ..) = pair_sio(link(1, 1, 10_000)).await;
        let start = Instant::now();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        say(&mut server, "2").await;
        assert_eq!(heard(&mut server).await, "3");
        let _reader = drain_server(server);
        let events = until(&s, |e| disconnected(e).is_some()).await;
        let waited = start.elapsed();
        assert!(
            waited >= Duration::from_millis(3500) && waited < Duration::from_millis(3600),
            "{waited:?}"
        );
        assert_eq!(disconnected(&events), Some(SioDisconnect::PingTimeout));
        let events = until(&s, closed).await;
        assert_eq!(last_close(&events).1, ClosedBy::Dropped);
    }

    #[tokio::test(start_paused = true)]
    async fn close_sends_the_namespace_disconnect_first() {
        let (s, server, ..) = pair_sio(link(25, 20, 10_000)).await;
        let reader = drain_server(server);
        bounded(s.close()).await;
        let events = s.events_since(0).events;
        assert_eq!(disconnected(&events), Some(SioDisconnect::ClientDisconnect));
        assert_eq!(last_close(&events), (Some(1000), ClosedBy::Client));
        let (texts, code) = bounded(reader).await.expect("joined");
        assert_eq!((texts, code), (vec!["41/chat,".to_owned()], Some(1000)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_raw_send_is_refused_without_a_row() {
        let (s, _server, ..) = pair_sio(link(25, 20, 10_000)).await;
        let raw =
            crate::ws::target::WsOutgoing::new(None, "text".to_owned(), "x".to_owned(), Vec::new());
        assert_eq!(bounded(s.send(raw)).await, Err(WsError::SocketIoRaw));
        assert!(s.events_since(0).events.is_empty());
    }

    use crate::sio::target::EmitSource;
    use crate::ws::session::handle;

    fn ad_hoc(event: &str, args: &str, ack: bool) -> EmitSource {
        EmitSource::AdHoc {
            event: event.to_owned(),
            args: args.to_owned(),
            ack,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_emit_writes_the_packet_and_logs_it() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let seq = bounded(s.emit(
            ad_hoc("chat message", "[\"hi\", {\"room\": 1}]", false),
            &vars,
        ))
        .await
        .expect("emitted");
        let frame = "42/chat,[\"chat message\",\"hi\",{\"room\":1}]";
        assert_eq!(heard(&mut server).await, frame);
        let events = s.events_since(0).events;
        assert_eq!(events[0].seq, seq);
        assert_eq!(
            (
                &events[0].kind,
                events[0].direction,
                events[0].data.as_str(),
                events[0].size
            ),
            (
                &WsEventKind::Emitted {
                    title: None,
                    event: "chat message".to_owned(),
                    ack_id: None,
                    warnings: Vec::new(),
                },
                WsDirection::Outgoing,
                "[\"hi\",{\"room\":1}]",
                frame.len() as u64
            )
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_saved_message_emits_with_its_title_and_an_ack_id() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        bounded(s.emit(EmitSource::Saved(0), &vars))
            .await
            .expect("emitted");
        assert_eq!(heard(&mut server).await, "42/chat,0[\"hello\",\"me\"]");
        assert_eq!(
            s.events_since(0).events[0].kind,
            WsEventKind::Emitted {
                title: Some("greet".to_owned()),
                event: "hello".to_owned(),
                ack_id: Some(0),
                warnings: Vec::new(),
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn acks_match_their_emit_and_ids_count_up() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let first = bounded(s.emit(ad_hoc("a", "[]", true), &vars))
            .await
            .expect("first");
        let second = bounded(s.emit(ad_hoc("b", "[]", true), &vars))
            .await
            .expect("second");
        assert_eq!(heard(&mut server).await, "42/chat,0[\"a\"]");
        assert_eq!(heard(&mut server).await, "42/chat,1[\"b\"]");
        say(&mut server, "43/chat,1[\"for b\"]").await;
        say(
            &mut server,
            "461-/chat,0[{\"_placeholder\":true,\"num\":0}]",
        )
        .await;
        bounded(server.send(Message::binary(vec![1, 2, 3, 4])))
            .await
            .expect("binary");
        let events = until(&s, |e| e.len() == 4).await;
        assert_eq!(
            events[2].kind,
            WsEventKind::Ack {
                id: 1,
                of_seq: second
            }
        );
        assert_eq!(events[2].data, "[\"for b\"]");
        assert_eq!(
            events[3].kind,
            WsEventKind::Ack {
                id: 0,
                of_seq: first
            }
        );
        assert_eq!(events[3].data, "[{\"_binary\":true,\"size\":4}]");
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_ack_times_out_and_the_session_stays_open() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 2_000)).await;
        let start = Instant::now();
        let seq = bounded(s.emit(ad_hoc("slow", "[]", true), &vars))
            .await
            .expect("emitted");
        heard(&mut server).await;
        let events = until(&s, |e| e.len() == 2).await;
        let waited = start.elapsed();
        assert!(
            waited >= Duration::from_secs(2) && waited < Duration::from_millis(2100),
            "{waited:?}"
        );
        assert_eq!(
            events[1].kind,
            WsEventKind::AckTimedOut { id: 0, of_seq: seq }
        );
        assert!(events[1].data.contains("slow"), "{}", events[1].data);
        assert_eq!(s.state(), WsState::Open);
        say(&mut server, "43/chat,0[]").await;
        let events = until(&s, |e| e.len() == 3).await;
        assert_eq!(
            events[2].kind,
            WsEventKind::Error,
            "a late ack is not an Ack"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn acks_pending_at_the_end_become_unanswered_rows_before_the_disconnect() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let first = bounded(s.emit(ad_hoc("a", "[]", true), &vars))
            .await
            .expect("a");
        let second = bounded(s.emit(ad_hoc("b", "[]", true), &vars))
            .await
            .expect("b");
        heard(&mut server).await;
        heard(&mut server).await;
        say(&mut server, "41/chat,").await;
        let _reader = drain_server(server);
        let events = until(&s, closed).await;
        assert_eq!(events.len(), 6, "{events:?}");
        assert_eq!(
            events[2].kind,
            WsEventKind::AckUnanswered {
                id: 0,
                of_seq: first
            }
        );
        assert_eq!(events[2].direction, WsDirection::Info);
        assert_eq!(events[2].data, "no ack for a before the session ended");
        assert_eq!(
            events[3].kind,
            WsEventKind::AckUnanswered {
                id: 1,
                of_seq: second
            }
        );
        assert_eq!(
            events[4].kind,
            WsEventKind::Disconnected {
                reason: SioDisconnect::ServerDisconnect
            }
        );
        assert!(matches!(events[5].kind, WsEventKind::Closed { .. }));
    }

    #[tokio::test(start_paused = true)]
    async fn answered_and_timed_out_acks_leave_no_unanswered_row() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 1_000)).await;
        bounded(s.emit(ad_hoc("a", "[]", true), &vars))
            .await
            .expect("a");
        heard(&mut server).await;
        say(&mut server, "43/chat,0[]").await;
        until(&s, |e| {
            e.iter().any(|x| matches!(x.kind, WsEventKind::Ack { .. }))
        })
        .await;
        bounded(s.emit(ad_hoc("b", "[]", true), &vars))
            .await
            .expect("b");
        heard(&mut server).await;
        until(&s, |e| {
            e.iter()
                .any(|x| matches!(x.kind, WsEventKind::AckTimedOut { .. }))
        })
        .await;
        let _reader = drain_server(server);
        bounded(s.close()).await;
        let events = s.events_since(0).events;
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, WsEventKind::AckUnanswered { .. })),
            "{events:?}"
        );
        assert_eq!(disconnected(&events), Some(SioDisconnect::ClientDisconnect));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_with_an_ack_pending_hands_the_sink_the_unanswered_row() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let seq = bounded(s.emit(ad_hoc("a", "[]", true), &vars))
            .await
            .expect("a");
        heard(&mut server).await;
        say(&mut server, "42/chat,[\"tick\"]").await;
        let _reader = drain_server(server);
        let mut seen = Vec::new();
        let end = bounded(s.collect(
            WsStops::new().count(1),
            |b| seen.extend(b.events.iter().map(|e| e.kind.clone())),
            std::future::pending(),
        ))
        .await;
        assert_eq!(end, WsEnd::Count);
        assert!(
            seen.contains(&WsEventKind::AckUnanswered { id: 0, of_seq: seq }),
            "{seen:?}"
        );
        assert!(
            matches!(seen.last(), Some(WsEventKind::Closed { .. })),
            "{seen:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn bad_emits_send_nothing_and_log_an_error() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        for (event, args) in [
            ("connect", "[]"),
            ("e", "{\"a\":1}"),
            ("e", "[\"{{nope}}\"]"),
        ] {
            let got = bounded(s.emit(ad_hoc(event, args, false), &vars)).await;
            assert!(
                matches!(got, Err(WsError::Resolve(_))),
                "{event} {args}: {got:?}"
            );
        }
        let events = s.events_since(0).events;
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|e| e.kind == WsEventKind::Error));
        assert!(
            tokio::time::timeout(Duration::from_secs(1), heard(&mut server))
                .await
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_emitted_secret_is_masked_in_the_row_but_sent_in_full() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        bounded(s.emit(ad_hoc("e", "[\"{{secret}}\"]", false), &vars))
            .await
            .expect("emitted");
        assert_eq!(
            heard(&mut server).await,
            "42/chat,[\"e\",\"s3cret-value-9\"]"
        );
        assert_eq!(s.events_since(0).events[0].data, "[\"[redacted]\"]");
    }

    #[tokio::test(start_paused = true)]
    async fn raw_sends_are_refused_on_a_socketio_session_and_emit_on_a_websocket_one() {
        let (s, _server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        assert_eq!(
            bounded(s.send_text("x".to_owned(), &vars)).await,
            Err(WsError::SocketIoRaw)
        );
        assert_eq!(
            bounded(s.send_saved(0, &vars)).await,
            Err(WsError::SocketIoRaw)
        );
        assert!(s.events_since(0).events.is_empty());

        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("w.yml");
        std::fs::write(
            &path,
            "info:\n  name: w\n  type: websocket\nwebsocket:\n  url: ws://127.0.0.1:1/\n",
        )
        .expect("write");
        let ws_file = RequestFile::load(&path).expect("loads");
        let (commands, _rx) = tokio::sync::mpsc::channel(1);
        let ws = handle(Shared::new(&WsOptions::new()), commands, ws_file);
        assert_eq!(
            bounded(ws.emit(ad_hoc("e", "[]", false), &vars)).await,
            Err(WsError::NotSocketIo)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_emit_after_close_is_closed() {
        let (s, server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let _reader = drain_server(server);
        bounded(s.close()).await;
        assert_eq!(
            bounded(s.emit(ad_hoc("e", "[]", false), &vars)).await,
            Err(WsError::Closed)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_count_stop_counts_socketio_events() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        for n in 0..3 {
            say(&mut server, &format!("42/chat,[\"tick\",{n}]")).await;
        }
        until(&s, |e| e.len() == 3).await;
        let _reader = drain_server(server);
        let mut ticks = Vec::new();
        let end = bounded(s.collect(
            WsStops::new().count(2),
            |b| {
                ticks.extend(
                    b.events
                        .iter()
                        .filter(|e| matches!(e.kind, WsEventKind::Event { .. }))
                        .map(|e| e.data.clone()),
                );
            },
            std::future::pending(),
        ))
        .await;
        assert_eq!(end, WsEnd::Count);
        assert_eq!(ticks, ["[0]", "[1]"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_event_restarts_the_idle_clock() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        let started = Instant::now();
        tokio::spawn(async move {
            for n in 0..2 {
                tokio::time::sleep(Duration::from_millis(600)).await;
                say(&mut server, &format!("42/chat,[\"tick\",{n}]")).await;
            }
            while let Some(Ok(_)) = server.next().await {}
        });
        let end = bounded(s.collect(
            WsStops::new().idle(Duration::from_secs(1)),
            |_| {},
            std::future::pending(),
        ))
        .await;
        assert_eq!(end, WsEnd::Idle);
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(2200) && took < Duration::from_millis(2300),
            "{took:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_idle_stop_waits_for_a_pending_ack() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let started = Instant::now();
        let seq = bounded(s.emit(ad_hoc("slow", "[]", true), &vars))
            .await
            .expect("emitted");
        tokio::spawn(async move {
            heard(&mut server).await;
            tokio::time::sleep(Duration::from_secs(3)).await;
            say(&mut server, "43/chat,0[\"late\"]").await;
            while let Some(Ok(_)) = server.next().await {}
        });
        let mut kinds = Vec::new();
        let end = bounded(s.collect(
            WsStops::new().idle(Duration::from_secs(1)),
            |b| kinds.extend(b.events.iter().map(|e| e.kind.clone())),
            std::future::pending(),
        ))
        .await;
        assert_eq!(end, WsEnd::Idle);
        assert!(
            kinds.contains(&WsEventKind::Ack { id: 0, of_seq: seq }),
            "{kinds:?}"
        );
        assert!(
            !kinds
                .iter()
                .any(|k| matches!(k, WsEventKind::AckUnanswered { .. })),
            "{kinds:?}"
        );
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(4) && took < Duration::from_millis(4100),
            "{took:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_ack_releases_the_idle_stop() {
        let (s, server, vars, _dir) = pair_sio(link(25, 20, 2_000)).await;
        let _reader = drain_server(server);
        let started = Instant::now();
        bounded(s.emit(ad_hoc("never", "[]", true), &vars))
            .await
            .expect("emitted");
        let mut kinds = Vec::new();
        let end = bounded(s.collect(
            WsStops::new().idle(Duration::from_secs(1)),
            |b| kinds.extend(b.events.iter().map(|e| e.kind.clone())),
            std::future::pending(),
        ))
        .await;
        assert_eq!(end, WsEnd::Idle);
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, WsEventKind::AckTimedOut { id: 0, .. })),
            "{kinds:?}"
        );
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(3) && took < Duration::from_millis(3100),
            "{took:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn max_time_still_ends_a_collection_with_an_ack_pending() {
        let (s, server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let _reader = drain_server(server);
        let started = Instant::now();
        let seq = bounded(s.emit(ad_hoc("never", "[]", true), &vars))
            .await
            .expect("emitted");
        let mut kinds = Vec::new();
        let end = bounded(
            s.collect(
                WsStops::new()
                    .idle(Duration::from_secs(1))
                    .max(Duration::from_secs(2)),
                |b| kinds.extend(b.events.iter().map(|e| e.kind.clone())),
                std::future::pending(),
            ),
        )
        .await;
        assert_eq!(end, WsEnd::MaxTime);
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(2) && took < Duration::from_millis(2100),
            "{took:?}"
        );
        assert!(
            kinds.contains(&WsEventKind::AckUnanswered { id: 0, of_seq: seq }),
            "{kinds:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_ack_timeout_after_the_count_stop_still_reaches_the_sink() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 500)).await;
        let seq = bounded(s.emit(ad_hoc("never", "[]", true), &vars))
            .await
            .expect("emitted");
        heard(&mut server).await;
        say(&mut server, "42/chat,[\"news\",1]").await;
        // Both rows are logged before collect starts, so the count stop lands between them.
        let timed_out = WsEventKind::AckTimedOut { id: 0, of_seq: seq };
        until(&s, |e| e.iter().any(|x| x.kind == timed_out)).await;
        let _reader = drain_server(server);
        let mut kinds = Vec::new();
        let end = bounded(s.collect(
            WsStops::new().count(1),
            |b| kinds.extend(b.events.iter().map(|e| e.kind.clone())),
            std::future::pending(),
        ))
        .await;
        assert_eq!(end, WsEnd::Count);
        let news = kinds
            .iter()
            .position(|k| matches!(k, WsEventKind::Event { event, .. } if event == "news"))
            .expect("news");
        let kept = kinds.iter().position(|k| *k == timed_out).expect("kept");
        assert!(news < kept, "{kinds:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_emit_without_an_ack_does_not_hold_the_idle_stop() {
        let (s, server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let _reader = drain_server(server);
        let started = Instant::now();
        bounded(s.emit(ad_hoc("plain", "[]", false), &vars))
            .await
            .expect("emitted");
        let end = bounded(s.collect(
            WsStops::new().idle(Duration::from_secs(1)),
            |_| {},
            std::future::pending(),
        ))
        .await;
        assert_eq!(end, WsEnd::Idle);
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(1) && took < Duration::from_millis(1100),
            "{took:?}"
        );
    }

    /// A 64 KiB emit, which stalls in a 1 KiB pipe the server never reads.
    fn big_args() -> String {
        format!("[\"{}\"]", "x".repeat(64 * 1024))
    }

    fn no_emitted_row(events: &[WsEvent]) -> bool {
        !events
            .iter()
            .any(|e| matches!(e.kind, WsEventKind::Emitted { .. }))
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_during_a_stalled_emit_abandons_it_after_the_grace_period() {
        let options = WsOptions::new().send_timeout(Duration::from_secs(10));
        let (s, _server, vars, _dir) = pair_sio_with(link(25, 20, 10_000), 1024, options).await;
        let s = Arc::new(s);
        let sender = Arc::clone(&s);
        let stalled =
            tokio::spawn(
                async move { sender.emit(ad_hoc("big", &big_args(), false), &vars).await },
            );
        tokio::time::sleep(Duration::from_millis(100)).await;
        let started = Instant::now();
        bounded(s.close()).await;
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(500) && waited < Duration::from_secs(5),
            "{waited:?}"
        );
        assert_eq!(bounded(stalled).await.expect("task"), Err(WsError::Closed));
        let events = s.events_since(0).events;
        let [.., why, _] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(
            (&why.kind, why.data.as_str()),
            (
                &WsEventKind::Disconnected {
                    reason: SioDisconnect::ClientDisconnect
                },
                "the close cut off an unfinished send; no close frame was sent"
            )
        );
        assert_eq!(last_close(&events), (None, ClosedBy::Client));
        assert!(no_emitted_row(&events), "{events:?}");
        assert_eq!(s.state(), WsState::Closed);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_emit_times_out_and_ends_the_session() {
        let options = WsOptions::new().send_timeout(Duration::from_secs(2));
        let (s, _server, vars, _dir) = pair_sio_with(link(25, 20, 10_000), 1024, options).await;
        let started = Instant::now();
        let got = bounded(s.emit(ad_hoc("big", &big_args(), false), &vars)).await;
        let waited = started.elapsed();
        assert_eq!(got, Err(WsError::TimedOut { ms: 2000 }));
        assert!(
            waited >= Duration::from_secs(2) && waited < Duration::from_secs(10),
            "{waited:?}"
        );
        let events = until(&s, closed).await;
        assert_eq!(disconnected(&events), Some(SioDisconnect::TransportError));
        assert!(
            events
                .iter()
                .any(|e| e.data == "the emit did not finish within 2000 ms"),
            "{events:?}"
        );
        assert!(no_emitted_row(&events), "{events:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_binary_ack_nothing_waits_for_still_drains_its_attachments() {
        let (s, mut server, ..) = pair_sio(link(25, 20, 10_000)).await;
        say(
            &mut server,
            "462-/chat,7[{\"_placeholder\":true,\"num\":0},{\"_placeholder\":true,\"num\":1}]",
        )
        .await;
        for _ in 0..2 {
            bounded(server.send(Message::binary(b"ab".to_vec())))
                .await
                .expect("binary");
        }
        say(&mut server, "42/chat,[\"after\"]").await;
        let events = until(&s, |e| e.len() == 2).await;
        assert_eq!(
            (&events[0].kind, events[0].data.as_str()),
            (&WsEventKind::Error, "ack 7 matches no waiting emit"),
            "{events:?}"
        );
        assert!(matches!(&events[1].kind, WsEventKind::Event { event, .. } if event == "after"));
        assert_eq!(s.state(), WsState::Open);
    }

    #[tokio::test(start_paused = true)]
    async fn a_secret_echoed_in_an_ack_is_masked_in_its_row() {
        let (s, mut server, vars, _dir) = pair_sio(link(25, 20, 10_000)).await;
        let seq = bounded(s.emit(ad_hoc("e", "[\"{{secret}}\"]", true), &vars))
            .await
            .expect("emitted");
        assert_eq!(
            heard(&mut server).await,
            "42/chat,0[\"e\",\"s3cret-value-9\"]"
        );
        say(&mut server, "43/chat,0[\"got s3cret-value-9\"]").await;
        let events = until(&s, |e| e.len() == 2).await;
        assert_eq!(events[1].kind, WsEventKind::Ack { id: 0, of_seq: seq });
        assert_eq!(events[1].data, "[\"got [redacted]\"]");
    }
}
