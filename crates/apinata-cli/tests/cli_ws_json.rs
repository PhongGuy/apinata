//! `apinata ws --json`: one object per event.

use crate::cli_ws::{collection, ws};
use crate::common::ws_peer::{Frame, Script, Then, peer};
use serde_json::Value;

fn objects(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect()
}

fn is_stamp(at: &str) -> bool {
    let b = at.as_bytes();
    b.len() == 24 && b[4] == b'-' && b[10] == b'T' && b[19] == b'.' && b[23] == b'Z'
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_event_is_one_object_with_its_kind_fields() {
    let frames = vec![
        Frame::Text("hi".to_owned()),
        Frame::Binary(vec![1, 2]),
        Frame::Close(1000, "done"),
    ];
    let p = peer(Script::open(Then::Say(frames))).await;
    let r = ws(
        &collection(&p.ws("/ws"), "", ""),
        &["--no-messages", "--json"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let events = objects(&r.stdout);
    let kinds: Vec<&str> = events.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["connecting", "opened", "received", "received", "closed"]
    );
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e["seq"], i as u64);
        assert!(is_stamp(e["at"].as_str().unwrap()), "{e}");
        assert_eq!(e["truncated"], false);
    }
    assert_eq!(events[0]["direction"], "info");
    assert_eq!(events[0]["data"], p.ws("/ws"));
    assert_eq!(events[1]["status"], 101);
    assert_eq!(events[1]["protocol"], Value::Null);
    assert_eq!(events[2]["direction"], "incoming");
    assert_eq!(events[2]["data"], "hi");
    assert_eq!(events[2]["binary"], false);
    assert_eq!(events[3]["binary"], true);
    assert_eq!(events[3]["size"], 2);
    assert_eq!(events[4]["code"], 1000);
    assert_eq!(events[4]["reason"], "done");
    assert_eq!(events[4]["by"], "server");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sent_message_carries_its_title_and_type() {
    let p = peer(Script::open(Then::Echo)).await;
    let under = "  message:\n    - title: first\n      selected: true\n      message:\n        type: json\n        data: '{}'\n";
    let r = ws(
        &collection(&p.ws("/ws"), under, ""),
        &["--json", "--idle", "300"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let events = objects(&r.stdout);
    let sent = events
        .iter()
        .find(|e| e["kind"] == "sent")
        .expect("a sent event");
    assert_eq!(sent["title"], "first");
    assert_eq!(sent["message_type"], "json");
    assert_eq!(sent["data"], "{}");
    assert_eq!(sent["direction"], "outgoing");
    assert_eq!(events.last().unwrap()["by"], "client");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_flat_forms_untitled_message_has_a_null_title() {
    let p = peer(Script::open(Then::Echo)).await;
    let under = "  message:\n    type: text\n    data: hi\n";
    let r = ws(
        &collection(&p.ws("/ws"), under, ""),
        &["--json", "--idle", "300"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let events = objects(&r.stdout);
    let sent = events
        .iter()
        .find(|e| e["kind"] == "sent")
        .expect("a sent event");
    assert_eq!(sent["title"], Value::Null, "{sent}");
}
