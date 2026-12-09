//! `apinata socketio` emit flags, item overrides, and acks that time out or go unanswered.

use crate::cli_socketio::{MESSAGES, lines, sio, sio_collection};
use crate::common::sio_server::{CHAT_TOKEN, sio_server};

/// One saved message that asks for an ack of `nobody`, which the server never answers. Saved
/// emits go before ad hoc ones, so an `--emit bye` follows it.
pub const WAIT: &str = "  message:\n    - title: wait\n      selected: true\n      event: nobody\n      args: '[]'\n      ack: true\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn titles_pick_saved_emits_in_the_order_given_and_no_messages_sends_none() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), MESSAGES);
    let r = sio(
        &dir,
        &["--message", "ask", "--message", "greet", "--idle", "300"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let sent: Vec<String> = lines(&r.stdout, server.port)
        .into_iter()
        .filter(|l| l.starts_with("> "))
        .collect();
    assert_eq!(
        sent,
        [
            "> [ask] \"ack me\" [{\"n\":1}] (ack 0)",
            "> [greet] \"echo\" [\"hi\"]"
        ]
    );
    let r = sio(&dir, &["--no-messages", "--idle", "300"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        !r.stdout
            .lines()
            .any(|l| l.get(13..).is_some_and(|b| b.starts_with("> ")))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_title_is_a_usage_error_listing_the_titles() {
    let server = sio_server().await;
    let r = sio(
        &sio_collection(&server.http(), MESSAGES),
        &["--message", "nope"],
    )
    .await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr
            .contains("no saved message is titled \"nope\"; the titles are: \"greet\", \"ask\""),
        "{}",
        r.stderr
    );
    assert_eq!(r.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ad_hoc_emits_follow_the_saved_ones() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), MESSAGES);
    let args = [
        "--message",
        "greet",
        "--emit-ack",
        "ack me=[2]",
        "--emit",
        "echo=[\"x\"]",
        "--emit",
        "echo",
        "--idle",
        "300",
    ];
    let r = sio(&dir, &args).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    let sent: Vec<&String> = l.iter().filter(|x| x.starts_with("> ")).collect();
    assert_eq!(
        sent,
        [
            "> [greet] \"echo\" [\"hi\"]",
            "> \"echo\" [\"x\"]",
            "> \"echo\" []",
            "> \"ack me\" [2] (ack 0)",
        ]
    );
    assert!(l.contains(&"< ack 0 [2]".to_owned()), "{l:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_ack_within_the_timeout_holds_the_idle_stop() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), "");
    let r = sio(&dir, &["--emit-ack", "late ack=[7]", "--idle", "300"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert!(l.contains(&"< ack 0 [7]".to_owned()), "{l:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ack_that_never_comes_times_out_and_exits_2() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), "");
    let args = [
        "--emit-ack",
        "nobody",
        "--ack-timeout",
        "300",
        "--idle",
        "200",
    ];
    let r = sio(&dir, &args).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert!(
        l.contains(&"! ack 0 timed out: no ack for nobody within 300 ms".to_owned()),
        "{l:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disconnect_or_a_count_stop_with_an_ack_pending_exits_2() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), WAIT);
    let unanswered = "! ack 0 unanswered: no ack for nobody before the session ended";

    let r = sio(&dir, &["--emit", "bye"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    let at = l
        .iter()
        .position(|x| x == unanswered)
        .expect("unanswered row");
    assert_eq!(l[at + 1], "* disconnected io server disconnect", "{l:?}");

    let r = sio(&dir, &["--emit", "echo=[1]", "--count", "1"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert!(l.contains(&unanswered.to_owned()), "{l:?}");
    assert!(
        r.stderr.contains("ended: count (1 received)"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flags_override_the_namespace_and_auth() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), "");
    let auth = format!("{{\"token\": \"{CHAT_TOKEN}\"}}");
    let r = sio(
        &dir,
        &["--namespace", "/chat", "--auth", &auth, "--idle", "300"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert!(l.contains(&"* connected /chat".to_owned()), "{l:?}");
    assert!(l.iter().any(|x| x.starts_with("< \"welcome\"")), "{l:?}");
    assert!(!r.stdout.contains(CHAT_TOKEN), "{}", r.stdout);
    let saved = std::fs::read_to_string(dir.path().join("s.yml")).expect("item");
    assert!(
        !saved.contains("chat"),
        "the item file is untouched: {saved}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn args_that_are_not_an_array_send_nothing_and_exit_2() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), "");
    let r = sio(&dir, &["--emit", "echo={\"a\":1}", "--idle", "300"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert!(!l.iter().any(|x| x.starts_with("> ")), "{l:?}");
    assert!(l.iter().any(|x| x.starts_with("! ")), "{l:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_namespace_without_a_leading_slash_or_with_a_comma_is_a_usage_error() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), "");
    for ns in ["chat", "/a,b"] {
        let r = sio(&dir, &["--namespace", ns]).await;
        assert_eq!(r.code, 3, "{ns}: {}", r.stderr);
        assert_eq!(r.stdout, "", "{ns}");
        assert!(
            r.stderr
                .contains("a namespace starts with / and has no comma"),
            "{ns}: {}",
            r.stderr
        );
    }
}
