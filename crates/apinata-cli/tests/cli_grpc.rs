//! `apinata grpc`: the shared helpers, `--list` from a .proto file and from reflection, and
//! the refusals before anything connects.

use crate::common::grpc_server::grpc_server;
use crate::common::reflection_server::{Offer, reflection_server};
use crate::common::{ROOT, apinata_std, write_tree};
use serde_json::{Value, json};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// `echo.proto` as source, matching `echo_descriptor_set()` field for field.
pub const ECHO_PROTO: &str = "syntax = \"proto3\";\npackage echo;\n\nmessage EchoRequest {\n  string text = 1;\n  int32 count = 2;\n}\n\nmessage EchoReply {\n  string text = 1;\n}\n\nservice Echo {\n  rpc Unary(EchoRequest) returns (EchoReply);\n  rpc ServerStream(EchoRequest) returns (stream EchoReply);\n  rpc ClientStream(stream EchoRequest) returns (EchoReply);\n  rpc Bidi(stream EchoRequest) returns (stream EchoReply);\n}\n";

/// The four echo methods as `--list` prints them, sorted.
pub const LISTED: [&str; 4] = [
    "/echo.Echo/Bidi bidi-streaming",
    "/echo.Echo/ClientStream client-streaming",
    "/echo.Echo/ServerStream server-streaming",
    "/echo.Echo/Unary unary",
];

/// A `grpc.message` block with each `(title, json)`.
pub fn messages(list: &[(&str, &str)]) -> String {
    let mut out = String::from("  message:\n");
    for (title, json) in list {
        out.push_str(&format!("    - title: {title}\n      message: '{json}'\n"));
    }
    out
}

/// The gRPC item `g.yml` calling `method` at `url`; `proto` adds `protoFilePath: echo.proto`,
/// `under` goes under `grpc:` (metadata, messages), `top` after the block.
pub fn item(url: &str, method: &str, proto: bool, under: &str, top: &str) -> String {
    let proto = if proto {
        "  protoFilePath: echo.proto\n"
    } else {
        ""
    };
    format!(
        "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"{url}\"\n  method: {method}\n{proto}{under}{top}"
    )
}

/// A collection with `echo.proto` and `g.yml` reading its schema from that file.
pub fn collection(url: &str, method: &str, under: &str, top: &str) -> TempDir {
    let g = item(url, method, true, under, top);
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", ECHO_PROTO),
        ("g.yml", &g),
    ])
}

/// A collection whose `g.yml` has no proto file, so its schema comes from reflection.
pub fn reflected(url: &str, method: &str) -> TempDir {
    let g = item(url, method, false, "", "");
    write_tree(&[("opencollection.yml", ROOT), ("g.yml", &g)])
}

pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// `apinata grpc <dir>/g.yml ARGS` with extra environment `envs`, off the async runtime so
/// the in-process servers keep serving.
pub async fn grpc_with(dir: &TempDir, args: &[&str], envs: &[(&str, &str)]) -> Ran {
    let path = dir.path().join("g.yml");
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let envs: Vec<(String, String)> = envs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let out = tokio::task::spawn_blocking(move || {
        apinata_std()
            .arg("grpc")
            .arg(&path)
            .args(&args)
            .envs(envs)
            .output()
            .expect("runs")
    })
    .await
    .expect("joined");
    Ran {
        code: out.status.code().expect("exited"),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

pub async fn grpc(dir: &TempDir, args: &[&str]) -> Ran {
    grpc_with(dir, args, &[]).await
}

fn sorted(stdout: &str) -> Vec<String> {
    let mut all: Vec<String> = stdout.lines().map(str::to_owned).collect();
    all.sort();
    all
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_prints_the_methods_of_the_proto_file_without_calling() {
    let s = grpc_server().await;
    let r = grpc(
        &collection(&s.url(false), "/echo.Echo/Unary", "", ""),
        &["--list"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(sorted(&r.stdout), LISTED);
    assert_eq!(s.seen.all().len(), 0, "a list must not call the server");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_by_reflection_prints_the_same_methods_as_the_proto_file() {
    let s = reflection_server(Offer::V1).await;
    let r = grpc(&reflected(&s.url, "/echo.Echo/Unary"), &["--list"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(sorted(&r.stdout), LISTED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_json_is_one_object_of_services() {
    let s = grpc_server().await;
    let dir = collection(&s.url(false), "/echo.Echo/Unary", "", "");
    let r = grpc(&dir, &["--list", "--json"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stdout.lines().count(), 1, "{}", r.stdout);
    let doc: Value = serde_json::from_str(&r.stdout).expect("json");
    let services = doc["services"].as_array().expect("services");
    assert_eq!(services.len(), 1);
    assert_eq!(services[0]["name"], "echo.Echo");
    let unary = services[0]["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "Unary")
        .cloned()
        .expect("Unary");
    assert_eq!(
        unary,
        json!({"name": "Unary", "path": "/echo.Echo/Unary", "kind": "unary"})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_without_reflection_exits_2_naming_the_fix() {
    let s = grpc_server().await;
    let r = grpc(&reflected(&s.url(false), "/echo.Echo/Unary"), &["--list"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(
        r.stderr.contains(
            "the server doesn't offer reflection; add the .proto files in collection settings"
        ),
        "{}",
        r.stderr
    );
    assert_eq!(r.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_of_another_kind_is_a_usage_error() {
    let ws = "info:\n  name: w\n  type: websocket\n  seq: 1\nwebsocket:\n  url: \"ws://127.0.0.1:1/ws\"\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("g.yml", ws)]);
    let r = grpc(&dir, &[]).await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr
            .contains("g.yml is a WebSocket request, not a gRPC request"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_errors_exit_3_before_anything_connects() {
    let s = grpc_server().await;
    let dir = collection(
        &s.url(false),
        "/echo.Echo/Unary",
        &messages(&[("one", "{}")]),
        "",
    );
    for args in [&["--http-version", "1.1"][..], &["--list", "--nope"][..]] {
        let r = grpc(&dir, args).await;
        assert_eq!(r.code, 3, "{args:?}: {}", r.stderr);
    }
    let r = grpc(&dir, &["--http-version", "1.1"]).await;
    assert!(
        r.stderr.contains("does not apply to gRPC requests"),
        "{}",
        r.stderr
    );
    assert_eq!(s.seen.all().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_works_on_an_item_with_no_method_or_a_malformed_one() {
    let s = grpc_server().await;
    for method in ["''", "not-a-method"] {
        let r = grpc(&collection(&s.url(false), method, "", ""), &["--list"]).await;
        assert_eq!(r.code, 0, "{method}: {}", r.stderr);
        assert_eq!(sorted(&r.stdout), LISTED, "{method}");
    }
    let r = grpc(
        &reflected(&format!("grpc://{{{{nope}}}}:{}", s.port), "''"),
        &["--list"],
    )
    .await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("nope"), "{}", r.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blank_method_says_the_request_has_none_and_exits_2() {
    let s = grpc_server().await;
    let dir = collection(&s.url(false), "''", &messages(&[("one", "{}")]), "");
    let r = grpc(&dir, &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(
        r.stderr.contains("error: the gRPC request has no method"),
        "{}",
        r.stderr
    );
    assert_eq!(s.seen.all().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_method_names_the_expected_shape_and_exits_2() {
    let s = grpc_server().await;
    let dir = collection(
        &s.url(false),
        "not-a-method",
        &messages(&[("one", "{}")]),
        "",
    );
    let r = grpc(&dir, &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(
        r.stderr
            .contains("`not-a-method` is not a gRPC method; it reads /package.Service/Method"),
        "{}",
        r.stderr
    );
    assert_eq!(s.seen.all().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_refuses_max_time_as_a_usage_error() {
    let s = grpc_server().await;
    let dir = collection(&s.url(false), "/echo.Echo/Unary", "", "");
    let r = grpc(&dir, &["--list", "--max-time", "5"]).await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(r.stderr.contains("--max-time"), "{}", r.stderr);
    assert_eq!(r.stdout, "");
}

const TOKEN: &str = "tok-grpc-7d2e-SECRET";
/// 32 zero bytes as base64: the key debug builds read instead of the keychain.
const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oauth2_token_is_fetched_before_reflection_and_sent_with_it() {
    let provider = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600}),
        ))
        .expect(1)
        .mount(&provider)
        .await;
    let s = reflection_server(Offer::V1).await;
    let auth = format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs-77aa-SECRET\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        provider.uri()
    );
    let g = item(&s.url, "/echo.Echo/Unary", false, &auth, "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("g.yml", &g)]);
    let cache = TempDir::new().unwrap();
    let cache_path = cache.path().to_string_lossy().into_owned();
    let envs = [
        ("APINATA_TEST_TOKEN_CACHE", cache_path.as_str()),
        ("APINATA_TEST_TOKEN_KEY", KEY),
    ];
    let r = grpc_with(&dir, &["--list"], &envs).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(sorted(&r.stdout), LISTED);
    let headers = s.seen.headers();
    assert!(!headers.is_empty());
    for h in &headers {
        assert_eq!(h["authorization"], format!("Bearer {TOKEN}").as_str());
    }
    assert!(!r.stdout.contains(TOKEN) && !r.stderr.contains(TOKEN));
}

// The exiting `out!` family would end the process past a live call, so `grpc` writes stdout
// only through `out::try_write`.
#[test]
fn grpc_never_writes_through_the_exiting_macros() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for name in ["grpc_cmd.rs", "grpc_out.rs"] {
        let text = std::fs::read_to_string(src.join(name)).expect(name);
        for banned in ["outln!", "out!(", "out::write("] {
            assert!(!text.contains(banned), "{name} uses {banned}");
        }
        for banned in ["println!", "print!("] {
            let plain = text
                .match_indices(banned)
                .any(|(i, _)| i == 0 || text.as_bytes()[i - 1] != b'e');
            assert!(!plain, "{name} uses {banned}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_sign_in_is_shown_even_when_the_address_does_not_resolve() {
    let provider = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(401).set_body_json(
            json!({"error": "invalid_client", "error_description": "bad cs-77aa-SECRET"}),
        ))
        .mount(&provider)
        .await;
    let auth = format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs-77aa-SECRET\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        provider.uri()
    );
    let g = item("grpc://{{nope}}:1", "/echo.Echo/Unary", false, &auth, "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("g.yml", &g)]);
    let cache = TempDir::new().unwrap();
    let cache_path = cache.path().to_string_lossy().into_owned();
    let envs = [
        ("APINATA_TEST_TOKEN_CACHE", cache_path.as_str()),
        ("APINATA_TEST_TOKEN_KEY", KEY),
    ];
    for args in [
        &["--list"][..],
        &["--list", "--json"][..],
        &["--data", "{}"][..],
    ] {
        let r = grpc_with(&dir, args, &envs).await;
        assert_eq!(r.code, 2, "{args:?}: {}", r.stderr);
        assert_eq!(r.stdout, "", "{args:?}");
        assert!(
            r.stderr.contains("401: invalid_client"),
            "{args:?}: {}",
            r.stderr
        );
        assert!(
            !r.stderr.contains("cs-77aa-SECRET"),
            "{args:?}: {}",
            r.stderr
        );
        assert!(!r.stderr.contains("nope"), "{args:?}: {}", r.stderr);
    }
}
