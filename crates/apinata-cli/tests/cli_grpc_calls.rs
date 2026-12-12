//! `apinata grpc` unary and server-streaming calls: the transcript, statuses and exit codes,
//! message choice and failures before the call.

use crate::cli_grpc::{collection, grpc, messages};
use crate::common::grpc_server::grpc_server;

/// stdout's lines without their `HH:MM:SS.mmm ` stamp.
pub fn lines(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(|line| {
            let b = line.as_bytes();
            assert!(
                b.len() > 13 && b[2] == b':' && b[5] == b':' && b[8] == b'.',
                "{line}"
            );
            line[13..].to_owned()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_unary_call_prints_the_exchange_and_exits_0() {
    let s = grpc_server().await;
    let m = messages(&[("hello", "{\"text\": \"hi\"}")]);
    let r = grpc(&collection(&s.url(false), "/echo.Echo/Unary", &m, ""), &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let l = lines(&r.stdout);
    assert_eq!(
        l[0],
        format!("* connecting grpc://127.0.0.1:{} /echo.Echo/Unary", s.port)
    );
    assert!(l.contains(&"> {\"text\": \"hi\"}".to_owned()), "{l:?}");
    assert!(
        l.iter()
            .any(|x| x.starts_with("* headers") && x.contains("x-head: h")),
        "{l:?}"
    );
    assert!(l.contains(&"< {\"text\":\"hi\"}".to_owned()), "{l:?}");
    assert_eq!(l.last().unwrap(), "* status OK");
    assert!(
        r.stderr.trim_end().ends_with("ended: OK (1 received)"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_status_exits_2_with_its_message_and_trailers() {
    let s = grpc_server().await;
    let m = messages(&[("bad", "{\"text\": \"fail\"}")]);
    let r = grpc(&collection(&s.url(false), "/echo.Echo/Unary", &m, ""), &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let l = lines(&r.stdout);
    let last = l.last().unwrap();
    assert!(
        last.starts_with("* status NOT_FOUND: no such thing ["),
        "{last}"
    );
    assert!(last.contains("x-why: gone"), "{last}");
    assert!(!l.iter().any(|x| x.starts_with("< ")), "{l:?}");
    assert!(
        r.stderr.contains("ended: NOT_FOUND (0 received)"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_stream_prints_each_reply_and_an_abort_exits_2() {
    let s = grpc_server().await;
    let m = messages(&[("three", "{\"text\": \"n\", \"count\": 3}")]);
    let r = grpc(
        &collection(&s.url(false), "/echo.Echo/ServerStream", &m, ""),
        &[],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let got: Vec<String> = lines(&r.stdout)
        .into_iter()
        .filter(|x| x.starts_with("< "))
        .collect();
    assert_eq!(
        got,
        [
            "< {\"text\":\"n0\"}",
            "< {\"text\":\"n1\"}",
            "< {\"text\":\"n2\"}"
        ]
    );
    assert!(r.stderr.contains("ended: OK (3 received)"), "{}", r.stderr);

    let m = messages(&[("abort", "{\"text\": \"abort\"}")]);
    let r = grpc(
        &collection(&s.url(false), "/echo.Echo/ServerStream", &m, ""),
        &[],
    )
    .await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert_eq!(
        lines(&r.stdout).last().unwrap(),
        "* status ABORTED: stopped"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_replaces_the_saved_message_and_expands_variables() {
    let s = grpc_server().await;
    let m = messages(&[("saved", "{\"text\": \"saved\"}")]);
    let dir = collection(&s.url(false), "/echo.Echo/Unary", &m, "");
    let r = grpc(
        &dir,
        &[
            "--env-var",
            "who=typed",
            "--data",
            "{\"text\": \"{{who}}\"}",
        ],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let l = lines(&r.stdout);
    assert!(l.contains(&"< {\"text\":\"typed\"}".to_owned()), "{l:?}");
    assert!(!r.stdout.contains("saved"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blank_first_message_is_skipped_for_the_next_filled_one() {
    let s = grpc_server().await;
    let m = messages(&[("blank", "  "), ("filled", "{\"text\": \"second\"}")]);
    let r = grpc(&collection(&s.url(false), "/echo.Echo/Unary", &m, ""), &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let sent: Vec<String> = lines(&r.stdout)
        .into_iter()
        .filter(|x| x.starts_with("> "))
        .collect();
    assert_eq!(sent, ["> {\"text\": \"second\"}"]);
    assert!(lines(&r.stdout).contains(&"< {\"text\":\"second\"}".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn message_choice_errors_exit_3_and_call_nothing() {
    let s = grpc_server().await;
    let m = messages(&[("one", "{\"text\": \"a\"}"), ("two", "{\"text\": \"b\"}")]);
    let dir = collection(&s.url(false), "/echo.Echo/Unary", &m, "");

    let r = grpc(&dir, &["--message", "nope"]).await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr
            .contains("no saved message is titled \"nope\"; the titles are: \"one\", \"two\""),
        "{}",
        r.stderr
    );

    let r = grpc(&dir, &["--message", "one", "--message", "two"]).await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr
            .contains("/echo.Echo/Unary is a unary method and takes one message; 2 were chosen"),
        "{}",
        r.stderr
    );

    let bare = collection(&s.url(false), "/echo.Echo/Unary", "", "");
    let r = grpc(&bare, &[]).await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr.contains("this request has no messages to send (blank saved messages are skipped); pass --data JSON"),
        "{}",
        r.stderr
    );
    assert_eq!(s.seen.all().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undefined_variable_in_the_url_exits_2_and_connects_nowhere() {
    let s = grpc_server().await;
    let url = format!("grpc://127.0.0.1:{}/{{{{nope}}}}", s.port);
    let m = messages(&[("one", "{}")]);
    let r = grpc(&collection(&url, "/echo.Echo/Unary", &m, ""), &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("nope"), "{}", r.stderr);
    assert_eq!(s.seen.all().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_method_exits_2_naming_it() {
    let s = grpc_server().await;
    let m = messages(&[("one", "{}")]);
    let r = grpc(
        &collection(&s.url(false), "/echo.Echo/Missing", &m, ""),
        &[],
    )
    .await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("/echo.Echo/Missing"), "{}", r.stderr);
}

/// The note a single gRPC call prints when the item has scripts or assertions.
const NOTE: &str = "note: scripts and assertions run in `apinata run`, not on a single gRPC call";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scripts_or_assertions_print_a_note_and_the_call_still_runs() {
    let s = grpc_server().await;
    let m = messages(&[("one", "{\"text\": \"x\"}")]);
    let top = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n";
    let r = grpc(&collection(&s.url(false), "/echo.Echo/Unary", &m, top), &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stderr.contains(NOTE), "{}", r.stderr);
    // An HTTP-phase script never runs on a gRPC item, in a run or not, so it earns no note.
    let top = "runtime:\n  scripts:\n    - type: before-request\n      code: \"console.log(1)\"\n";
    let r = grpc(&collection(&s.url(false), "/echo.Echo/Unary", &m, top), &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!r.stderr.contains("note:"), "{}", r.stderr);
    let top = "runtime:\n  scripts:\n    - type: tests\n      code: \"console.log(1)\"\n";
    let r = grpc(&collection(&s.url(false), "/echo.Echo/Unary", &m, top), &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stderr.contains(NOTE), "{}", r.stderr);
    let top =
        "runtime:\n  scripts:\n    - type: grpc:after-call-end\n      code: \"console.log(1)\"\n";
    let r = grpc(&collection(&s.url(false), "/echo.Echo/Unary", &m, top), &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stderr.contains(NOTE), "{}", r.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_with_messages_and_a_zero_max_time_are_usage_errors() {
    let s = grpc_server().await;
    let dir = collection(
        &s.url(false),
        "/echo.Echo/Unary",
        &messages(&[("one", "{}")]),
        "",
    );
    for args in [
        &["--list", "--message", "one"][..],
        &["--list", "--data", "{}"][..],
        &["--max-time", "0"][..],
    ] {
        let r = grpc(&dir, args).await;
        assert_eq!(r.code, 3, "{args:?}: {}", r.stderr);
    }
    assert_eq!(s.seen.all().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_past_max_time_ends_deadline_exceeded_with_exit_2() {
    let s = grpc_server().await;
    let m = messages(&[("sleep", "{\"text\": \"sleep\"}")]);
    let start = std::time::Instant::now();
    let r = grpc(
        &collection(&s.url(false), "/echo.Echo/Unary", &m, ""),
        &["--max-time", "1"],
    )
    .await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    let last = lines(&r.stdout).pop().unwrap();
    assert!(last.starts_with("* status DEADLINE_EXCEEDED"), "{last}");
    assert!(
        r.stderr.contains("ended: DEADLINE_EXCEEDED (0 received)"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_message_title_is_refused_when_the_arguments_are_parsed() {
    let s = grpc_server().await;
    let m = messages(&[("", "{\"text\": \"untitled\"}")]);
    let dir = collection(&s.url(false), "/echo.Echo/Unary", &m, "");
    let r = grpc(&dir, &["--message", ""]).await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(r.stderr.contains("'--message <TITLE>'"), "{}", r.stderr);
    assert!(!r.stderr.contains("no saved message"), "{}", r.stderr);
    assert_eq!(r.stdout, "");
    assert_eq!(s.seen.all().len(), 0);
}
