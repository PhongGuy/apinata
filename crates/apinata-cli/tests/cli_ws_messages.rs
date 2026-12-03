//! `apinata ws` sends: saved messages by default, --message, --no-messages, --text, and a
//! message whose variable does not resolve.

use crate::cli_ws::{collection, ws};
use crate::common::ws_peer::{Peer, Script, Then, peer};

const MESSAGES: &str = "  message:\n    - title: first\n      selected: true\n      message:\n        type: text\n        data: \"one {{who}}\"\n    - title: empty\n      selected: false\n      message:\n        type: json\n        data: \"  \"\n    - title: second\n      selected: false\n      message:\n        type: json\n        data: '{\"n\":2}'\n";

async fn sent(p: &Peer, n: usize) -> Vec<String> {
    p.seen
        .until(|l| l.iter().filter(|l| l.starts_with("recv: ")).count() >= n)
        .await;
    p.seen.with_prefix("recv: ")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_messages_with_content_go_in_file_order_then_text() {
    let p = peer(Script::open(Then::Echo)).await;
    let dir = collection(&p.ws("/ws"), MESSAGES, "");
    let r = ws(
        &dir,
        &["--env-var", "who=me", "--text", "extra", "--idle", "300"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(sent(&p, 3).await, ["one me", "{\"n\":2}", "extra"]);
    assert!(r.stdout.contains("> [first] one me"), "{}", r.stdout);
    assert!(r.stdout.contains("> extra"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn message_picks_by_title_in_the_order_given() {
    let p = peer(Script::open(Then::Echo)).await;
    let dir = collection(&p.ws("/ws"), MESSAGES, "");
    let args = [
        "--env-var",
        "who=me",
        "--message",
        "second",
        "--message",
        "first",
        "--idle",
        "300",
    ];
    let r = ws(&dir, &args).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(sent(&p, 2).await, ["{\"n\":2}", "one me"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_messages_sends_only_text_with_variables_resolved() {
    let p = peer(Script::open(Then::Echo)).await;
    let dir = collection(&p.ws("/ws"), MESSAGES, "");
    let args = [
        "--env-var",
        "who=me",
        "--no-messages",
        "--text",
        "x {{who}}",
        "--text",
        "y",
        "--idle",
        "300",
    ];
    let r = ws(&dir, &args).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(sent(&p, 2).await, ["x me", "y"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flat_message_is_sent_by_default() {
    let p = peer(Script::open(Then::Echo)).await;
    let flat = "  message:\n    type: text\n    data: flat\n";
    let r = ws(&collection(&p.ws("/ws"), flat, ""), &["--idle", "300"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(sent(&p, 1).await, ["flat"]);
    assert!(r.stdout.contains("> flat"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_title_exits_3_before_connecting() {
    let p = peer(Script::open(Then::Echo)).await;
    let r = ws(
        &collection(&p.ws("/ws"), MESSAGES, ""),
        &["--message", "nope"],
    )
    .await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr.contains(
            "no saved message is titled \"nope\"; the titles are: \"first\", \"empty\", \"second\""
        ),
        "{}",
        r.stderr
    );
    assert!(p.seen.lines().is_empty(), "{:?}", p.seen.lines());
    // A flat message has no title, so there is nothing to list.
    let flat = "  message:\n    type: text\n    data: flat\n";
    let r = ws(&collection(&p.ws("/ws"), flat, ""), &["--message", "nope"]).await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr
            .contains("no saved message is titled \"nope\"; this request has no titled messages"),
        "{}",
        r.stderr
    );
    assert!(p.seen.lines().is_empty(), "{:?}", p.seen.lines());
    let r = ws(
        &collection(&p.ws("/ws"), MESSAGES, ""),
        &["--message", "first", "--no-messages"],
    )
    .await;
    assert_eq!(r.code, 3, "{}", r.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unresolved_message_logs_an_error_sends_the_rest_and_exits_2() {
    let p = peer(Script::open(Then::Echo)).await;
    let dir = collection(&p.ws("/ws"), MESSAGES, "");
    let r = ws(&dir, &["--idle", "300"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let error = r
        .stdout
        .lines()
        .find(|l| l.get(13..).is_some_and(|t| t.starts_with("! ")))
        .expect("an error line");
    assert!(error.contains("who"), "{error}");
    assert_eq!(sent(&p, 1).await, ["{\"n\":2}"]);
}
