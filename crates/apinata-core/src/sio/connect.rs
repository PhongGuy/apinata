//! Connecting a Socket.IO item: the WebSocket upgrade, the Engine.IO open packet and the
//! namespace connect under one deadline, then a live session seeded with its opening.

use std::time::{Duration, Instant, SystemTime};

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;

use crate::execute::{ExecError, Executor};
use crate::session_log::Redactor;
use crate::sio::codec::{CodecError, Eio, Kind, OpenInfo, decode_eio, decode_sio, encode_connect};
use crate::sio::session::{SioLink, spawn_sio};
use crate::sio::target::SioTarget;
use crate::subscription::socket::close;
use crate::ws::connect::record_opening;
use crate::ws::event::{ClosedBy, WsDirection, WsEventKind, WsState, cut};
use crate::ws::session::{Shared, WsOptions, WsSession, handle, ws_config};

/// How long a failed handshake gives its close frame, so the error is not held behind a
/// server that stopped reading.
const FAILED_CLOSE_WAIT: Duration = Duration::from_millis(100);

const CLOSED_EARLY: &str =
    "the server closed the connection before the Socket.IO handshake finished";
const NO_POLLING: &str =
    "; the server did not accept the WebSocket transport, and long-polling is not supported";

/// Where the handshake stands, so a timeout can say what it was waiting for.
#[derive(Clone, Copy)]
enum Phase {
    Open,
    Namespace,
}

/// How the namespace answered: connected with its session id, or refused with this payload.
enum Reply {
    Connected {
        open: OpenInfo,
        sid: String,
        size: usize,
    },
    Refused {
        payload: Value,
        size: usize,
    },
}

impl Executor {
    /// Opens `target`: the upgrade through `upgrade_ws`, the Engine.IO open packet, then the
    /// namespace connect, all within the handshake timeout. The ring starts with `Connecting`,
    /// `Opened` and `Connected { sid }` (data: the namespace). A `44` reply returns a session
    /// already closed with its `ConnectError`. Fails with `ExecError::Handshake` otherwise.
    pub async fn connect_sio(
        &self,
        target: &SioTarget,
        options: WsOptions,
    ) -> Result<WsSession, ExecError> {
        let started = Instant::now();
        let at = SystemTime::now();
        let (response, opened) = self
            .upgrade_ws(target.request())
            .await
            .map_err(no_polling)?;
        let mut ws =
            WebSocketStream::from_raw_socket(opened.io, Role::Client, Some(ws_config())).await;

        // Every value the handshake hid is learned before the first event, so none is ever shown.
        let shared = Shared::new(&options);
        let mut hidden = target.hidden_values();
        hidden.extend_from_slice(response.derived_credentials());
        shared.learn(&hidden);
        record_opening(&shared, at, target.url(), &response, opened.protocol);

        // One deadline covers the upgrade and both reads; the phase outlives the timed future.
        let wait = target.handshake_timeout();
        let mut phase = Phase::Open;
        let mask = shared.mask();
        let reads = handshake(&mut ws, target, &mask, &mut phase);
        let ms = wait.as_millis();
        let reply = match tokio::time::timeout(wait.saturating_sub(started.elapsed()), reads).await
        {
            Ok(reply) => reply,
            Err(_) => Err(match phase {
                Phase::Open => format!("the server sent no Engine.IO open packet within {ms} ms"),
                Phase::Namespace => format!(
                    "the namespace {} did not answer the connect within {ms} ms",
                    target.namespace()
                ),
            }),
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err(message) => {
                let _ = tokio::time::timeout(FAILED_CLOSE_WAIT, close(&mut ws, 1000)).await;
                let message = mask.redact(&message);
                return Err(ExecError::handshake(target.url(), 101, message));
            }
        };

        let file = target.file().clone();
        match reply {
            Reply::Connected { open, sid, size } => {
                let kind = WsEventKind::Connected { sid };
                let data = target.namespace().to_owned();
                shared.record(WsDirection::Incoming, kind, data, size as u64);
                let link = SioLink {
                    namespace: target.namespace().to_owned(),
                    open,
                    ack_timeout: target.ack_timeout(),
                };
                Ok(spawn_sio(ws, shared, file, link, &options))
            }
            Reply::Refused { payload, size } => {
                let message = match &payload {
                    Value::Object(map) => match map.get("message") {
                        Some(Value::String(text)) => text.clone(),
                        _ => payload.to_string(),
                    },
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                let kind = WsEventKind::ConnectError { message };
                shared.record(
                    WsDirection::Incoming,
                    kind,
                    payload.to_string(),
                    size as u64,
                );
                let _ = tokio::time::timeout(FAILED_CLOSE_WAIT, close(&mut ws, 1000)).await;
                let kind = WsEventKind::Closed {
                    code: Some(1000),
                    reason: String::new(),
                    by: ClosedBy::Client,
                };
                shared.record(WsDirection::Info, kind, String::new(), 0);
                shared.set_state(WsState::Closed);
                // No task serves this handle: its commands meet a dropped receiver and fail at once.
                let (commands, _) = mpsc::channel(1);
                Ok(handle(shared, commands, file))
            }
        }
    }
}

/// A refused upgrade keeps its own error and says why no fallback was tried.
fn no_polling(e: ExecError) -> ExecError {
    match e {
        ExecError::Handshake {
            url,
            status,
            message,
        } if status != 101 => ExecError::handshake(url, status, format!("{message}{NO_POLLING}")),
        other => other,
    }
}

/// Reads the open packet, sends the namespace connect, and reads until the namespace answers,
/// answering pings meanwhile. Frames after the answer stay buffered for the session task.
/// Server text is masked before it is cut, so a hidden value never leaves a prefix behind.
async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    target: &SioTarget,
    mask: &Redactor,
    phase: &mut Phase,
) -> Result<Reply, String> {
    let first = next_text(ws).await?;
    let open = match first.as_deref().map(decode_eio) {
        Some(Ok(Eio::Open(open))) => open,
        Some(_) => {
            let text = first.unwrap_or_default();
            return Err(format!(
                "expected the Engine.IO open packet, got {}",
                cut(&mask.redact(&text), 64)
            ));
        }
        None => return Err("expected the Engine.IO open packet, got a binary frame".to_owned()),
    };

    *phase = Phase::Namespace;
    let namespace = target.namespace();
    let connect = encode_connect(namespace, target.connect_auth());
    send(ws, connect).await?;

    let unexpected =
        |reason: &str| format!("unexpected packet during the Socket.IO handshake: {reason}");
    loop {
        let Some(text) = next_text(ws).await? else {
            return Err(unexpected("a binary frame"));
        };
        let message = match decode_eio(&text) {
            Ok(Eio::Ping) => {
                send(ws, "3".to_owned()).await?;
                continue;
            }
            Ok(Eio::Noop) => continue,
            Ok(Eio::Close) => return Err(CLOSED_EARLY.to_owned()),
            Ok(Eio::Message(message)) => message,
            Ok(Eio::Open(_)) => return Err(unexpected("a second Engine.IO open packet")),
            Ok(Eio::Pong) => return Err(unexpected("an Engine.IO pong")),
            Ok(Eio::Upgrade) => return Err(unexpected("an Engine.IO upgrade")),
            Err(e) => return Err(unexpected(&codec_reason(e))),
        };
        let packet = decode_sio(message).map_err(|e| unexpected(&codec_reason(e)))?;
        let size = text.len();
        match packet.kind {
            Kind::Connect if packet.namespace == namespace => {
                let sid = packet
                    .data
                    .as_ref()
                    .and_then(|d| d.get("sid"))
                    .and_then(Value::as_str);
                return match sid {
                    Some(sid) => Ok(Reply::Connected {
                        open,
                        sid: sid.to_owned(),
                        size,
                    }),
                    None => Err("the server speaks Socket.IO v2; v3 or later is needed".to_owned()),
                };
            }
            Kind::ConnectError if packet.namespace == namespace => {
                let payload = packet.data.unwrap_or(Value::Null);
                return Ok(Reply::Refused { payload, size });
            }
            kind => {
                let on = cut(&mask.redact(&packet.namespace), 64);
                return Err(unexpected(&format!("{kind:?} on namespace {on}")));
            }
        }
    }
}

fn codec_reason(e: CodecError) -> String {
    match e {
        CodecError::Unknown(t) => format!("unknown packet type {}", cut(&t, 64)),
        CodecError::Malformed(what) => what,
    }
}

/// The next text frame, `None` for a binary one; a close, an error or the end is `CLOSED_EARLY`.
async fn next_text<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
) -> Result<Option<String>, String> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => return Ok(Some(text.to_string())),
            Some(Ok(Message::Binary(_))) => return Ok(None),
            Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
            Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(CLOSED_EARLY.to_owned()),
        }
    }
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    text: String,
) -> Result<(), String> {
    ws.send(Message::text(text))
        .await
        .map_err(|_| CLOSED_EARLY.to_owned())
}
