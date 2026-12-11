//! CONNECT tunnels and the raw byte relay that upgraded connections become.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use hyper::body::Incoming;
use hyper::upgrade::OnUpgrade;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Instant;

use super::CaptureEvent;
use super::forward::{Denied, Origin, addresses, denied};
use super::intercept;
use super::server::{Activity, ConnSlot, INTERCEPT_WINDOW, IdleIo, Shared, WindowEnd, text};
use super::upstream::{Body, connect_any, empty};

/// CONNECT host:port: `forward::addresses` (403 + `Refused` when refused; 502, no event, when
/// nothing accepts), then 200. A listed intercept host gets TLS termination (403 + `Refused`
/// once the intercept window has closed). Any other host gets a byte-for-byte copy until either
/// side closes or the connection's `Activity` (from the request extensions) is idle for
/// `limits.idle`; then one `Tunnel { authority, sent: client-to-target bytes, received:
/// target-to-client bytes, duration }`.
pub(crate) async fn connect(
    mut req: Request<Incoming>,
    peer: SocketAddr,
    shared: Arc<Shared>,
) -> Response<Body> {
    let uri = req.uri();
    // Only authority-form host:port is a CONNECT target; a scheme, a path or userinfo is
    // refused, and the recorded authority is rebuilt from host and port alone.
    let authority_form = uri.scheme().is_none()
        && uri.path_and_query().is_none()
        && uri.authority().is_some_and(|a| !a.as_str().contains('@'));
    let (true, Some(host), Some(port)) = (authority_form, uri.host(), uri.port_u16()) else {
        return text(
            StatusCode::BAD_REQUEST,
            "CONNECT needs a host:port target\n".into(),
        );
    };
    let authority = format!("{host}:{port}");
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    // A listed host, normalised as the leaf and the decrypted origin will name it.
    let listed = shared.intercept.as_ref().and_then(|intercept| {
        crate::trust::normalize_host(&host)
            .filter(|h| intercept.hosts.contains(h))
            .map(|h| (intercept, h))
    });
    // Past the window the keys must go, and a listed host is never quietly downgraded to a
    // blind tunnel the client did not ask for.
    if let Some((intercept, _)) = &listed
        && Instant::now() >= intercept.stop_at
    {
        intercept.authority.retire();
        let hours = INTERCEPT_WINDOW.as_secs() / 3600;
        let reason = format!(
            "{host} is no longer intercepted: interception ended {hours} hours after the capture started"
        );
        return denied(Denied::Refused(reason), peer, &shared);
    }
    let addrs = match addresses(&host, port, peer, &shared).await {
        Ok(addrs) => addrs,
        Err(why) => return denied(why, peer, &shared),
    };
    // A listed host is decrypted here and forwarded per request, so nothing is dialled yet.
    if let Some((_, normalized)) = listed {
        let client = hyper::upgrade::on(&mut req);
        let origin = Origin {
            host: normalized,
            port,
        };
        intercept::spawn(
            Arc::clone(&shared),
            req.extensions(),
            client,
            origin,
            authority,
            peer,
        );
        return Response::new(empty());
    }
    let target = match connect_any(&addrs).await {
        Ok(tcp) => tcp,
        Err(e) => return text(StatusCode::BAD_GATEWAY, format!("{e}\n")),
    };
    let client = hyper::upgrade::on(&mut req);
    let events = Arc::clone(&shared.events);
    relay(
        &shared,
        req.extensions(),
        client,
        async move { Some(target) },
        move |sent, received, duration| {
            events(CaptureEvent::Tunnel {
                authority,
                sent,
                received,
                duration,
            });
        },
    );
    Response::new(empty())
}

/// Copies bytes between the upgraded client connection and the target `target` yields, in a
/// task held by `shared.tunnels`, until either side closes or the connection is idle for
/// `limits.idle`, or the intercept window closes when the request came over a decrypted
/// connection (a `WindowEnd` in `extensions`); `done` then hears the client-to-target and
/// target-to-client byte counts and how long the copy ran. The task keeps the connection slot
/// found in the request's `extensions` until it ends.
pub(crate) fn relay<T, F>(
    shared: &Shared,
    extensions: &http::Extensions,
    client: OnUpgrade,
    target: F,
    done: impl FnOnce(u64, u64, Duration) + Send + 'static,
) where
    T: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    F: Future<Output = Option<T>> + Send + 'static,
{
    let slot = extensions.get::<ConnSlot>().cloned();
    let activity = extensions
        .get::<Activity>()
        .cloned()
        .unwrap_or_else(Activity::new);
    let idle = shared.limits.idle;
    let window = extensions.get::<WindowEnd>().map(|end| end.0);
    let task = async move {
        let _slot = slot;
        let started = Instant::now();
        let (Ok(client), Some(target)) = (client.await, target.await) else {
            return;
        };
        let sent = Arc::new(AtomicU64::new(0));
        let received = Arc::new(AtomicU64::new(0));
        let mut client = Counted::new(TokioIo::new(client), Arc::clone(&sent));
        let mut target = Counted::new(IdleIo::new(target, activity.clone()), Arc::clone(&received));
        // A blind tunnel has no window; a decrypted one is dropped at it, leaf key and all.
        let closes = async move {
            match window {
                Some(end) => tokio::time::sleep_until(end).await,
                None => std::future::pending().await,
            }
        };
        // The counters live outside the copy so an idle cut still reports what moved.
        tokio::select! {
            _ = tokio::io::copy_bidirectional(&mut client, &mut target) => {}
            () = activity.idle_for(idle) => {}
            () = closes => {}
        }
        done(
            sent.load(Ordering::Relaxed),
            received.load(Ordering::Relaxed),
            started.elapsed(),
        );
    };
    let mut tunnels = shared.tunnels.lock().unwrap_or_else(|e| e.into_inner());
    // Finished tunnels are reaped here so a long capture does not pile them up.
    while tunnels.try_join_next().is_some() {}
    tunnels.spawn(task);
}

/// A passthrough stream that adds every byte read from it to a shared counter.
struct Counted<I> {
    io: I,
    read: Arc<AtomicU64>,
}

impl<I> Counted<I> {
    fn new(io: I, read: Arc<AtomicU64>) -> Self {
        Counted { io, read }
    }
}

impl<I: AsyncRead + Unpin> AsyncRead for Counted<I> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.io).poll_read(cx, buf);
        let n = buf.filled().len().saturating_sub(before);
        self.read.fetch_add(n as u64, Ordering::Relaxed);
        polled
    }
}

impl<I: AsyncWrite + Unpin> AsyncWrite for Counted<I> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use crate::capture::CaptureOptions;
    use crate::capture::server::{Listening, accept_loop};
    use crate::capture::testkit::kit;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, TcpStream};

    #[tokio::test]
    async fn open_tunnels_hold_their_connection_slots() {
        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let t = target.local_addr().unwrap();
        // Reads until the tunnel's client side closes, then closes too.
        tokio::spawn(async move {
            while let Ok((mut s, _)) = target.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    while matches!(s.read(&mut buf).await, Ok(n) if n > 0) {}
                });
            }
        });
        let kit = kit(CaptureOptions::new(), |s| s.limits.max_conns = 2);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(accept_loop(
            Listening {
                listener,
                _listed: None,
            },
            Arc::clone(&kit.shared),
        ));
        let mut tunnels = Vec::new();
        for _ in 0..2 {
            let mut tcp = TcpStream::connect(addr).await.unwrap();
            tcp.write_all(format!("CONNECT {t} HTTP/1.1\r\nHost: {t}\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut head = [0u8; 12];
            tcp.read_exact(&mut head).await.unwrap();
            assert_eq!(&head, b"HTTP/1.1 200", "tunnel open");
            tunnels.push(tcp);
        }
        let mut third = TcpStream::connect(addr).await.unwrap();
        third
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut byte = [0u8; 1];
        let early = tokio::time::timeout(Duration::from_millis(300), third.read(&mut byte)).await;
        assert!(early.is_err(), "two open tunnels fill both slots");
        drop(tunnels.pop());
        let mut out = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), third.read_to_end(&mut out))
            .await
            .expect("served once a tunnel ends")
            .unwrap();
        assert!(
            out.starts_with(b"HTTP/1.1 400"),
            "{}",
            String::from_utf8_lossy(&out)
        );
    }
}
