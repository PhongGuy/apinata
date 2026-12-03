//! The scripted peer answers each path as scripted, plays its frames and records what it saw.

use crate::common::bounded;
use crate::common::ws_peer::{Frame, Reply, Script, Then, peer};
use futures_util::{SinkExt as _, StreamExt as _};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

/// The reply head, lowercased, to a hand-written upgrade request for `path`.
async fn head(port: u16, path: &str) -> String {
    let mut tcp = bounded(TcpStream::connect(("127.0.0.1", port)))
        .await
        .expect("connect");
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    bounded(tcp.write_all(request.as_bytes()))
        .await
        .expect("write");
    let read = async {
        let mut reply = Vec::new();
        let mut buf = [0u8; 1024];
        while !reply.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tcp.read(&mut buf).await.expect("read");
            assert!(n > 0, "closed before the head ended");
            reply.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&reply).to_ascii_lowercase()
    };
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .expect("head within 5 s")
}

#[tokio::test]
async fn an_accepted_socket_echoes_and_the_handshake_is_recorded() {
    let p = peer(Script::open(Then::Echo).route("/chat", Reply::Accept(Some("chat")))).await;
    let tcp = bounded(TcpStream::connect(("127.0.0.1", p.port)))
        .await
        .expect("connect");
    let mut request = p.ws("/chat").into_client_request().expect("request");
    request
        .headers_mut()
        .insert("sec-websocket-protocol", "chat".parse().expect("value"));
    let (mut ws, response) = bounded(tokio_tungstenite::client_async(request, tcp))
        .await
        .expect("handshake");
    let chosen = response
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok());
    assert_eq!(chosen, Some("chat"));
    bounded(ws.send(Message::text("hi"))).await.expect("send");
    assert_eq!(
        bounded(ws.next()).await.expect("frame").expect("ok"),
        Message::text("hi")
    );
    bounded(ws.close(None)).await.expect("close");
    let lines = p
        .seen
        .until(|l| l.iter().any(|l| l.starts_with("close: ")))
        .await;
    assert_eq!(p.seen.with_prefix("path: "), vec!["/chat"]);
    assert_eq!(p.seen.with_prefix("sec-websocket-protocol: "), vec!["chat"]);
    assert_eq!(p.seen.with_prefix("sec-websocket-key: ").len(), 1);
    assert!(lines.contains(&"recv: hi".to_owned()), "{lines:?}");
}

#[tokio::test]
async fn scripted_handshake_replies_come_back_as_written() {
    let script = Script::open(Then::Echo)
        .route("/old", Reply::Redirect(302, "http://localhost:{port}/ws"))
        .route("/forged", Reply::Forged)
        .route("/deflate", Reply::Extension)
        .route("/gone", Reply::Status(403));
    let p = peer(script).await;
    let redirect = head(p.port, "/old").await;
    assert!(redirect.starts_with("http/1.1 302"), "{redirect}");
    assert!(
        redirect.contains(&format!("location: http://localhost:{}/ws", p.port)),
        "{redirect}"
    );
    let forged = head(p.port, "/forged").await;
    assert!(forged.starts_with("http/1.1 101"), "{forged}");
    assert!(
        forged.contains("sec-websocket-accept: zm9yz2vkigfjy2vwdce="),
        "{forged}"
    );
    let deflate = head(p.port, "/deflate").await;
    assert!(
        deflate.contains("sec-websocket-extensions: permessage-deflate"),
        "{deflate}"
    );
    assert!(head(p.port, "/gone").await.starts_with("http/1.1 403"));
    assert!(head(p.port, "/missing").await.starts_with("http/1.1 404"));
}

#[tokio::test]
async fn scripted_frames_play_in_order() {
    let frames = vec![
        Frame::Binary(vec![1, 2]),
        Frame::Flood { count: 3, size: 5 },
        Frame::Close(4001, "bye"),
    ];
    let p = peer(Script::open(Then::Say(frames))).await;
    let tcp = bounded(TcpStream::connect(("127.0.0.1", p.port)))
        .await
        .expect("connect");
    let (mut ws, _) = bounded(tokio_tungstenite::client_async(p.ws("/ws"), tcp))
        .await
        .expect("handshake");
    assert_eq!(
        bounded(ws.next()).await.expect("frame").expect("ok"),
        Message::binary(vec![1, 2])
    );
    for _ in 0..3 {
        assert_eq!(
            bounded(ws.next()).await.expect("frame").expect("ok"),
            Message::text("xxxxx")
        );
    }
    match bounded(ws.next()).await.expect("frame").expect("ok") {
        Message::Close(Some(f)) => {
            assert_eq!((f.code, f.reason.as_str()), (CloseCode::from(4001), "bye"))
        }
        other => panic!("expected a close, got {other:?}"),
    }

    let p = peer(Script::open(Then::Say(vec![Frame::Drop]))).await;
    let tcp = bounded(TcpStream::connect(("127.0.0.1", p.port)))
        .await
        .expect("connect");
    let (mut ws, _) = bounded(tokio_tungstenite::client_async(p.ws("/ws"), tcp))
        .await
        .expect("handshake");
    assert!(matches!(bounded(ws.next()).await, None | Some(Err(_))));
}
