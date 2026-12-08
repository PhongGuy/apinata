//! `apinata grpc` client and bidi streams: every chosen message, in order, then half-close;
//! a message that does not fit stops the call; a server's early status is kept; secrets never
//! reach stdout.

use crate::cli_grpc::{collection, grpc, grpc_with, messages};
use crate::cli_grpc_calls::lines;
use crate::common::grpc_server::grpc_server;

const THREE: [(&str, &str); 4] = [
    ("a", "{\"text\": \"a\"}"),
    ("blank", " "),
    ("b", "{\"text\": \"b\"}"),
    ("c", "{\"text\": \"c\"}"),
];

fn sent(stdout: &str) -> Vec<String> {
    lines(stdout)
        .into_iter()
        .filter(|x| x.starts_with("> "))
        .collect()
}

fn got(stdout: &str) -> Vec<String> {
    lines(stdout)
        .into_iter()
        .filter(|x| x.starts_with("< "))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_stream_sends_every_filled_message_then_half_closes() {
    let s = grpc_server().await;
    let dir = collection(
        &s.url(false),
        "/echo.Echo/ClientStream",
        &messages(&THREE),
        "",
    );
    let r = grpc(&dir, &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(sent(&r.stdout).len(), 3, "{}", r.stdout);
    assert_eq!(got(&r.stdout), ["< {\"text\":\"a,b,c\"}"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bidi_sends_titles_in_the_order_given_then_data() {
    let s = grpc_server().await;
    let dir = collection(&s.url(false), "/echo.Echo/Bidi", &messages(&THREE), "");
    let r = grpc(
        &dir,
        &[
            "--message",
            "c",
            "--message",
            "a",
            "--data",
            "{\"text\": \"z\"}",
        ],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(
        got(&r.stdout),
        [
            "< {\"text\":\"c\"}",
            "< {\"text\":\"a\"}",
            "< {\"text\":\"z\"}"
        ]
    );
    assert!(r.stderr.contains("ended: OK (3 received)"), "{}", r.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_that_does_not_fit_the_type_stops_the_call_with_exit_2() {
    let s = grpc_server().await;
    let m = messages(&[("bad", "{\"nope\": 1}"), ("good", "{\"text\": \"g\"}")]);
    let r = grpc(
        &collection(&s.url(false), "/echo.Echo/ClientStream", &m, ""),
        &[],
    )
    .await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let l = lines(&r.stdout);
    assert!(
        l.iter()
            .any(|x| x.starts_with("! message `bad` does not fit echo.EchoRequest")),
        "{l:?}"
    );
    assert!(sent(&r.stdout).is_empty(), "{l:?}");
    assert!(got(&r.stdout).is_empty(), "{l:?}");
    // The call ended because a message failed, not because the server chose a status.
    assert!(
        r.stderr.trim_end().ends_with("ended: error (0 received)"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_ends_the_stream_early_keeps_its_status_on_the_ended_line() {
    let s = grpc_server().await;
    // Far more than the server's flow-control window and the send queue hold, so the sends
    // still pending when the server answers fail because the call has ended.
    let big = format!("{{\"text\": \"{}\"}}", "x".repeat(200_000));
    let mut list = vec![("deny", "{\"text\": \"deny\"}")];
    list.extend(std::iter::repeat_n(("big", big.as_str()), 24));
    let dir = collection(
        &s.url(false),
        "/echo.Echo/ClientStream",
        &messages(&list),
        "",
    );
    let r = grpc(&dir, &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let l = lines(&r.stdout);
    assert!(!l.iter().any(|x| x.starts_with("! ")), "{}", r.stderr);
    assert!(
        r.stderr
            .trim_end()
            .ends_with("ended: PERMISSION_DENIED (0 received)"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_from_the_process_environment_never_reaches_stdout() {
    let s = grpc_server().await;
    let m = messages(&[("one", "{\"text\": \"{{GRPC_TOKEN}}\"}")]);
    let dir = collection(&s.url(false), "/echo.Echo/Bidi", &m, "");
    let r = grpc_with(
        &dir,
        &["--env-var", "GRPC_TOKEN"],
        &[("GRPC_TOKEN", "s3cr3t-value")],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!r.stdout.contains("s3cr3t-value"), "{}", r.stdout);
    assert!(!r.stderr.contains("s3cr3t-value"), "{}", r.stderr);
    assert!(r.stdout.contains("[redacted]"), "{}", r.stdout);
}
