//! Connecting an MCP item over streamable HTTP: the server's identity, the opening of the
//! log, what the client advertises, and the network rules every connect obeys.

use crate::common::mcp::{connect, http_item, mcp_exec, mcp_item, open};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, bounded, dead_port};
use crate::network_support::{custom_proxy, http_proxy, root_with};
use apinata_core::{
    ContextOptions, ExecError, ExecOptions, Executor, McpDirection, McpError, McpEventKind,
};
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn a_connect_reports_the_server_and_logs_the_opening() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let info = s.server_info();
    assert_eq!(
        (info.name.as_str(), info.version.as_str()),
        ("fixture", "1.2.3")
    );
    assert_eq!(info.protocol_version, "2025-11-25");
    assert_eq!(info.instructions.as_deref(), Some("try add"));
    let events = s.events_since(0).events;
    let kinds: Vec<McpEventKind> = events.iter().map(|e| e.kind.clone()).collect();
    assert_eq!(
        kinds,
        vec![
            McpEventKind::Connecting,
            McpEventKind::Sent {
                method: Some("initialize".to_owned())
            },
            McpEventKind::Received { method: None },
            McpEventKind::Sent {
                method: Some("notifications/initialized".to_owned())
            },
            McpEventKind::Connected,
        ]
    );
    assert_eq!(events[0].data, server.url);
    assert_eq!(events[1].direction, McpDirection::Outgoing);
    assert_eq!(events[2].direction, McpDirection::Incoming);
    assert!(events[2].data.contains("\"fixture\""), "{}", events[2].data);
    assert_eq!(events[4].data, "fixture 1.2.3");
}

#[tokio::test]
async fn the_client_advertises_no_capabilities_and_the_initialize_protocol() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    assert_eq!(
        *server.seen.client_capabilities.lock().unwrap(),
        Some(json!({}))
    );
    let sent = &s.events_since(0).events[1].data;
    assert!(
        sent.contains("\"protocolVersion\":\"2025-11-25\""),
        "{sent}"
    );
}

#[tokio::test]
async fn the_connect_goes_through_the_collections_proxy() {
    let server = mcp_server(McpScript::default()).await;
    let proxy = http_proxy(None).await;
    let root = root_with(&custom_proxy(
        "http",
        "127.0.0.1",
        &proxy.port.to_string(),
        None,
        "",
    ));
    let under = format!("  url: \"{}\"\n", server.url);
    let it = mcp_item(&root, "http", &under, "", ContextOptions::new());
    let _s = open(&it).await;
    let line = format!("POST {} HTTP/1.1", server.url);
    assert!(
        proxy.seen.lines().contains(&line),
        "{:?}",
        proxy.seen.lines()
    );
}

#[tokio::test]
async fn a_host_the_policy_refuses_is_never_dialled() {
    let exec =
        Executor::new(ExecOptions::new().host_policy(Arc::new(|_: &str| false))).expect("executor");
    let it = http_item("http://192.0.2.1/mcp", "", "");
    let err = connect(&it, &exec).await.expect_err("refused");
    assert!(
        matches!(&err, McpError::Exec(ExecError::HostNotAllowed { host, .. }) if host == "192.0.2.1"),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_secret_in_the_host_is_refused_before_any_lookup() {
    let exec =
        Executor::new(ExecOptions::new().host_policy(Arc::new(|_: &str| true))).expect("executor");
    let options = ContextOptions::new().sensitive_env_var("host", "s3cr3t-h0st.test");
    let it = mcp_item(
        ROOT,
        "http",
        "  url: \"http://{{host}}/mcp\"\n",
        "",
        options,
    );
    let err = connect(&it, &exec).await.expect_err("refused");
    assert!(
        matches!(err, McpError::Exec(ExecError::SecretInHost { .. })),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_failed_connect_names_the_url_without_its_userinfo() {
    let port = dead_port();
    let it = http_item(
        &format!("http://ann:s3cr3t-pa55word@127.0.0.1:{port}/mcp"),
        "",
        "",
    );
    let err = bounded(connect(&it, &mcp_exec()))
        .await
        .expect_err("refused");
    let text = err.to_string();
    assert!(matches!(err, McpError::Connect { .. }), "{err:?}");
    assert!(!text.contains("s3cr3t-pa55word"), "{text}");
    assert!(
        text.contains(&format!("http://127.0.0.1:{port}/mcp")),
        "{text}"
    );
}

// A refused connect also carries a short line naming the server and the cause.
#[tokio::test]
async fn a_refused_connect_has_a_short_line_naming_the_server() {
    let port = dead_port();
    let it = http_item(&format!("http://127.0.0.1:{port}/mcp"), "", "");
    let err = bounded(connect(&it, &mcp_exec()))
        .await
        .expect_err("refused");
    assert_eq!(
        err.reach_failure().map(|r| r.to_string()),
        Some(format!(
            "Couldn't reach 127.0.0.1:{port}: connection refused"
        ))
    );
}

#[tokio::test]
async fn the_lists_come_back_whole() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let tools = s.list_tools().await.expect("tools");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["add", "fail", "slow", "ask", "whoami", "big"]);
    let schema: serde_json::Value =
        serde_json::from_str(&tools[0].input_schema_json).expect("json");
    assert_eq!(schema["properties"]["a"]["type"], "number");
    assert_eq!(tools[0].description.as_deref(), Some("Adds a and b"));

    let resources = s.list_resources().await.expect("resources");
    assert_eq!(resources.len(), 1);
    assert_eq!(
        (
            resources[0].uri.as_str(),
            resources[0].name.as_str(),
            resources[0].mime_type.as_deref()
        ),
        ("file:///readme.md", "readme", Some("text/markdown"))
    );

    let prompts = s.list_prompts().await.expect("prompts");
    assert_eq!(prompts[0].name, "summarise");
    let args: Vec<_> = (prompts[0].arguments.iter())
        .map(|a| (a.name.as_str(), a.required))
        .collect();
    assert_eq!(args, [("topic", true), ("style", false)]);
}

#[tokio::test]
async fn a_list_is_logged_as_sent_and_received() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let before = s.events_since(0).events.len() as u64;
    s.list_tools().await.expect("tools");
    let events = s.events_since(before).events;
    assert_eq!(
        events[0].kind,
        McpEventKind::Sent {
            method: Some("tools/list".to_owned())
        }
    );
    assert!(
        events.iter().any(
            |e| e.kind == McpEventKind::Received { method: None } && e.data.contains("\"add\"")
        )
    );
}

#[tokio::test]
async fn close_ends_the_session_once_and_later_requests_fail() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    bounded(s.close()).await;
    bounded(s.close()).await;
    let events = s.events_since(0).events;
    assert_eq!(events.last().map(|e| &e.kind), Some(&McpEventKind::Closed));
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == McpEventKind::Closed)
            .count(),
        1
    );
    assert!(matches!(s.list_tools().await, Err(McpError::Closed)));
}

#[tokio::test]
async fn a_server_that_pages_forever_is_cut_off_at_100_pages() {
    let server = mcp_server(McpScript {
        endless_pages: true,
        ..Default::default()
    })
    .await;
    let s = open(&http_item(&server.url, "", "")).await;
    let err = bounded(s.list_tools()).await.expect_err("endless");
    assert!(
        matches!(err, McpError::TooManyPages { max: 100 }),
        "{err:?}"
    );
    let sent = McpEventKind::Sent {
        method: Some("tools/list".to_owned()),
    };
    assert_eq!(
        s.events_since(0)
            .events
            .iter()
            .filter(|e| e.kind == sent)
            .count(),
        100
    );
}

#[tokio::test]
async fn changed_wakes_on_a_new_event_and_returns_at_once_once_closed() {
    let server = mcp_server(McpScript::default()).await;
    let s = Arc::new(open(&http_item(&server.url, "", "")).await);
    // Let any trailing opening rows land before choosing the seq to wait on.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let next = s.events_since(0).events.last().map_or(0, |e| e.seq + 1);
    // Nothing has happened past `next` yet, so the wait is still pending.
    let early = tokio::time::timeout(std::time::Duration::from_millis(100), s.changed(next)).await;
    assert!(early.is_err(), "no event at {next} yet");
    let waiter = {
        let s = Arc::clone(&s);
        tokio::spawn(async move { s.changed(next).await })
    };
    s.list_tools().await.expect("tools");
    bounded(waiter).await.expect("the waiter woke");
    // A seq already in the log returns at once.
    bounded(s.changed(0)).await;
    s.close().await;
    let end = s.events_since(0).events.last().map_or(0, |e| e.seq + 1);
    // Closed: nothing will ever reach `end + 5`, yet the wait returns.
    bounded(s.changed(end + 5)).await;
}
