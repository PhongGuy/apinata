//! A well-behaved reflection server on 127.0.0.1 (tonic-reflection's own service over the echo
//! descriptors) and the HTTP/2 listener other reflection fixtures share. Each request is recorded.
#![allow(dead_code)]

use std::convert::Infallible;
use std::future::Future;
use std::sync::{Arc, Mutex};

use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use tokio::net::TcpListener;
use tonic::Status;
use tower::Service as _;

use crate::common::grpc_server::echo_descriptor_set;

pub const V1: &str = "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo";
pub const V1ALPHA: &str = "/grpc.reflection.v1alpha.ServerReflection/ServerReflectionInfo";

/// The path and headers of each request, in arrival order.
#[derive(Clone, Default)]
pub struct Requests(Arc<Mutex<Vec<(String, http::HeaderMap)>>>);

impl Requests {
    pub fn paths(&self) -> Vec<String> {
        self.0
            .lock()
            .expect("seen")
            .iter()
            .map(|(p, _)| p.clone())
            .collect()
    }
    pub fn headers(&self) -> Vec<http::HeaderMap> {
        self.0
            .lock()
            .expect("seen")
            .iter()
            .map(|(_, h)| h.clone())
            .collect()
    }
    fn push(&self, req: &hyper::Request<Incoming>) {
        let entry = (req.uri().path().to_owned(), req.headers().clone());
        self.0.lock().expect("seen").push(entry);
    }
}

pub struct RefServer {
    pub url: String,
    pub seen: Requests,
}

/// Serves `handle` over HTTP/2 only on 127.0.0.1, recording each request first.
pub async fn spawn<F, Fut>(handle: F) -> RefServer
where
    F: Fn(hyper::Request<Incoming>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<http::Response<tonic::body::Body>, Infallible>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let seen = Requests::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (handle, log) = (handle.clone(), log.clone());
            let service = service_fn(move |req: hyper::Request<Incoming>| {
                log.push(&req);
                handle(req)
            });
            tokio::spawn(async move {
                let _ = auto::Builder::new(TokioExecutor::new())
                    .http2_only()
                    .serve_connection(TokioIo::new(tcp), service)
                    .await;
            });
        }
    });
    RefServer {
        url: format!("grpc://127.0.0.1:{port}"),
        seen,
    }
}

/// Which reflection versions the server offers.
#[derive(Clone, Copy)]
pub enum Offer {
    V1,
    V1AlphaOnly,
    Neither,
}

/// tonic-reflection's service over `echo.proto`; any path it does not offer is UNIMPLEMENTED.
pub async fn reflection_server(offer: Offer) -> RefServer {
    let set: &'static [u8] = Box::leak(echo_descriptor_set().into_boxed_slice());
    let builder =
        || tonic_reflection::server::Builder::configure().register_encoded_file_descriptor_set(set);
    let v1 = builder().build_v1().expect("v1");
    let alpha = builder().build_v1alpha().expect("v1alpha");
    spawn(move |req: hyper::Request<Incoming>| {
        let (mut v1, mut alpha) = (v1.clone(), alpha.clone());
        async move {
            let path = req.uri().path().to_owned();
            match (offer, path.as_str()) {
                (Offer::V1, V1) => v1.call(req).await,
                (Offer::V1AlphaOnly, V1ALPHA) => alpha.call(req).await,
                _ => Ok(Status::unimplemented("no such method").into_http()),
            }
        }
    })
    .await
}
