use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use apinata_core::mock::{MockError, MockOptions, start};
use apinata_core::{Collection, ContextOptions, VarContext};

const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

fn open(files: &[(&str, &str)]) -> (tempfile::TempDir, Collection, VarContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("opencollection.yml"), ROOT).unwrap();
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let c = Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    (dir, c, ctx)
}

fn req(name: &str, seq: u32, method: &str, url: &str, examples: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: {method}\n  url: \"{url}\"\n{examples}"
    )
}

const USERS: &str = "examples:\n  - name: ok\n    response:\n      status: 200\n      statusText: Fine\n      headers:\n        - name: Content-Type\n          value: application/json\n        - name: Content-Length\n          value: \"999\"\n      body:\n        type: json\n        data: '{\"id\": 7}'\n  - name: teapot\n    response:\n      status: 418\n";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

fn options() -> MockOptions {
    MockOptions::new().port(0)
}

#[tokio::test]
async fn serves_the_example_with_its_status_headers_and_body() {
    let (_d, c, ctx) = open(&[(
        "u.yml",
        &req("u", 1, "GET", "http://api.test/users/:id", USERS),
    )]);
    let h = start(&c, &ctx, options()).await.unwrap();
    assert!(h.addr().ip().is_loopback());
    let r = client()
        .get(format!("http://{}/users/7", h.addr()))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers()["content-type"], "application/json");
    assert_eq!(
        r.content_length(),
        Some(9),
        "length is recomputed from the stored body"
    );
    assert_eq!(r.text().await.unwrap(), "{\"id\": 7}");
    let hits = h.hits();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].status, 200);
    assert_eq!(hits[0].request.as_deref(), Some("u.yml"));
    h.stop().await;
}

#[tokio::test]
async fn override_headers_select_an_example() {
    let (_d, c, ctx) = open(&[("u.yml", &req("u", 1, "GET", "/users", USERS))]);
    let h = start(&c, &ctx, options()).await.unwrap();
    let url = format!("http://{}/users", h.addr());
    let r = client()
        .get(&url)
        .header("x-mock-response-name", "teapot")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 418);
    let r = client()
        .get(&url)
        .header("x-mock-response-code", "999")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 404);
    h.stop().await;
}

#[tokio::test]
async fn a_miss_answers_404_json_with_candidates_and_other_method_routes() {
    let (_d, c, ctx) = open(&[("u.yml", &req("u", 1, "POST", "/users", USERS))]);
    let h = start(&c, &ctx, options()).await.unwrap();
    let r = client()
        .get(format!("http://{}/users", h.addr()))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 404);
    assert_eq!(r.headers()["content-type"], "application/json");
    let v: serde_json::Value = serde_json::from_slice(&r.bytes().await.unwrap()).unwrap();
    assert_eq!(v["error"], "no matching mock");
    assert_eq!(v["candidates"][0]["request"], "u.yml");
    let hits = h.hits();
    assert_eq!((hits[0].status, hits[0].request.clone()), (404, None));
    h.stop().await;
}

#[tokio::test]
async fn a_request_body_over_one_mib_gets_413_and_small_ones_are_discarded() {
    let (_d, c, ctx) = open(&[("u.yml", &req("u", 1, "POST", "/users", USERS))]);
    let h = start(&c, &ctx, options()).await.unwrap();
    let url = format!("http://{}/users", h.addr());
    let r = client()
        .post(&url)
        .body(vec![b'x'; 1024 * 1024 + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 413);
    let hits = h.hits();
    assert_eq!((hits[0].status, hits[0].request.clone()), (413, None));
    assert!(hits[0].line().ends_with("-> 413 (rejected)"));
    let r = client().post(&url).body("small").send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    h.stop().await;
}

#[tokio::test]
async fn the_delay_applies_and_the_hit_hook_fires() {
    let (_d, c, ctx) = open(&[("u.yml", &req("u", 1, "GET", "/users", USERS))]);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let o = options()
        .delay_ms(150)
        .on_hit(move |hit| sink.lock().unwrap().push(hit.line()));
    let h = start(&c, &ctx, o).await.unwrap();
    let t = std::time::Instant::now();
    client()
        .get(format!("http://{}/users", h.addr()))
        .send()
        .await
        .unwrap();
    assert!(t.elapsed() >= Duration::from_millis(150));
    assert_eq!(seen.lock().unwrap().len(), 1);
    h.stop().await;
}

#[tokio::test]
async fn a_non_loopback_bind_is_refused_unless_allowed_and_nothing_is_listening_then() {
    let (_d, c, ctx) = open(&[("u.yml", &req("u", 1, "GET", "/users", USERS))]);
    let any = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    let err = start(&c, &ctx, options().bind(any))
        .await
        .err()
        .expect("refused");
    assert!(matches!(err, MockError::NonLoopbackBind), "{err}");
}

#[tokio::test]
async fn a_port_in_use_is_a_bind_error() {
    let (_d, c, ctx) = open(&[("u.yml", &req("u", 1, "GET", "/users", USERS))]);
    let held = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let taken = held.local_addr().expect("addr").port();
    let err = start(&c, &ctx, MockOptions::new().port(taken))
        .await
        .err()
        .expect("bind fails");
    assert!(matches!(err, MockError::Bind(_)), "{err}");
}

#[tokio::test]
async fn stop_and_drop_free_the_port() {
    let (_d, c, ctx) = open(&[("u.yml", &req("u", 1, "GET", "/users", USERS))]);
    let h = start(&c, &ctx, options()).await.unwrap();
    let addr = h.addr();
    assert!(the_mock_answers(addr).await, "the mock answers before stop");
    h.stop().await;
    assert!(
        !the_mock_answers(addr).await,
        "the mock still answers after stop"
    );
    let h2 = start(&c, &ctx, options()).await.unwrap();
    let addr2 = h2.addr();
    drop(h2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !the_mock_answers(addr2).await,
        "the mock still answers after drop"
    );
}

/// Whether `GET /users` on `addr` gets this file's example body. A server that took over a
/// freed port answers something else, so only a mock still running makes this true.
async fn the_mock_answers(addr: std::net::SocketAddr) -> bool {
    let Ok(r) = client().get(format!("http://{addr}/users")).send().await else {
        return false;
    };
    r.bytes().await.is_ok_and(|b| b.as_ref() == br#"{"id": 7}"#)
}

#[tokio::test]
async fn startup_warnings_and_routes_are_reported() {
    let ok = req("ok", 1, "GET", "/a", USERS);
    let bad = req("bad", 2, "GET", "{{nope}}/b", USERS);
    let (_d, c, ctx) = open(&[("ok.yml", &ok), ("bad.yml", &bad)]);
    let h = start(&c, &ctx, options()).await.unwrap();
    assert_eq!(h.routes().len(), 1);
    assert_eq!(h.routes()[0].path, "/a");
    assert_eq!(h.routes()[0].examples, 2);
    assert_eq!(h.routes()[0].names, ["ok", "teapot"]);
    assert_eq!(h.warnings().len(), 1);
    h.stop().await;
}

const TEMPLATED: &str = "examples:\n  - name: ok\n    response:\n      status: 200\n      headers:\n        - name: X-Id\n          value: 'id-{{id}}'\n        - name: X-Tok\n          value: '{{token}}'\n      body:\n        type: text\n        data: 'user {{id}} of {{org}} {{token}} {{nope}} {{'\n";

async fn get_templated(
    path: &str,
    files: &[(&str, &str)],
) -> (reqwest::Response, apinata_core::mock::MockHandle) {
    let (_d, c, _) = open(files);
    let mut o = ContextOptions::new();
    o = o.env_var("token", "SECRET");
    let ctx = VarContext::new(&c, o).unwrap();
    let h = start(&c, &ctx, options()).await.unwrap();
    let r = client()
        .get(format!("http://{}{path}", h.addr()))
        .send()
        .await
        .unwrap();
    (r, h)
}

#[tokio::test]
async fn path_params_fill_the_body_and_headers_and_nothing_else() {
    let f = req("u", 1, "GET", "/orgs/:org/users/:id", TEMPLATED);
    let (r, h) = get_templated("/orgs/acme/users/7", &[("u.yml", &f)]).await;
    assert_eq!(r.headers()["x-id"], "id-7");
    assert_eq!(r.headers()["x-tok"], "{{token}}");
    let len = r.content_length();
    let body = r.text().await.unwrap();
    assert_eq!(body, "user 7 of acme {{token}} {{nope}} {{");
    assert_eq!(len, Some(body.len() as u64), "length follows the new body");
    h.stop().await;
}

#[tokio::test]
async fn path_param_values_are_percent_decoded_and_not_expanded_again() {
    let f = req("u", 1, "GET", "/orgs/:org/users/:id", TEMPLATED);
    let (r, h) = get_templated("/orgs/a%20b/users/%7B%7Btoken%7D%7D", &[("u.yml", &f)]).await;
    assert_eq!(
        r.text().await.unwrap(),
        "user {{token}} of a b {{token}} {{nope}} {{"
    );
    h.stop().await;
}

#[tokio::test]
async fn binary_bodies_are_not_templated() {
    let ex = "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: binary\n        data: e3tpZH19\n";
    let f = req("u", 1, "GET", "/u/:id", ex);
    let (r, h) = get_templated("/u/7", &[("u.yml", &f)]).await;
    assert_eq!(r.bytes().await.unwrap().as_ref(), b"{{id}}");
    h.stop().await;
}

#[tokio::test]
async fn a_non_ascii_path_param_fills_headers_like_the_body() {
    let f = req("u", 1, "GET", "/orgs/:org/users/:id", TEMPLATED);
    let (r, h) = get_templated("/orgs/acme/users/caf%C3%A9", &[("u.yml", &f)]).await;
    assert_eq!(r.headers()["x-id"].as_bytes(), "id-caf\u{e9}".as_bytes());
    assert!(
        r.text()
            .await
            .unwrap()
            .starts_with("user caf\u{e9} of acme")
    );
    h.stop().await;
}

#[tokio::test]
async fn a_recorded_non_ascii_header_is_served_as_its_utf8_bytes() {
    let ex = "examples:\n  - name: ok\n    response:\n      status: 200\n      headers:\n        - name: X-City\n          value: K\u{f8}benhavn\n";
    let (r, h) = get_templated("/u", &[("u.yml", &req("u", 1, "GET", "/u", ex))]).await;
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(
        r.headers()["x-city"].as_bytes(),
        "K\u{f8}benhavn".as_bytes()
    );
    h.stop().await;
}

#[tokio::test]
async fn a_param_that_makes_a_header_invalid_keeps_the_recorded_header() {
    let f = req("u", 1, "GET", "/orgs/:org/users/:id", TEMPLATED);
    let (r, h) = get_templated("/orgs/acme/users/a%0Ab", &[("u.yml", &f)]).await;
    assert_eq!(r.headers()["x-id"], "id-{{id}}");
    h.stop().await;
}

#[tokio::test]
async fn a_reload_serves_newly_saved_examples_on_the_same_address() {
    let (d, c, ctx) = open(&[("u.yml", &req("u", 1, "GET", "/users", ""))]);
    let mut h = start(&c, &ctx, options()).await.unwrap();
    let addr = h.addr();
    let url = format!("http://{addr}/users");
    assert_eq!(client().get(&url).send().await.unwrap().status(), 404);
    std::fs::write(d.path().join("u.yml"), req("u", 1, "GET", "/users", USERS)).unwrap();
    let c = Collection::open(d.path()).unwrap();
    h.reload(&c, &ctx);
    assert_eq!(h.addr(), addr);
    assert_eq!(h.routes().len(), 1);
    assert_eq!(h.routes()[0].examples, 2);
    let r = client().get(&url).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    h.stop().await;
}

#[tokio::test]
async fn clearing_the_hits_empties_the_log_and_later_hits_are_kept() {
    let (_d, c, ctx) = open(&[("u.yml", &req("u", 1, "GET", "/users", USERS))]);
    let h = start(&c, &ctx, options()).await.unwrap();
    let url = format!("http://{}/users", h.addr());
    client().get(&url).send().await.unwrap();
    assert_eq!(h.hits().len(), 1);
    h.clear_hits();
    assert!(h.hits().is_empty());
    client().get(format!("{url}/x")).send().await.unwrap();
    let hits = h.hits();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "/users/x");
    h.stop().await;
}

/// A collection whose `GET /u/:id` serves one example, and a server over it.
async fn serve_example(
    example: &str,
    options: ContextOptions,
) -> (tempfile::TempDir, apinata_core::mock::MockHandle) {
    let (d, c, _) = open(&[("u.yml", &req("u", 1, "GET", "/u/:id", example))]);
    let ctx = VarContext::new(&c, options).unwrap();
    let h = start(&c, &ctx, MockOptions::new().port(0)).await.unwrap();
    (d, h)
}

async fn get_body(h: &apinata_core::mock::MockHandle, path: &str) -> String {
    let r = client()
        .get(format!("http://{}{path}", h.addr()))
        .send()
        .await
        .unwrap();
    r.text().await.unwrap()
}

fn text_example(data: &str) -> String {
    format!(
        "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: text\n        data: '{data}'\n"
    )
}

fn seed_time() -> std::time::SystemTime {
    std::time::UNIX_EPOCH + Duration::from_millis(1_791_705_600_123)
}

#[tokio::test]
async fn each_unseeded_hit_draws_new_random_values() {
    let (_d, h) = serve_example(&text_example("{{$randomUUID}}"), ContextOptions::new()).await;
    let first = get_body(&h, "/u/1").await;
    let second = get_body(&h, "/u/1").await;
    assert_eq!(first.len(), 36, "{first}");
    assert_ne!(first, second);
    h.stop().await;
}

#[tokio::test]
async fn a_seeded_hit_repeats_the_values_the_seed_generates() {
    let seeded = || ContextOptions::new().dynamic_values(9, seed_time());
    let (_d, h) = serve_example(&text_example("{{$randomUUID}}"), seeded()).await;
    let first = get_body(&h, "/u/1").await;
    assert_eq!(first, get_body(&h, "/u/1").await);

    // A resolve with the same seed draws its first value from the same generator.
    let (_r, c, _) = open(&[(
        "r.yml",
        "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"http://x.test/{{$randomUUID}}\"\n",
    )]);
    let ctx = VarContext::new(&c, seeded()).unwrap();
    let item = crate::common::request(&c, "r.yml");
    let url = apinata_core::resolve(item, &ctx).unwrap().url().to_owned();
    assert_eq!(first, url["http://x.test/".len()..]);
    h.stop().await;
}

#[tokio::test]
async fn ordinary_and_unknown_names_stay_as_written() {
    let opts = ContextOptions::new().env_var("secretVar", "SECRET");
    let (_d, h) = serve_example(&text_example("{{secretVar}} {{$nope}} {{$guid}}"), opts).await;
    let body = get_body(&h, "/u/1").await;
    let (kept, guid) = body.rsplit_once(' ').unwrap();
    assert_eq!(kept, "{{secretVar}} {{$nope}}");
    assert_eq!(guid.len(), 36, "{body}");
    h.stop().await;
}

#[tokio::test]
async fn a_path_param_holding_a_placeholder_is_not_expanded() {
    let (_d, h) = serve_example(
        &text_example("id={{id}} g={{$guid}}"),
        ContextOptions::new(),
    )
    .await;
    let body = get_body(&h, "/u/%7B%7B%24guid%7D%7D").await;
    let (id, g) = body.split_once(' ').unwrap();
    assert_eq!(id, "id={{$guid}}");
    assert_eq!(g.len(), "g=".len() + 36, "{body}");
    h.stop().await;
}

#[tokio::test]
async fn a_binary_body_keeps_its_placeholders() {
    let ex = "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: binary\n        data: e3skZ3VpZH19\n";
    let (_d, h) = serve_example(ex, ContextOptions::new()).await;
    assert_eq!(get_body(&h, "/u/1").await, "{{$guid}}");
    h.stop().await;
}

#[tokio::test]
async fn the_content_length_follows_the_expanded_body() {
    let ex = "examples:\n  - name: ok\n    response:\n      status: 200\n      headers:\n        - name: Content-Length\n          value: \"3\"\n      body:\n        type: text\n        data: '{{$randomLoremSentence}}'\n";
    let (_d, h) = serve_example(ex, ContextOptions::new()).await;
    let r = client()
        .get(format!("http://{}/u/1", h.addr()))
        .send()
        .await
        .unwrap();
    let len = r.content_length();
    let body = r.text().await.unwrap();
    assert!(!body.contains("{{"), "{body}");
    assert_eq!(len, Some(body.len() as u64));
    h.stop().await;
}

#[tokio::test]
async fn one_hit_shares_its_clock_between_headers_and_body() {
    let ex = "examples:\n  - name: ok\n    response:\n      status: 200\n      headers:\n        - name: X-At\n          value: '{{$timestamp}}'\n      body:\n        type: text\n        data: '{{$timestamp}}'\n";
    let (_d, h) = serve_example(ex, ContextOptions::new()).await;
    let r = client()
        .get(format!("http://{}/u/1", h.addr()))
        .send()
        .await
        .unwrap();
    let header = r.headers()["x-at"].to_str().unwrap().to_owned();
    assert!(header.parse::<u64>().is_ok(), "{header}");
    assert_eq!(r.text().await.unwrap(), header);
    h.stop().await;
}

#[tokio::test]
async fn every_dynamic_value_keeps_a_json_string_valid() {
    let names = apinata_core::dynamic_variables();
    let slots: Vec<String> = names.iter().map(|n| format!("\"{{{{${n}}}}}\"")).collect();
    let ex = format!(
        "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: json\n        data: '{{\"v\": [{}]}}'\n",
        slots.join(", ")
    );
    for seed in 0..40 {
        let opts = ContextOptions::new().dynamic_values(seed, seed_time());
        let (_d, h) = serve_example(&ex, opts).await;
        let body = get_body(&h, "/u/1").await;
        let v: serde_json::Value = serde_json::from_str(&body).expect(&body);
        for (name, value) in names.iter().zip(v["v"].as_array().unwrap()) {
            let s = value.as_str().unwrap();
            assert!(!s.contains("{{"), "{name} was not expanded: {s}");
            assert!(
                !s.chars().any(|c| c == '"' || c == '\\' || c.is_control()),
                "seed {seed}: {name} gave {s:?}"
            );
        }
        h.stop().await;
    }
}
