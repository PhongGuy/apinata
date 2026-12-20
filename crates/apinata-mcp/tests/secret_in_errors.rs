//! A send that cannot connect never tells the agent a secret its URL carried, wherever the URL
//! held it and however the URL builder encoded it.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::{Value, json};

// Distinct alphanumeric markers around every character a URL component encodes differently.
const SECRET: &str = "Zq9k Wx7&Mv3/Pp5+Rr8%Tt2\u{e9}Gg4=Hh6";
const DEV: &str =
    "name: dev\nvariables:\n  - name: tok\n    secret: true\n  - name: ui\n    secret: true\n";
// The same markers without `/`, so the secret can sit in userinfo and the URL still parses.
const USERINFO: &str = "Zq9k Wx7&Mv3+Rr8%Tt2\u{e9}Gg4=Hh6";

// The alphanumeric runs of the secret, the pieces that must never show.
fn markers() -> Vec<String> {
    (SECRET.split(|c: char| !c.is_ascii_alphanumeric()))
        .filter(|m| m.len() >= 3)
        .map(str::to_ascii_lowercase)
        .collect()
}

// A 127.0.0.1 port nothing listens on: bound to learn a free port, then released.
fn dead_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr").port()
}

fn request(name: &str, seq: u32, url: &str, under_http: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: POST\n  url: \"{url}\"\n{under_http}"
    )
}

// Every string leaf of `value`, keys included.
fn strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => items.iter().for_each(|i| strings(i, out)),
        Value::Object(map) => {
            for (k, v) in map {
                out.push(k.clone());
                strings(v, out);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn a_failed_send_tells_the_agent_no_piece_of_a_secret() {
    let base = format!("http://127.0.0.1:{}", dead_port());
    let key_name =
        "  auth:\n    type: apikey\n    key: \"{{tok}}\"\n    value: v\n    placement: query\n";
    let key_both = "  auth:\n    type: apikey\n    key: \"{{tok}}\"\n    value: \"{{tok}}\"\n    placement: query\n";
    let param = "  params:\n    - name: \"{{tok}}\"\n      value: \"{{tok}}\"\n      type: query\n";
    let form = "  body:\n    type: form-urlencoded\n    data:\n      - name: \"{{tok}}\"\n        value: \"{{tok}}\"\n";
    let userinfo = base.replacen("http://", "http://{{ui}}:{{ui}}@", 1);
    let ws = format!(
        "info:\n  name: w\n  type: websocket\n  seq: 9\nwebsocket:\n  url: \"{}/x?{{{{tok}}}}={{{{tok}}}}\"\n",
        base.replacen("http", "ws", 1)
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        (
            "api/a.yml",
            &request("a", 1, &format!("{base}/x"), key_name),
        ),
        (
            "api/b.yml",
            &request("b", 2, &format!("{base}/x"), key_both),
        ),
        ("api/c.yml", &request("c", 3, &format!("{base}/x"), param)),
        (
            "api/d.yml",
            &request("d", 4, &format!("{base}/x?{{{{tok}}}}={{{{tok}}}}"), ""),
        ),
        (
            "api/e.yml",
            &request("e", 5, &format!("{base}/{{{{tok}}}}/x"), ""),
        ),
        ("api/f.yml", &request("f", 6, &format!("{userinfo}/x"), "")),
        ("api/g.yml", &request("g", 7, &format!("{base}/x"), form)),
        ("w.yml", &ws),
    ])
    .await;
    server.set_secret("dev", "tok", SECRET);
    server.set_secret("dev", "ui", USERINFO);
    let mut calls: Vec<(&str, Value)> = ["a", "b", "c", "d", "e", "f", "g"]
        .iter()
        .map(|name| {
            let path = format!("api/{name}.yml");
            ("send_request", json!({"path": path, "environment": "dev"}))
        })
        .collect();
    calls.push(("run_folder", json!({"path": "api", "environment": "dev"})));
    calls.push((
        "ws_exchange",
        json!({"path": "w.yml", "environment": "dev"}),
    ));
    let mut found = Vec::new();
    for (tool, args) in calls {
        let result = server.call(tool, args.clone()).await;
        let serialised = serde_json::to_value(&result).expect("serialises");
        let mut leaves = vec![serialised.to_string()];
        strings(&serialised, &mut leaves);
        let shown = leaves.join("\n");
        assert!(shown.contains("127.0.0.1"), "{tool} {args}: {shown}");
        let plain = shown.to_ascii_lowercase();
        let decoded = percent_encoding::percent_decode_str(&shown)
            .decode_utf8_lossy()
            .to_ascii_lowercase();
        for marker in markers() {
            if plain.contains(&marker) || decoded.contains(&marker) {
                found.push(format!("{tool} {args}: {marker:?} shows in:\n{shown}"));
                break;
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

// The parser rewrites each of these secrets, so the URL told holds none of them as written.
#[tokio::test]
async fn a_failed_send_tells_the_agent_no_secret_that_the_url_parser_rewrote() {
    let port = dead_port();
    let path = format!("http://127.0.0.1:{port}/{{{{tok}}}}/x");
    let cases = [
        ("tab", path.as_str(), "Zq9k\tWx7Mv\nPp5Rr", "Zq9k"),
        ("backslash", &path, "Zq9k\\Wx7Mv", "Zq9k"),
        ("dots", &path, "Zq9k/../Pp5RrHh", "Pp5R"),
    ];
    let mut found = Vec::new();
    for (case, url, secret, mark) in cases {
        let server = TestServer::start(&[
            ("opencollection.yml", ROOT),
            ("environments/dev.yml", DEV),
            ("api/a.yml", &request("a", 1, url, "")),
        ])
        .await;
        server.set_secret("dev", "tok", secret);
        for (tool, args) in [
            (
                "send_request",
                json!({"path": "api/a.yml", "environment": "dev"}),
            ),
            ("run_folder", json!({"path": "api", "environment": "dev"})),
        ] {
            let result = server.call(tool, args).await;
            let shown = serde_json::to_value(&result)
                .expect("serialises")
                .to_string();
            assert!(
                shown.contains("Connection refused"),
                "{case} {tool}: {shown}"
            );
            if shown.contains(mark) {
                found.push(format!("{case} {tool}: {mark:?} shows in:\n{shown}"));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

// What parsing left of the secret is no secret of its own, so the answer keeps its words.
#[tokio::test]
async fn a_rewritten_secret_masks_nothing_in_the_answer() {
    let api = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_raw("{\"data\": 1}", "application/json"),
        )
        .mount(&api)
        .await;
    let url = format!("{}/{{{{tok}}}}/metadata", api.uri());
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("api/a.yml", &request("a", 1, &url, "")),
    ])
    .await;
    server.set_secret("dev", "tok", "Zq9kWx/../data");
    let args = json!({"path": "api/a.yml", "environment": "dev"});
    let result = server.call("send_request", args).await;
    let shown = serde_json::to_value(&result)
        .expect("serialises")
        .to_string();
    assert!(shown.contains("data\\\": 1"), "{shown}");
}
