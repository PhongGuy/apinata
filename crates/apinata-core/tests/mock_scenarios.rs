use std::time::{Duration, Instant};

use apinata_core::mock::{MockError, MockFault, MockHandle, MockOptions, start};
use apinata_core::{Collection, ContextOptions, VarContext};

const SCENARIOS: &str = "  - name: flaky\n    errors: {status: 503, percent: 100}\n  - name: limited\n    rateLimit: {limit: 2, window: 60}\n  - name: slow\n    latency: {min: 20, max: 40}\n  - name: only-orders\n    errors: {status: 500, percent: 100}\n    routes: [\"GET /orders\"]\n  - name: broken\n    errors: {status: 200, percent: 5}\n";

const OK: &str = "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: json\n        data: '{\"ok\": true}'\n";

const WITH_503: &str = "examples:\n  - name: ok\n    response:\n      status: 200\n  - name: down\n    response:\n      status: 503\n      body:\n        type: json\n        data: '{\"saved\": \"down\"}'\n";

/// A root file declaring `scenarios`, given as a list indented by two spaces.
fn root(scenarios: &str) -> String {
    let scenarios: String = scenarios.lines().map(|l| format!("    {l}\n")).collect();
    format!(
        "opencollection: \"1.0.0\"\ninfo:\n  name: t\nextensions:\n  apinata:\n    mockScenarios:\n{scenarios}"
    )
}

fn req(name: &str, seq: u32, url: &str, examples: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{url}\"\n{examples}"
    )
}

fn open(root_text: &str) -> (tempfile::TempDir, Collection, VarContext) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("opencollection.yml"), root_text).unwrap();
    std::fs::write(dir.path().join("u.yml"), req("u", 1, "/users", OK)).unwrap();
    std::fs::write(dir.path().join("d.yml"), req("d", 2, "/down", WITH_503)).unwrap();
    std::fs::write(dir.path().join("o.yml"), req("o", 3, "/orders", OK)).unwrap();
    let c = Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    (dir, c, ctx)
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

async fn get(h: &MockHandle, path: &str, scenario: Option<&str>) -> reqwest::Response {
    let mut r = client().get(format!("http://{}{path}", h.addr()));
    if let Some(name) = scenario {
        r = r.header("x-mock-scenario", name);
    }
    r.send().await.unwrap()
}

#[tokio::test]
async fn the_valid_scenarios_are_listed_and_an_invalid_one_warns() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let h = start(&c, &ctx, MockOptions::new().port(0)).await.unwrap();
    assert_eq!(h.scenarios(), ["flaky", "limited", "slow", "only-orders"]);
    assert!(
        h.warnings()
            .iter()
            .any(|w| w.contains("broken") && w.contains("status")),
        "{:?}",
        h.warnings()
    );
}

#[tokio::test]
async fn an_unknown_or_invalid_scenario_is_refused_at_start_and_when_set() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let o = MockOptions::new().port(0);
    let unknown = start(&c, &ctx, o.clone().scenario(Some("nope".into()))).await;
    assert!(matches!(unknown, Err(MockError::UnknownScenario(n)) if n == "nope"));
    let invalid = start(&c, &ctx, o.clone().scenario(Some("broken".into()))).await;
    assert!(matches!(invalid, Err(MockError::InvalidScenario { .. })));

    let h = start(&c, &ctx, o).await.unwrap();
    assert!(matches!(
        h.set_scenario(Some("nope")),
        Err(MockError::UnknownScenario(_))
    ));
    assert!(matches!(
        h.set_scenario(Some("broken")),
        Err(MockError::InvalidScenario { .. })
    ));
    h.set_scenario(Some("flaky")).unwrap();
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 503);
    h.set_scenario(None).unwrap();
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 200);
}

#[tokio::test]
async fn the_header_selects_a_scenario_and_the_injected_error_names_it() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let h = start(&c, &ctx, MockOptions::new().port(0)).await.unwrap();
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 200);
    let r = get(&h, "/users", Some("flaky")).await;
    assert_eq!(r.status().as_u16(), 503);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["scenario"], "flaky", "{body}");
    let hit = h.hits().pop().unwrap();
    assert_eq!(hit.scenario.as_deref(), Some("flaky"));
    assert_eq!(hit.fault, Some(MockFault::Error));
    assert_eq!(hit.status, 503);
    assert!(
        hit.line().ends_with("[flaky: 503 injected]"),
        "{}",
        hit.line()
    );
}

#[tokio::test]
async fn the_header_beats_the_default_scenario() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let o = MockOptions::new().port(0).scenario(Some("flaky".into()));
    let h = start(&c, &ctx, o).await.unwrap();
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 503);
    assert_eq!(
        get(&h, "/users", Some("limited")).await.status().as_u16(),
        200
    );
}

#[tokio::test]
async fn an_injected_error_replays_the_routes_saved_example_with_that_status() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let h = start(&c, &ctx, MockOptions::new().port(0)).await.unwrap();
    let r = get(&h, "/down", Some("flaky")).await;
    assert_eq!(r.status().as_u16(), 503);
    assert_eq!(r.text().await.unwrap(), "{\"saved\": \"down\"}");
    let hit = h.hits().pop().unwrap();
    assert_eq!(hit.example.as_deref(), Some("down"));
    assert_eq!(hit.fault, Some(MockFault::Error));
}

#[tokio::test]
async fn an_unknown_header_value_gets_a_logged_400_listing_the_valid_names() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let h = start(&c, &ctx, MockOptions::new().port(0)).await.unwrap();
    let r = get(&h, "/users", Some("nope")).await;
    assert_eq!(r.status().as_u16(), 400);
    let text = r.text().await.unwrap();
    assert!(text.contains("nope") && text.contains("flaky") && text.contains("only-orders"));
    assert!(!text.contains("broken"), "{text}");
    let hit = h.hits().pop().unwrap();
    assert_eq!(hit.status, 400);
    assert!(
        hit.line().ends_with("400 (unknown scenario `nope`)"),
        "{}",
        hit.line()
    );
}

#[tokio::test]
async fn the_request_after_the_limit_gets_429_with_retry_after() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let o = MockOptions::new().port(0).scenario(Some("limited".into()));
    let h = start(&c, &ctx, o).await.unwrap();
    for _ in 0..2 {
        assert_eq!(get(&h, "/users", None).await.status().as_u16(), 200);
    }
    let r = get(&h, "/users", None).await;
    assert_eq!(r.status().as_u16(), 429);
    let after: u64 = r.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((59..=60).contains(&after), "{after}");
    let hit = h.hits().pop().unwrap();
    assert_eq!(hit.fault, Some(MockFault::RateLimited));
    assert!(
        hit.line().contains("[limited: 429 rate limited"),
        "{}",
        hit.line()
    );
}

#[tokio::test]
async fn scenario_latency_is_added_to_the_reply() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let o = MockOptions::new().port(0).seed(4);
    let h = start(&c, &ctx, o).await.unwrap();
    let t = Instant::now();
    assert_eq!(get(&h, "/users", Some("slow")).await.status().as_u16(), 200);
    assert!(
        t.elapsed() >= Duration::from_millis(20),
        "{:?}",
        t.elapsed()
    );
    let hit = h.hits().pop().unwrap();
    assert!((20..=40).contains(&hit.delay_ms), "{}", hit.delay_ms);
    assert_eq!(hit.fault, None);
    let tail = format!("[slow: +{}ms]", hit.delay_ms);
    assert!(hit.line().ends_with(&tail), "{}", hit.line());
}

#[tokio::test]
async fn a_routes_list_leaves_other_routes_alone() {
    let (_d, c, ctx) = open(&root(SCENARIOS));
    let o = MockOptions::new()
        .port(0)
        .scenario(Some("only-orders".into()));
    let h = start(&c, &ctx, o).await.unwrap();
    assert_eq!(get(&h, "/orders", None).await.status().as_u16(), 500);
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 200);
    assert_eq!(h.hits().pop().unwrap().scenario, None);
}

#[tokio::test]
async fn a_reload_keeps_the_counters_while_the_scenario_is_unchanged() {
    let (d, c, ctx) = open(&root(SCENARIOS));
    let o = MockOptions::new().port(0).scenario(Some("limited".into()));
    let mut h = start(&c, &ctx, o).await.unwrap();
    for _ in 0..2 {
        get(&h, "/users", None).await;
    }
    h.reload(&Collection::open(d.path()).unwrap(), &ctx);
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 429);

    // A changed definition starts counting again.
    let changed = SCENARIOS.replace("limit: 2", "limit: 1");
    std::fs::write(d.path().join("opencollection.yml"), root(&changed)).unwrap();
    h.reload(&Collection::open(d.path()).unwrap(), &ctx);
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 200);
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 429);
}

#[tokio::test]
async fn a_reload_that_removes_the_selected_scenario_clears_it_with_a_warning() {
    let (d, c, ctx) = open(&root(SCENARIOS));
    let o = MockOptions::new().port(0).scenario(Some("flaky".into()));
    let mut h = start(&c, &ctx, o).await.unwrap();
    let without = SCENARIOS.replace("name: flaky", "name: renamed");
    std::fs::write(d.path().join("opencollection.yml"), root(&without)).unwrap();
    h.reload(&Collection::open(d.path()).unwrap(), &ctx);
    assert!(
        h.warnings().iter().any(|w| w.contains("flaky")),
        "{:?}",
        h.warnings()
    );
    assert_eq!(get(&h, "/users", None).await.status().as_u16(), 200);
    assert!(h.scenarios().contains(&"renamed".to_string()));
}

#[test]
fn saving_the_collection_keeps_the_scenarios() {
    let (d, mut c, _ctx) = open(&root(SCENARIOS));
    c.file_mut().set_name("renamed");
    c.file_mut().save().expect("saves");
    let text = std::fs::read_to_string(d.path().join("opencollection.yml")).unwrap();
    assert!(text.contains("name: renamed"), "{text}");
    assert!(text.contains("mockScenarios"), "{text}");
    assert!(text.contains("GET /orders"), "{text}");
    assert!(text.contains("percent: 100"), "{text}");
    assert!(text.contains("window: 60"), "{text}");
}

#[tokio::test]
async fn invalid_scenarios_lists_only_the_broken_one_with_the_reason_start_gives() {
    let two = "  - name: flaky\n    errors: {status: 503, percent: 100}\n  - name: broken\n    errors: {status: 200, percent: 5}\n";
    let (_d, c, ctx) = open(&root(two));
    let invalid = apinata_core::mock::invalid_scenarios(&c);
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert_eq!(invalid[0].name(), "broken");
    let o = MockOptions::new().port(0).scenario(Some("broken".into()));
    match start(&c, &ctx, o).await {
        Err(MockError::InvalidScenario { name, reason, .. }) => {
            assert_eq!(name, "broken");
            assert_eq!(invalid[0].reason(), reason);
        }
        other => panic!("expected InvalidScenario, got {:?}", other.err()),
    }
}
