//! A gRPC call's session: unary and server-streaming calls against the in-process server, the
//! order of their events, statuses, trailers-only replies and transport failures.

use crate::common::grpc_server::{echo_descriptor_set, grpc_server};
use crate::common::{ROOT, bounded, request};
use crate::grpc_target::open;
use crate::network_support::closed_port;
use apinata_core::{
    ContextOptions, ExecOptions, Executor, GrpcError, GrpcEvent, GrpcEventKind, GrpcOptions,
    GrpcSchema, GrpcSession, VarContext, grpc_metadata_value_refusal, prepare_grpc,
};
use tempfile::TempDir;

/// Saved messages: 0 `{"text":"hi"}`, 1 `{"text":"fail"}`, 2 `{"text":"n","count":3}`,
/// 3 `{"text":"abort"}`, 4 `{"count":"x"}`.
pub const MESSAGES: &str = "  message:\n    - title: hi\n      message: '{\"text\":\"hi\"}'\n    - title: fail\n      message: '{\"text\":\"fail\"}'\n    - title: three\n      message: '{\"text\":\"n\",\"count\":3}'\n    - title: abort\n      message: '{\"text\":\"abort\"}'\n    - title: bad\n      message: '{\"count\":\"x\"}'\n";

pub fn echo() -> GrpcOptions {
    GrpcOptions::new(GrpcSchema::from_descriptor_set(&echo_descriptor_set()).expect("schema"))
}

/// Opens a call to `method` at `url` with `MESSAGES` (plus `under`), on `exec`.
pub async fn start(
    exec: &Executor,
    url: &str,
    method: &str,
    under: &str,
    options: ContextOptions,
) -> (TempDir, VarContext, Result<GrpcSession, GrpcError>) {
    let (dir, c, ctx) = open(
        ROOT,
        url,
        method,
        &format!("{MESSAGES}{under}"),
        "",
        options,
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let session = exec.call_grpc(&target, echo()).await;
    (dir, ctx, session)
}

/// Waits for the end and returns every event.
pub async fn finish(session: &GrpcSession) -> Vec<GrpcEvent> {
    bounded(session.ended()).await;
    session.events_since(0).events
}

pub fn kinds(events: &[GrpcEvent]) -> Vec<&'static str> {
    events
        .iter()
        .map(|e| match e.kind {
            GrpcEventKind::Connecting => "Connecting",
            GrpcEventKind::Headers { .. } => "Headers",
            GrpcEventKind::Sent { .. } => "Sent",
            GrpcEventKind::Received => "Received",
            GrpcEventKind::Trailers { .. } => "Trailers",
            GrpcEventKind::Error => "Error",
            _ => "other",
        })
        .collect()
}

pub fn plain() -> Executor {
    Executor::new(ExecOptions::new()).expect("executor")
}

#[tokio::test]
async fn a_unary_call_logs_its_exchange_and_ok_trailers() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(
        kinds(&events),
        ["Connecting", "Sent", "Headers", "Received", "Trailers"]
    );
    assert!(
        events[0].data.ends_with(" /echo.Echo/Unary"),
        "{}",
        events[0].data
    );
    assert_eq!(
        events[1].kind,
        GrpcEventKind::Sent {
            index: 0,
            warnings: Vec::new()
        }
    );
    assert_eq!(events[1].data, "{\"text\":\"hi\"}");
    match &events[2].kind {
        GrpcEventKind::Headers { metadata } => {
            assert!(
                metadata.contains(&("x-head".to_owned(), "h".to_owned())),
                "{metadata:?}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(events[3].data, "{\"text\":\"hi\"}");
    match &events[4].kind {
        GrpcEventKind::Trailers {
            status, message, ..
        } => assert_eq!((*status, message.as_str()), (0, "")),
        other => panic!("{other:?}"),
    }
    assert_eq!(events[4].data, "OK");
}

#[tokio::test]
async fn a_trailers_only_error_logs_its_status_and_no_reply() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(1, &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(kinds(&events), ["Connecting", "Sent", "Trailers"]);
    match &events[2].kind {
        GrpcEventKind::Trailers {
            status,
            message,
            metadata,
        } => {
            assert_eq!((*status, message.as_str()), (5, "no such thing"));
            assert!(
                metadata.contains(&("x-why".to_owned(), "gone".to_owned())),
                "{metadata:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(events[2].data, "NOT_FOUND: no such thing");
}

#[tokio::test]
async fn a_server_stream_logs_each_reply_then_ok() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/ServerStream",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(2, &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(
        kinds(&events),
        [
            "Connecting",
            "Sent",
            "Headers",
            "Received",
            "Received",
            "Received",
            "Trailers"
        ]
    );
    let replies: Vec<&str> = events[3..6].iter().map(|e| e.data.as_str()).collect();
    assert_eq!(
        replies,
        [
            "{\"text\":\"n0\"}",
            "{\"text\":\"n1\"}",
            "{\"text\":\"n2\"}"
        ]
    );
}

#[tokio::test]
async fn a_stream_aborted_mid_way_ends_with_its_status_after_the_reply() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/ServerStream",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(3, &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(
        kinds(&events),
        ["Connecting", "Sent", "Headers", "Received", "Trailers"]
    );
    assert_eq!(events[4].data, "ABORTED: stopped");
}

#[tokio::test]
async fn a_unary_call_takes_one_message_only() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    assert!(matches!(
        s.send_saved(0, &ctx).await,
        Err(GrpcError::HalfClosed | GrpcError::Ended)
    ));
    finish(&s).await;
    assert!(matches!(s.send_saved(0, &ctx).await, Err(GrpcError::Ended)));
}

#[tokio::test]
async fn a_method_the_schema_lacks_is_refused_before_connecting() {
    let server = grpc_server().await;
    let (_d, _ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/Nope",
        "",
        ContextOptions::new(),
    )
    .await;
    match s {
        Err(GrpcError::UnknownMethod { method }) => assert_eq!(method, "/echo.Echo/Nope"),
        other => panic!("{other:?}"),
    }
    assert!(server.seen.all().is_empty());
}

#[tokio::test]
async fn a_message_that_does_not_fit_logs_an_error_naming_the_field_and_sends_nothing() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    let e = s
        .send_saved(4, &ctx)
        .await
        .expect_err("count is not a number");
    assert!(
        matches!(&e, GrpcError::Message { message } if message.contains("`count`")),
        "{e:?}"
    );
    let events = s.events_since(0).events;
    assert_eq!(kinds(&events), ["Connecting", "Error"]);
    assert!(events[1].data.contains("`count`"), "{}", events[1].data);
    s.send_saved(0, &ctx)
        .await
        .expect("a fitting message still goes");
    assert_eq!(
        kinds(&finish(&s).await)[2..],
        ["Sent", "Headers", "Received", "Trailers"]
    );
}

#[tokio::test]
async fn a_refused_connection_ends_with_an_error_event() {
    let url = format!("grpc://127.0.0.1:{}", closed_port());
    let (_d, ctx, s) = start(
        &plain(),
        &url,
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    // The refusal may end the call before the send, which is then `Ended`; either is fine.
    let _ = s.send_saved(0, &ctx).await;
    let events = finish(&s).await;
    assert_eq!(kinds(&events).last(), Some(&"Error"));
    assert!(
        events.last().expect("end").data.contains("127.0.0.1"),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_redirect_ends_the_call_without_a_second_request() {
    let server = grpc_server().await;
    let url = format!("{}/moved", server.url(false));
    let (_d, ctx, s) = start(
        &plain(),
        &url,
        "/echo.Echo/Unary",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    let events = finish(&s).await;
    match &events.last().expect("end").kind {
        GrpcEventKind::Trailers { status, .. } => assert_ne!(*status, 0),
        other => panic!("{other:?}"),
    }
    assert_eq!(server.seen.all().len(), 1);
}

#[tokio::test]
async fn a_sensitive_value_in_a_message_is_masked_in_the_log() {
    let server = grpc_server().await;
    let under = "    - title: secret\n      message: '{\"text\":\"{{pw}}\"}'\n";
    let options = ContextOptions::new().sensitive_env_var("pw", "s3cr3t-value");
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/Unary",
        under,
        options,
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(5, &ctx).await.expect("sent");
    let events = finish(&s).await;
    for e in &events {
        assert!(!e.data.contains("s3cr3t-value"), "{e:?}");
    }
    assert_eq!(
        kinds(&events)[1..],
        ["Sent", "Headers", "Received", "Trailers"]
    );
}

#[tokio::test]
async fn a_hidden_binary_metadata_value_is_masked_in_its_unpadded_wire_form() {
    let server = grpc_server().await;
    let log = apinata_core::SessionLog::new();
    let exec = Executor::new(ExecOptions::new().session_log(log.clone())).expect("executor");
    let under = "  metadata:\n    - name: tok-bin\n      value: \"{{pw}}\"\n";
    let options = ContextOptions::new().sensitive_env_var("pw", "c2VjcmV0IQ==");
    let (_d, ctx, s) = start(
        &exec,
        &server.url(false),
        "/echo.Echo/Unary",
        under,
        options,
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(
        server.seen.all()[0]["tok-bin"],
        "c2VjcmV0IQ",
        "the wire form"
    );
    let entries = log.network_since(0).entries;
    let mut shown = format!("{events:?} {entries:?}");
    for entry in &entries {
        let hops = entry.hops.iter().flat_map(|h| &h.request_headers);
        for (name, value) in entry.request_headers.iter().chain(hops) {
            shown.push_str(&format!(" {name}: {value}"));
        }
    }
    assert!(
        shown.contains("tok-bin: "),
        "the log shows the header: {shown}"
    );
    assert!(!shown.contains("c2VjcmV0IQ"), "{shown}");
}

#[test]
fn a_written_metadata_value_is_judged_by_the_rule_the_call_applies() {
    let refusal = |name, value| grpc_metadata_value_refusal(name, value).map(|e| e.to_string());
    let non_ascii =
        "the value of `x-note` has a non-ASCII character, and gRPC text metadata must be ASCII";
    assert_eq!(refusal("x-note", "plain ascii"), None);
    assert_eq!(refusal("x-note", "café").as_deref(), Some(non_ascii));
    assert_eq!(refusal("X-Note", "café").as_deref(), Some(non_ascii));
    assert_eq!(
        refusal("x-note", "a\u{1}b").as_deref(),
        Some("`x-note` is not valid gRPC metadata")
    );
    // Placeholders are filled at send time, so only the literal text around them is judged,
    // and a name with a placeholder may resolve to a `-bin` one.
    assert_eq!(refusal("x-note", "{{city}}"), None);
    assert_eq!(refusal("x-note", "{{city}} é").as_deref(), Some(non_ascii));
    assert_eq!(refusal("x-{{a}}", "café"), None);
}

#[test]
fn a_written_bin_value_is_judged_as_the_base64_the_call_decodes() {
    let refusal = |name, value| grpc_metadata_value_refusal(name, value).map(|e| e.to_string());
    let not_base64 = "`x-sig-bin` ends in -bin, so its value must be base64";
    assert_eq!(refusal("x-sig-bin", "café").as_deref(), Some(not_base64));
    assert_eq!(
        refusal("X-Sig-BIN", "not base64!").as_deref(),
        Some(not_base64)
    );
    assert_eq!(refusal("x-sig-bin", "AAECAw"), None);
    assert_eq!(refusal("x-sig-bin", "AAECAw=="), None);
    // Any placeholder makes the value unknowable until it resolves, so it is not judged.
    assert_eq!(refusal("x-sig-bin", "{{sig}}"), None);
    assert_eq!(refusal("x-sig-bin", "é{{sig}}"), None);
}

#[test]
fn a_bin_value_is_refused_by_the_resolver_exactly_when_it_is_judged() {
    for value in [
        "AAECAw",
        "AAECAw==",
        "AAECAw=",
        "AAEC=Aw",
        "AA EC",
        "not base64!",
        "café",
    ] {
        let under = format!("  metadata:\n    - name: x-sig-bin\n      value: \"{value}\"\n");
        let (_d, c, ctx) = open(
            ROOT,
            "grpc://127.0.0.1:9",
            "/echo.Echo/Unary",
            &under,
            "",
            ContextOptions::new(),
        );
        let resolved = prepare_grpc(request(&c, "g.yml"), &ctx)
            .err()
            .map(|e| e.to_string());
        let judged = grpc_metadata_value_refusal("x-sig-bin", value).map(|e| e.to_string());
        assert_eq!(resolved, judged, "{value}");
    }
}

#[tokio::test]
async fn the_call_refuses_a_non_ascii_value_with_the_judged_reason() {
    let server = grpc_server().await;
    let under = format!("{MESSAGES}  metadata:\n    - name: x-note\n      value: \"café\"\n");
    let (_d, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        &under,
        "",
        ContextOptions::new(),
    );
    let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    let refused = match plain().call_grpc(&t, echo()).await {
        Err(e) => e.to_string(),
        Ok(_) => panic!("the call opened"),
    };
    let judged = grpc_metadata_value_refusal("x-note", "café").map(|e| e.to_string());
    assert_eq!(Some(refused), judged);
    assert!(server.seen.all().is_empty());
}

#[tokio::test]
async fn metadata_that_cannot_go_on_the_wire_is_refused_before_connecting() {
    let server = grpc_server().await;
    // The target accepts both; the call refuses them before anything connects.
    for (name, value) in [("x-note", "café"), ("bad name", "x")] {
        let under =
            format!("{MESSAGES}  metadata:\n    - name: \"{name}\"\n      value: \"{value}\"\n");
        let (_d, c, ctx) = open(
            ROOT,
            &server.url(false),
            "/echo.Echo/Unary",
            &under,
            "",
            ContextOptions::new(),
        );
        let t = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
        match plain().call_grpc(&t, echo()).await {
            Err(GrpcError::NonAsciiMetadata { name: refused }) if value == "café" => {
                assert_eq!(refused, name)
            }
            Err(GrpcError::InvalidMetadata { name: refused }) if value != "café" => {
                assert_eq!(refused, name)
            }
            other => panic!("{name}: {:?}", other.map(|_| "opened")),
        }
    }
    assert!(server.seen.all().is_empty());
}
