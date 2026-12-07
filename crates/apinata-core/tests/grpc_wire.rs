//! The premise of the gRPC transport, at the pinned versions: tonic's client core carried by a
//! reqwest client keeps the reply's trailers, for unary, server-streaming and trailers-only
//! replies, once tonic's body is made `Sync` for `reqwest::Body::wrap`.

use crate::common::bounded;
use crate::common::grpc_server::{EchoReply, EchoRequest, grpc_server};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use sync_wrapper::SyncWrapper;
use tonic::client::Grpc;
use tonic::{Code, Request};

/// tonic's request body is `Send` but not `Sync`; `reqwest::Body::wrap` asks for both.
struct SyncBody(SyncWrapper<tonic::body::Body>);

impl http_body::Body for SyncBody {
    type Data = bytes::Bytes;
    type Error = tonic::Status;
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<bytes::Bytes>, tonic::Status>>> {
        Pin::new(self.get_mut().0.get_mut()).poll_frame(cx)
    }
}

/// Sends each call through one reqwest client speaking h2c to `origin`.
#[derive(Clone)]
struct ViaReqwest {
    client: reqwest::Client,
    origin: String,
}

impl tower::Service<http::Request<tonic::body::Body>> for ViaReqwest {
    type Response = http::Response<reqwest::Body>;
    type Error = reqwest::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: http::Request<tonic::body::Body>) -> Self::Future {
        let (parts, body) = req.into_parts();
        let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
        let mut builder = self.client.post(format!("{}{path}", self.origin));
        for (name, value) in &parts.headers {
            builder = builder.header(name, value);
        }
        let builder = builder.body(reqwest::Body::wrap(SyncBody(SyncWrapper::new(body))));
        Box::pin(async move { Ok(http::Response::from(builder.send().await?)) })
    }
}

fn client(port: u16) -> Grpc<ViaReqwest> {
    let client = reqwest::Client::builder()
        .http2_prior_knowledge()
        .build()
        .expect("client");
    Grpc::new(ViaReqwest {
        client,
        origin: format!("http://127.0.0.1:{port}"),
    })
}

fn codec() -> tonic_prost::ProstCodec<EchoRequest, EchoReply> {
    tonic_prost::ProstCodec::default()
}

fn ask(text: &str, count: i32) -> EchoRequest {
    EchoRequest {
        text: text.to_owned(),
        count,
    }
}

#[tokio::test]
async fn a_unary_reply_keeps_its_headers_and_trailers() {
    let server = grpc_server().await;
    let mut grpc = client(server.port);
    grpc.ready().await.expect("ready");
    let input = futures_util::stream::iter([ask("hi", 0)]);
    let path = "/echo.Echo/Unary".parse().expect("path");
    let res = bounded(grpc.streaming(Request::new(input), path, codec()))
        .await
        .expect("status OK");
    assert_eq!(res.metadata().get("x-head").expect("header"), "h");
    let mut replies = res.into_inner();
    let reply = replies.message().await.expect("read").expect("one reply");
    assert_eq!(reply.text, "hi");
    assert!(replies.message().await.expect("read").is_none());
    let trailers = replies.trailers().await.expect("read").expect("trailers");
    assert_eq!(trailers.get("grpc-status").expect("status"), "0");
}

#[tokio::test]
async fn a_server_stream_delivers_every_reply_then_its_trailers() {
    let server = grpc_server().await;
    let mut grpc = client(server.port);
    grpc.ready().await.expect("ready");
    let input = futures_util::stream::iter([ask("n", 3)]);
    let path = "/echo.Echo/ServerStream".parse().expect("path");
    let mut replies = bounded(grpc.streaming(Request::new(input), path, codec()))
        .await
        .expect("status OK")
        .into_inner();
    let mut texts = Vec::new();
    while let Some(reply) = replies.message().await.expect("read") {
        texts.push(reply.text);
    }
    assert_eq!(texts, ["n0", "n1", "n2"]);
    assert!(replies.trailers().await.expect("read").is_some());
}

#[tokio::test]
async fn a_trailers_only_error_keeps_its_status_message_and_metadata() {
    let server = grpc_server().await;
    let mut grpc = client(server.port);
    grpc.ready().await.expect("ready");
    let input = futures_util::stream::iter([ask("fail", 0)]);
    let path = "/echo.Echo/Unary".parse().expect("path");
    let status = bounded(grpc.streaming(Request::new(input), path, codec()))
        .await
        .expect_err("NOT_FOUND");
    assert_eq!(status.code(), Code::NotFound);
    assert_eq!(status.message(), "no such thing");
    assert_eq!(status.metadata().get("x-why").expect("metadata"), "gone");
}

#[tokio::test]
async fn a_stream_that_aborts_mid_way_reports_the_status_after_its_reply() {
    let server = grpc_server().await;
    let mut grpc = client(server.port);
    grpc.ready().await.expect("ready");
    let input = futures_util::stream::iter([ask("abort", 0)]);
    let path = "/echo.Echo/ServerStream".parse().expect("path");
    let mut replies = bounded(grpc.streaming(Request::new(input), path, codec()))
        .await
        .expect("headers OK")
        .into_inner();
    let first = replies.message().await.expect("read").expect("one reply");
    assert_eq!(first.text, "abort0");
    let status = replies.message().await.expect_err("ABORTED");
    assert_eq!(
        (status.code(), status.message()),
        (Code::Aborted, "stopped")
    );
}
