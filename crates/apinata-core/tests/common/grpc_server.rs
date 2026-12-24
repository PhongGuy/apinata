//! An in-process gRPC server on 127.0.0.1 for the gRPC call tests: the `echo.Echo` service in
//! all four call shapes, its descriptor set, and a record of every request's headers. Core's
//! unit tests include this file through a `#[path]` module.
#![allow(dead_code)] // each test file uses a different subset

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt as _;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use prost::Message as _;
use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
use prost_reflect::prost_types::{
    DescriptorProto, FieldDescriptorProto, FileDescriptorProto, FileDescriptorSet,
    MethodDescriptorProto, ServiceDescriptorProto,
};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tonic::{Code, Request, Response, Status};

/// `echo.EchoRequest`: `text` (1) and `count` (2).
#[derive(Clone, PartialEq, prost::Message)]
pub struct EchoRequest {
    #[prost(string, tag = "1")]
    pub text: String,
    #[prost(int32, tag = "2")]
    pub count: i32,
}

/// `echo.EchoReply`: `text` (1).
#[derive(Clone, PartialEq, prost::Message)]
pub struct EchoReply {
    #[prost(string, tag = "1")]
    pub text: String,
}

fn field(name: &str, number: i32, ty: Type) -> FieldDescriptorProto {
    FieldDescriptorProto {
        name: Some(name.into()),
        number: Some(number),
        label: Some(Label::Optional as i32),
        r#type: Some(ty as i32),
        json_name: Some(name.into()),
        ..Default::default()
    }
}

fn method(name: &str, client: bool, server: bool) -> MethodDescriptorProto {
    MethodDescriptorProto {
        name: Some(name.into()),
        input_type: Some(".echo.EchoRequest".into()),
        output_type: Some(".echo.EchoReply".into()),
        client_streaming: Some(client),
        server_streaming: Some(server),
        ..Default::default()
    }
}

/// The encoded `FileDescriptorSet` of `echo.proto`: messages `EchoRequest` and `EchoReply`,
/// service `Echo` with `Unary`, `ServerStream`, `ClientStream` and `Bidi`.
pub fn echo_descriptor_set() -> Vec<u8> {
    let file = FileDescriptorProto {
        name: Some("echo.proto".into()),
        package: Some("echo".into()),
        syntax: Some("proto3".into()),
        message_type: vec![
            DescriptorProto {
                name: Some("EchoRequest".into()),
                field: vec![
                    field("text", 1, Type::String),
                    field("count", 2, Type::Int32),
                ],
                ..Default::default()
            },
            DescriptorProto {
                name: Some("EchoReply".into()),
                field: vec![field("text", 1, Type::String)],
                ..Default::default()
            },
        ],
        service: vec![ServiceDescriptorProto {
            name: Some("Echo".into()),
            method: vec![
                method("Unary", false, false),
                method("ServerStream", false, true),
                method("ClientStream", true, false),
                method("Bidi", true, true),
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    FileDescriptorSet { file: vec![file] }.encode_to_vec()
}

/// The request headers the server received, in arrival order.
#[derive(Clone, Default)]
pub struct Seen(Arc<Mutex<Vec<http::HeaderMap>>>);

impl Seen {
    pub fn all(&self) -> Vec<http::HeaderMap> {
        self.0.lock().expect("seen").clone()
    }
    fn push(&self, headers: http::HeaderMap) {
        self.0.lock().expect("seen").push(headers);
    }
}

/// A running server: its port and what it received.
pub struct GrpcServer {
    pub port: u16,
    pub seen: Seen,
}

impl GrpcServer {
    /// `grpc://127.0.0.1:<port>` for a plaintext server, `grpcs://127.0.0.1:<port>` for TLS.
    pub fn url(&self, tls: bool) -> String {
        if tls {
            format!("grpcs://127.0.0.1:{}", self.port)
        } else {
            format!("grpc://127.0.0.1:{}", self.port)
        }
    }
}

/// Serves one request by its path. `Unary` echoes `text`, except: `fail` answers NOT_FOUND
/// "no such thing" with metadata `x-why: gone` as a trailers-only reply, `nap` waits 300 ms
/// and `sleep` 30 s first; `status:<msg>` answers INVALID_ARGUMENT `<msg>`; `bin` answers with
/// only the binary metadata `x-raw-bin` (bytes `69 b7`). Every other unary reply carries
/// `x-head: h`. `ServerStream` sends `count`
/// replies `text0..`; with `text` `abort` it sends one and ends ABORTED "stopped", and with
/// `trail` it sends `count` replies and ends OK with the trailer `x-tail: t`.
/// `ClientStream` joins every `text` with `,`, but answers PERMISSION_DENIED "denied" at once,
/// reading no further, when a message's `text` is `deny`. `Bidi` echoes each message as it arrives. A
/// path under `/moved/` is a plain 307 to `/echo.Echo/Unary`, a unary call under `/raw.Raw/`
/// answers with its request's bytes unchanged, and any other path is UNIMPLEMENTED.
pub async fn route(
    req: hyper::Request<Incoming>,
    seen: Seen,
) -> Result<http::Response<tonic::body::Body>, Infallible> {
    seen.push(req.headers().clone());
    let codec = tonic_prost::ProstCodec::<EchoReply, EchoRequest>::default();
    let mut grpc = tonic::server::Grpc::new(codec);
    let path = req.uri().path().to_owned();
    let res = match path.as_str() {
        "/echo.Echo/Unary" => {
            let svc = tower::service_fn(|r: Request<EchoRequest>| async move {
                let m = r.into_inner();
                match m.text.as_str() {
                    "fail" => {
                        let mut md = tonic::metadata::MetadataMap::new();
                        md.insert("x-why", "gone".parse().expect("ascii"));
                        return Err(Status::with_metadata(Code::NotFound, "no such thing", md));
                    }
                    "nap" => tokio::time::sleep(Duration::from_millis(300)).await,
                    "sleep" => tokio::time::sleep(Duration::from_secs(30)).await,
                    t if t.starts_with("status:") => {
                        return Err(Status::invalid_argument(t["status:".len()..].to_owned()));
                    }
                    "bin" => {
                        let mut res = Response::new(EchoReply { text: m.text });
                        let raw = tonic::metadata::MetadataValue::from_bytes(&[0x69, 0xb7]);
                        res.metadata_mut().insert_bin("x-raw-bin", raw);
                        return Ok(res);
                    }
                    _ => {}
                }
                let mut res = Response::new(EchoReply { text: m.text });
                res.metadata_mut()
                    .insert("x-head", "h".parse().expect("ascii"));
                Ok(res)
            });
            grpc.unary(svc, req).await
        }
        "/echo.Echo/ServerStream" => {
            let svc = tower::service_fn(|r: Request<EchoRequest>| async move {
                let m = r.into_inner();
                let items: Vec<Result<EchoReply, Status>> = if m.text == "abort" {
                    vec![
                        Ok(EchoReply {
                            text: "abort0".into(),
                        }),
                        Err(Status::aborted("stopped")),
                    ]
                } else {
                    let mut items: Vec<_> = (0..m.count)
                        .map(|i| {
                            Ok(EchoReply {
                                text: format!("{}{i}", m.text),
                            })
                        })
                        .collect();
                    // An OK status carried as an error is how tonic ends a stream with trailers.
                    if m.text == "trail" {
                        let mut md = tonic::metadata::MetadataMap::new();
                        md.insert("x-tail", "t".parse().expect("ascii"));
                        items.push(Err(Status::with_metadata(Code::Ok, "", md)));
                    }
                    items
                };
                Ok::<_, Status>(Response::new(futures_util::stream::iter(items)))
            });
            grpc.server_streaming(svc, req).await
        }
        "/echo.Echo/ClientStream" => {
            let svc = tower::service_fn(|r: Request<tonic::Streaming<EchoRequest>>| async move {
                let mut stream = r.into_inner();
                let mut texts = Vec::new();
                while let Some(m) = stream.message().await? {
                    if m.text == "deny" {
                        return Err(Status::permission_denied("denied"));
                    }
                    texts.push(m.text);
                }
                Ok::<_, Status>(Response::new(EchoReply {
                    text: texts.join(","),
                }))
            });
            grpc.client_streaming(svc, req).await
        }
        "/echo.Echo/Bidi" => {
            let svc = tower::service_fn(|r: Request<tonic::Streaming<EchoRequest>>| async move {
                let replies = r
                    .into_inner()
                    .map(|m| m.map(|m| EchoReply { text: m.text }));
                Ok::<_, Status>(Response::new(replies))
            });
            grpc.streaming(svc, req).await
        }
        p if p.starts_with("/raw.Raw/") => {
            let svc = tower::service_fn(|r: Request<prost::bytes::Bytes>| async move {
                Ok::<_, Status>(Response::new(r.into_inner()))
            });
            tonic::server::Grpc::new(RawCodec).unary(svc, req).await
        }
        p if p.starts_with("/moved/") => http::Response::builder()
            .status(307)
            .header("location", "/echo.Echo/Unary")
            .body(tonic::body::Body::default())
            .expect("redirect"),
        _ => Status::unimplemented("no such method").into_http(),
    };
    Ok(res)
}

/// Passes message bytes through untouched, so a method of any input type can be echoed back
/// to a client that declares its output as the same type.
#[derive(Clone, Copy)]
struct RawCodec;

impl tonic::codec::Codec for RawCodec {
    type Encode = prost::bytes::Bytes;
    type Decode = prost::bytes::Bytes;
    type Encoder = RawCodec;
    type Decoder = RawCodec;

    fn encoder(&mut self) -> RawCodec {
        RawCodec
    }

    fn decoder(&mut self) -> RawCodec {
        RawCodec
    }
}

impl tonic::codec::Encoder for RawCodec {
    type Item = prost::bytes::Bytes;
    type Error = Status;

    fn encode(
        &mut self,
        item: prost::bytes::Bytes,
        dst: &mut tonic::codec::EncodeBuf<'_>,
    ) -> Result<(), Status> {
        prost::bytes::BufMut::put(dst, item);
        Ok(())
    }
}

impl tonic::codec::Decoder for RawCodec {
    type Item = prost::bytes::Bytes;
    type Error = Status;

    fn decode(
        &mut self,
        src: &mut tonic::codec::DecodeBuf<'_>,
    ) -> Result<Option<prost::bytes::Bytes>, Status> {
        let n = prost::bytes::Buf::remaining(src);
        Ok(Some(prost::bytes::Buf::copy_to_bytes(src, n)))
    }
}

/// Serves `io` as HTTP/2 only, recording into `seen`.
async fn serve<I>(io: I, seen: Seen)
where
    I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let service = service_fn(move |req| route(req, seen.clone()));
    let _ = auto::Builder::new(TokioExecutor::new())
        .http2_only()
        .serve_connection(TokioIo::new(io), service)
        .await;
}

/// A plaintext (h2c) server on 127.0.0.1.
pub async fn grpc_server() -> GrpcServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let seen = Seen::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(serve(tcp, log.clone()));
        }
    });
    GrpcServer { port, seen }
}

/// A file of the committed test PKI.
fn pki(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/network")
        .join(name)
}

/// A TLS server on 127.0.0.1 with `server.pem` (SAN localhost and 127.0.0.1), offering `alpn`
/// (empty: no ALPN at all). It serves h2 whatever was negotiated.
pub async fn grpcs_server(alpn: &[&[u8]]) -> GrpcServer {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(pki("server.pem"))
        .expect("server.pem")
        .collect::<Result<_, _>>()
        .expect("certs");
    let key = PrivateKeyDer::from_pem_file(pki("server.key")).expect("server.key");
    let mut config = ServerConfig::builder_with_provider(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .expect("tls config");
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let seen = Seen::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (acceptor, log) = (acceptor.clone(), log.clone());
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(tcp).await {
                    serve(tls, log).await;
                }
            });
        }
    });
    GrpcServer { port, seen }
}
