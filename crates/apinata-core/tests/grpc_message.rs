//! One saved gRPC message resolves to checked JSON: variables expand, a blank message is an
//! empty one, and a message that is not JSON or names an unknown variable is refused.

use crate::common::{ROOT, request, write_tree};
use crate::grpc_target::open;
use apinata_core::{
    Collection, ContextOptions, RequestKind, ResolveError, VarContext, grpc_message,
};

const MESSAGES: &str = "  message:\n    - title: first\n      message: '{\"name\": \"{{who}}\"}'\n    - title: bad\n      message: '{\"name\": \"{{pw}}\",'\n    - title: blank\n      message: \"  \"\n    - title: unknown\n      message: '{\"x\": \"{{nope}}\"}'\n";

#[test]
fn a_message_resolves_to_its_json_text() {
    let options = ContextOptions::new()
        .env_var("who", "me")
        .sensitive_env_var("pw", "s3cr3t-value");
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        MESSAGES,
        "",
        options,
    );
    let r = request(&c, "g.yml");
    let m = grpc_message(r, &ctx, 0).expect("first");
    assert_eq!((m.title(), m.json()), ("first", "{\"name\": \"me\"}"));
    let m = grpc_message(r, &ctx, 2).expect("blank");
    assert_eq!((m.title(), m.json()), ("blank", "{}"));
}

#[test]
fn bad_json_unknown_variables_and_missing_indexes_are_refused() {
    let options = ContextOptions::new()
        .env_var("who", "me")
        .sensitive_env_var("pw", "s3cr3t-value");
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        MESSAGES,
        "",
        options,
    );
    let r = request(&c, "g.yml");
    let e = grpc_message(r, &ctx, 1).expect_err("not JSON");
    assert_eq!(
        e,
        ResolveError::GrpcMessageJson {
            index: 1,
            title: "bad".into()
        }
    );
    assert_eq!(e.to_string(), "message `bad` is not valid JSON");
    let e = grpc_message(r, &ctx, 3).expect_err("unknown variable");
    assert!(
        matches!(&e, ResolveError::UndefinedVariable { name, .. } if name == "nope"),
        "{e:?}"
    );
    assert_eq!(
        grpc_message(r, &ctx, 4).expect_err("past the end"),
        ResolveError::NoMessage { index: 4 }
    );
}

#[test]
fn a_broken_message_never_blocks_preparing_the_call() {
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    assert!(apinata_core::prepare_grpc(request(&c, "g.yml"), &ctx).is_ok());
}

#[test]
fn other_kinds_are_refused() {
    let http = "info:\n  name: h\n  type: http\nhttp:\n  method: GET\n  url: http://x.test/\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("h.yml", http)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let e = grpc_message(request(&c, "h.yml"), &ctx, 0).expect_err("refused");
    assert_eq!(
        e,
        ResolveError::NotGrpc {
            kind: RequestKind::Http
        }
    );
}

#[test]
fn debug_output_shows_the_title_but_never_the_message() {
    let options = ContextOptions::new().sensitive_env_var("who", "s3cr3t-who");
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        MESSAGES,
        "",
        options,
    );
    let m = grpc_message(request(&c, "g.yml"), &ctx, 0).expect("first");
    let shown = format!("{m:?}");
    assert!(shown.contains("first"), "{shown}");
    assert!(
        !shown.contains("s3cr3t-who") && !shown.contains("name"),
        "{shown}"
    );
}

#[test]
fn a_message_that_is_json_but_not_an_object_is_refused() {
    let under = "  message:\n    - title: five\n      message: '5'\n    - title: list\n      message: '[1]'\n    - title: text\n      message: '\"x\"'\n    - title: nothing\n      message: 'null'\n";
    let (_d, c, ctx) = open(
        ROOT,
        "grpc://h.test:1",
        "/pkg.Svc/Call",
        under,
        "",
        ContextOptions::new(),
    );
    let r = request(&c, "g.yml");
    for (index, title) in ["five", "list", "text", "nothing"].into_iter().enumerate() {
        let e = grpc_message(r, &ctx, index).expect_err(title);
        assert_eq!(
            e,
            ResolveError::GrpcMessageNotObject {
                index,
                title: title.to_owned()
            }
        );
        assert_eq!(
            e.to_string(),
            format!("message `{title}` must be a JSON object")
        );
    }
}
