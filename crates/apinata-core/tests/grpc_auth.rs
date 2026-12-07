//! Auth on a gRPC call: the header modes are placed, OAuth 2 without a cached token says it
//! needs one, WSSE is admitted for the call to sign, and every other mode is refused by name
//! before anything is resolved.

use crate::common::{ROOT, request};
use crate::grpc_target::{call, open};
use apinata_core::{ContextOptions, GrpcMetadataValue, GrpcTarget, ResolveError, prepare_grpc};

const OAUTH2: &str = "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"http://x/token\"\n    credentials:\n      clientId: app\n    tokenConfig:\n      id: main\n";

fn header(t: &GrpcTarget, name: &str) -> Option<String> {
    t.metadata()
        .iter()
        .find(|m| m.name == name)
        .map(|m| match &m.value {
            GrpcMetadataValue::Text(v) => v.clone(),
            other => panic!("{other:?}"),
        })
}

fn with_auth(auth: &str) -> Result<GrpcTarget, ResolveError> {
    call("grpc://h.test:1", &format!("  auth:\n{auth}"))
}

#[test]
fn header_modes_are_placed_in_the_metadata() {
    let t = with_auth("    type: bearer\n    token: t0k\n").expect("bearer");
    assert_eq!(header(&t, "authorization").as_deref(), Some("Bearer t0k"));
    let t = with_auth("    type: basic\n    username: ada\n    password: pw\n").expect("basic");
    assert_eq!(
        header(&t, "authorization").as_deref(),
        Some("Basic YWRhOnB3")
    );
    let t = with_auth("    type: apikey\n    key: X-Key\n    value: k1\n    placement: header\n")
        .expect("apikey");
    assert_eq!(header(&t, "x-key").as_deref(), Some("k1"));
    let t = call("grpc://h.test:1", "  auth: none\n").expect("none");
    assert_eq!(header(&t, "authorization"), None);
    assert!(!t.needs_oauth2_token());
}

#[test]
fn inherited_auth_applies() {
    let root = format!("{ROOT}request:\n  auth:\n    type: bearer\n    token: \"{{{{token}}}}\"\n");
    let options = ContextOptions::new().env_var("token", "t0k");
    let (_d, c, ctx) = open(
        &root,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        "  auth: inherit\n",
        "",
        options,
    );
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    assert_eq!(header(&t, "authorization").as_deref(), Some("Bearer t0k"));
}

#[test]
fn wsse_is_admitted_without_a_header_until_the_call() {
    let t = with_auth("    type: wsse\n    username: u\n    password: p\n").expect("wsse");
    assert_eq!(header(&t, "x-wsse"), None);
    assert!(!t.needs_oauth2_token());
}

#[test]
fn oauth2_without_a_cached_token_says_it_needs_one() {
    let t = call("grpc://h.test:1", OAUTH2).expect("prepares offline");
    assert!(t.needs_oauth2_token());
    assert_eq!(header(&t, "authorization"), None);
}

#[test]
fn other_modes_and_query_placements_are_refused_by_name() {
    let cases = [
        (
            "    type: digest\n    username: a\n    password: b\n",
            "digest",
        ),
        ("    type: ntlm\n    username: a\n    password: b\n", "ntlm"),
        (
            "    type: awsv4\n    accessKeyId: a\n    secretAccessKey: b\n    service: s\n    region: r\n",
            "awsv4",
        ),
        (
            "    type: apikey\n    key: k\n    value: v\n    placement: query\n",
            "apikey (query)",
        ),
    ];
    for (auth, mode) in cases {
        let e = with_auth(auth).expect_err(mode);
        assert_eq!(
            e,
            ResolveError::GrpcUnsupportedAuth { mode: mode.into() },
            "{mode}"
        );
        assert_eq!(
            e.to_string(),
            format!("{mode} auth isn't supported on gRPC requests")
        );
    }
    let query = format!("{OAUTH2}      placement:\n        query: access_token\n");
    let e = call("grpc://h.test:1", &query).expect_err("oauth2 query");
    assert_eq!(
        e,
        ResolveError::GrpcUnsupportedAuth {
            mode: "oauth2 (query)".into()
        }
    );
}

#[test]
fn the_auth_gate_runs_before_anything_is_resolved() {
    let root =
        format!("{ROOT}request:\n  auth:\n    type: digest\n    username: a\n    password: b\n");
    let (_d, c, ctx) = open(
        &root,
        "grpc://{{nowhere}}:1",
        "/pkg.Svc/Call",
        "  auth: inherit\n",
        "",
        ContextOptions::new(),
    );
    let e = prepare_grpc(request(&c, "g.yml"), &ctx).expect_err("refused");
    assert_eq!(
        e,
        ResolveError::GrpcUnsupportedAuth {
            mode: "digest".into()
        }
    );
}

#[test]
fn an_auth_header_with_a_reserved_name_is_refused() {
    let auth = "    type: apikey\n    key: Grpc-Timeout\n    value: k1\n    placement: header\n";
    let e = with_auth(auth).expect_err("reserved");
    assert_eq!(
        e,
        ResolveError::GrpcReservedMetadata {
            name: "grpc-timeout".into()
        }
    );
}
