//! Auth on a live gRPC call: an OAuth 2 token fetched when the call starts and reused from the
//! cache, a cached token placed offline by `prepare_grpc`, a failed, late or cancelled fetch
//! that never connects, and a fresh WSSE header per call.

use crate::common::grpc_server::{GrpcServer, grpc_server};
use crate::common::{ROOT, request};
use crate::grpc_call::{MESSAGES, echo, finish, plain};
use crate::grpc_target::open;
use crate::oauth2_support::{
    REFRESH, TOKEN, client_credentials, on_grant, settings, token_response,
};
use apinata_core::{
    AuthorizeOptions, CancelHandle, Collection, ContextOptions, GrpcError, GrpcMetadataValue,
    OAuth2Error, TokenCache, VarContext, prepare_grpc,
};
use serde_json::json;
use std::time::Duration;
use tempfile::TempDir;
use wiremock::{MockServer, ResponseTemplate};

/// A collection whose `g.yml` calls `/echo.Echo/Unary` on `server` with `auth`, over one cache.
fn with_auth(server: &GrpcServer, auth: &str) -> (TempDir, Collection, VarContext) {
    let options = ContextOptions::new().oauth2_tokens(TokenCache::in_memory());
    open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        &format!("{MESSAGES}  auth:\n{auth}"),
        "",
        options,
    )
}

async fn call_once(c: &Collection, ctx: &VarContext) {
    let target = prepare_grpc(request(c, "g.yml"), ctx).expect("target");
    let s = plain().call_grpc(&target, echo()).await.expect("opens");
    s.send_saved(0, ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(events.last().expect("end").data, "OK", "{events:?}");
    for e in &events {
        assert!(!e.data.contains(TOKEN), "{e:?}");
        assert!(!e.data.contains("fresh-5e2b-SECRET"), "{e:?}");
    }
}

#[tokio::test]
async fn an_oauth2_token_is_fetched_at_call_start_and_then_reused() {
    let provider = MockServer::start().await;
    on_grant(
        &provider,
        "client_credentials",
        token_response(json!({})),
        1,
    )
    .await;
    let server = grpc_server().await;
    let (_d, c, ctx) = with_auth(
        &server,
        &client_credentials(&provider.uri(), &settings(true, true)),
    );
    call_once(&c, &ctx).await;
    call_once(&c, &ctx).await;
    let seen = server.seen.all();
    assert_eq!(seen.len(), 2);
    for h in &seen {
        assert_eq!(h["authorization"], format!("Bearer {TOKEN}").as_str());
    }
}

#[tokio::test]
async fn a_cached_token_is_placed_by_prepare_grpc_offline() {
    let provider = MockServer::start().await;
    on_grant(
        &provider,
        "client_credentials",
        token_response(json!({})),
        1,
    )
    .await;
    let server = grpc_server().await;
    let (_d, c, ctx) = with_auth(
        &server,
        &client_credentials(&provider.uri(), &settings(true, true)),
    );
    let before = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    assert!(before.needs_oauth2_token());
    plain()
        .prepare_auth(
            request(&c, "g.yml"),
            &ctx,
            &AuthorizeOptions::default(),
            &CancelHandle::new(),
        )
        .await
        .expect("token");
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    assert!(!t.needs_oauth2_token());
    let sent = t
        .metadata()
        .iter()
        .find(|m| m.name == "authorization")
        .map(|m| m.value.clone());
    assert_eq!(
        sent,
        Some(GrpcMetadataValue::Text(format!("Bearer {TOKEN}")))
    );
    let shown = t.shown_metadata();
    assert!(shown.iter().all(|(_, v)| !v.contains(TOKEN)), "{shown:?}");
    assert!(!format!("{t:?}").contains(TOKEN), "{t:?}");
}

#[tokio::test]
async fn an_expired_cached_token_is_refreshed_at_call_start() {
    let provider = MockServer::start().await;
    let first = token_response(json!({"expires_in": 2, "refresh_token": REFRESH}));
    on_grant(&provider, "client_credentials", first, 1).await;
    let fresh = token_response(json!({"access_token": "fresh-5e2b-SECRET"}));
    on_grant(&provider, "refresh_token", fresh, 1).await;
    let server = grpc_server().await;
    let (_d, c, ctx) = with_auth(
        &server,
        &client_credentials(&provider.uri(), &settings(true, true)),
    );
    call_once(&c, &ctx).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    // The cached token has expired but is still placed by prepare_grpc; the call must refresh.
    call_once(&c, &ctx).await;
    let seen = server.seen.all();
    assert_eq!(seen[0]["authorization"], format!("Bearer {TOKEN}").as_str());
    assert_eq!(seen[1]["authorization"], "Bearer fresh-5e2b-SECRET");
}

#[tokio::test]
async fn a_failed_token_fetch_never_connects() {
    let provider = MockServer::start().await;
    on_grant(
        &provider,
        "client_credentials",
        ResponseTemplate::new(401),
        1,
    )
    .await;
    let server = grpc_server().await;
    let (_d, c, ctx) = with_auth(
        &server,
        &client_credentials(&provider.uri(), &settings(true, true)),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let e = plain()
        .call_grpc(&target, echo())
        .await
        .expect_err("no token");
    assert!(matches!(e, GrpcError::OAuth2(_)), "{e:?}");
    assert!(server.seen.all().is_empty());
}

#[tokio::test]
async fn a_token_fetch_outlasting_the_deadline_never_connects() {
    let provider = MockServer::start().await;
    let slow = token_response(json!({})).set_delay(Duration::from_secs(30));
    on_grant(&provider, "client_credentials", slow, 1).await;
    let server = grpc_server().await;
    let (_d, c, ctx) = with_auth(
        &server,
        &client_credentials(&provider.uri(), &settings(true, true)),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let options = echo().deadline(Some(Duration::from_millis(300)));
    let started = std::time::Instant::now();
    let e = plain()
        .call_grpc(&target, options)
        .await
        .expect_err("late token");
    assert!(matches!(e, GrpcError::DeadlineExceeded), "{e:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(server.seen.all().is_empty());
}

#[tokio::test]
async fn cancelling_during_the_token_fetch_never_connects() {
    let provider = MockServer::start().await;
    let slow = token_response(json!({})).set_delay(Duration::from_secs(30));
    on_grant(&provider, "client_credentials", slow, 1).await;
    let server = grpc_server().await;
    let (_d, c, ctx) = with_auth(
        &server,
        &client_credentials(&provider.uri(), &settings(true, true)),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let handle = CancelHandle::new();
    let cancel = handle.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel();
    });
    let started = std::time::Instant::now();
    let e = plain()
        .call_grpc(&target, echo().cancel_handle(handle))
        .await
        .expect_err("cancelled");
    assert!(
        matches!(e, GrpcError::OAuth2(OAuth2Error::Cancelled)),
        "{e:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(server.seen.all().is_empty());
}

#[tokio::test]
async fn each_call_signs_a_fresh_wsse_header() {
    let server = grpc_server().await;
    let (_d, c, ctx) = with_auth(
        &server,
        "    type: wsse\n    username: ada\n    password: pw-7c1e\n",
    );
    call_once(&c, &ctx).await;
    call_once(&c, &ctx).await;
    let seen = server.seen.all();
    let wsse: Vec<&str> = seen
        .iter()
        .map(|h| h["x-wsse"].to_str().expect("ascii"))
        .collect();
    assert!(
        wsse[0].starts_with("UsernameToken Username=\"ada\", PasswordDigest=\""),
        "{wsse:?}"
    );
    assert_ne!(wsse[0], wsse[1], "a fresh nonce per call");
}

#[tokio::test]
async fn a_token_fetch_that_rerolls_the_address_never_connects_elsewhere() {
    // The port re-rolls when the call re-resolves after its token; the odd same roll is retried.
    let provider = MockServer::start().await;
    on_grant(
        &provider,
        "client_credentials",
        token_response(json!({})),
        1,
    )
    .await;
    let auth = client_credentials(&provider.uri(), &settings(true, true));
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://127.0.0.1:{{$randomInt}}",
        "/echo.Echo/Unary",
        &format!("{MESSAGES}  auth:\n{auth}"),
        "",
        ContextOptions::new().oauth2_tokens(TokenCache::in_memory()),
    );
    let mut refused = None;
    for _ in 0..5 {
        let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
        if let Err(e) = plain().call_grpc(&target, echo()).await {
            refused = Some(e);
            break;
        }
    }
    let e = refused.expect("refused");
    assert!(matches!(e, GrpcError::OriginChanged { .. }), "{e:?}");
    assert_eq!(
        e.to_string(),
        "the address of `g` changed while its token was fetched, so the call was not started"
    );
}
