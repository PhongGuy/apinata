//! A host the policy refuses reaches a gRPC caller as the executor's own error: reflection
//! returns `GrpcSchemaError::Refused` and a call's session keeps it as `exec_failure`.

use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, bounded, request};
use crate::grpc_call::{MESSAGES, echo, finish};
use crate::grpc_target::open;
use crate::network_support::closed_port;
use apinata_core::{
    ContextOptions, ExecError, ExecOptions, Executor, GrpcEventKind, GrpcSchemaError, SchemaSource,
    prepare_grpc, prepare_grpc_connection,
};
use std::sync::Arc;

/// An executor whose policy trusts no host; loopback still passes without asking it.
fn refusing() -> Executor {
    Executor::new(ExecOptions::new().host_policy(Arc::new(|_: &str| false))).expect("client")
}

fn refused_host(e: &ExecError) -> bool {
    matches!(e, ExecError::HostNotAllowed { hop: 0, host, .. } if host == "api.example.com")
}

#[tokio::test]
async fn reflection_to_a_refused_host_is_a_typed_refusal() {
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://api.example.com:9",
        "",
        "",
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc_connection(request(&c, "g.yml"), &ctx).expect("target");
    let e = bounded(refusing().grpc_schema(&target, SchemaSource::reflection()))
        .await
        .expect_err("refused");
    let GrpcSchemaError::Refused(exec) = &e else {
        panic!("{e:?}")
    };
    assert!(refused_host(exec), "{exec:?}");
    assert!(exec.is_refusal());
    assert_eq!(
        e.to_string(),
        "host `api.example.com` is not allowed (hop 0)"
    );
}

#[tokio::test]
async fn a_failed_connect_during_reflection_stays_a_reflection_error() {
    let url = format!("grpc://127.0.0.1:{}", closed_port());
    let (_d, c, ctx) = open(ROOT, &url, "", "", "", ContextOptions::new());
    let target = prepare_grpc_connection(request(&c, "g.yml"), &ctx).expect("target");
    let e = bounded(refusing().grpc_schema(&target, SchemaSource::reflection()))
        .await
        .expect_err("closed");
    assert!(matches!(e, GrpcSchemaError::Reflection { .. }), "{e:?}");
}

#[tokio::test]
async fn a_call_to_a_refused_host_keeps_the_refusal() {
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://api.example.com:9",
        "/echo.Echo/Unary",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = refusing().call_grpc(&target, echo()).await.expect("opens");
    // The refusal may end the call before the send, which is then `Ended`; either is fine.
    let _ = s.send_saved(0, &ctx).await;
    let events = finish(&s).await;
    let last = events.last().expect("end");
    assert!(matches!(last.kind, GrpcEventKind::Error), "{events:?}");
    assert_eq!(last.data, "host `api.example.com` is not allowed (hop 0)");
    let exec = s.exec_failure().expect("an executor error");
    assert!(refused_host(&exec) && exec.is_refusal(), "{exec:?}");
}

#[tokio::test]
async fn a_failed_connect_is_an_exec_failure_but_not_a_refusal() {
    let url = format!("grpc://127.0.0.1:{}", closed_port());
    let (_d, c, ctx) = open(
        ROOT,
        &url,
        "/echo.Echo/Unary",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = refusing().call_grpc(&target, echo()).await.expect("opens");
    let _ = s.send_saved(0, &ctx).await;
    finish(&s).await;
    let exec = s.exec_failure().expect("an executor error");
    assert!(!exec.is_refusal(), "{exec:?}");
}

#[tokio::test]
async fn a_status_from_the_server_is_no_exec_failure() {
    let server = grpc_server().await;
    let (_d, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = refusing().call_grpc(&target, echo()).await.expect("opens");
    s.send_saved(1, &ctx).await.expect("sent"); // `fail`: NOT_FOUND from the server
    finish(&s).await;
    assert_eq!(s.exec_failure(), None);
}
