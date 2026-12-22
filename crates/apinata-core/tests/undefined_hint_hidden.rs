//! An undefined variable whose placeholder holds a hidden character says so: the hint names the
//! code point on every kind of request, and never for a name read out of a secret value.

use crate::common::grpc_server::grpc_server;
use crate::common::mcp::mcp_item;
use crate::common::ws_peer::{Script, Then, peer};
use crate::common::{ROOT, bounded, request, write_tree};
use crate::grpc_call::{echo, plain};
use crate::grpc_target::open;
use crate::socketio_target::sio_item;
use crate::websocket_session::{connect, item_with};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, EmitSource, ExecOptions, Executor, GrpcError,
    GrpcEventKind, ItemPath, Outcome, ResolveError, RunError, RunOptions, UndefinedHint,
    VarContext, Warning, WsError, WsEventKind, WsOptions, grpc_message, mcp_call, prepare_grpc,
    resolve, send_one, sio_emit, ws_message,
};
use std::sync::Arc;

/// The placeholder name every test leaves undefined: `na`, a zero-width space, `me`.
const NAME: &str = "na\u{200b}me";
const HIDDEN: UndefinedHint = UndefinedHint::HiddenCharacter {
    code_point: '\u{200b}',
    more: 0,
};
const TEXT: &str = "na\u{fffd}me holds hidden character U+200B; retype the placeholder";

fn http(url: &str, under: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"{url}\"\n{under}"
    )
}

/// The error `r.yml` fails to resolve with, in a collection that also holds `files`.
fn failure(item: &str, files: &[(&str, &str)], options: ContextOptions) -> ResolveError {
    let mut tree = vec![("opencollection.yml", ROOT), ("r.yml", item)];
    tree.extend_from_slice(files);
    let dir = write_tree(&tree);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, options).expect("context");
    resolve(request(&c, "r.yml"), &ctx).expect_err("undefined")
}

/// The name the error leaves undefined.
fn name_of(e: &ResolveError) -> &str {
    match e {
        ResolveError::UndefinedVariable { name, .. } => name,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_wording_names_the_code_point_and_counts_the_rest() {
    assert_eq!(HIDDEN.cli_text(NAME), TEXT);
    assert_eq!(HIDDEN.mcp_text(NAME), TEXT);
    let three = UndefinedHint::HiddenCharacter {
        code_point: '\u{202e}',
        more: 2,
    };
    assert_eq!(
        three.cli_text("a\u{202e}\u{200b}\u{200b}b"),
        "a\u{fffd}\u{fffd}\u{fffd}b holds hidden character U+202E and 2 more; retype the placeholder"
    );
}

#[test]
fn a_placeholder_holding_a_hidden_character_is_hinted_in_the_url_a_header_and_a_body() {
    let items = [
        http(&format!("https://x.test/{{{{{NAME}}}}}"), ""),
        http(
            "https://x.test/",
            &format!("  headers:\n    - name: X-Token\n      value: \"{{{{{NAME}}}}}\"\n"),
        ),
        http(
            "https://x.test/",
            &format!("  body:\n    type: text\n    data: \"a {{{{{NAME}}}}} b\"\n"),
        ),
    ];
    for item in &items {
        let e = failure(item, &[], ContextOptions::new());
        assert_eq!(name_of(&e), NAME, "{item}");
        assert_eq!(e.hint(), Some(&HIDDEN), "{item}");
        assert_eq!(e.cli_hint().as_deref(), Some(TEXT), "{item}");
        assert_eq!(e.mcp_hint().as_deref(), Some(TEXT), "{item}");
    }
}

#[test]
fn every_hidden_character_of_the_name_is_counted() {
    let url = "https://x.test/{{a\u{200b}b\u{feff}c\u{200b}}}";
    let e = failure(&http(url, ""), &[], ContextOptions::new());
    assert_eq!(
        e.hint(),
        Some(&UndefinedHint::HiddenCharacter {
            code_point: '\u{200b}',
            more: 2
        })
    );
}

#[test]
fn a_name_read_from_a_sensitive_value_gets_no_hint() {
    let options = ContextOptions::new()
        .sensitive_env_var("wrapped", format!("pre-{{{{{NAME}}}}}-post").as_str());
    let e = failure(&http("https://x.test/{{wrapped}}", ""), &[], options);
    assert_eq!(name_of(&e), NAME);
    assert_eq!(e.hint(), None);
}

#[test]
fn a_secret_without_a_value_and_a_name_another_environment_defines_still_win() {
    let dev = "name: dev\nvariables:\n  - secret: true\n    name: \"to\u{200b}k\"\n";
    let prod = "name: prod\nvariables:\n  - name: \"gh\u{200b}ost\"\n    value: g\n";
    let files = [
        ("environments/dev.yml", dev),
        ("environments/prod.yml", prod),
    ];
    let dev = || ContextOptions::new().env("dev");
    let e = failure(&http("https://x.test/{{to\u{200b}k}}", ""), &files, dev());
    assert_eq!(
        e.hint(),
        Some(&UndefinedHint::SecretWithoutValue {
            environment: "dev".into()
        })
    );
    let e = failure(&http("https://x.test/{{gh\u{200b}ost}}", ""), &files, dev());
    assert_eq!(
        e.hint(),
        Some(&UndefinedHint::DefinedElsewhere {
            environments: vec!["prod".into()]
        })
    );
}

#[test]
fn a_websocket_message_gets_the_hint() {
    let under = format!(
        "  message:\n    - title: m\n      message:\n        type: text\n        data: \"a {{{{{NAME}}}}}\"\n"
    );
    let it = item_with(
        ROOT,
        "ws://127.0.0.1:1/ws",
        &under,
        "",
        ContextOptions::new(),
    );
    let e = ws_message(&it.file, &it.ctx, 0)
        .expect_err("undefined")
        .with_hint(|name| it.ctx.undefined_hint(&it.file, name));
    assert_eq!(e.hint(), Some(&HIDDEN));
}

fn grpc_under() -> String {
    format!("  message:\n    - title: m\n      message: '{{\"text\":\"{{{{{NAME}}}}}\"}}'\n")
}

#[test]
fn a_grpc_message_gets_the_hint() {
    let (_dir, c, ctx) = open(
        ROOT,
        "http://127.0.0.1:1",
        "/echo.Echo/Unary",
        &grpc_under(),
        "",
        ContextOptions::new(),
    );
    let file = request(&c, "g.yml");
    let e = grpc_message(file, &ctx, 0)
        .expect_err("undefined")
        .with_hint(|name| ctx.undefined_hint(file, name));
    assert_eq!(e.hint(), Some(&HIDDEN));
}

#[test]
fn an_mcp_call_gets_the_hint() {
    let quoted = serde_json::to_string(&format!("{{\"x\": \"{{{{{NAME}}}}}\"}}")).expect("quote");
    let under = format!(
        "  url: \"http://127.0.0.1:1/mcp\"\n  calls:\n    - title: c\n      tool: hello\n      arguments: {quoted}\n"
    );
    let item = mcp_item(ROOT, "http", &under, "", ContextOptions::new());
    let e = mcp_call(&item.file, &item.ctx, 0)
        .expect_err("undefined")
        .with_hint(|name| item.ctx.undefined_hint(&item.file, name));
    assert_eq!(e.hint(), Some(&HIDDEN));
}

#[test]
fn a_socketio_emit_gets_the_hint() {
    let body = format!(
        "  message:\n    - title: gap\n      event: echo\n      args: '[\"{{{{{NAME}}}}}\"]'\n"
    );
    let it = sio_item("http://127.0.0.1:1", &body, "", ContextOptions::new());
    let e = sio_emit(&it.file, &it.ctx, &EmitSource::Saved(0))
        .expect_err("undefined")
        .with_hint(|name| it.ctx.undefined_hint(&it.file, name));
    assert_eq!(e.hint(), Some(&HIDDEN));
}

#[tokio::test]
async fn a_websocket_session_hints_the_error_and_its_event() {
    let under = format!(
        "  message:\n    - title: m\n      message:\n        type: text\n        data: \"{{{{{NAME}}}}}\"\n"
    );
    let p = peer(Script::open(Then::Echo)).await;
    let it = item_with(ROOT, &p.ws("/ws"), &under, "", ContextOptions::new());
    let s = connect(&it, WsOptions::new()).await.expect("connects");
    let err = bounded(s.send_saved(0, &it.ctx))
        .await
        .expect_err("refused");
    let WsError::Resolve(e) = err else {
        panic!("{err:?}")
    };
    assert_eq!(e.hint(), Some(&HIDDEN));
    let events = s.events_since(0).events;
    let error = (events.iter())
        .find(|e| e.kind == WsEventKind::Error)
        .expect("error event");
    assert_eq!(error.data, format!("{e}; {TEXT}"));
}

#[tokio::test]
async fn a_grpc_session_hints_the_error_and_its_event() {
    let server = grpc_server().await;
    let (_dir, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        &grpc_under(),
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain().call_grpc(&target, echo()).await.expect("opens");
    let err = bounded(s.send_saved(0, &ctx)).await.expect_err("refused");
    let GrpcError::Resolve(e) = err else {
        panic!("{err:?}")
    };
    assert_eq!(e.hint(), Some(&HIDDEN));
    let events = s.events_since(0).events;
    let error = (events.iter())
        .find(|e| e.kind == GrpcEventKind::Error)
        .expect("error event");
    assert_eq!(error.data, format!("{e}; {TEXT}"));
}

#[tokio::test]
async fn a_header_value_holding_a_control_character_fails_with_its_warning_on_the_row() {
    let item = http(
        "http://127.0.0.1:1/",
        "  headers:\n    - name: X-Token\n      value: \"a{{ctl}}b\"\n",
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &item)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new().env_var("ctl", "\u{1}")).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let result = bounded(send_one(
        ItemPath::new("r.yml").expect("path"),
        request(&c, "r.yml"),
        &ctx,
        &exec,
        &RunOptions::new(),
        &CancelHandle::new(),
    ))
    .await;
    assert_eq!(result.outcome, Outcome::Errored);
    assert!(
        matches!(&result.error, Some(RunError::Exec(e)) if e.to_string().contains("X-Token")),
        "{:?}",
        result.error
    );
    let hidden: Vec<String> = (result.warnings.iter())
        .filter(|w| matches!(w, Warning::HiddenCharacter(_)))
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        hidden,
        ["hidden character U+0001 in the value of header \"X-Token\", from variable \"ctl\""]
    );
}
