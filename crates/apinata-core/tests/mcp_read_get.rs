//! Reading a resource and getting a prompt: contents and messages map to core types, a prompt's
//! arguments expand with their secrets masked in the log, and nothing is answered from a cache.

use crate::common::ROOT;
use crate::common::mcp::{drop_once_sent, http_item, mcp_item, open, saw_cancel};
use crate::common::mcp_json::json_server;
use crate::common::mcp_server::{McpScript, mcp_server};
use apinata_core::{
    ContextOptions, McpContent, McpError, McpEventKind, McpRole, ResolveError, mcp_prompt,
};

const SECRET: &str = "s3cr3t-value";

fn args(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[tokio::test]
async fn reading_a_resource_returns_its_text_contents() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let contents = s.read_resource("file:///readme.md").await.expect("read");
    assert_eq!(
        contents,
        vec![McpContent::Resource {
            uri: "file:///readme.md".into(),
            mime_type: Some("text/markdown".into()),
            text: Some("# Readme".into()),
        }]
    );
    let missing = s.read_resource("file:///nope").await.expect_err("unknown");
    assert!(matches!(missing, McpError::Server { .. }), "{missing:?}");
}

#[tokio::test]
async fn a_resource_with_a_ttl_is_read_fresh_each_time() {
    let server = json_server().await;
    let s = open(&http_item(&format!("{}/mcp", server.uri()), "", "")).await;
    let first = s.read_resource("file:///n").await.expect("first");
    let second = s.read_resource("file:///n").await.expect("second");
    assert_ne!(first, second, "the second read came from a cache");
}

#[tokio::test]
async fn get_prompt_masks_an_expanded_secret_in_the_sent_row() {
    let server = mcp_server(McpScript::default()).await;
    let under = format!("  url: \"{}\"\n", server.url);
    let options = ContextOptions::new().sensitive_env_var("token", SECRET);
    let item = mcp_item(ROOT, "http", &under, "", options);
    let p = mcp_prompt(
        &item.file,
        &item.ctx,
        "summarise",
        &args(&[("topic", "{{token}}")]),
    )
    .expect("resolves");
    assert_eq!(p.hidden(), [SECRET]);
    let s = open(&item).await;
    let r = s.get_prompt(&p).await.expect("prompt");
    assert_eq!(r.description.as_deref(), Some("Summarises a topic"));
    assert_eq!(r.messages.len(), 1);
    assert_eq!(r.messages[0].role, McpRole::User);
    assert_eq!(
        r.messages[0].content,
        McpContent::Text {
            text: format!("Summarise {SECRET}")
        }
    );
    let get = McpEventKind::Sent {
        method: Some("prompts/get".into()),
    };
    let sent: Vec<_> = (s.events_since(0).events.into_iter())
        .filter(|e| e.kind == get)
        .collect();
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].data.contains(SECRET), "{}", sent[0].data);
}

#[tokio::test]
async fn every_argument_given_is_sent() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let item = http_item(&server.url, "", "");
    let p = mcp_prompt(
        &item.file,
        &item.ctx,
        "summarise",
        &args(&[("topic", "rust"), ("style", "brief")]),
    )
    .expect("resolves");
    assert_eq!(p.name(), "summarise");
    let r = s.get_prompt(&p).await.expect("prompt");
    assert_eq!(r.messages.len(), 2);
    assert_eq!(r.messages[1].role, McpRole::Assistant);
    assert_eq!(
        r.messages[1].content,
        McpContent::Text {
            text: "style brief".into()
        }
    );
}

#[test]
fn an_undefined_variable_in_a_prompt_argument_fails_to_resolve() {
    let item = http_item("http://127.0.0.1:1/mcp", "", "");
    let err = mcp_prompt(
        &item.file,
        &item.ctx,
        "summarise",
        &args(&[("topic", "{{nope}}")]),
    )
    .expect_err("undefined");
    assert!(
        matches!(&err, ResolveError::UndefinedVariable { name, .. } if name == "nope"),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_dropped_read_is_cancelled_and_the_session_stays_open() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    drop_once_sent(&s, "resources/read", s.read_resource("file:///slow")).await;
    saw_cancel(&s, &server.seen).await;
    assert!(
        s.read_resource("file:///readme.md").await.is_ok(),
        "still open"
    );
}

#[tokio::test]
async fn a_dropped_prompt_get_is_cancelled_and_the_session_stays_open() {
    let server = mcp_server(McpScript::default()).await;
    let under = format!("  url: \"{}\"\n", server.url);
    let item = mcp_item(ROOT, "http", &under, "", ContextOptions::new());
    let s = open(&item).await;
    let p = mcp_prompt(&item.file, &item.ctx, "slow", &[]).expect("resolves");
    drop_once_sent(&s, "prompts/get", s.get_prompt(&p)).await;
    saw_cancel(&s, &server.seen).await;
    assert!(s.list_prompts().await.is_ok(), "still open");
}
