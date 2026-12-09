//! The Socket.IO test servers themselves: the real server's wire format and the scripted peer.

use crate::common::bounded;
use crate::common::sio_peer::{Step, open_packet, sio_peer};
use crate::common::sio_server::{CHAT_TOKEN, sio_server};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

type Raw = WebSocketStream<TcpStream>;

async fn raw(port: u16) -> Result<Raw, tokio_tungstenite::tungstenite::Error> {
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.expect("tcp");
    let url = format!("ws://127.0.0.1:{port}/socket.io/?EIO=4&transport=websocket");
    tokio_tungstenite::client_async(url, tcp)
        .await
        .map(|(ws, _)| ws)
}

/// The next text frame that is not an Engine.IO ping, answering each ping on the way.
async fn text(ws: &mut Raw) -> String {
    loop {
        match bounded(ws.next()).await {
            Some(Ok(Message::Text(t))) if t.as_str() == "2" => {
                ws.send(Message::text("3")).await.expect("pong");
            }
            Some(Ok(Message::Text(t))) => return t.as_str().to_owned(),
            Some(Ok(_)) => {}
            other => panic!("no text frame: {other:?}"),
        }
    }
}

#[tokio::test]
async fn the_real_server_opens_connects_welcomes_and_refuses_a_bad_token() {
    let server = sio_server().await;
    let mut ws = raw(server.port).await.expect("upgrade");
    let open = text(&mut ws).await;
    assert!(open.starts_with("0{\"sid\":"), "{open}");
    assert!(open.contains("\"pingInterval\":500"), "{open}");
    let auth = format!("40/chat,{{\"token\":\"{CHAT_TOKEN}\"}}");
    ws.send(Message::text(auth)).await.expect("connect");
    let connected = text(&mut ws).await;
    assert!(connected.starts_with("40/chat,{\"sid\":"), "{connected}");
    // An emit sent as soon as the connect is acknowledged is still answered after the welcome.
    ws.send(Message::text("42/chat,7[\"ack me\",{\"n\":1}]"))
        .await
        .expect("emit");
    assert_eq!(
        text(&mut ws).await,
        format!("42/chat,[\"welcome\",{{\"token\":\"{CHAT_TOKEN}\"}}]")
    );
    assert_eq!(text(&mut ws).await, "43/chat,7[{\"n\":1}]");

    let mut refused = raw(server.port).await.expect("upgrade");
    text(&mut refused).await;
    refused
        .send(Message::text("40/chat,{\"token\":\"wrong\"}"))
        .await
        .expect("connect");
    assert_eq!(
        text(&mut refused).await,
        "44/chat,{\"message\":\"bad token\"}"
    );
}

#[tokio::test]
async fn the_scripted_peer_plays_its_steps_and_records_what_it_saw() {
    let steps = vec![
        Step::Text(open_packet(1000, 1000)),
        Step::Expect("40"),
        Step::Text("40{\"sid\":\"x\"}".to_owned()),
        Step::Close(1000),
    ];
    let peer = sio_peer(None, steps).await;
    let mut ws = raw(peer.port).await.expect("upgrade");
    assert_eq!(text(&mut ws).await, open_packet(1000, 1000));
    ws.send(Message::text("40")).await.expect("connect");
    assert_eq!(text(&mut ws).await, "40{\"sid\":\"x\"}");
    let lines = peer.seen.until(|l| l.iter().any(|x| x == "recv: 40")).await;
    assert_eq!(lines[0], "path: /socket.io/?EIO=4&transport=websocket");

    let refusing = sio_peer(Some(400), Vec::new()).await;
    match raw(refusing.port).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(reply)) => {
            assert_eq!(reply.status().as_u16(), 400);
        }
        other => panic!("expected a 400 refusal, got {:?}", other.map(|_| ())),
    }
}
