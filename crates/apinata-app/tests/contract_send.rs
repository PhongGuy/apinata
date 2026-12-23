//! Sends with contract checks on: the result carries the checks; a load is shared, bounded
//! and kept; a description that cannot be loaded leaves the send unchecked but sent.

use crate::contract_cache::{BROKEN, GOOD, ON, PETS, SPEC, on_with, tree};
use crate::support;

use apinata_app::command::Command;
use apinata_app::contract_load::{FETCH_TIMEOUT, description_fetch};
use apinata_app::send_model::{SendModel, SendState};
use apinata_core::contract::{ContractCheckKind, ContractVerdict};
use apinata_core::import::SourceFetch;
use apinata_core::{Outcome, RequestResult};
use gpui_kit::{Entity, TestAppContext};
use std::sync::Arc;
use std::time::Duration;
use support::*;
use tempfile::TempDir;
use wiremock::{MockServer, ResponseTemplate};

/// Everything a finished checked send leaves behind; the fields keep the server and the
/// temporary folders alive.
pub struct Checked {
    pub server: MockServer,
    pub col: TempDir,
    pub _state: TempDir,
    pub ws: Entity<apinata_app::workspace::Workspace>,
    pub root: std::path::PathBuf,
    pub model: Entity<SendModel>,
    pub result: Arc<RequestResult>,
}

/// A server answering every request with `body` as JSON.
pub fn json_server(cx: &mut TestAppContext, body: &str) -> MockServer {
    let template = ResponseTemplate::new(200).set_body_raw(body.to_owned(), "application/json");
    mock_server(cx, template)
}

/// Sends `a.yml` of `s` again and waits for the result.
pub fn resend(cx: &mut TestAppContext, s: &Checked) -> Arc<RequestResult> {
    let root = s.root.clone();
    assert!(s.model.update(cx, |m, cx| m.send(&root, ip("a.yml"), cx)));
    finished(cx, &s.model)
}

/// Sends `a.yml` (calling `url`) of a collection with `extensions` and the description `spec`
/// to a server answering `body`, and waits for the result. `{uri}` in `url` is the server's
/// address, for a request whose URL starts with no variable.
pub fn sent(
    cx: &mut TestAppContext,
    body: &str,
    extensions: &str,
    spec: &str,
    url: &str,
) -> Checked {
    http_ready(cx);
    let server = json_server(cx, body);
    let url = url.replace("{uri}", &server.uri());
    let col = tree(&server.uri(), extensions, spec, &url);
    let (state, ws, root) = open_dir(cx, &col);
    let model = sender(cx, &ws);
    let r = root.clone();
    assert!(model.update(cx, |m, cx| m.send(&r, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    Checked {
        server,
        col,
        _state: state,
        ws,
        root,
        model,
        result,
    }
}

pub fn note(cx: &mut TestAppContext, s: &Checked) -> Option<String> {
    s.model
        .read_with(cx, |m, _| m.sent_contract_note().map(str::to_owned))
}

const UNREADABLE: &str =
    "Not checked: the OpenAPI description could not be read: there is no file at that path";

#[gpui_kit::test]
fn a_send_is_checked_when_the_setting_is_on(cx: &mut TestAppContext) {
    let s = sent(cx, GOOD, ON, SPEC, PETS);
    let report = s.result.contract.as_ref().expect("checked");
    assert_eq!(report.operation.as_deref(), Some("GET /pets"));
    assert_eq!(s.result.outcome, Outcome::Passed);
    assert_eq!(note(cx, &s), None);
}

#[gpui_kit::test]
fn a_body_that_breaks_the_schema_fails_the_send(cx: &mut TestAppContext) {
    let s = sent(cx, BROKEN, ON, SPEC, PETS);
    assert_eq!(s.result.outcome, Outcome::Failed);
    assert!(s.result.contract_failed());
}

#[gpui_kit::test]
fn a_send_is_not_checked_when_the_setting_is_off(cx: &mut TestAppContext) {
    let s = sent(cx, BROKEN, "", SPEC, PETS);
    assert!(s.result.contract.is_none());
    assert_eq!(s.result.outcome, Outcome::Passed);
    assert_eq!(note(cx, &s), None);
}

#[gpui_kit::test]
fn a_description_that_cannot_be_read_does_not_block_the_send(cx: &mut TestAppContext) {
    let s = sent(cx, GOOD, &on_with("missing.json"), SPEC, PETS);
    assert_eq!(served(cx, &s.server).len(), 1);
    assert!(s.result.contract.is_none());
    assert_eq!(s.result.outcome, Outcome::Passed);
    assert_eq!(note(cx, &s).as_deref(), Some(UNREADABLE));
    // Once the file is there, its changed stamp loads it without a retry.
    std::fs::write(s.col.path().join("missing.json"), SPEC).unwrap();
    assert!(resend(cx, &s).contract.is_some());
    assert_eq!(note(cx, &s), None);
}

#[gpui_kit::test]
fn a_loopback_link_is_fetched_once_for_many_sends(cx: &mut TestAppContext) {
    http_ready(cx);
    let specs = mock_server(cx, ResponseTemplate::new(200).set_body_string(SPEC));
    let s = sent(
        cx,
        BROKEN,
        &on_with(&format!("{}/openapi.json", specs.uri())),
        "unused",
        PETS,
    );
    assert!(s.result.contract_failed(), "{:?}", s.result.contract);
    assert!(resend(cx, &s).contract_failed());
    assert_eq!(served(cx, &specs), ["/openapi.json"]);
}

#[gpui_kit::test]
fn sends_started_together_share_one_fetch(cx: &mut TestAppContext) {
    http_ready(cx);
    let specs = mock_server(cx, ResponseTemplate::new(200).set_body_string(SPEC));
    let server = json_server(cx, BROKEN);
    let link = format!("{}/openapi.json", specs.uri());
    let col = tree(&server.uri(), &on_with(&link), "unused", PETS);
    let (_state, ws, root) = open_dir(cx, &col);
    let (one, two) = (sender(cx, &ws), sender(cx, &ws));
    for model in [&one, &two] {
        let r = root.clone();
        assert!(model.update(cx, |m, cx| m.send(&r, ip("a.yml"), cx)));
    }
    for model in [&one, &two] {
        assert!(finished(cx, model).contract_failed());
    }
    assert_eq!(served(cx, &specs).len(), 1);
}

#[gpui_kit::test]
fn a_cancelled_send_does_not_strand_the_load(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = json_server(cx, GOOD);
    let col = tree(&server.uri(), ON, SPEC, PETS);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = sender(cx, &ws);
    let start = |cx: &mut TestAppContext| {
        let r = root.clone();
        assert!(model.update(cx, |m, cx| m.send(&r, ip("a.yml"), cx)));
    };
    // Cancelled before the actor answered anything.
    start(cx);
    model.update(cx, |m, cx| m.cancel(cx));
    cx.run_until_parked();
    start(cx);
    assert!(finished(cx, &model).contract.is_some());
}

#[gpui_kit::test]
fn a_failed_fetch_is_kept_until_retried(cx: &mut TestAppContext) {
    http_ready(cx);
    let specs = mock_server(cx, ResponseTemplate::new(404));
    let s = sent(
        cx,
        GOOD,
        &on_with(&format!("{}/openapi.json", specs.uri())),
        "unused",
        PETS,
    );
    let text =
        "Not checked: the OpenAPI description could not be fetched: the server answered HTTP 404";
    assert_eq!(note(cx, &s).as_deref(), Some(text));
    assert_eq!(
        served(cx, &s.server).len(),
        1,
        "the request itself was sent"
    );
    assert!(resend(cx, &s).contract.is_none());
    assert_eq!(note(cx, &s).as_deref(), Some(text));
    assert_eq!(
        served(cx, &specs).len(),
        1,
        "a kept failure is not fetched again"
    );
    s.ws.update(cx, |w, cx| w.send(&s.root, Command::ContractRetry, cx));
    cx.run_until_parked();
    resend(cx, &s);
    assert_eq!(served(cx, &specs).len(), 2);
}

#[gpui_kit::test]
fn a_redirect_to_another_host_is_refused(cx: &mut TestAppContext) {
    http_ready(cx);
    // 192.0.2.1 is a documentation address; the policy refuses the hop before any request.
    let hop = ResponseTemplate::new(302).insert_header("Location", "http://192.0.2.1/openapi.json");
    let specs = mock_server(cx, hop);
    let s = sent(
        cx,
        GOOD,
        &on_with(&format!("{}/openapi.json", specs.uri())),
        "unused",
        PETS,
    );
    let note = note(cx, &s).expect("a note");
    assert!(
        note.starts_with("Not checked: the OpenAPI description could not be fetched: host `192.0.2.1` is not allowed"),
        "{note}"
    );
    assert_eq!(
        served(cx, &specs),
        ["/openapi.json"],
        "the hop is not retried"
    );
    assert_eq!(served(cx, &s.server).len(), 1);
}

#[gpui_kit::test]
fn a_link_on_another_host_is_not_fetched_where_nobody_can_be_asked(cx: &mut TestAppContext) {
    // No app state and no window: the gate cannot ask, so it refuses and records nothing.
    let s = sent(
        cx,
        GOOD,
        &on_with("https://specs.example.invalid/openapi.json?token=s3cr3t"),
        SPEC,
        PETS,
    );
    assert_eq!(
        note(cx, &s).as_deref(),
        Some(
            "Not checked: fetching the OpenAPI description from specs.example.invalid is not allowed"
        )
    );
    assert_eq!(served(cx, &s.server).len(), 1);
}

#[gpui_kit::test]
fn the_deepest_body_is_checked_on_a_bridge_worker(cx: &mut TestAppContext) {
    // 127 levels is the deepest JSON the body parser reads; each level costs the validator
    // an `items` step and a `$ref` step.
    let nest = r##"{"openapi":"3.0.3","info":{"title":"n","version":"1"},"paths":{"/pets":{"get":{"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Nest"}}}}}}}},"components":{"schemas":{"Nest":{"type":"array","items":{"$ref":"#/components/schemas/Nest"}}}}}"##;
    let body = format!("{}{}", "[".repeat(127), "]".repeat(127));
    let s = sent(cx, &body, ON, nest, PETS);
    let report = s.result.contract.as_ref().expect("checked");
    let check = (report.checks.iter())
        .find(|c| c.kind == ContractCheckKind::Body)
        .expect("a body check");
    assert_ne!(check.verdict, ContractVerdict::Fail, "{check:?}");
}

/// A collection checked against a slow description server, with one send of `a.yml` left
/// waiting on the fetch of the description.
struct Fetching {
    specs: MockServer,
    server: MockServer,
    _col: TempDir,
    _state: TempDir,
    ws: Entity<apinata_app::workspace::Workspace>,
    root: std::path::PathBuf,
    model: Entity<SendModel>,
}

fn start(cx: &mut TestAppContext, f: &Fetching) -> Entity<SendModel> {
    let model = sender(cx, &f.ws);
    let root = f.root.clone();
    assert!(model.update(cx, |m, cx| m.send(&root, ip("a.yml"), cx)));
    model
}

fn fetching(cx: &mut TestAppContext) -> Fetching {
    http_ready(cx);
    let slow = ResponseTemplate::new(200)
        .set_body_string(SPEC)
        .set_delay(Duration::from_millis(300));
    let specs = mock_server(cx, slow);
    let server = json_server(cx, BROKEN);
    let link = format!("{}/openapi.json", specs.uri());
    let col = tree(&server.uri(), &on_with(&link), "unused", PETS);
    let (state, ws, root) = open_dir(cx, &col);
    let model = sender(cx, &ws);
    let mut f = Fetching {
        specs,
        server,
        _col: col,
        _state: state,
        ws,
        root,
        model,
    };
    f.model = start(cx, &f);
    wait_real(cx, |cx| served(cx, &f.specs).len() == 1);
    f
}

#[gpui_kit::test]
fn a_send_cancelled_during_the_fetch_leaves_the_load_to_finish(cx: &mut TestAppContext) {
    let f = fetching(cx);
    f.model.update(cx, |m, cx| m.cancel(cx));
    assert!(
        f.model
            .read_with(cx, |m, _| matches!(m.state(), SendState::Cancelled))
    );
    // The next send is answered by the load the cancelled one started.
    let next = start(cx, &f);
    assert!(finished(cx, &next).contract_failed());
    assert_eq!(served(cx, &f.specs).len(), 1);
    assert_eq!(
        served(cx, &f.server).len(),
        1,
        "the cancelled request was not sent"
    );
}

#[gpui_kit::test]
fn a_closed_tab_does_not_strand_the_load(cx: &mut TestAppContext) {
    let mut f = fetching(cx);
    // Replacing the model drops the tab's send, task included, while the fetch runs.
    f.model = sender(cx, &f.ws);
    cx.run_until_parked();
    let next = start(cx, &f);
    assert!(finished(cx, &next).contract_failed());
    assert_eq!(served(cx, &f.specs).len(), 1);
    assert_eq!(served(cx, &f.server).len(), 1);
}

#[gpui_kit::test]
fn a_kept_failure_is_fetched_again_when_the_source_changes(cx: &mut TestAppContext) {
    http_ready(cx);
    let specs = mock_server(cx, ResponseTemplate::new(404));
    let s = sent(
        cx,
        GOOD,
        &on_with(&format!("{}/openapi.json", specs.uri())),
        "unused",
        PETS,
    );
    assert!(resend(cx, &s).contract.is_none());
    assert_eq!(served(cx, &specs), ["/openapi.json"]);
    // The collection file now names another link on the same server.
    let file = s.col.path().join("opencollection.yml");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("/openapi.json", "/v2.json")).unwrap();
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, Command::Reload(vec![file.clone()]), cx)
    });
    cx.run_until_parked();
    assert!(resend(cx, &s).contract.is_none());
    assert_eq!(served(cx, &specs), ["/openapi.json", "/v2.json"]);
    resend(cx, &s);
    assert_eq!(served(cx, &specs).len(), 2, "the new failure is kept too");
}

#[test]
fn the_fetch_is_bounded_in_time_and_size() {
    let fetch = description_fetch(SourceFetch::default(), "http://127.0.0.1:9/openapi.json");
    assert_eq!(fetch.timeout, FETCH_TIMEOUT);
    assert_eq!(fetch.max_bytes, 64 << 20);
}

#[test]
fn the_fetch_admits_the_configured_proxy() {
    let fetch = description_fetch(SourceFetch::default(), "http://127.0.0.1:9/openapi.json");
    let shown = format!("{fetch:?}");
    assert!(shown.contains("admit_proxy: true"), "{shown}");
    let plain = format!("{:?}", SourceFetch::default());
    assert!(plain.contains("admit_proxy: false"), "{plain}");
}

/// Re-checks `a.yml` of `s` and waits for the re-checked result.
fn rechecked(cx: &mut TestAppContext, s: &Checked) -> Arc<RequestResult> {
    let root = s.root.clone();
    s.model
        .update(cx, |m, cx| m.recheck(&root, ip("a.yml"), cx));
    wait_real(cx, |cx| s.model.read_with(cx, |m, _| m.is_rechecked()));
    s.model.read_with(cx, |m, _| match m.state() {
        SendState::Done(r) => r.clone(),
        _ => panic!("no result"),
    })
}

#[gpui_kit::test]
fn a_re_check_does_not_turn_a_contract_failure_green(cx: &mut TestAppContext) {
    let s = sent(cx, BROKEN, ON, SPEC, PETS);
    assert_eq!(s.result.outcome, Outcome::Failed);
    let after = rechecked(cx, &s);
    assert_eq!(after.outcome, Outcome::Failed);
    assert_eq!(after.contract, s.result.contract);
    assert_eq!(served(cx, &s.server).len(), 1, "a re-check sends nothing");
}

#[gpui_kit::test]
fn the_not_checked_note_survives_a_re_check(cx: &mut TestAppContext) {
    let s = sent(cx, GOOD, &on_with("missing.json"), SPEC, PETS);
    let after = rechecked(cx, &s);
    assert_eq!(after.outcome, Outcome::Passed);
    assert_eq!(note(cx, &s).as_deref(), Some(UNREADABLE));
}

#[test]
fn the_fetch_holds_a_link_to_its_address() {
    let fetch = description_fetch(
        SourceFetch::default(),
        "https://specs.example.com/openapi.json",
    );
    let shown = format!("{fetch:?}");
    assert!(shown.contains("same_origin: true"), "{shown}");
    let plain = format!("{:?}", SourceFetch::default());
    assert!(plain.contains("same_origin: false"), "{plain}");
}
