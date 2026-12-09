//! The Socket.IO socket task: answers pings, records events and ends with a named reason.

use std::collections::VecDeque;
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
    encode_disconnect, fill_placeholders,
};
use crate::subscription::socket::{close, drain};
use crate::ws::event::{ClosedBy, SioDisconnect, WsDirection, WsEventKind, WsState};
use crate::ws::session::{
    ClosedOnExit, Command, Shared, Write, WsError, WsOptions, WsSession, write,
};

/// What the handshake settled for the session: its namespace, timings and ack wait.
pub(crate) struct SioLink {
    pub(crate) namespace: String,
    pub(crate) open: OpenInfo,
    #[expect(dead_code, reason = "ack deadlines (Task 6) read it")]
    pub(crate) ack_timeout: Duration,
}

/// Spawns the task that owns `ws` after a namespace connect, and returns its handle (`ws::session::handle`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "connect_sio (Task 7) spawns it")
)]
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

/// Owns the socket: answers pings, records events, refuses raw sends, and ends with one
/// `Disconnected` then one `Closed`.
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
    let end = loop {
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
            },
            () = tokio::time::sleep_until(watchdog) => break End::ping_timeout(&link.open),
            next = futures_util::StreamExt::next(&mut ws) => match read(shared, &link, &mut partial, next) {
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
    finish(&mut ws, shared, end).await;
    drop(closed);
}

/// Records `Disconnected`, performs the end's transport action, then records `Closed`.
async fn finish<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    shared: &Shared,
    end: End,
) {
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
    let transport =
        |detail: String| End::error(SioDisconnect::TransportError, detail, Action::Nothing);
    match write(ws, Message::text("3"), send_wait, commands, queued).await {
        Write::Done => None,
        Write::Interrupted => Some(End::cut_off()),
        Write::Failed(e) => Some(transport(format!("the pong could not be sent: {e}"))),
        Write::TimedOut => {
            let ms = send_wait.as_millis();
            Some(transport(format!("the pong did not finish within {ms} ms")))
        }
    }
}

/// Reads one frame: records what it carries and says what the loop must do next.
fn read(
    shared: &Shared,
    link: &SioLink,
    partial: &mut Option<Partial>,
    next: Option<Result<Message, tungstenite::Error>>,
) -> Read {
    match next {
        Some(Ok(Message::Text(text))) => read_text(shared, link, partial, text.as_str()),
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
            if waiting.ignored {
                return Read::Continue;
            }
            record_event(shared, waiting)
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
fn read_text(shared: &Shared, link: &SioLink, partial: &mut Option<Partial>, text: &str) -> Read {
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
        Kind::Event | Kind::BinaryEvent => {
            let waiting = Partial::new(packet, text.len(), false);
            if waiting.packet.attachments == 0 {
                return record_event(shared, waiting);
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
        Kind::Ack | Kind::BinaryAck => skip("an ack".to_owned(), packet),
    }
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
    let mut args = Value::Array(items);
    // Only a binary packet has placeholders; plain data shaped like one passes through.
    if packet.attachments > 0
        && let Err(CodecError::Malformed(m) | CodecError::Unknown(m)) =
            fill_placeholders(&mut args, &sizes)
    {
        return Read::End(End::parse(m));
    }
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
        let (client, server) = tokio::io::duplex(1 << 16);
        let client =
            WebSocketStream::from_raw_socket(client, Role::Client, Some(ws_config())).await;
        let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let options = WsOptions::new();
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
    async fn a_raw_send_reaches_the_task_and_is_refused() {
        let (s, _server, ..) = pair_sio(link(25, 20, 10_000)).await;
        let raw =
            crate::ws::target::WsOutgoing::new(None, "text".to_owned(), "x".to_owned(), Vec::new());
        assert_eq!(bounded(s.send(raw)).await, Err(WsError::SocketIoRaw));
        assert!(s.events_since(0).events.is_empty());
    }
}
