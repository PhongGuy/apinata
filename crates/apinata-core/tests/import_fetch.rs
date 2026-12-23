//! Fetching an import source from a URL, against local wiremock and raw TCP servers.

use crate::network_support::{http_proxy, pac_path, pki, tls_server};
use apinata_core::MemoryStore;
use apinata_core::import::{
    CollectionOptions, FetchError, SourceFetch, default_import_name, fetch_source,
    parse_collections, write_collection,
};
use apinata_core::{ExecOptions, Executor, GlobalProxy, NetworkSettings, PacSource, ResolvedProxy};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn opts() -> SourceFetch {
    SourceFetch::default()
}

async fn serving(route: &str, response: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path(route))
        .respond_with(response)
        .mount(&server)
        .await;
    server
}

async fn redirect(server: &MockServer, from: &str, to: &str) {
    Mock::given(path(from))
        .respond_with(ResponseTemplate::new(302).insert_header("location", to))
        .mount(server)
        .await;
}

#[test]
fn the_defaults_are_thirty_seconds_sixty_four_mebibytes_and_five_redirects() {
    let o = opts();
    assert_eq!(o.timeout, Duration::from_secs(30));
    assert_eq!(o.max_bytes, 64 << 20);
    assert_eq!(o.max_redirects, 5);
}

#[tokio::test]
async fn a_2xx_body_is_returned_as_bytes() {
    let server = serving(
        "/spec",
        ResponseTemplate::new(200).set_body_bytes(b"a\xffb".to_vec()),
    )
    .await;
    let got = fetch_source(&format!("{}/spec", server.uri()), &opts()).await;
    assert_eq!(got, Ok(b"a\xffb".to_vec()));
}

#[tokio::test]
async fn a_non_2xx_status_is_its_own_error() {
    let server = serving("/spec", ResponseTemplate::new(404)).await;
    let got = fetch_source(&format!("{}/spec", server.uri()), &opts()).await;
    assert_eq!(got, Err(FetchError::Status(404)));
}

#[tokio::test]
async fn a_body_announced_over_the_cap_is_refused() {
    let server = serving(
        "/spec",
        ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 100]),
    )
    .await;
    let mut o = opts();
    o.max_bytes = 10;
    let got = fetch_source(&format!("{}/spec", server.uri()), &o).await;
    assert_eq!(got, Err(FetchError::TooLarge { max_bytes: 10 }));
}

#[tokio::test]
async fn a_streamed_body_with_no_length_is_cut_at_the_cap() {
    // A chunked response announces no length, so only the streamed count can stop it.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        // Answer only once the request head is in: a reply sent before the client has written
        // its request is a protocol error to the client, not a response.
        let mut request = Vec::new();
        let mut buf = [0u8; 1024];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            match socket.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => request.extend_from_slice(&buf[..n]),
            }
        }
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        let _ = socket.write_all(head.as_bytes()).await;
        for _ in 0..20 {
            if socket.write_all(b"8\r\nxxxxxxxx\r\n").await.is_err() {
                return;
            }
        }
        let _ = socket.write_all(b"0\r\n\r\n").await;
    });
    let mut o = opts();
    o.max_bytes = 30;
    let got = fetch_source(&format!("http://{addr}/spec"), &o).await;
    assert_eq!(got, Err(FetchError::TooLarge { max_bytes: 30 }));
}

#[tokio::test]
async fn a_slow_server_times_out() {
    let slow = ResponseTemplate::new(200).set_delay(Duration::from_secs(5));
    let server = serving("/spec", slow).await;
    let mut o = opts();
    o.timeout = Duration::from_millis(200);
    let got = fetch_source(&format!("{}/spec", server.uri()), &o).await;
    assert_eq!(got, Err(FetchError::Timeout));
}

#[tokio::test]
async fn redirects_are_followed_including_relative_ones() {
    let server = serving("/final", ResponseTemplate::new(200).set_body_string("ok")).await;
    redirect(&server, "/a", "/b").await;
    redirect(&server, "/b", &format!("{}/final", server.uri())).await;
    let got = fetch_source(&format!("{}/a", server.uri()), &opts()).await;
    assert_eq!(got, Ok(b"ok".to_vec()));
}

#[tokio::test]
async fn the_sixth_redirect_is_refused() {
    let server = serving("/p5", ResponseTemplate::new(200).set_body_string("ok")).await;
    for i in 0..5 {
        redirect(&server, &format!("/p{i}"), &format!("/p{}", i + 1)).await;
    }
    redirect(&server, "/q0", "/p0").await;
    // Five redirects reach the body; one more does not.
    let five = fetch_source(&format!("{}/p0", server.uri()), &opts()).await;
    assert_eq!(five, Ok(b"ok".to_vec()));
    let six = fetch_source(&format!("{}/q0", server.uri()), &opts()).await;
    assert_eq!(six, Err(FetchError::TooManyRedirects));
}

#[tokio::test]
async fn a_redirect_to_a_non_http_target_is_a_scheme_error() {
    let server = MockServer::start().await;
    redirect(&server, "/a", "ftp://example.test/spec").await;
    let got = fetch_source(&format!("{}/a", server.uri()), &opts()).await;
    assert!(matches!(got, Err(FetchError::Scheme(_))), "{got:?}");
}

#[tokio::test]
async fn a_redirect_target_with_credentials_is_refused_without_echoing_them() {
    let server = MockServer::start().await;
    redirect(&server, "/a", "http://user:s3cret@example.test/spec").await;
    let got = fetch_source(&format!("{}/a", server.uri()), &opts()).await;
    let Err(FetchError::Scheme(message)) = got else {
        panic!("{got:?}");
    };
    assert!(message.contains("user name or password"), "{message}");
    assert!(
        !message.contains("user:") && !message.contains("s3cret"),
        "{message}"
    );
}

// A 30x with no Location header has nowhere to go, so it is reported as a plain status error.
#[tokio::test]
async fn a_redirect_without_a_location_is_its_status() {
    let server = serving("/a", ResponseTemplate::new(302)).await;
    let got = fetch_source(&format!("{}/a", server.uri()), &opts()).await;
    assert_eq!(got, Err(FetchError::Status(302)));
}

#[tokio::test]
async fn the_host_policy_judges_each_hop_and_names_its_index() {
    let server = MockServer::start().await;
    redirect(&server, "/a", "http://elsewhere.test/spec").await;
    let o = opts().host_policy(|_| false);
    let got = fetch_source(&format!("{}/a", server.uri()), &o).await;
    assert_eq!(
        got,
        Err(FetchError::HostNotAllowed {
            host: "elsewhere.test".into(),
            hop: 1
        })
    );
}

#[tokio::test]
async fn the_host_policy_judges_the_given_url_as_hop_zero() {
    let o = opts().host_policy(|_| false);
    let got = fetch_source("http://elsewhere.test/spec", &o).await;
    assert_eq!(
        got,
        Err(FetchError::HostNotAllowed {
            host: "elsewhere.test".into(),
            hop: 0
        })
    );
}

#[tokio::test]
async fn loopback_bypasses_a_refusing_host_policy() {
    let server = serving("/spec", ResponseTemplate::new(200).set_body_string("ok")).await;
    let o = opts().host_policy(|_| false);
    let got = fetch_source(&format!("{}/spec", server.uri()), &o).await;
    assert_eq!(got, Ok(b"ok".to_vec()));
}

#[tokio::test]
async fn other_schemes_and_credentials_in_the_url_are_refused() {
    for url in [
        "ftp://example.test/spec",
        "file:///etc/passwd",
        "http://user:s3cret@127.0.0.1:1/spec",
        "http://user@127.0.0.1:1/spec",
        "not a url",
    ] {
        let got = fetch_source(url, &opts()).await;
        let Err(FetchError::Scheme(message)) = got else {
            panic!("{url}: {got:?}");
        };
        assert!(!message.contains("s3cret"), "{message}");
    }
}

#[tokio::test]
async fn no_cookie_or_authorization_header_is_sent() {
    let server = MockServer::start().await;
    Mock::given(path("/set"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "/spec")
                .insert_header("set-cookie", "sid=1"),
        )
        .mount(&server)
        .await;
    Mock::given(path("/spec"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    fetch_source(&format!("{}/set", server.uri()), &opts())
        .await
        .expect("fetches");
    let seen = server.received_requests().await.unwrap();
    assert_eq!(seen.len(), 2);
    for request in seen {
        assert!(!request.headers.contains_key("cookie"));
        assert!(!request.headers.contains_key("authorization"));
    }
}

const SPEC: &str = r#"{"openapi":"3.0.0","info":{"title":"Pets","version":"1"},
"servers":[{"url":"https://api.example.test"}],
"paths":{"/pets":{"get":{"tags":["pets"],"summary":"List pets","responses":{"200":{"description":"ok"}}}}}}"#;

/// Every file under `dir` as relative path to bytes.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn written(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let bundles = parse_collections(None, bytes, &CollectionOptions::default()).expect("parses");
    let parent = tempfile::TempDir::new().unwrap();
    for bundle in &bundles {
        write_collection(
            parent.path(),
            &bundle.collection,
            &bundle.environments,
            &MemoryStore::new(),
        )
        .expect("writes");
    }
    tree(parent.path())
}

#[tokio::test]
async fn a_fetched_spec_imports_the_same_files_as_the_saved_one() {
    let server = serving(
        "/openapi.json",
        ResponseTemplate::new(200).set_body_string(SPEC),
    )
    .await;
    let fetched = fetch_source(&format!("{}/openapi.json", server.uri()), &opts())
        .await
        .expect("fetches");
    let files = written(&fetched);
    assert!(!files.is_empty());
    assert_eq!(files, written(SPEC.as_bytes()));
}

#[test]
fn the_default_name_is_the_last_path_stem_else_the_host() {
    let table = [
        ("https://example.test/api/openapi.json", Some("openapi")),
        (
            "https://example.test/api/petstore.yaml?x=1#f",
            Some("petstore"),
        ),
        ("https://example.test/api/v1.2.json", Some("v1.2")),
        ("https://example.test/api/my%20api.json", Some("my api")),
        ("https://example.test/api/", Some("api")),
        ("https://example.test/spec", Some("spec")),
        ("https://example.test/", Some("example.test")),
        ("https://example.test", Some("example.test")),
        ("HTTP://Example.Test/a/b.json", Some("b")),
        ("not a url", None),
    ];
    for (url, want) in table {
        assert_eq!(default_import_name(url).as_deref(), want, "{url}");
    }
}

// Fetching through the shared network settings.

fn manual(port: u16, bypass: &str) -> GlobalProxy {
    GlobalProxy::Manual {
        proxy: ResolvedProxy::new("http", "127.0.0.1", &port.to_string()).expect("proxy"),
        bypass: bypass.into(),
    }
}

fn through(proxy: GlobalProxy) -> SourceFetch {
    SourceFetch::default().network(NetworkSettings::new().proxy(proxy))
}

async fn origin() -> MockServer {
    serving("/spec", ResponseTemplate::new(200).set_body_string("body")).await
}

#[tokio::test]
async fn a_manual_proxy_carries_the_fetch() {
    let origin = origin().await;
    let proxy = http_proxy(None).await;
    let url = format!("{}/spec", origin.uri());
    let got = fetch_source(&url, &through(manual(proxy.port, ""))).await;
    assert_eq!(got, Ok(b"body".to_vec()));
    assert_eq!(proxy.seen.lines(), vec![format!("GET {url} HTTP/1.1")]);
}

#[tokio::test]
async fn force_no_proxy_beats_a_manual_proxy() {
    let origin = origin().await;
    let proxy = http_proxy(None).await;
    let settings = NetworkSettings::new()
        .proxy(manual(proxy.port, ""))
        .force_no_proxy(true);
    let o = SourceFetch::default().network(settings);
    let got = fetch_source(&format!("{}/spec", origin.uri()), &o).await;
    assert_eq!(got, Ok(b"body".to_vec()));
    assert!(proxy.seen.lines().is_empty());
}

#[tokio::test]
async fn the_bypass_list_sends_a_named_host_direct() {
    let origin = origin().await;
    let proxy = http_proxy(None).await;
    let got = fetch_source(
        &format!("{}/spec", origin.uri()),
        &through(manual(proxy.port, "127.0.0.1")),
    )
    .await;
    assert_eq!(got, Ok(b"body".to_vec()));
    assert!(proxy.seen.lines().is_empty());
}

fn pac_for(body: &str) -> (tempfile::TempDir, GlobalProxy) {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let file = dir.path().join("proxy.pac");
    std::fs::write(
        &file,
        format!("function FindProxyForURL(url, host) {{ {body} }}"),
    )
    .expect("pac");
    let source = PacSource::parse(file.to_str().expect("utf-8"), None).expect("source");
    (dir, GlobalProxy::Pac { source })
}

#[tokio::test]
async fn a_pac_script_routes_the_fetch() {
    let origin = origin().await;
    let proxy = http_proxy(None).await;
    let url = format!("{}/spec", origin.uri());
    let (_dir, pac) = pac_for(&format!("return \"PROXY 127.0.0.1:{}\";", proxy.port));
    let got = fetch_source(&url, &through(pac)).await;
    assert_eq!(got, Ok(b"body".to_vec()));
    assert_eq!(proxy.seen.lines(), vec![format!("GET {url} HTTP/1.1")]);
}

#[tokio::test]
async fn a_pac_script_answering_direct_sends_direct() {
    let origin = origin().await;
    let (_dir, pac) = pac_for("return \"DIRECT\";");
    let got = fetch_source(&format!("{}/spec", origin.uri()), &through(pac)).await;
    assert_eq!(got, Ok(b"body".to_vec()));
}

#[tokio::test]
async fn the_host_policy_judges_the_proxy_too() {
    let origin = origin().await;
    let proxy = GlobalProxy::Manual {
        proxy: ResolvedProxy::new("http", "192.0.2.10", "3128").expect("proxy"),
        bypass: String::new(),
    };
    let o = through(proxy).host_policy(|_| false);
    let got = tokio::time::timeout(
        Duration::from_secs(5),
        fetch_source(&format!("{}/spec", origin.uri()), &o),
    )
    .await
    .expect("decided without dialling");
    assert_eq!(
        got,
        Err(FetchError::HostNotAllowed {
            host: "192.0.2.10".into(),
            hop: 0
        })
    );
}

// Linux dials 0.0.0.0 on the local machine, yet the policy judges it as a non-local host, so
// it stands in for a remote PAC host while every byte stays on this machine.
const AWAY: &str = "0.0.0.0";

/// A server and the fresh path at which it answers `DIRECT`, expecting `hits` fetches.
async fn pac_server(hits: u64) -> (MockServer, String) {
    let server = MockServer::start().await;
    let route = pac_path();
    Mock::given(path(&route))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("function FindProxyForURL(url, host) { return \"DIRECT\"; }"),
        )
        .expect(hits)
        .mount(&server)
        .await;
    (server, route)
}

fn pac_at(url: &str) -> GlobalProxy {
    GlobalProxy::Pac {
        source: PacSource::parse(url, None).expect("source"),
    }
}

#[tokio::test]
async fn an_untrusted_pac_host_is_refused_before_its_file_is_fetched() {
    let origin = origin().await;
    let (pac, route) = pac_server(0).await;
    let away = format!("http://{AWAY}:{}{route}", pac.address().port());
    let o = through(pac_at(&away)).host_policy(|_| false);
    let got = fetch_source(&format!("{}/spec", origin.uri()), &o).await;
    assert_eq!(
        got,
        Err(FetchError::PacNotAllowed {
            host: AWAY.into(),
            hop: 0
        })
    );
    assert!(
        origin
            .received_requests()
            .await
            .expect("recording")
            .is_empty()
    );
    pac.verify().await;
}

#[tokio::test]
async fn a_pac_download_redirected_to_an_untrusted_host_is_refused() {
    let origin = origin().await;
    let (pac, route) = pac_server(0).await;
    let away = format!("http://{AWAY}:{}{route}", pac.address().port());
    let first = MockServer::start().await;
    let start = pac_path();
    redirect(&first, &start, &away).await;
    let o = through(pac_at(&format!("{}{start}", first.uri()))).host_policy(|_| false);
    let got = fetch_source(&format!("{}/spec", origin.uri()), &o).await;
    assert_eq!(
        got,
        Err(FetchError::PacNotAllowed {
            host: AWAY.into(),
            hop: 0
        })
    );
    assert!(
        origin
            .received_requests()
            .await
            .expect("recording")
            .is_empty()
    );
    pac.verify().await;
}

// A description fetch: only `api.test` passes the policy, and the configured proxy is admitted.

/// A loopback server standing in for a forward proxy: it answers the absolute-form request
/// for `/openapi.json` itself, so the name in the link is never looked up on this machine.
async fn forward_proxy(response: ResponseTemplate) -> MockServer {
    serving("/openapi.json", response).await
}

fn manual_at(host: &str, proxy: &MockServer) -> GlobalProxy {
    let port = proxy.address().port().to_string();
    GlobalProxy::Manual {
        proxy: ResolvedProxy::new("http", host, &port).expect("proxy"),
        bypass: String::new(),
    }
}

fn admitting(proxy: GlobalProxy) -> SourceFetch {
    through(proxy)
        .host_policy(|host| host == "api.test")
        .admit_configured_proxy()
}

const LINK: &str = "http://api.test/openapi.json";

/// The request lines `proxy` received, as `host path`.
async fn carried(proxy: &MockServer) -> Vec<String> {
    let requests = proxy.received_requests().await.expect("recording");
    let line = |r: &wiremock::Request| {
        let host = r.headers.get("host").and_then(|h| h.to_str().ok());
        format!("{} {}", host.unwrap_or_default(), r.url.path())
    };
    requests.iter().map(line).collect()
}

fn found(to: &str) -> ResponseTemplate {
    ResponseTemplate::new(302).insert_header("location", to)
}

#[tokio::test]
async fn an_admitted_proxy_carries_the_fetch_and_a_redirect_elsewhere_is_still_refused() {
    // The body can only have come from the proxy: `api.test` resolves nowhere.
    let proxy = forward_proxy(ResponseTemplate::new(200).set_body_string("spec")).await;
    let got = fetch_source(LINK, &admitting(manual_at("127.0.0.1", &proxy))).await;
    assert_eq!(got, Ok(b"spec".to_vec()));
    assert_eq!(carried(&proxy).await, ["api.test /openapi.json"]);

    let proxy = forward_proxy(found("http://other.test/openapi.json")).await;
    let got = fetch_source(LINK, &admitting(manual_at("127.0.0.1", &proxy))).await;
    let refused = FetchError::HostNotAllowed {
        host: "other.test".into(),
        hop: 1,
    };
    assert_eq!(got, Err(refused));
    assert_eq!(carried(&proxy).await, ["api.test /openapi.json"]);
}

/// A PAC server and the fresh path of its file, which sends everything through `proxy` at
/// `host`.
async fn pac_naming(host: &str, proxy: &MockServer) -> (MockServer, String) {
    let port = proxy.address().port();
    let script =
        format!("function FindProxyForURL(url, host) {{ return \"PROXY {host}:{port}\"; }}");
    let route = pac_path();
    let server = serving(&route, ResponseTemplate::new(200).set_body_string(script)).await;
    (server, route)
}

#[tokio::test]
async fn an_admitted_pac_proxy_carries_the_fetch_and_a_redirect_elsewhere_is_still_refused() {
    let proxy = forward_proxy(ResponseTemplate::new(200).set_body_string("spec")).await;
    let (pac, route) = pac_naming("127.0.0.1", &proxy).await;
    let got = fetch_source(LINK, &admitting(pac_at(&format!("{}{route}", pac.uri())))).await;
    assert_eq!(got, Ok(b"spec".to_vec()));
    assert_eq!(carried(&proxy).await, ["api.test /openapi.json"]);

    let proxy = forward_proxy(found("http://other.test/openapi.json")).await;
    let (pac, route) = pac_naming("127.0.0.1", &proxy).await;
    let got = fetch_source(LINK, &admitting(pac_at(&format!("{}{route}", pac.uri())))).await;
    let refused = FetchError::HostNotAllowed {
        host: "other.test".into(),
        hop: 1,
    };
    assert_eq!(got, Err(refused));
    assert_eq!(carried(&proxy).await, ["api.test /openapi.json"]);
}

// Only Linux dials 0.0.0.0 on the local machine, so only there can a proxy the policy does
// not know be reached without leaving it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_proxy_the_policy_refuses_is_reached_only_when_admitted() {
    let proxy = forward_proxy(ResponseTemplate::new(200).set_body_string("spec")).await;
    let unasked = through(manual_at(AWAY, &proxy)).host_policy(|host| host == "api.test");
    let refused = |hop| FetchError::HostNotAllowed {
        host: AWAY.into(),
        hop,
    };
    assert_eq!(fetch_source(LINK, &unasked).await, Err(refused(0)));
    assert!(carried(&proxy).await.is_empty());
    let got = fetch_source(LINK, &admitting(manual_at(AWAY, &proxy))).await;
    assert_eq!(got, Ok(b"spec".to_vec()));

    // Being the proxy does not make a host a redirect target.
    let port = proxy.address().port();
    let proxy = forward_proxy(found(&format!("http://{AWAY}:{port}/openapi.json"))).await;
    let got = fetch_source(LINK, &admitting(manual_at(AWAY, &proxy))).await;
    assert_eq!(got, Err(refused(1)));
    assert_eq!(carried(&proxy).await, ["api.test /openapi.json"]);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_pac_host_the_policy_refuses_is_fetched_only_when_admitted() {
    let proxy = forward_proxy(ResponseTemplate::new(200).set_body_string("spec")).await;
    let (pac, route) = pac_naming(AWAY, &proxy).await;
    let source = format!("http://{AWAY}:{}{route}", pac.address().port());
    let unasked = through(pac_at(&source)).host_policy(|host| host == "api.test");
    let refused = FetchError::PacNotAllowed {
        host: AWAY.into(),
        hop: 0,
    };
    assert_eq!(fetch_source(LINK, &unasked).await, Err(refused));
    assert!(pac.received_requests().await.expect("recording").is_empty());
    let got = fetch_source(LINK, &admitting(pac_at(&source))).await;
    assert_eq!(got, Ok(b"spec".to_vec()));
    assert_eq!(carried(&proxy).await, ["api.test /openapi.json"]);
}

#[tokio::test]
async fn an_unknown_ca_fails_and_a_given_ca_succeeds() {
    let server = tls_server(false).await;
    let url = format!("https://127.0.0.1:{}/", server.port);
    let Err(FetchError::Transport(message)) = fetch_source(&url, &opts()).await else {
        panic!("the untrusted certificate must fail the fetch");
    };
    assert_eq!(message, "the certificate of 127.0.0.1 is not trusted");
    let trusting = NetworkSettings::new()
        .proxy(GlobalProxy::Off)
        .ca_file(Some(pki("ca.pem")));
    let o = SourceFetch::default().network(trusting.clone());
    assert_eq!(fetch_source(&url, &o).await, Ok(b"ok".to_vec()));
    let o = SourceFetch::default().network(trusting.keep_default_roots(false));
    assert_eq!(fetch_source(&url, &o).await, Ok(b"ok".to_vec()));
}

#[tokio::test]
async fn a_proxy_tunnels_the_fetch_to_a_tls_origin() {
    let server = tls_server(false).await;
    let proxy = http_proxy(None).await;
    let settings = NetworkSettings::new()
        .proxy(manual(proxy.port, ""))
        .ca_file(Some(pki("ca.pem")));
    let o = SourceFetch::default().network(settings);
    let got = fetch_source(&format!("https://127.0.0.1:{}/", server.port), &o).await;
    assert_eq!(got, Ok(b"ok".to_vec()));
    assert_eq!(
        proxy.seen.lines(),
        vec![format!("CONNECT 127.0.0.1:{} HTTP/1.1", server.port)]
    );
}

#[tokio::test]
async fn the_executor_hands_over_its_network_settings_and_insecure_flag() {
    let origin = origin().await;
    let proxy = http_proxy(None).await;
    let tls = tls_server(false).await;
    let exec = Executor::new(
        ExecOptions::new()
            .network(NetworkSettings::new().proxy(manual(proxy.port, "")))
            .insecure(true),
    )
    .expect("executor");
    let o = exec.source_fetch();
    assert!(o.insecure);
    let url = format!("{}/spec", origin.uri());
    assert_eq!(fetch_source(&url, &o).await, Ok(b"body".to_vec()));
    assert_eq!(proxy.seen.lines(), vec![format!("GET {url} HTTP/1.1")]);
    // Insecure carries over, so the unknown issuer is accepted.
    let got = fetch_source(&format!("https://127.0.0.1:{}/", tls.port), &o).await;
    assert_eq!(got, Ok(b"ok".to_vec()));
}

/// Runs only inside the child of the next test, where the environment names a proxy.
#[tokio::test]
#[ignore = "run by the parent test with a proxy in the environment"]
async fn child_default_fetch_with_proxy_env() {
    let origin = origin().await;
    let url = format!("{}/spec", origin.uri());
    let got = fetch_source(&url, &SourceFetch::default()).await;
    assert_eq!(got, Ok(b"body".to_vec()));
}

#[tokio::test]
async fn the_default_fetch_ignores_the_system_proxy_environment() {
    let proxy = http_proxy(None).await;
    let url = format!("http://127.0.0.1:{}", proxy.port);
    let out = std::process::Command::new(std::env::current_exe().expect("exe"))
        .args([
            "import_fetch::child_default_fetch_with_proxy_env",
            "--exact",
            "--ignored",
        ])
        .env("HTTP_PROXY", &url)
        .env("http_proxy", &url)
        .env("ALL_PROXY", &url)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .expect("child");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(proxy.seen.lines().is_empty());
}

/// A PAC server on exactly `listener`'s port, its file at a fresh path naming `proxy`.
async fn pac_on(listener: std::net::TcpListener, proxy: &MockServer) -> (MockServer, String) {
    let server = MockServer::builder().listener(listener).start().await;
    let port = proxy.address().port();
    let script =
        format!("function FindProxyForURL(url, host) {{ return \"PROXY 127.0.0.1:{port}\"; }}");
    let route = pac_path();
    Mock::given(path(&route))
        .respond_with(ResponseTemplate::new(200).set_body_string(script))
        .mount(&server)
        .await;
    (server, route)
}

/// Binds `port` again once the dropped server that held it has let go.
async fn rebind(port: u16) -> std::net::TcpListener {
    for _ in 0..100 {
        if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            return listener;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("port {port} never came free");
}

// A dropped PAC server's port goes to the next server; at a reused path the cached script would
// answer for the new one, so a fresh path must make the new server's script the one used.
#[tokio::test]
async fn a_pac_server_on_a_reused_port_is_fetched_at_its_fresh_path() {
    let first = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = first.local_addr().expect("addr").port();
    let old_proxy = forward_proxy(ResponseTemplate::new(200).set_body_string("old")).await;
    let (old, old_route) = pac_on(first, &old_proxy).await;
    let old_source = format!("http://127.0.0.1:{port}{old_route}");
    let got = fetch_source(LINK, &through(pac_at(&old_source))).await;
    assert_eq!(got, Ok(b"old".to_vec()));
    drop(old);

    let new_proxy = forward_proxy(ResponseTemplate::new(200).set_body_string("new")).await;
    let (new, new_route) = pac_on(rebind(port).await, &new_proxy).await;
    assert_eq!(new.address().port(), port);
    assert_ne!(new_route, old_route);
    let new_source = format!("http://127.0.0.1:{port}{new_route}");
    let got = fetch_source(LINK, &through(pac_at(&new_source))).await;
    assert_eq!(got, Ok(b"new".to_vec()));
    assert_eq!(new.received_requests().await.expect("recording").len(), 1);
}

// Under `same_origin`: a remote link keeps its address on every hop; a local one stays local.

/// A remote link fetched through the loopback stand-in `proxy`; a hop to 127.0.0.1 bypasses
/// it. Only `api.test` passes the policy.
fn remote_via(proxy: &MockServer) -> SourceFetch {
    through(manual(proxy.address().port(), "127.0.0.1"))
        .host_policy(|host| host == "api.test")
        .admit_configured_proxy()
}

#[tokio::test]
async fn under_same_origin_a_redirect_along_the_path_is_followed() {
    let proxy = forward_proxy(found("/v2/openapi.json")).await;
    Mock::given(path("/v2/openapi.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string("spec"))
        .mount(&proxy)
        .await;
    let got = fetch_source(LINK, &remote_via(&proxy).same_origin()).await;
    assert_eq!(got, Ok(b"spec".to_vec()));
    assert_eq!(
        carried(&proxy).await,
        ["api.test /openapi.json", "api.test /v2/openapi.json"]
    );
}

#[tokio::test]
async fn under_same_origin_a_remote_link_may_not_leave_its_address() {
    let local = serving(
        "/openapi.json",
        ResponseTemplate::new(200).set_body_string("local"),
    )
    .await;
    for to in [
        format!("{}/openapi.json", local.uri()),
        "http://localhost:9/openapi.json".to_owned(),
        "http://api.test:8080/openapi.json".to_owned(),
        "https://api.test:8443/openapi.json".to_owned(),
        "http://other.test/openapi.json".to_owned(),
    ] {
        let proxy = forward_proxy(found(&to)).await;
        let got = fetch_source(LINK, &remote_via(&proxy).same_origin()).await;
        assert_eq!(got, Err(FetchError::OriginChanged { hop: 1 }), "{to}");
        assert_eq!(carried(&proxy).await, ["api.test /openapi.json"], "{to}");
    }
    assert!(
        local
            .received_requests()
            .await
            .expect("recording")
            .is_empty()
    );
    assert_eq!(
        FetchError::OriginChanged { hop: 1 }.to_string(),
        "a redirect left the description's address (request 1 of the redirect chain)"
    );
}

#[tokio::test]
async fn without_same_origin_a_remote_link_may_still_redirect_to_loopback() {
    let local = serving(
        "/openapi.json",
        ResponseTemplate::new(200).set_body_string("local"),
    )
    .await;
    let proxy = forward_proxy(found(&format!("{}/openapi.json", local.uri()))).await;
    let got = fetch_source(LINK, &remote_via(&proxy)).await;
    assert_eq!(got, Ok(b"local".to_vec()));
    assert_eq!(carried(&proxy).await, ["api.test /openapi.json"]);
}

#[tokio::test]
async fn under_same_origin_a_local_link_may_move_among_local_addresses() {
    let second = serving("/spec", ResponseTemplate::new(200).set_body_string("ok")).await;
    let first = MockServer::start().await;
    redirect(&first, "/a", &format!("{}/spec", second.uri())).await;
    let o = opts().host_policy(|_| false).same_origin();
    let got = fetch_source(&format!("{}/a", first.uri()), &o).await;
    assert_eq!(got, Ok(b"ok".to_vec()));
}

#[tokio::test]
async fn under_same_origin_a_local_link_sent_to_a_remote_host_is_refused_by_the_policy() {
    let server = MockServer::start().await;
    redirect(&server, "/a", "http://elsewhere.test/spec").await;
    let o = opts().host_policy(|_| false).same_origin();
    let got = fetch_source(&format!("{}/a", server.uri()), &o).await;
    let refused = FetchError::HostNotAllowed {
        host: "elsewhere.test".into(),
        hop: 1,
    };
    assert_eq!(got, Err(refused));
}
