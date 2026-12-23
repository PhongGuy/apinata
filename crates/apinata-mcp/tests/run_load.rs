//! `run_load`: a load test over MCP, against local hosts only.

use crate::common;

use common::{ROOT, TestServer, request};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

pub(crate) async fn ok_mock() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

pub(crate) async fn start_one(file: &str) -> TestServer {
    TestServer::start(&[("opencollection.yml", ROOT), ("r.yml", file)]).await
}

fn scripted(url: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\nruntime:\n  scripts:\n    - type: before-request\n      code: |-\n        bru.setVar('x', 1)\n"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_load_run_returns_the_cli_report() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    let report = server
        .ok(
            "run_load",
            json!({"path": "", "users": 3, "duration_secs": 30, "iterations": 30}),
        )
        .await;
    assert_eq!(report["model"], "closed");
    assert_eq!(report["users"], 3);
    assert_eq!(report["iteration_limit"], 30);
    assert_eq!(report["duration_ms"], 30_000);
    assert_eq!(report["counts"]["sent"], 30);
    assert_eq!(report["counts"]["passed"], 30);
    assert_eq!(report["stop"]["reason"], "completed");
    assert!(report["latency_ms"]["p95"].is_number(), "{report}");
    assert_eq!(s.received_requests().await.expect("recorded").len(), 30);
}

#[tokio::test]
async fn a_remote_host_is_refused_before_anything_is_sent_or_filed() {
    let server = start_one(&request("r", 1, "GET", "http://api.example.com/ok")).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 2, "duration_secs": 5}),
        )
        .await;
    assert!(
        err.contains("run_load reaches only local hosts; not local: api.example.com."),
        "{err}"
    );
    assert!(server.inbox().pending().expect("inbox").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_found_only_after_the_token_fetch_is_refused_as_not_local() {
    // The token names the request's host, so only the post-fetch check can see it.
    let s = MockServer::start().await;
    let body = json!({"access_token": "api.remote.test", "token_type": "Bearer"});
    Mock::given(wiremock::matchers::path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&s)
        .await;
    let file = format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://{{{{$oauth2.main.access_token}}}}/r\"\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        s.uri()
    );
    let server = start_one(&file).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 5}),
        )
        .await;
    assert!(
        err.starts_with("run_load reaches only local hosts; not local: "),
        "{err}"
    );
    assert!(
        err.ends_with(
            ". The run stopped before any load request reached them, though requests to local \
             hosts such as a token fetch may have been sent. No approval was filed. Run it from \
             the Apinata app or the apinata CLI with --load-host."
        ),
        "{err}"
    );
    assert!(!err.contains("Nothing was sent"), "{err}");
    assert!(!err.contains("confirmed"), "{err}");
    assert!(!err.contains("api.remote.test"), "{err}");
    assert!(server.inbox().pending().expect("inbox").is_empty());
}

#[tokio::test]
async fn a_trusted_remote_host_is_still_refused() {
    let server = start_one(&request("r", 1, "GET", "http://api.example.com/ok")).await;
    server.trust("api.example.com");
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 5}),
        )
        .await;
    assert!(err.contains("reaches only local hosts"), "{err}");
}

#[tokio::test]
async fn a_remote_scripted_run_files_no_script_approval() {
    let server = start_one(&scripted("http://api.example.com/ok")).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 5}),
        )
        .await;
    assert!(err.contains("reaches only local hosts"), "{err}");
    assert!(server.inbox().pending_scripts().expect("inbox").is_empty());
}

#[tokio::test]
async fn a_local_scripted_run_asks_for_script_approval() {
    let s = ok_mock().await;
    let server = start_one(&scripted(&format!("{}/ok", s.uri()))).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 5}),
        )
        .await;
    assert!(err.contains("scripts need approval"), "{err}");
    assert_eq!(server.inbox().pending_scripts().expect("inbox").len(), 1);
    assert!(s.received_requests().await.expect("recorded").is_empty());
}

#[tokio::test]
async fn a_bad_ramp_up_is_refused_before_the_script_gate() {
    let s = ok_mock().await;
    let server = start_one(&scripted(&format!("{}/ok", s.uri()))).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 5, "ramp_up_secs": 5}),
        )
        .await;
    assert_eq!(err, "`ramp_up_secs` must be shorter than `duration_secs`");
    assert!(server.inbox().pending_scripts().expect("inbox").is_empty());
    assert!(s.received_requests().await.expect("recorded").is_empty());
}

#[tokio::test]
async fn a_secret_host_is_scrubbed_from_the_refusal() {
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: host\n    value: \"\"\n    secret: true\n",
        ),
        ("r.yml", &request("r", 1, "GET", "http://{{host}}/ok")),
    ])
    .await;
    server.set_secret("dev", "host", "hidden-origin.example");
    let err = server
        .err(
            "run_load",
            json!({"path": "", "environment": "dev", "users": 1, "duration_secs": 5}),
        )
        .await;
    assert!(err.contains("reaches only local hosts"), "{err}");
    assert!(!err.contains("hidden-origin.example"), "{err}");
}

#[tokio::test]
async fn a_pre_run_load_error_is_a_tool_error() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 5, "ramp_up_secs": 5}),
        )
        .await;
    assert!(err.contains("shorter"), "{err}");
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 65, "duration_secs": 5}),
        )
        .await;
    assert_eq!(err, "`users` must be 1 to 64");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_load_run_is_refused_while_one_runs() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    let first = server
        .start_call(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 3, "delay_ms": 10}),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 1}),
        )
        .await;
    assert_eq!(
        err,
        "a load run is already in progress on this server; wait for it to finish"
    );
    // The slot frees when the first call returns; poll rather than guess its end.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let result = server
            .call(
                "run_load",
                json!({"path": "", "users": 1, "duration_secs": 5, "iterations": 1}),
            )
            .await;
        if result.is_error != Some(true) {
            let report = result.structured_content.expect("report");
            assert_eq!(report["counts"]["sent"], 1);
            break;
        }
        assert!(Instant::now() < deadline, "the slot was never freed");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    drop(first);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fronted_host_header_is_refused_per_request() {
    let s = ok_mock().await;
    let file = format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/ok\"\n  headers:\n    - name: Host\n      value: \"other.test\"\n",
        s.uri()
    );
    let server = start_one(&file).await;
    let report = server
        .ok(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 5, "iterations": 3}),
        )
        .await;
    assert_eq!(report["counts"]["errored"], 3, "{report}");
    assert_eq!(report["errors"][0]["kind"], "refused", "{report}");
    assert!(s.received_requests().await.expect("recorded").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_tick_reports_progress() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    server
        .ok(
            "run_load",
            json!({"path": "", "users": 2, "duration_secs": 3, "delay_ms": 10}),
        )
        .await;
    let progress = server.progress();
    assert!(!progress.is_empty(), "no progress");
    for pair in progress.windows(2) {
        assert!(pair[1].progress > pair[0].progress, "{progress:?}");
    }
    assert!(progress.iter().all(|p| p.progress <= 3.0), "{progress:?}");
    let last = progress.last().expect("one");
    assert_eq!(last.total, Some(3.0));
    let message = last.message.as_deref().expect("message");
    assert!(message.contains("/2 users, "), "{message}");
    assert!(message.contains(" sent, "), "{message}");
    assert!(message.contains(" errored, p95 "), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_cancel_stops_the_users() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    let handle = server
        .start_call(
            "run_load",
            json!({"path": "", "users": 2, "duration_secs": 60, "delay_ms": 10}),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    handle.cancel(None).await.expect("cancel sent");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let after = s.received_requests().await.expect("recorded").len();
    assert!(after > 0);
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(s.received_requests().await.expect("recorded").len(), after);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn limits_come_back_as_verdicts_not_tool_errors() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    let report = server
        .ok(
            "run_load",
            json!({"path": "", "users": 2, "duration_secs": 30, "iterations": 4,
                   "max_p95_ms": 60000, "max_avg_ms": 60000, "max_error_rate_pct": 5,
                   "min_rps": 1000000}),
        )
        .await;
    let limits = report["limits"].as_array().expect("limits array");
    let got: Vec<(&str, bool)> = limits
        .iter()
        .map(|l| {
            (
                l["metric"].as_str().unwrap(),
                l["passed"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("p95_ms", true),
            ("mean_ms", true),
            ("error_rate", true),
            ("requests_per_second", false)
        ]
    );
    assert_eq!(limits[2]["limit"], 0.05);
}

#[tokio::test]
async fn a_bad_limit_is_refused_before_anything_is_sent() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 5, "min_rps": 0}),
        )
        .await;
    assert!(err.contains("`min_rps` must be above 0"), "{err}");
    assert!(s.received_requests().await.expect("recorded").is_empty());
    assert!(server.inbox().pending().expect("inbox").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_spike_reports_each_stage_and_no_timeline_by_default() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    let report = server
        .ok(
            "run_load",
            json!({"path": "", "users": 4, "duration_secs": 3,
            "profile": {"kind": "spike", "base_users": 1, "at_secs": 1, "for_secs": 1}}),
        )
        .await;
    assert_eq!(report["profile"]["kind"], "spike");
    assert_eq!(report["peak_users"], 4);
    let labels: Vec<Value> = report["by_stage"]
        .as_array()
        .expect("by_stage")
        .iter()
        .map(|r| r["stage"].clone())
        .collect();
    assert_eq!(labels, [json!(2), json!(4), json!("tail")]);
    assert!(report.get("timeline").is_none(), "{report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_asked_for_timeline_holds_at_most_60_points() {
    let s = ok_mock().await;
    let server = start_one(&request("r", 1, "GET", &format!("{}/ok", s.uri()))).await;
    let report = server
        .ok("run_load", json!({"path": "", "users": 1, "duration_secs": 300, "iterations": 5, "timeline": true}))
        .await;
    // 300 s plus the 10 s grace over 60 points rounds up to 6 s buckets.
    assert_eq!(report["timeline"]["bucket_ms"], 6000);
    let points = report["timeline"]["points"].as_array().expect("points");
    assert!(!points.is_empty() && points.len() <= 60, "{report}");
}

#[tokio::test]
async fn a_bad_profile_is_refused_before_the_script_gate() {
    let s = ok_mock().await;
    let server = start_one(&scripted(&format!("{}/ok", s.uri()))).await;
    let err = server
        .err(
            "run_load",
            json!({"path": "", "users": 2, "duration_secs": 10,
            "profile": {"kind": "stages", "stages": [{"secs": 0, "users": 3}]}}),
        )
        .await;
    assert_eq!(err, "stage 1 targets 3 users, more than the run's 2 users");
    assert!(server.inbox().pending_scripts().expect("inbox").is_empty());
    assert!(s.received_requests().await.expect("recorded").is_empty());
}

#[tokio::test]
async fn profile_and_timeline_are_optional_arguments() {
    let server = start_one(&request("r", 1, "GET", "http://127.0.0.1:9/ok")).await;
    let tools = server.tools().await;
    let tool = tools.iter().find(|t| t.name == "run_load").expect("listed");
    let props = tool.input_schema["properties"].as_object().expect("props");
    assert!(props.contains_key("profile") && props.contains_key("timeline"));
    let required = tool.input_schema.get("required").and_then(|r| r.as_array());
    assert!(!required.is_some_and(|r| r.iter().any(|n| n == "profile" || n == "timeline")));
}
