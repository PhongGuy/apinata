//! A scripted Socket.IO peer on 127.0.0.1 for handshakes a real server never produces: it
//! accepts any upgrade (or refuses with a status), plays steps, then reads until the client leaves.
#![allow(dead_code)] // each test file uses a different subset

use super::ws_peer::Seen;
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

#[derive(Clone, Debug)]
pub enum Step {
    /// Sends this text frame.
    Text(String),
    /// Sends this binary frame.
    Binary(Vec<u8>),
    /// Reads until a text frame starting with this prefix arrives.
    Expect(&'static str),
    /// Sends a close frame with this code.
    Close(u16),
    /// Drops the TCP connection without a close frame.
    Drop,
    /// Holds the connection without reading, so a close frame gets no reply.
    Hang,
}

/// An Engine.IO open packet with these ping timings in milliseconds.
pub fn open_packet(interval_ms: u64, timeout_ms: u64) -> String {
    format!(
        "0{{\"sid\":\"peer-sid\",\"upgrades\":[],\"pingInterval\":{interval_ms},\"pingTimeout\":{timeout_ms},\"maxPayload\":1000000}}"
    )
}

pub struct SioPeer {
    pub port: u16,
    pub seen: Seen,
}

impl SioPeer {
    pub fn http(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

pub async fn sio_peer(refuse: Option<u16>, steps: Vec<Step>) -> SioPeer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let seen = Seen::default();
    let record = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(connection(tcp, refuse, steps.clone(), record.clone()));
        }
    });
    SioPeer { port, seen }
}

async fn connection(tcp: TcpStream, refuse: Option<u16>, steps: Vec<Step>, seen: Seen) {
    let record = seen.clone();
    #[allow(clippy::result_large_err)] // tungstenite's `Callback` fixes this signature
    let callback = move |req: &Request, res: Response| -> Result<Response, ErrorResponse> {
        let path = req.uri().path_and_query().map_or("", |p| p.as_str());
        record.push(format!("path: {path}"));
        match refuse {
            Some(status) => Err(http::Response::builder()
                .status(status)
                .header("content-length", "0")
                .body(None)
                .expect("reply")),
            None => Ok(res),
        }
    };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tcp, callback).await else {
        return;
    };
    for step in steps {
        match step {
            Step::Text(text) => {
                if ws.send(Message::text(text)).await.is_err() {
                    return;
                }
            }
            Step::Binary(bytes) => {
                if ws.send(Message::binary(bytes)).await.is_err() {
                    return;
                }
            }
            Step::Expect(prefix) => loop {
                match ws.next().await {
                    Some(Ok(m)) => {
                        if note(&seen, &m).is_some_and(|t| t.starts_with(prefix)) {
                            break;
                        }
                    }
                    _ => return,
                }
            },
            Step::Close(code) => {
                let frame = CloseFrame {
                    code: CloseCode::from(code),
                    reason: "".into(),
                };
                let _ = ws.close(Some(frame)).await;
            }
            Step::Drop => return,
            Step::Hang => {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                return;
            }
        }
    }
    while let Some(Ok(m)) = ws.next().await {
        note(&seen, &m);
    }
}

/// Records `m` in `seen` and returns its text, if it was a text frame.
fn note(seen: &Seen, m: &Message) -> Option<String> {
    match m {
        Message::Text(t) => {
            seen.push(format!("recv: {}", t.as_str()));
            Some(t.as_str().to_owned())
        }
        Message::Binary(b) => {
            seen.push(format!("recv-binary: {}", b.len()));
            None
        }
        Message::Close(f) => {
            let code = f.as_ref().map_or(0, |f| u16::from(f.code));
            seen.push(format!("close: {code}"));
            None
        }
        _ => None,
    }
}
