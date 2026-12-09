//! A real Socket.IO v4 server (socketioxide) on 127.0.0.1 for the Socket.IO item tests.
#![allow(dead_code)] // each test file uses a different subset

use bytes::Bytes;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use serde_json::Value;
use socketioxide::SocketIo;
use socketioxide::extract::{AckSender, Data, SocketRef};
use socketioxide::handler::ConnectHandler as _;
use std::convert::Infallible;
use std::time::Duration;
use tokio::net::TcpListener;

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

/// The event handlers both namespaces share.
fn handlers(s: &SocketRef) {
    s.on("echo", async |s: SocketRef, Data::<Value>(v)| {
        let _ = s.emit("echoed", &v);
    });
    s.on("ack me", async |Data::<Value>(v), ack: AckSender| {
        let _ = ack.send(&v);
    });
    s.on("late ack", async |Data::<Value>(v), ack: AckSender| {
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let _ = ack.send(&v);
    });
    s.on("bin", async |s: SocketRef| {
        let _ = s.emit("blob", &(Bytes::from_static(b"abc"), 1));
    });
    s.on("ask", async |s: SocketRef| {
        let _ = s.emit_with_ack::<_, Value>("question", "?");
    });
    s.on("bye", async |s: SocketRef| {
        let _ = s.disconnect();
    });
}

pub async fn sio_server() -> SioServer {
    let (svc, io) = SocketIo::builder()
        .ping_interval(Duration::from_millis(500))
        .ping_timeout(Duration::from_secs(2))
        .build_svc();
    // Handlers are registered in connect middleware, which runs before the server answers the
    // connect; the connect handler itself is spawned after, so a client's first emit could miss them.
    let register = async |s: SocketRef| -> Result<(), Infallible> {
        handlers(&s);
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
    // The middleware added last runs first: the token check, then the handlers.
    io.ns(
        "/chat",
        {
            async |s: SocketRef, Data::<Value>(auth): Data<Value>| {
                let _ = s.emit("welcome", &auth);
            }
        }
        .with(register)
        .with(check),
    );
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
