//! A long-running gRPC server for manual QA of the desktop app: the echo service and v1
//! server reflection over its descriptors, on one fixed 127.0.0.1 port, plaintext h2c.

use std::time::Duration;

use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use tokio::net::TcpListener;
use tower::Service as _;

use crate::common::grpc_server::{Seen, echo_descriptor_set, route};
use crate::common::reflection_server::V1;

/// The port from `APINATA_GRPC_QA_PORT` (50051) and the lifetime from `APINATA_GRPC_QA_SECS`
/// (1800); stop it early by killing the process.
#[tokio::test]
#[ignore = "a manual QA server that runs until killed; set APINATA_GRPC_QA_PORT"]
async fn serve() {
    let env = |name: &str, default: u64| {
        std::env::var(name).map_or(default, |v| v.parse().expect("a number"))
    };
    let port = env("APINATA_GRPC_QA_PORT", 50051);
    let secs = env("APINATA_GRPC_QA_SECS", 1800);
    let listener = TcpListener::bind(format!("127.0.0.1:{port}"))
        .await
        .expect("bind");
    let set: &'static [u8] = Box::leak(echo_descriptor_set().into_boxed_slice());
    let reflection = tonic_reflection::server::Builder::configure()
        .register_encoded_file_descriptor_set(set)
        .build_v1()
        .expect("v1");
    println!("serving on 127.0.0.1:{port}");

    // Reflection's one path goes to tonic-reflection; every other path is the echo fixture's.
    let accept = async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let reflection = reflection.clone();
            let service = service_fn(move |req: hyper::Request<Incoming>| {
                let mut reflection = reflection.clone();
                async move {
                    if req.uri().path() == V1 {
                        reflection.call(req).await
                    } else {
                        route(req, Seen::default()).await
                    }
                }
            });
            tokio::spawn(async move {
                let _ = auto::Builder::new(TokioExecutor::new())
                    .http2_only()
                    .serve_connection(TokioIo::new(tcp), service)
                    .await;
            });
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(secs), accept).await;
}
