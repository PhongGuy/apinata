//! A real Socket.IO v4 server (socketioxide) on 127.0.0.1 for the Socket.IO item tests.
#![allow(dead_code)] // each test file uses a different subset

use bytes::Bytes;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use serde_json::Value;
use socketioxide::SocketIo;
use socketioxide::extract::{AckSender, Data, SocketRef};
use socketioxide::handler::ConnectHandler as _;
use socketioxide::socket::Sid;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::watch;

/// Per socket, the switch that releases its held replies once its opening emits are out.
type Gates = Arc<Mutex<HashMap<Sid, watch::Sender<bool>>>>;

/// The token `/chat` accepts in its connect auth.
pub const CHAT_TOKEN: &str = "chat-t0ken-42";

pub struct SioServer {
    pub port: u16,
}

impl SioServer {
    pub fn http(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// The event handlers both namespaces share; each replies only once `ready` holds true.
fn handlers(s: &SocketRef, ready: &watch::Receiver<bool>) {
    let r = ready.clone();
    s.on("echo", async move |s: SocketRef, Data::<Value>(v)| {
        opened(r).await;
        let _ = s.emit("echoed", &v);
    });
    let r = ready.clone();
    s.on("ack me", async move |Data::<Value>(v), ack: AckSender| {
        opened(r).await;
        let _ = ack.send(&v);
    });
    let r = ready.clone();
    s.on("late ack", async move |Data::<Value>(v), ack: AckSender| {
        opened(r).await;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let _ = ack.send(&v);
    });
    let r = ready.clone();
    s.on("bin", async move |s: SocketRef| {
        opened(r).await;
        let _ = s.emit("blob", &(Bytes::from_static(b"abc"), 1));
    });
    let r = ready.clone();
    s.on("ask", async move |s: SocketRef| {
        opened(r).await;
        let _ = s.emit_with_ack::<_, Value>("question", "?");
    });
    let r = ready.clone();
    s.on("bye", async move |s: SocketRef| {
        opened(r).await;
        let _ = s.disconnect();
    });
}

/// Waits until the socket's opening emits are out.
async fn opened(mut ready: watch::Receiver<bool>) {
    let _ = ready.wait_for(|r| *r).await;
}

pub async fn sio_server() -> SioServer {
    let (svc, io) = SocketIo::builder()
        .ping_interval(Duration::from_millis(500))
        .ping_timeout(Duration::from_secs(2))
        .build_svc();
    // Handlers are registered in connect middleware, which runs before the server answers the
    // connect; the connect handler itself is spawned after, so a client's first emit could miss them.
    let register = async |s: SocketRef| -> Result<(), Infallible> {
        handlers(&s, &watch::channel(true).1);
        Ok(())
    };
    io.ns("/", (async |_s: SocketRef| {}).with(register));
    let check = async |_s: SocketRef, Data::<Value>(auth): Data<Value>| {
        if auth.get("token").and_then(Value::as_str) == Some(CHAT_TOKEN) {
            Ok(())
        } else {
            Err("bad token")
        }
    };
    // Middleware cannot emit, since the socket is not connected yet, so `/chat` sends `welcome`
    // from its connect handler and the middleware holds every reply until that is out.
    let gates: Gates = Arc::default();
    let hold = {
        let gates = gates.clone();
        async move |s: SocketRef| -> Result<(), Infallible> {
            let (open, ready) = watch::channel(false);
            handlers(&s, &ready);
            gates.lock().expect("gates").insert(s.id, open);
            Ok(())
        }
    };
    let welcome = async move |s: SocketRef, Data::<Value>(auth): Data<Value>| {
        let _ = s.emit("welcome", &auth);
        if let Some(open) = gates.lock().expect("gates").remove(&s.id) {
            let _ = open.send(true);
        }
    };
    // The middleware added last runs first: the token check, then the held handlers.
    io.ns("/chat", welcome.with(hold).with(check));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let svc = svc.clone();
            tokio::spawn(async move {
                let _ = Builder::new(TokioExecutor::new())
                    .serve_connection_with_upgrades(TokioIo::new(tcp), svc)
                    .await;
            });
        }
    });
    SioServer { port }
}
