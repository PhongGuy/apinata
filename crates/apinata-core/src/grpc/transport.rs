//! The gRPC call's transport: tonic's client core carried through the executor's hop loop.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use hyper_util::client::legacy::connect::Connection;
use sync_wrapper::SyncWrapper;

use crate::cancel::CancelHandle;
use crate::execute::{Executor, SendTag};
use crate::grpc::target::GrpcTarget;
use crate::resolve::ResolvedRequest;

/// One gRPC exchange's slot: what the hop loop sends, and where it leaves the raw reply.
pub(crate) struct GrpcLeg {
    path: String,
    headers: Vec<(String, String)>,
    tls: bool,
    body: Mutex<Option<reqwest::Body>>,
    reply: Mutex<Option<reqwest::Response>>,
}

impl GrpcLeg {
    /// A slot sending `body` to `path` with `headers`, over TLS when `tls`.
    pub(crate) fn new(
        path: String,
        headers: Vec<(String, String)>,
        tls: bool,
        body: reqwest::Body,
    ) -> GrpcLeg {
        GrpcLeg {
            path,
            headers,
            tls,
            body: Mutex::new(Some(body)),
            reply: Mutex::new(None),
        }
    }

    /// The HTTP/2 path, `/package.Service/Method` under any URL prefix.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// The call's metadata and tonic's own headers, as sent.
    pub(crate) fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// Whether the call goes over TLS.
    pub(crate) fn tls(&self) -> bool {
        self.tls
    }

    /// The streaming body, which only the first taker gets, so it is never sent twice.
    pub(crate) fn take_body(&self) -> Option<reqwest::Body> {
        self.body
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Stores the final reply, unread, for tonic to read.
    pub(crate) fn put_reply(&self, reply: reqwest::Response) {
        *self.reply.lock().unwrap_or_else(PoisonError::into_inner) = Some(reply);
    }

    /// Empties the reply slot, returning what it held.
    pub(crate) fn take_reply(&self) -> Option<reqwest::Response> {
        self.reply
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// tonic's request body made `Sync`, as `reqwest::Body::wrap` asks. Once `stop` fires the body
/// fails with CANCEL instead of ending, so the connection resets the stream: a server never
/// takes an abandoned call's request stream for complete.
pub(crate) struct SyncBody {
    body: SyncWrapper<tonic::body::Body>,
    stopped: SyncWrapper<Pin<Box<dyn Future<Output = Option<()>> + Send>>>,
}

impl SyncBody {
    pub(crate) fn new(body: tonic::body::Body, stop: CancelHandle) -> SyncBody {
        let stopped = Box::pin(async move { stop.run(std::future::pending()).await });
        SyncBody {
            body: SyncWrapper::new(body),
            stopped: SyncWrapper::new(stopped),
        }
    }
}

impl http_body::Body for SyncBody {
    type Data = bytes::Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<bytes::Bytes>, BoxError>>> {
        let me = self.get_mut();
        if me.stopped.get_mut().as_mut().poll(cx).is_ready() {
            let cancel = h2::Error::from(h2::Reason::CANCEL);
            return Poll::Ready(Some(Err(Box::new(cancel))));
        }
        Pin::new(me.body.get_mut())
            .poll_frame(cx)
            .map_err(Into::into)
    }
}

/// The tower service tonic calls through: each request goes out by the executor's hop loop,
/// so it keeps the executor's proxy, TLS, host policy, cookies and log.
#[derive(Clone)]
pub(crate) struct ExecService {
    exec: Arc<Executor>,
    request: Arc<ResolvedRequest>,
    tls: bool,
    /// The target's hidden values, which the hop log masks beyond the request's own.
    hidden: Arc<Vec<String>>,
    /// Resets the request stream when cancelled.
    stop: CancelHandle,
}

impl ExecService {
    /// A service sending to `target` through a copy of `exec` that shares its connections;
    /// cancelling `stop` resets the request stream.
    pub(crate) fn new(exec: &Executor, target: &GrpcTarget, stop: CancelHandle) -> ExecService {
        ExecService {
            exec: Arc::new(exec.detached()),
            request: Arc::new(target.request().clone()),
            tls: target.uses_tls(),
            hidden: Arc::new(target.hidden_values()),
            stop,
        }
    }
}

impl tower::Service<http::Request<tonic::body::Body>> for ExecService {
    type Response = http::Response<reqwest::Body>;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, BoxError>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: http::Request<tonic::body::Body>) -> Self::Future {
        let exec = Arc::clone(&self.exec);
        let request = Arc::clone(&self.request);
        let hidden = Arc::clone(&self.hidden);
        let (parts, body) = req.into_parts();
        let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
        let headers = parts
            .headers
            .iter()
            .map(|(name, value)| {
                let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
                (name.as_str().to_owned(), value)
            })
            .collect();
        let body = reqwest::Body::wrap(SyncBody::new(body, self.stop.clone()));
        let leg = Arc::new(GrpcLeg::new(path.to_owned(), headers, self.tls, body));
        Box::pin(async move {
            let tag = SendTag {
                grpc: Some(Arc::clone(&leg)),
                extra: hidden.to_vec(),
                ..SendTag::default()
            };
            let response = exec.send_as(&request, &CancelHandle::new(), &tag).await?;
            // The slot stays empty for a non-200 answer without a gRPC status (a redirect, a
            // proxy's page): the server answered, so it ends the call as a status, not a failure.
            match leg.take_reply() {
                Some(reply) => Ok(http::Response::from(reply)),
                None => {
                    let status = response.status();
                    let why = format!("the server answered {status} without a gRPC reply");
                    Err(Box::new(tonic::Status::new(http_code(status), why)) as BoxError)
                }
            }
        })
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Why a gRPC call over TLS failed when the server would not speak HTTP/2.
pub(crate) const NOT_H2: &str = "the server did not agree to HTTP/2, which gRPC needs";

/// A connector layer failing any connection whose TLS did not negotiate ALPN `h2`, so a
/// gRPC call never falls back to HTTP/1.1 against a server that ignored the offer.
#[derive(Clone)]
pub(crate) struct RequireH2;

#[derive(Clone)]
pub(crate) struct RequireH2Service<S>(S);

/// The refusal `RequireH2` fails a connection with; `classify` finds it in the source chain.
#[derive(Debug)]
pub(crate) struct NotH2;

impl std::fmt::Display for NotH2 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NOT_H2)
    }
}

impl std::error::Error for NotH2 {}

impl<S> tower::Layer<S> for RequireH2 {
    type Service = RequireH2Service<S>;
    fn layer(&self, inner: S) -> RequireH2Service<S> {
        RequireH2Service(inner)
    }
}

// Generic over the request because reqwest's connector types cannot be named.
impl<S, R> tower::Service<R> for RequireH2Service<S>
where
    S: tower::Service<R>,
    S::Error: Into<BoxError>,
    S::Future: Send + 'static,
    S::Response: Connection + 'static,
{
    type Response = S::Response;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.0.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, req: R) -> Self::Future {
        let fut = self.0.call(req);
        Box::pin(async move {
            let conn = fut.await.map_err(Into::into)?;
            if conn.connected().is_negotiated_h2() {
                Ok(conn)
            } else {
                Err(Box::new(NotH2) as BoxError)
            }
        })
    }
}

/// The gRPC code for an HTTP status that came without one, as gRPC's HTTP mapping gives it.
fn http_code(status: u16) -> tonic::Code {
    match status {
        400 => tonic::Code::Internal,
        401 => tonic::Code::Unauthenticated,
        403 => tonic::Code::PermissionDenied,
        404 => tonic::Code::Unimplemented,
        429 | 502 | 503 | 504 => tonic::Code::Unavailable,
        _ => tonic::Code::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execute::ExecError;
    use crate::grpc::test_server::{EchoReply, EchoRequest, GrpcServer, grpc_server};
    use crate::{Collection, ContextOptions, ExecOptions, RequestFile, VarContext, prepare_grpc};
    use std::time::Duration;
    use tonic::client::Grpc;

    #[tokio::test]
    async fn a_stopped_request_body_fails_with_cancel_instead_of_ending() {
        use http_body_util::BodyExt as _;
        let mut open = SyncBody::new(tonic::body::Body::empty(), CancelHandle::new());
        assert!(open.frame().await.is_none());
        let stop = CancelHandle::new();
        let mut body = SyncBody::new(tonic::body::Body::empty(), stop.clone());
        stop.cancel();
        let e = body
            .frame()
            .await
            .expect("a frame, not the end")
            .expect_err("an error");
        let reason = e.downcast_ref::<h2::Error>().and_then(h2::Error::reason);
        assert_eq!(reason, Some(h2::Reason::CANCEL));
    }

    fn target(url: &str) -> (tempfile::TempDir, GrpcTarget) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let item = format!(
            "info:\n  name: g\n  type: grpc\ngrpc:\n  url: '{url}'\n  method: /echo.Echo/Unary\n"
        );
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        std::fs::write(dir.path().join("g.yml"), item).expect("write");
        let c = Collection::open(dir.path()).expect("opens");
        let vars = VarContext::new(&c, ContextOptions::new()).expect("context");
        let file = RequestFile::load(dir.path().join("g.yml")).expect("loads");
        let t = prepare_grpc(&file, &vars).expect("target");
        (dir, t)
    }

    async fn unary(
        exec: &Executor,
        t: &GrpcTarget,
        text: &str,
    ) -> Result<tonic::Response<tonic::Streaming<EchoReply>>, tonic::Status> {
        let mut grpc = Grpc::new(ExecService::new(exec, t, CancelHandle::new()));
        grpc.ready().await.expect("ready");
        let input = futures_util::stream::iter([EchoRequest {
            text: text.to_owned(),
            count: 0,
        }]);
        let path = http::uri::PathAndQuery::try_from(t.path()).expect("path");
        let codec = tonic_prost::ProstCodec::<EchoRequest, EchoReply>::default();
        grpc.streaming(tonic::Request::new(input), path, codec)
            .await
    }

    // Bound for the whole process but never listening, so every connect is refused and no
    // server of a parallel test can take the port over.
    fn closed_port() -> u16 {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
        socket
            .bind(&std::net::SocketAddr::from(([127, 0, 0, 1], 0)).into())
            .expect("bind");
        let port = socket
            .local_addr()
            .expect("addr")
            .as_socket()
            .expect("ip")
            .port();
        std::mem::forget(socket);
        port
    }

    fn plain() -> Executor {
        Executor::new(ExecOptions::new()).expect("executor")
    }

    async fn server_and_target(path: &str) -> (GrpcServer, tempfile::TempDir, GrpcTarget) {
        let server = grpc_server().await;
        let (dir, t) = target(&format!("{}{path}", server.url(false)));
        (server, dir, t)
    }

    #[tokio::test]
    async fn a_call_through_the_hop_loop_keeps_its_reply_and_trailers() {
        let (_server, _d, t) = server_and_target("").await;
        let mut replies = unary(&plain(), &t, "hi").await.expect("OK").into_inner();
        assert_eq!(
            replies.message().await.expect("read").expect("reply").text,
            "hi"
        );
        assert!(replies.message().await.expect("read").is_none());
        let trailers = replies.trailers().await.expect("read").expect("trailers");
        assert_eq!(trailers.get("grpc-status").expect("status"), "0");
    }

    #[tokio::test]
    async fn the_leg_sends_tonics_headers_and_only_the_user_agent_default() {
        let (server, _d, t) = server_and_target("").await;
        unary(&plain(), &t, "hi").await.expect("OK");
        let seen = server.seen.all();
        let h = &seen[0];
        assert_eq!(h["content-type"], "application/grpc");
        assert_eq!(h["te"], "trailers");
        assert_eq!(
            h["accept"], "*/*",
            "reqwest's builder default, not ours: {h:?}"
        );
        assert_eq!(h.get_all("accept").iter().count(), 1, "{h:?}");
        for absent in ["content-length", "accept-encoding", "connection"] {
            assert!(h.get(absent).is_none(), "{absent}: {h:?}");
        }
        assert!(
            h["user-agent"]
                .to_str()
                .expect("ascii")
                .starts_with("apinata/"),
            "{h:?}"
        );
    }

    #[tokio::test]
    async fn a_trailers_only_reply_is_its_status() {
        let (_server, _d, t) = server_and_target("").await;
        let status = unary(&plain(), &t, "fail").await.expect_err("NOT_FOUND");
        assert_eq!(
            (status.code(), status.message()),
            (tonic::Code::NotFound, "no such thing")
        );
    }

    #[test]
    fn an_http_status_without_a_grpc_one_maps_as_grpc_does() {
        let codes = [400, 401, 403, 404, 429, 503, 307, 500].map(http_code);
        use tonic::Code::{
            Internal, PermissionDenied, Unauthenticated, Unavailable, Unimplemented, Unknown,
        };
        assert_eq!(
            codes,
            [
                Internal,
                Unauthenticated,
                PermissionDenied,
                Unimplemented,
                Unavailable,
                Unavailable,
                Unknown,
                Unknown
            ]
        );
    }

    #[tokio::test]
    async fn a_redirect_is_never_followed() {
        let (server, _d, t) = server_and_target("/moved").await;
        assert!(unary(&plain(), &t, "hi").await.is_err());
        assert_eq!(server.seen.all().len(), 1);
    }

    #[tokio::test]
    async fn the_run_wide_timeout_cap_does_not_bound_a_call() {
        let (_server, _d, t) = server_and_target("").await;
        let exec = Executor::new(ExecOptions::new().timeout_cap(Some(Duration::from_millis(50))))
            .expect("executor");
        let mut replies = unary(&exec, &t, "nap").await.expect("OK").into_inner();
        assert_eq!(
            replies.message().await.expect("read").expect("reply").text,
            "nap"
        );
    }

    #[tokio::test]
    async fn a_connect_failure_is_the_exec_error_under_the_status() {
        let (_d, t) = target(&format!("grpc://127.0.0.1:{}", closed_port()));
        let status = unary(&plain(), &t, "hi").await.expect_err("refused");
        let source = std::error::Error::source(&status).expect("source");
        assert!(
            matches!(
                source.downcast_ref::<ExecError>(),
                Some(ExecError::Connect { .. })
            ),
            "{status:?}"
        );
    }
}
