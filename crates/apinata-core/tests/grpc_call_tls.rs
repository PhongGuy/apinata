//! gRPC over TLS and through proxies: h2-only ALPN with a named refusal, CONNECT for grpcs://,
//! and no forward proxy for grpc://.

use crate::common::grpc_server::{grpc_server, grpcs_server};
use crate::grpc_call::{finish, kinds, start};
use crate::network_support::{custom_proxy, http_proxy, pki};
use apinata_core::{
    ContextOptions, ExecOptions, Executor, GlobalProxy, GrpcEventKind, NetworkSettings,
    ResolvedProxy,
};

const NOT_H2: &str = "the server did not agree to HTTP/2, which gRPC needs";

fn trusting() -> Executor {
    let network = NetworkSettings::new()
        .proxy(GlobalProxy::Off)
        .ca_file(Some(pki("ca.pem")));
    Executor::new(ExecOptions::new().network(network)).expect("executor")
}

#[tokio::test]
async fn grpcs_negotiates_h2_and_completes() {
    let server = grpcs_server(&[b"h2", b"http/1.1"]).await;
    let (_d, ctx, s) = start(
        &trusting(),
        &server.url(true),
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(
        kinds(&events),
        ["Connecting", "Sent", "Headers", "Received", "Trailers"]
    );
}

#[tokio::test]
async fn a_tls_server_that_does_not_agree_to_h2_is_named() {
    for alpn in [&[][..], &[&b"http/1.1"[..]][..]] {
        let server = grpcs_server(alpn).await;
        let (_d, ctx, s) = start(
            &trusting(),
            &server.url(true),
            "/echo.Echo/Unary",
            "",
            ContextOptions::new(),
        )
        .await;
        let s = s.expect("opens");
        // The refusal may end the call before the send, which is then `Ended`; either is fine.
        let _ = s.send_saved(0, &ctx).await;
        let events = finish(&s).await;
        let end = events.last().expect("end");
        assert_eq!(end.kind, GrpcEventKind::Error, "{alpn:?}: {events:?}");
        assert!(end.data.contains(NOT_H2), "{alpn:?}: {}", end.data);
        assert!(
            server.seen.all().is_empty(),
            "{alpn:?}: no request was served"
        );
    }
}

#[tokio::test]
async fn grpc_through_an_http_proxy_is_refused_with_a_way_out() {
    let server = grpc_server().await;
    let proxy = http_proxy(None).await;
    let root = format!(
        "opencollection: \"1.0.0\"\ninfo:\n  name: t\nconfig:\n{}",
        custom_proxy("http", "127.0.0.1", &proxy.port.to_string(), None, "")
    );
    let (_d, c, ctx) = crate::grpc_target::open(
        &root,
        &server.url(false),
        "/echo.Echo/Unary",
        crate::grpc_call::MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target =
        apinata_core::prepare_grpc(crate::common::request(&c, "g.yml"), &ctx).expect("target");
    let s = trusting()
        .call_grpc(&target, crate::grpc_call::echo())
        .await
        .expect("opens");
    let _ = s.send_saved(0, &ctx).await;
    let events = finish(&s).await;
    let end = events.last().expect("end");
    assert_eq!(end.kind, GrpcEventKind::Error);
    assert!(
        end.data.contains("a grpc:// call cannot pass through an HTTP proxy; use grpcs:// or bypass the proxy for this host"),
        "{}",
        end.data
    );
    assert!(proxy.seen.lines().is_empty());
    assert!(server.seen.all().is_empty());
}

#[tokio::test]
async fn grpcs_tunnels_through_an_http_proxy_with_connect() {
    let server = grpcs_server(&[b"h2"]).await;
    let proxy = http_proxy(None).await;
    let root = format!(
        "opencollection: \"1.0.0\"\ninfo:\n  name: t\nconfig:\n{}",
        custom_proxy("http", "127.0.0.1", &proxy.port.to_string(), None, "")
    );
    let (_d, c, ctx) = crate::grpc_target::open(
        &root,
        &server.url(true),
        "/echo.Echo/Unary",
        crate::grpc_call::MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target =
        apinata_core::prepare_grpc(crate::common::request(&c, "g.yml"), &ctx).expect("target");
    let s = trusting()
        .call_grpc(&target, crate::grpc_call::echo())
        .await
        .expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(kinds(&events).last(), Some(&"Trailers"), "{events:?}");
    assert_eq!(
        proxy.seen.lines(),
        vec![format!("CONNECT 127.0.0.1:{} HTTP/1.1", server.port)]
    );
}

#[tokio::test]
async fn an_http1_request_to_an_h2_only_server_keeps_its_own_error() {
    let server = grpcs_server(&[b"h2"]).await;
    let network = NetworkSettings::new()
        .proxy(GlobalProxy::Off)
        .ca_file(Some(pki("ca.pem")));
    let exec = Executor::new(
        ExecOptions::new()
            .network(network)
            .http_version(apinata_core::HttpVersionPolicy::Http1Only),
    )
    .expect("executor");
    let url = format!("https://127.0.0.1:{}/", server.port);
    let req = crate::common::resolved_one("GET", &url, "", "");
    let error = exec
        .send(&req)
        .await
        .expect_err("no shared protocol")
        .to_string();
    assert!(!error.contains(NOT_H2), "{error}");
    assert!(!error.contains("gRPC"), "{error}");
}

#[tokio::test]
async fn grpc_through_the_global_manual_proxy_is_refused_too() {
    let server = grpc_server().await;
    let proxy = http_proxy(None).await;
    let manual = GlobalProxy::Manual {
        proxy: ResolvedProxy::new("http", "127.0.0.1", &proxy.port.to_string()).expect("proxy"),
        bypass: String::new(),
    };
    let exec = Executor::new(ExecOptions::new().network(NetworkSettings::new().proxy(manual)))
        .expect("executor");
    let (_d, ctx, s) = start(
        &exec,
        &server.url(false),
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    let _ = s.send_saved(0, &ctx).await;
    let events = finish(&s).await;
    let end = events.last().expect("end");
    assert_eq!(end.kind, GrpcEventKind::Error);
    assert!(
        end.data
            .contains("a grpc:// call cannot pass through an HTTP proxy"),
        "{}",
        end.data
    );
    assert!(proxy.seen.lines().is_empty());
    assert!(server.seen.all().is_empty());
}

/// Runs only inside the child of the tests below, where the environment names a proxy and the
/// executor follows the system proxy.
#[tokio::test]
#[ignore = "run by the parent tests with a proxy in the environment"]
async fn child_grpc_with_system_proxy_env() {
    let server = grpc_server().await;
    let exec = Executor::new(
        ExecOptions::new().network(NetworkSettings::new().proxy(GlobalProxy::System)),
    )
    .expect("executor");
    let (_d, ctx, s) = start(
        &exec,
        &server.url(false),
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    let _ = s.send_saved(0, &ctx).await;
    let events = finish(&s).await;
    let end = events.last().expect("end");
    assert_eq!(end.kind, GrpcEventKind::Error, "{events:?}");
    assert!(
        end.data
            .contains("a grpc:// call cannot pass through an HTTP proxy"),
        "{}",
        end.data
    );
    assert!(server.seen.all().is_empty());
}

/// Re-runs the child with `vars` naming `proxy` and every other proxy variable removed, so
/// the process-wide environment of the test run is never touched.
fn run_child_with_proxy_env(vars: &[&str], proxy: &str) {
    let mut cmd = std::process::Command::new(std::env::current_exe().expect("exe"));
    cmd.args([
        "grpc_call_tls::child_grpc_with_system_proxy_env",
        "--exact",
        "--ignored",
    ]);
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        cmd.env_remove(name);
    }
    for name in vars {
        cmd.env(name, proxy);
    }
    let out = cmd.output().expect("child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{vars:?}: {stdout}");
    assert!(
        stdout.contains("1 passed"),
        "{vars:?} did not run: {stdout}"
    );
}

/// The OS proxy settings (macOS, Windows) feed the same system matcher as the environment and
/// cannot be set portably in a test, so the environment stands for the whole system route.
#[tokio::test]
async fn grpc_through_an_environment_proxy_is_refused() {
    for vars in [&["HTTP_PROXY"][..], &["ALL_PROXY"][..], &["http_proxy"][..]] {
        let proxy = http_proxy(None).await;
        run_child_with_proxy_env(vars, &format!("http://127.0.0.1:{}", proxy.port));
        assert!(proxy.seen.lines().is_empty(), "{vars:?}");
    }
}
