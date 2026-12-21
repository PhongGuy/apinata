//! `mock_start`'s `scenario` and `seed`, and the scenario and fault each `mock_hits` entry
//! reports.

use crate::common;

use common::{TestServer, http_get, port_of};
use serde_json::{Value, json};

/// A root declaring an always-failing, a slow, a one-call-limited and an invalid scenario.
const ROOT: &str = concat!(
    "opencollection: \"1.0.0\"\ninfo:\n  name: shop\nextensions:\n  apinata:\n    mockScenarios:\n",
    "      - name: flaky\n        errors: {status: 503, percent: 100}\n",
    "      - name: slow\n        latency: {min: 20, max: 40}\n",
    "      - name: limited\n        rateLimit: {limit: 1, window: 60}\n",
    "      - name: broken\n        errors: {status: 200, percent: 5}\n",
);

const PING: &str = concat!(
    "info:\n  name: Ping\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"/ping\"\n",
    "examples:\n  - name: ok\n    response:\n      status: 201\n"
);

async fn server() -> TestServer {
    TestServer::start(&[("opencollection.yml", ROOT), ("ping.yml", PING)]).await
}

/// Starts the mock under `scenario`, sends `calls` pings and returns the hit log.
async fn hits_under(scenario: &str, calls: usize) -> (Value, Vec<u16>) {
    let server = server().await;
    let started = server
        .ok("mock_start", json!({"scenario": scenario, "seed": 7}))
        .await;
    let port = port_of(started["url"].as_str().unwrap());
    let mut statuses = Vec::new();
    for _ in 0..calls {
        statuses.push(http_get(port, "/ping").await.0);
    }
    (server.ok("mock_hits", json!({})).await, statuses)
}

#[tokio::test]
async fn start_lists_the_usable_scenarios() {
    let server = server().await;
    let started = server.ok("mock_start", json!({})).await;
    assert_eq!(started["scenarios"], json!(["flaky", "slow", "limited"]));
    let warnings = started["warnings"].to_string();
    assert!(warnings.contains("broken"), "{warnings}");
}

#[tokio::test]
async fn an_error_scenario_injects_its_status_and_the_hit_names_it() {
    let (log, statuses) = hits_under("flaky", 1).await;
    assert_eq!(statuses, [503]);
    let hit = &log["hits"][0];
    assert_eq!(hit["status"], 503);
    assert_eq!(hit["scenario"], "flaky");
    assert_eq!(hit["fault"], json!({"kind": "error", "delay_ms": 0}));
}

#[tokio::test]
async fn a_latency_scenario_reports_its_delay_with_no_kind() {
    let (log, statuses) = hits_under("slow", 1).await;
    assert_eq!(statuses, [201]);
    let hit = &log["hits"][0];
    assert_eq!(hit["scenario"], "slow");
    assert_eq!(hit["fault"]["kind"], json!(null));
    let delay = hit["fault"]["delay_ms"].as_u64().expect("delay_ms");
    assert!((20..=40).contains(&delay), "{delay}");
}

#[tokio::test]
async fn a_call_over_the_limit_is_rate_limited() {
    let (log, statuses) = hits_under("limited", 2).await;
    assert_eq!(statuses, [201, 429]);
    assert_eq!(log["hits"][0]["scenario"], "limited");
    assert_eq!(log["hits"][0]["fault"], json!(null));
    assert_eq!(
        log["hits"][1]["fault"],
        json!({"kind": "rate_limited", "delay_ms": 0})
    );
}

#[tokio::test]
async fn without_a_scenario_hits_carry_none() {
    let server = server().await;
    let started = server.ok("mock_start", json!({})).await;
    http_get(port_of(started["url"].as_str().unwrap()), "/ping").await;
    let log = server.ok("mock_hits", json!({})).await;
    let hit = log["hits"][0].as_object().expect("hit");
    assert_eq!(hit.get("scenario"), Some(&json!(null)), "{log}");
    assert_eq!(hit.get("fault"), Some(&json!(null)), "{log}");
}

#[tokio::test]
async fn an_unknown_or_invalid_scenario_is_a_tool_error_naming_the_usable_ones() {
    let server = server().await;
    for name in ["nope", "broken"] {
        let message = server.err("mock_start", json!({"scenario": name})).await;
        assert!(message.contains(name), "{message}");
        assert!(message.contains("flaky, slow, limited"), "{message}");
    }
    // Nothing was left running, so a valid start succeeds.
    server.ok("mock_start", json!({"scenario": "flaky"})).await;
}

#[tokio::test]
async fn a_collection_without_scenarios_says_it_declares_none() {
    let server = TestServer::start(&[("opencollection.yml", common::ROOT)]).await;
    let message = server.err("mock_start", json!({"scenario": "flaky"})).await;
    assert!(message.contains("declares none"), "{message}");
}

#[tokio::test]
async fn the_input_schema_offers_scenario_and_seed() {
    let server = server().await;
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "mock_start")
        .expect("listed");
    let schema = serde_json::to_value(&tool.input_schema).expect("schema");
    let props = &schema["properties"];
    assert!(
        props["scenario"]["type"].to_string().contains("string"),
        "{schema}"
    );
    assert!(
        props["seed"]["type"].to_string().contains("integer"),
        "{schema}"
    );
}
