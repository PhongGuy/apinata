//! `apinata grpc --json`: one object per event with the kind's own fields.

use crate::cli_grpc::{collection, grpc, messages};
use crate::common::grpc_server::grpc_server;
use serde_json::{Value, json};

fn events(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_event_is_one_object_with_its_kind_fields() {
    let s = grpc_server().await;
    let m = messages(&[("hello", "{\"text\": \"hi\"}")]);
    let r = grpc(
        &collection(&s.url(false), "/echo.Echo/Unary", &m, ""),
        &["--json"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let all = events(&r.stdout);
    let kinds: Vec<&str> = all.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["connecting", "sent", "headers", "received", "trailers"]
    );
    for (i, e) in all.iter().enumerate() {
        assert_eq!(e["seq"], i as u64, "{e}");
        let at = e["at"].as_str().unwrap();
        assert!(at.ends_with('Z') && at.len() == 24, "{at}");
        assert!(e["size"].is_u64() && e["truncated"].is_boolean(), "{e}");
    }
    assert_eq!(all[1]["index"], 0);
    let sent: Value = serde_json::from_str(all[1]["data"].as_str().unwrap()).unwrap();
    assert_eq!(sent, json!({"text": "hi"}));
    assert!(
        all[2]["metadata"]
            .as_array()
            .unwrap()
            .contains(&json!({"name": "x-head", "value": "h"})),
        "{}",
        all[2]
    );
    assert_eq!(all[3]["data"], "{\"text\":\"hi\"}");
    assert_eq!(all[4]["status"], 0);
    assert_eq!(all[4]["status_name"], "OK");
    assert_eq!(all[4]["message"], "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_status_carries_its_message_and_trailing_metadata() {
    let s = grpc_server().await;
    let m = messages(&[("bad", "{\"text\": \"fail\"}")]);
    let r = grpc(
        &collection(&s.url(false), "/echo.Echo/Unary", &m, ""),
        &["--json"],
    )
    .await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let all = events(&r.stdout);
    let last = all.last().unwrap();
    assert_eq!(last["kind"], "trailers");
    assert_eq!(last["status"], 5);
    assert_eq!(last["status_name"], "NOT_FOUND");
    assert_eq!(last["message"], "no such thing");
    assert!(
        last["metadata"]
            .as_array()
            .unwrap()
            .contains(&json!({"name": "x-why", "value": "gone"})),
        "{last}"
    );
}
