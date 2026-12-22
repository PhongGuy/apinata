//! A saved or typed MCP call resolves to checked JSON arguments: variables expand, a blank
//! call sends `{}`, and arguments that are not a JSON object are refused without the value.

use apinata_core::{
    Collection, ContextOptions, McpContent, McpEventKind, RequestKind, ResolveError, VarContext,
    mcp_call, mcp_call_text,
};

use crate::common::mcp::{mcp_item, open};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, request, write_tree};

const SECRET: &str = "s3cr3t-value";

fn calls_under(url: &str) -> String {
    let rows = [
        ("greet", r#"{"who": "{{who}}", "k": "{{token}}"}"#),
        ("broken", r#"{"k": "{{token}}","#),
        ("blank", "  "),
        ("unknown", r#"{"x": "{{nope}}"}"#),
        ("list", "[1, 2]"),
    ];
    let mut under = format!("  url: \"{url}\"\n  calls:\n");
    for (title, arguments) in rows {
        let quoted = serde_json::to_string(arguments).expect("quote");
        under.push_str(&format!(
            "    - title: {title}\n      tool: hello\n      arguments: {quoted}\n"
        ));
    }
    under
}

fn options() -> ContextOptions {
    ContextOptions::new()
        .env_var("who", "me")
        .sensitive_env_var("token", SECRET)
}

#[test]
fn a_saved_call_expands_its_variables_and_blank_is_empty() {
    let item = mcp_item(
        ROOT,
        "http",
        &calls_under("http://127.0.0.1:1/mcp"),
        "",
        options(),
    );
    let call = mcp_call(&item.file, &item.ctx, 0).expect("greet");
    assert_eq!(call.tool(), "hello");
    assert_eq!(
        call.args_json(),
        format!(r#"{{"who": "me", "k": "{SECRET}"}}"#)
    );
    assert_eq!(
        mcp_call(&item.file, &item.ctx, 2)
            .expect("blank")
            .args_json(),
        "{}"
    );
}

#[test]
fn broken_unknown_and_missing_calls_are_refused_without_the_value() {
    let item = mcp_item(
        ROOT,
        "http",
        &calls_under("http://127.0.0.1:1/mcp"),
        "",
        options(),
    );
    let e = mcp_call(&item.file, &item.ctx, 1).expect_err("not JSON");
    assert_eq!(
        e,
        ResolveError::McpArgsJson {
            index: 1,
            title: "broken".into(),
            hidden: None,
        }
    );
    assert_eq!(
        e.to_string(),
        "the arguments of call `broken` are not valid JSON"
    );
    let e = mcp_call(&item.file, &item.ctx, 3).expect_err("unknown variable");
    assert!(
        matches!(&e, ResolveError::UndefinedVariable { name, .. } if name == "nope"),
        "{e:?}"
    );
    let e = mcp_call(&item.file, &item.ctx, 4).expect_err("not an object");
    assert_eq!(
        e,
        ResolveError::McpArgsNotObject {
            index: 4,
            title: "list".into()
        }
    );
    assert_eq!(
        e.to_string(),
        "the arguments of call `list` must be a JSON object"
    );
    assert_eq!(
        mcp_call(&item.file, &item.ctx, 5).expect_err("past the end"),
        ResolveError::NoMessage { index: 5 }
    );
}

#[test]
fn typed_arguments_resolve_as_a_saved_call_titled_by_the_tool() {
    let item = mcp_item(
        ROOT,
        "http",
        &calls_under("http://127.0.0.1:1/mcp"),
        "",
        options(),
    );
    let call = mcp_call_text(&item.file, &item.ctx, "add", r#"{"a": "{{who}}"}"#).expect("typed");
    assert_eq!((call.tool(), call.args_json()), ("add", r#"{"a": "me"}"#));
    assert_eq!(
        mcp_call_text(&item.file, &item.ctx, "add", "")
            .expect("blank")
            .args_json(),
        "{}"
    );
    assert_eq!(
        mcp_call_text(&item.file, &item.ctx, "add", "[1]").expect_err("array"),
        ResolveError::McpArgsNotObject {
            index: 0,
            title: "add".into()
        }
    );
}

#[test]
fn other_kinds_are_refused() {
    let http = "info:\n  name: h\n  type: http\nhttp:\n  method: GET\n  url: http://127.0.0.1:1/\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("h.yml", http)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let file = request(&c, "h.yml");
    assert_eq!(
        mcp_call(file, &ctx, 0).expect_err("http"),
        ResolveError::NotMcp {
            kind: RequestKind::Http
        }
    );
    assert_eq!(
        mcp_call_text(file, &ctx, "add", "{}").expect_err("http"),
        ResolveError::NotMcp {
            kind: RequestKind::Http
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_the_arguments_never_reaches_the_log() {
    let server = mcp_server(McpScript::default()).await;
    let under = format!(
        "  url: \"{}\"\n  calls:\n    - title: sum\n      tool: add\n      arguments: {}\n",
        server.url,
        serde_json::to_string(r#"{"a": 1, "b": 2, "note": "{{token}}"}"#).expect("quote")
    );
    let item = mcp_item(ROOT, "http", &under, "", options());
    let session = open(&item).await;
    let call = mcp_call(&item.file, &item.ctx, 0).expect("resolves");
    let result = session.call(&call).await.expect("called");
    assert!(
        matches!(result.content.first(), Some(McpContent::Text { text }) if text == "3"),
        "{result:?}"
    );
    let events = session.events_since(0).events;
    let sent = events
        .iter()
        .find(|e| matches!(&e.kind, McpEventKind::Sent { method } if method.as_deref() == Some("tools/call")))
        .expect("the call was logged");
    assert!(sent.data.contains("note"), "{}", sent.data);
    assert!(
        events.iter().all(|e| !e.data.contains(SECRET)),
        "a log row leaks the secret"
    );
    session.close().await;
}
