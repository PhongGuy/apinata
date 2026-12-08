//! What a server declares it offers, the fixture's failure switches, and that no list is ever
//! answered from a client-side cache.

use crate::common::mcp::{http_item, open};
use crate::common::mcp_json::json_server;
use crate::common::mcp_server::{McpScript, mcp_server};
use apinata_core::{McpError, McpOffers};

#[tokio::test]
async fn a_server_declaring_everything_offers_all_three_lists() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    assert_eq!(s.server_info().offers, McpOffers::new(true, true, true));
}

#[tokio::test]
async fn an_undeclared_capability_reports_not_offered() {
    let server = mcp_server(McpScript {
        tools_only: true,
        ..Default::default()
    })
    .await;
    let s = open(&http_item(&server.url, "", "")).await;
    assert_eq!(s.server_info().offers, McpOffers::new(true, false, false));
}

#[tokio::test]
async fn the_failure_switches_answer_with_their_codes() {
    let server = mcp_server(McpScript {
        prompts_fail: true,
        resources_missing: true,
        ..Default::default()
    })
    .await;
    let s = open(&http_item(&server.url, "", "")).await;
    let missing = s.list_resources().await.expect_err("missing");
    assert!(
        matches!(missing, McpError::Server { code: -32601, .. }),
        "{missing:?}"
    );
    let broken = s.list_prompts().await.expect_err("broken");
    assert!(
        matches!(broken, McpError::Server { code: -32603, .. }),
        "{broken:?}"
    );
    assert!(!s.list_tools().await.expect("tools").is_empty());
}

#[tokio::test]
async fn a_list_with_a_ttl_is_fetched_fresh_each_time() {
    let server = json_server().await;
    let s = open(&http_item(&format!("{}/mcp", server.uri()), "", "")).await;
    let first = s.list_resources().await.expect("first")[0].name.clone();
    let second = s.list_resources().await.expect("second")[0].name.clone();
    assert_ne!(first, second, "the second list came from a cache");
}
