//! The messages a WebSocket, Socket.IO or gRPC session sends report the hidden characters
//! they hold on their own sent event, once per session, and a gRPC call's row lists them.

use crate::common::grpc_server::grpc_server;
use crate::common::ws_peer::{Script, Then, peer};
use crate::common::{ROOT, bounded, request};
use crate::grpc_call::{echo, plain};
use crate::grpc_run::{item as grpc_item, tree};
use crate::grpc_target::open;
use crate::socketio_connect::{connect as connect_sio, until as sio_until};
use crate::socketio_target::sio_item;
use crate::websocket_session::{connect, item_with, until};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, EmitSource, ExecOptions, Executor, GrpcEventKind,
    PlanOptions, RunOptions, VarContext, Warning, WsEvent, WsEventKind, WsOptions, grpc_message,
    prepare_grpc, run,
};
use std::sync::Arc;

const RLO: &str = "\u{202e}";
const ZW: &str = "\u{200b}";
const IN_MESSAGE: &str = "hidden character U+202E in the message, from variable \"rlo\"";

fn shown(warnings: &[Warning]) -> Vec<String> {
    warnings.iter().map(ToString::to_string).collect()
}

/// The warnings of each `Sent` event, in order.
fn sent(events: &[WsEvent]) -> Vec<Vec<String>> {
    (events.iter())
        .filter_map(|e| match &e.kind {
            WsEventKind::Sent { warnings, .. } => Some(shown(warnings)),
            _ => None,
        })
        .collect()
}

/// The warnings of each `Emitted` event, in order.
fn emitted(events: &[WsEvent]) -> Vec<Vec<String>> {
    (events.iter())
        .filter_map(|e| match &e.kind {
            WsEventKind::Emitted { warnings, .. } => Some(shown(warnings)),
            _ => None,
        })
        .collect()
}

fn options() -> ContextOptions {
    ContextOptions::new()
        .env_var("rlo", RLO)
        .env_var("zw", ZW)
        .env_var("who", "me")
}

#[tokio::test]
async fn a_typed_websocket_message_warns_on_its_sent_event_once_per_session() {
    let p = peer(Script::open(Then::Echo)).await;
    let it = item_with(ROOT, &p.ws("/ws"), "", "", options());
    let s = connect(&it, WsOptions::new()).await.expect("connects");
    for text in [
        "a{{rlo}}b",
        "a{{zw}}b",
        "a{{rlo}}b",
        "a{{rlo}}b",
        "{{rlo}}{{rlo}}",
    ] {
        bounded(s.send_text(text.to_owned(), &it.ctx))
            .await
            .expect("sent");
    }
    let events = until(&s, |e| sent(e).len() == 5).await;
    let twice = "hidden character U+202E and 1 more in the message, from variable \"rlo\"";
    assert_eq!(
        sent(&events),
        [
            vec![IN_MESSAGE.to_owned()],
            vec![],
            vec![],
            vec![],
            vec![twice.to_owned()],
        ]
    );
}

#[tokio::test]
async fn a_saved_websocket_message_masks_a_variable_named_after_a_secret() {
    let p = peer(Script::open(Then::Echo)).await;
    let under = "  message:\n    - title: m\n      message:\n        type: text\n        data: \"{{pw}} {{s3cr3t-pass}}\"\n";
    let options = ContextOptions::new()
        .sensitive_env_var("pw", "s3cr3t-pass")
        .env_var("s3cr3t-pass", RLO);
    let it = item_with(ROOT, &p.ws("/ws"), under, "", options);
    let s = connect(&it, WsOptions::new()).await.expect("connects");
    bounded(s.send_saved(0, &it.ctx)).await.expect("sent");
    let events = until(&s, |e| sent(e).len() == 1).await;
    assert_eq!(
        sent(&events),
        [vec!["hidden character U+202E in the message".to_owned()]]
    );
    assert!(!format!("{events:?}").contains("s3cr3t"), "{events:?}");
}

#[tokio::test]
async fn a_socketio_event_name_and_its_args_each_warn() {
    let server = crate::common::sio_server::sio_server().await;
    let body = format!(
        "  namespace: /chat\n  connectAuth: '{{\"token\": \"{}\"}}'\n",
        crate::common::sio_server::CHAT_TOKEN
    );
    let it = sio_item(&server.http(), &body, "", options());
    let s = connect_sio(&it).await.expect("connects");
    let emit = |event: &str, args: &str| EmitSource::AdHoc {
        event: event.to_owned(),
        args: args.to_owned(),
        ack: false,
    };
    bounded(s.emit(emit("ec{{zw}}ho", "[]"), &it.ctx))
        .await
        .expect("emitted");
    bounded(s.emit(emit("echo", "[\"{{rlo}}\"]"), &it.ctx))
        .await
        .expect("emitted");
    bounded(s.emit(emit("echo", "[\"{{zw}}\"]"), &it.ctx))
        .await
        .expect("emitted");
    let events = sio_until(&s, |e| emitted(e).len() == 3).await;
    assert_eq!(
        emitted(&events),
        [
            vec!["hidden character U+200B in the event name, from variable \"zw\"".to_owned()],
            vec![IN_MESSAGE.to_owned()],
            vec![],
        ]
    );
}

const GRPC_MESSAGE: &str = "  message:\n    - title: m\n      message: '{\"text\":\"a{{rlo}}\"}'\n";

#[tokio::test]
async fn a_grpc_message_warns_whether_saved_or_resolved_by_the_caller() {
    let server = grpc_server().await;
    let url = server.url(false);
    let (_dir, c, ctx) = open(ROOT, &url, "/echo.Echo/Unary", GRPC_MESSAGE, "", options());
    let file = request(&c, "g.yml");
    let target = prepare_grpc(file, &ctx).expect("target");
    for by_caller in [false, true] {
        let s = plain().call_grpc(&target, echo()).await.expect("opens");
        match by_caller {
            false => bounded(s.send_saved(0, &ctx)).await,
            true => {
                let outgoing = grpc_message(file, &ctx, 0).expect("resolves");
                bounded(s.send(outgoing)).await
            }
        }
        .expect("sent");
        bounded(s.ended()).await;
        let events = s.events_since(0).events;
        let warnings: Vec<Vec<String>> = (events.iter())
            .filter_map(|e| match &e.kind {
                GrpcEventKind::Sent { warnings, .. } => Some(shown(warnings)),
                _ => None,
            })
            .collect();
        assert_eq!(warnings, [vec![IN_MESSAGE.to_owned()]], "{by_caller}");
    }
}

#[tokio::test]
async fn a_grpc_row_lists_what_its_messages_held() {
    let server = grpc_server().await;
    let yaml = grpc_item(
        "g",
        1,
        &server.url(false),
        "/echo.Echo/Unary",
        &["{\"text\":\"a{{rlo}}\"}"],
        "",
    );
    let dir = tree(&[("g.yml", yaml)]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = (c.plan_with(dir.path(), &PlanOptions::new().grpc(true))).expect("plan");
    let ctx = VarContext::new(&c, options()).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let opts = RunOptions::new();
    let report = run(plan, ctx, exec, opts, CancelHandle::new(), Box::new(|_| {})).await;
    assert_eq!(report.results.len(), 1);
    assert_eq!(shown(&report.results[0].warnings), [IN_MESSAGE]);
}
