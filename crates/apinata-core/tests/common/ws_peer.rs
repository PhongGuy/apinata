//! A scripted WebSocket peer on 127.0.0.1 for the WebSocket item tests: a handshake reply per
//! path (accept, forged accept, extension, redirect, status) and, once open, a scripted
//! conversation. Core's unit tests include this file through a `#[path]` module.
#![allow(dead_code)] // each test file uses a different subset

use futures_util::{SinkExt as _, StreamExt as _};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

/// How the peer answers a handshake on one path.
#[derive(Clone, Debug)]
pub enum Reply {
    /// 101, naming this subprotocol when set.
    Accept(Option<&'static str>),
    /// 101 with a Sec-WebSocket-Accept that does not match the key.
    Forged,
    /// 101 with `Sec-WebSocket-Extensions: permessage-deflate`.
    Extension,
    /// This status with this Location; `{port}` in it becomes the peer's port.
    Redirect(u16, &'static str),
    /// This status and no body.
    Status(u16),
}

/// One scripted frame or action, played once the socket is open.
#[derive(Clone, Debug)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
    /// `count` text frames of `size` bytes each.
    Flood {
        count: usize,
        size: usize,
    },
    /// A close frame, then reads until the client answers.
    Close(u16, &'static str),
    /// Drops the TCP connection without a close frame.
    Drop,
}

/// What the peer does once a socket is open.
#[derive(Clone, Debug)]
pub enum Then {
    /// Echoes text and binary frames until the client leaves.
    Echo,
    /// Plays these frames, then echoes.
    Say(Vec<Frame>),
    /// Never reads or writes; holds the socket open.
    Stall,
}

#[derive(Clone, Debug)]
pub struct Script {
    pub routes: Vec<(&'static str, Reply)>,
    pub then: Then,
}

impl Script {
    /// Accepts `/ws` with no subprotocol, then `then`; any other path is a 404.
    pub fn open(then: Then) -> Script {
        Script {
            routes: vec![("/ws", Reply::Accept(None))],
            then,
        }
    }

    pub fn route(mut self, path: &'static str, reply: Reply) -> Script {
        self.routes.push((path, reply));
        self
    }
}

/// What the peer saw, in order: `path: ..`, one line per value of `sec-websocket-key`,
/// `sec-websocket-protocol`, `sec-websocket-extensions`, `authorization` and `x-key`, then
/// `recv: <text>`, `recv-binary: <len>`, `ping` and `close: <code>` once open.
#[derive(Clone, Default)]
pub struct Seen(Arc<Mutex<Vec<String>>>);

impl Seen {
    pub fn lines(&self) -> Vec<String> {
        self.0.lock().expect("seen").clone()
    }

    pub fn push(&self, line: String) {
        self.0.lock().expect("seen").push(line);
    }

    /// The rest of every line that starts with `prefix`.
    pub fn with_prefix(&self, prefix: &str) -> Vec<String> {
        self.lines()
            .into_iter()
            .filter_map(|l| l.strip_prefix(prefix).map(str::to_owned))
            .collect()
    }

    /// The lines once `done` holds for them, waiting at most five seconds.
    pub async fn until(&self, done: impl Fn(&[String]) -> bool) -> Vec<String> {
        for _ in 0..500 {
            let lines = self.lines();
            if done(&lines) {
                return lines;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.lines()
    }
}

pub struct Peer {
    pub port: u16,
    pub seen: Seen,
}

impl Peer {
    pub fn ws(&self, path: &str) -> String {
        format!("ws://127.0.0.1:{}{path}", self.port)
    }

    pub fn http(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

pub async fn peer(script: Script) -> Peer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let seen = Seen::default();
    let record = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(connection(tcp, script.clone(), record.clone(), port));
        }
    });
    Peer { port, seen }
}

async fn connection(tcp: TcpStream, script: Script, seen: Seen, port: u16) {
    let record = seen.clone();
    let routes = script.routes.clone();
    #[allow(clippy::result_large_err)] // tungstenite's `Callback` fixes this signature
    let callback = move |req: &Request, mut res: Response| -> Result<Response, ErrorResponse> {
        let path = req.uri().path().to_owned();
        record.push(format!("path: {path}"));
        for name in [
            "sec-websocket-key",
            "sec-websocket-protocol",
            "sec-websocket-extensions",
            "authorization",
            "x-key",
        ] {
            for value in req.headers().get_all(name) {
                record.push(format!("{name}: {}", value.to_str().unwrap_or("?")));
            }
        }
        let reply = routes
            .iter()
            .find(|(p, _)| *p == path)
            .map_or(Reply::Status(404), |(_, r)| r.clone());
        let bare = |status: u16, location: Option<String>| {
            let mut builder = http::Response::builder()
                .status(status)
                .header("content-length", "0");
            if let Some(location) = location {
                builder = builder.header("location", location);
            }
            builder.body(None).expect("reply")
        };
        let headers = res.headers_mut();
        match reply {
            Reply::Accept(Some(protocol)) => {
                headers.insert(
                    "sec-websocket-protocol",
                    http::HeaderValue::from_static(protocol),
                );
            }
            Reply::Accept(None) => {}
            Reply::Forged => {
                headers.insert(
                    "sec-websocket-accept",
                    http::HeaderValue::from_static("Zm9yZ2VkIGFjY2VwdCE="),
                );
            }
            Reply::Extension => {
                headers.insert(
                    "sec-websocket-extensions",
                    http::HeaderValue::from_static("permessage-deflate"),
                );
            }
            Reply::Redirect(status, location) => {
                return Err(bare(
                    status,
                    Some(location.replace("{port}", &port.to_string())),
                ));
            }
            Reply::Status(status) => return Err(bare(status, None)),
        }
        Ok(res)
    };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tcp, callback).await else {
        return;
    };
    let frames = match script.then {
        Then::Stall => {
            // `ws` stays alive and unread, so the client's writes back up.
            std::future::pending::<()>().await;
            return;
        }
        Then::Echo => Vec::new(),
        Then::Say(frames) => frames,
    };
    for frame in frames {
        let message = match frame {
            Frame::Text(text) => Message::text(text),
            Frame::Binary(bytes) => Message::binary(bytes),
            Frame::Flood { count, size } => {
                let text = "x".repeat(size);
                for _ in 0..count {
                    if ws.send(Message::text(text.clone())).await.is_err() {
                        return;
                    }
                }
                continue;
            }
            Frame::Close(code, reason) => {
                let frame = CloseFrame {
                    code: CloseCode::from(code),
                    reason: reason.into(),
                };
                if ws.close(Some(frame)).await.is_ok() {
                    while let Some(Ok(_)) = ws.next().await {}
                }
                return;
            }
            Frame::Drop => return,
        };
        if ws.send(message).await.is_err() {
            return;
        }
    }
    while let Some(Ok(message)) = ws.next().await {
        match message {
            Message::Text(text) => {
                seen.push(format!("recv: {}", text.as_str()));
                if ws.send(Message::Text(text)).await.is_err() {
                    return;
                }
            }
            Message::Binary(bytes) => {
                seen.push(format!("recv-binary: {}", bytes.len()));
                if ws.send(Message::Binary(bytes)).await.is_err() {
                    return;
                }
            }
            Message::Ping(_) => seen.push("ping".to_owned()),
            Message::Close(frame) => seen.push(match frame {
                Some(f) => format!("close: {}", u16::from(f.code)),
                None => "close: none".to_owned(),
            }),
            _ => {}
        }
    }
}
