//! The question before a description is fetched from another host, its kept answers, and
//! runs with contract checks on.

use crate::contract_cache::{BROKEN, GOOD, ON, PETS, SPEC, on_with, tree};
use crate::contract_send::json_server;
use crate::support;

use apinata_app::command::Command;
use apinata_app::runner_model::{RowState, RunState, RunnerModel};
use apinata_app::send_model::SendModel;
use apinata_app::settings::{ProxyMode, ProxyPrefs, Settings};
use apinata_core::DescriptionOrigin;
use apinata_core::{MemoryStore, Outcome, ScriptTrust};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::path::PathBuf;
use std::time::Duration;
use support::*;
use wiremock::{MockServer, ResponseTemplate};

pub const HOST: &str = "specs.example.invalid";
// Plain http, so the fetch reaches the loopback proxy as one request and nothing is looked up.
pub const LINK: &str = "http://specs.example.invalid/openapi.json?token=s3cr3t";
pub const REFUSED: &str =
    "Not checked: fetching the OpenAPI description from specs.example.invalid is not allowed";

/// Settings under which every request to a host other than 127.0.0.1 goes to `specs`, a
/// loopback server standing in for the description's host: what it received is what was
/// fetched.
pub fn through(specs: &MockServer) -> Settings {
    let addr = specs.address();
    let mut settings = test_settings();
    settings.proxy = ProxyPrefs {
        mode: ProxyMode::Manual,
        protocol: "http".into(),
        host: addr.ip().to_string(),
        port: addr.port().to_string(),
        username: String::new(),
        bypass: "127.0.0.1".into(),
        pac_source: String::new(),
    };
    settings
}

pub struct App {
    pub s: Started,
    pub _col: tempfile::TempDir,
    pub trust: PathBuf,
    pub server: MockServer,
    pub specs: MockServer,
    pub model: Entity<SendModel>,
}

/// The real app over a collection whose description is `LINK`, with one send model. The
/// API answers `body`; a fetch of the description is answered with `description`.
pub fn app_serving(cx: &mut TestAppContext, body: &str, description: ResponseTemplate) -> App {
    app_over(cx, body, description, &on_with(LINK))
}

/// `app_serving` over a collection whose root file holds `extensions` as its Contract setting.
pub fn app_over(
    cx: &mut TestAppContext,
    body: &str,
    description: ResponseTemplate,
    extensions: &str,
) -> App {
    http_ready(cx);
    let server = json_server(cx, body);
    let specs = mock_server(cx, description);
    let col = tree(&server.uri(), extensions, SPEC, PETS);
    std::fs::write(col.path().join("b.yml"), request("b", PETS)).unwrap();
    let trust = std::cell::RefCell::new(PathBuf::new());
    let settings = through(&specs);
    let s = started_with(cx, &col, |paths| {
        apinata_app::persist::save_json(&paths.settings, &settings).unwrap();
        *trust.borrow_mut() = paths.script_trust.clone();
    });
    network_installed(cx);
    let model = sender(cx, &s.ws);
    App {
        s,
        _col: col,
        trust: trust.into_inner(),
        server,
        specs,
        model,
    }
}

pub fn app(cx: &mut TestAppContext) -> App {
    app_serving(cx, GOOD, ResponseTemplate::new(404))
}

pub fn start_send(cx: &mut TestAppContext, a: &App) {
    let root = a.s.root.clone();
    assert!(a.model.update(cx, |m, cx| m.send(&root, ip("a.yml"), cx)));
}

pub fn asked(cx: &mut TestAppContext, a: &App) -> bool {
    frame(cx, a.s.win);
    present(cx, a.s.win, "contract-fetch-allow")
}

pub fn answer(cx: &mut TestAppContext, a: &App, id: &'static str) {
    frame(cx, a.s.win);
    cx.update_window(a.s.win, |_, w, cx| w.click(id, cx))
        .unwrap();
    cx.run_until_parked();
}

pub fn kept(a: &App) -> Option<bool> {
    kept_for(a, LINK)
}

/// The origin of `link`, for the trust file's answers.
pub fn origin(link: &str) -> DescriptionOrigin {
    DescriptionOrigin::of(link).unwrap_or_else(|| panic!("no origin for {link}"))
}

/// The fetch answer the trust file keeps for `link`'s address.
pub fn kept_for(a: &App, link: &str) -> Option<bool> {
    let origin = origin(link);
    ScriptTrust::load(&a.trust)
        .ok()
        .and_then(|t| t.contract_fetch_origin(&a.s.root, &origin))
}

/// Another program writes the collection file with `link` as its description, and the
/// collection reloads it.
pub fn arrives(cx: &mut TestAppContext, a: &App, link: &str) {
    let file = a.s.root.join("opencollection.yml");
    std::fs::write(&file, format!("{ROOT}{}", on_with(link))).unwrap();
    let reload = Command::Reload(vec![file]);
    a.s.ws.update(cx, |w, cx| w.send(&a.s.root, reload, cx));
    cx.run_until_parked();
}

/// What the trust file keeps for `LINK`'s address each time the app's approvals tell their
/// views to look again, oldest first.
pub fn told(
    cx: &mut TestAppContext,
    a: &App,
) -> std::rc::Rc<std::cell::RefCell<Vec<Option<bool>>>> {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (log, trust, root) = (seen.clone(), a.trust.clone(), a.s.root.clone());
    cx.update(|cx| {
        let approvals = cx.global::<apinata_app::app::AppState>().approvals.clone();
        cx.observe(&approvals, move |_, _| {
            let kept = ScriptTrust::load(&trust)
                .ok()
                .and_then(|t| t.contract_fetch_origin(&root, &origin(LINK)));
            log.borrow_mut().push(kept);
        })
        .detach();
    });
    seen
}

#[gpui_kit::test]
fn a_kept_answer_tells_the_views_once_it_is_written(cx: &mut TestAppContext) {
    for (button, answered) in [
        ("contract-fetch-allow", true),
        ("contract-fetch-never", false),
    ] {
        let a = app(cx);
        let seen = told(cx, &a);
        start_send(cx, &a);
        wait_real(cx, |cx| asked(cx, &a));
        assert!(!seen.borrow().contains(&Some(answered)), "{button}");
        answer(cx, &a, button);
        finished(cx, &a.model);
        cx.run_until_parked();
        assert!(seen.borrow().contains(&Some(answered)), "{button}");
    }
}

/// Every description fetch that reached the stand-in server, as the host it was asked for
/// and the path.
pub fn fetched(cx: &mut TestAppContext, a: &App) -> Vec<(String, String)> {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let requests = handle
        .block_on(a.specs.received_requests())
        .unwrap_or_default();
    let host = |r: &wiremock::Request| {
        let named = r.headers.get("host").and_then(|h| h.to_str().ok());
        named.unwrap_or_default().to_owned()
    };
    (requests.iter())
        .map(|r| (host(r), r.url.path().to_owned()))
        .collect()
}

fn note(cx: &mut TestAppContext, a: &App) -> Option<String> {
    a.model
        .read_with(cx, |m, _| m.sent_contract_note().map(str::to_owned))
}

/// Holds the open question for a while and asserts that neither the description's host nor
/// the API received anything in that time.
#[track_caller]
pub fn nothing_goes_out_while_asked(cx: &mut TestAppContext, a: &App) {
    let until = std::time::Instant::now() + Duration::from_millis(300);
    while std::time::Instant::now() < until {
        cx.run_until_parked();
        assert!(
            served(cx, &a.specs).is_empty(),
            "the description is not fetched before the answer"
        );
        assert!(
            served(cx, &a.server).is_empty(),
            "nothing is sent before the answer"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(asked(cx, a), "the question is still open");
}

#[gpui_kit::test]
fn a_link_on_another_host_asks_first_and_not_now_sends_unchecked(cx: &mut TestAppContext) {
    let a = app(cx);
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    nothing_goes_out_while_asked(cx, &a);
    answer(cx, &a, "contract-fetch-skip");
    let result = finished(cx, &a.model);
    assert!(result.contract.is_none());
    assert_eq!(result.outcome, Outcome::Passed);
    assert_eq!(note(cx, &a).as_deref(), Some(REFUSED));
    assert_eq!(kept(&a), None, "not now is not remembered");
    // The refusal is kept for the session: the next send does not ask again.
    start_send(cx, &a);
    finished(cx, &a.model);
    assert!(!asked(cx, &a));
    assert_eq!(served(cx, &a.server).len(), 2);
    assert!(served(cx, &a.specs).is_empty(), "not now fetches nothing");
}

#[gpui_kit::test]
fn a_dismissed_question_fetches_nothing_and_records_nothing(cx: &mut TestAppContext) {
    let a = app(cx);
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    cx.update_window(a.s.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    let result = finished(cx, &a.model);
    assert!(result.contract.is_none());
    assert_eq!(note(cx, &a).as_deref(), Some(REFUSED));
    assert!(!asked(cx, &a));
    assert_eq!(kept(&a), None, "a dismissal is not remembered");
    assert!(served(cx, &a.specs).is_empty());
    assert_eq!(served(cx, &a.server).len(), 1);
}

#[gpui_kit::test]
fn never_is_remembered_for_the_host(cx: &mut TestAppContext) {
    let a = app(cx);
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    answer(cx, &a, "contract-fetch-never");
    finished(cx, &a.model);
    assert_eq!(note(cx, &a).as_deref(), Some(REFUSED));
    wait_real(cx, |_| kept(&a) == Some(false));
    // Even after a retry the kept answer refuses without asking.
    a.s.ws.update(cx, |w, cx| {
        w.send(&a.s.root, apinata_app::command::Command::ContractRetry, cx)
    });
    cx.run_until_parked();
    start_send(cx, &a);
    finished(cx, &a.model);
    assert!(!asked(cx, &a));
    assert_eq!(note(cx, &a).as_deref(), Some(REFUSED));
    assert!(served(cx, &a.specs).is_empty(), "never fetches nothing");
    assert_eq!(served(cx, &a.server).len(), 2);
}

#[gpui_kit::test]
fn fetch_is_remembered_and_the_fetch_is_tried(cx: &mut TestAppContext) {
    let a = app(cx);
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    assert!(served(cx, &a.specs).is_empty());
    answer(cx, &a, "contract-fetch-allow");
    finished(cx, &a.model);
    wait_real(cx, |_| kept(&a) == Some(true));
    // The host answers 404, so the allowed fetch fails as a fetch.
    let note = note(cx, &a).expect("a note");
    assert!(
        note.starts_with("Not checked: the OpenAPI description could not be fetched: "),
        "{note}"
    );
    assert!(!note.contains("s3cr3t"), "{note}");
    assert_eq!(served(cx, &a.specs), ["/openapi.json"]);
    assert_eq!(served(cx, &a.server).len(), 1);
}

#[gpui_kit::test]
fn an_allowed_host_is_fetched_without_asking_again(cx: &mut TestAppContext) {
    let a = app_serving(cx, BROKEN, ResponseTemplate::new(200).set_body_string(SPEC));
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    answer(cx, &a, "contract-fetch-allow");
    assert!(finished(cx, &a.model).contract_failed());
    assert_eq!(kept(&a), Some(true));
    // A retry loads again: the kept answer fetches without a question.
    a.s.ws.update(cx, |w, cx| {
        w.send(&a.s.root, apinata_app::command::Command::ContractRetry, cx)
    });
    cx.run_until_parked();
    start_send(cx, &a);
    assert!(finished(cx, &a.model).contract_failed());
    assert!(!asked(cx, &a));
    assert_eq!(served(cx, &a.specs).len(), 2);
}

#[gpui_kit::test]
fn sends_waiting_on_one_question_get_one_question(cx: &mut TestAppContext) {
    let a = app(cx);
    let other = sender(cx, &a.s.ws);
    start_send(cx, &a);
    let root = a.s.root.clone();
    assert!(other.update(cx, |m, cx| m.send(&root, ip("b.yml"), cx)));
    wait_real(cx, |cx| asked(cx, &a));
    nothing_goes_out_while_asked(cx, &a);
    answer(cx, &a, "contract-fetch-skip");
    // One answer serves both; a second question would still be open.
    for model in [&a.model, &other] {
        assert!(finished(cx, model).contract.is_none());
    }
    assert!(!asked(cx, &a));
    assert_eq!(note(cx, &a).as_deref(), Some(REFUSED));
    assert!(served(cx, &a.specs).is_empty());
    assert_eq!(served(cx, &a.server).len(), 2);
}

#[gpui_kit::test]
fn a_run_asks_once_before_its_first_request(cx: &mut TestAppContext) {
    let a = app(cx);
    let (ws, root) = (a.s.ws.clone(), a.s.root.clone());
    let m = cx.new(|_| RunnerModel::new(ws, root, apinata_core::ItemPath::root()));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| asked(cx, &a));
    nothing_goes_out_while_asked(cx, &a);
    answer(cx, &a, "contract-fetch-skip");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    // Both requests ran unchecked on the one answer.
    assert!(!asked(cx, &a));
    m.read_with(cx, |m, _| {
        assert!(
            matches!(m.state(), RunState::Finished(_)),
            "{:?}",
            m.state()
        );
        assert_eq!(m.rows().len(), 2);
        assert_eq!(m.contract_note(), Some(REFUSED));
    });
    assert_eq!(served(cx, &a.server).len(), 2);
    assert!(served(cx, &a.specs).is_empty());
    assert_eq!(kept(&a), None);
}

#[gpui_kit::test]
fn a_run_fetches_an_allowed_link_once(cx: &mut TestAppContext) {
    let a = app_serving(cx, GOOD, ResponseTemplate::new(200).set_body_string(SPEC));
    let (ws, root) = (a.s.ws.clone(), a.s.root.clone());
    let m = cx.new(|_| RunnerModel::new(ws, root, apinata_core::ItemPath::root()));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| asked(cx, &a));
    answer(cx, &a, "contract-fetch-allow");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    assert!(!asked(cx, &a));
    m.read_with(cx, |m, _| {
        for row in m.rows() {
            let RowState::Done(r) = &row.state else {
                panic!("not done");
            };
            assert!(r.contract.is_some());
        }
        assert_eq!(m.rows().len(), 2);
        assert_eq!(m.contract_note(), None);
    });
    assert_eq!(served(cx, &a.specs), ["/openapi.json"]);
    assert_eq!(kept(&a), Some(true));
}

#[gpui_kit::test]
fn a_link_is_not_fetched_where_nobody_can_be_asked(cx: &mut TestAppContext) {
    // No app state and no window: the load cannot ask, so it refuses.
    cx.executor().allow_parking();
    cx.update(apinata_app::tokio_bridge::init);
    let specs = mock_server(cx, ResponseTemplate::new(200).set_body_string(SPEC));
    let store = MemoryStore::new();
    cx.update(|cx| apinata_app::executor::install(&through(&specs), &store, cx))
        .unwrap();
    let server = json_server(cx, GOOD);
    let col = tree(&server.uri(), &on_with(LINK), SPEC, PETS);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = sender(cx, &ws);
    assert!(model.update(cx, |m, cx| m.send(&root, ip("a.yml"), cx)));
    assert!(finished(cx, &model).contract.is_none());
    let note = model.read_with(cx, |m, _| m.sent_contract_note().map(str::to_owned));
    assert_eq!(note.as_deref(), Some(REFUSED));
    assert!(served(cx, &specs).is_empty());
    assert_eq!(served(cx, &server).len(), 1);
}

#[gpui_kit::test]
fn a_run_checks_each_request_and_a_failed_load_runs_unchecked(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = json_server(cx, BROKEN);
    let run = |cx: &mut TestAppContext, extensions: &str| {
        let col = tree(&server.uri(), extensions, SPEC, PETS);
        let (state, ws, root) = open_dir(cx, &col);
        let m = cx.new(|_| RunnerModel::new(ws, root, apinata_core::ItemPath::root()));
        assert!(m.update(cx, |m, cx| m.start(cx)));
        wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
        (m, col, state)
    };
    let (m, _col, _state) = run(cx, ON);
    m.read_with(cx, |m, _| {
        let RunState::Finished(summary) = m.state() else {
            panic!("{:?}", m.state());
        };
        assert_eq!((summary.contract_passed, summary.contract_failed), (2, 1));
        let RowState::Done(r) = &m.rows()[0].state else {
            panic!("not done");
        };
        assert_eq!(r.outcome, Outcome::Failed);
        assert_eq!(m.contract_note(), None);
    });
    let (m, _col, _state) = run(cx, &on_with("missing.json"));
    m.read_with(cx, |m, _| {
        let RowState::Done(r) = &m.rows()[0].state else {
            panic!("not done");
        };
        assert!(r.contract.is_none());
        assert_eq!(r.outcome, Outcome::Passed);
        assert_eq!(
            m.contract_note(),
            Some(
                "Not checked: the OpenAPI description could not be read: there is no file at that path"
            )
        );
    });
    assert_eq!(served(cx, &server).len(), 2);
}

pub const OTHER_PORT: &str = "http://specs.example.invalid:8081/openapi.json";
pub const HTTPS_LINK: &str = "https://specs.example.invalid/openapi.json";

#[gpui_kit::test]
fn an_allowed_address_covers_another_path_but_not_another_port_or_https(cx: &mut TestAppContext) {
    let a = app(cx);
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    answer(cx, &a, "contract-fetch-allow");
    finished(cx, &a.model);
    wait_real(cx, |_| kept(&a) == Some(true));
    arrives(cx, &a, "http://specs.example.invalid/v2/openapi.json");
    start_send(cx, &a);
    finished(cx, &a.model);
    assert!(
        !asked(cx, &a),
        "another path on the address is not asked about"
    );
    let fetched_path = |p: &str| (HOST.to_owned(), p.to_owned());
    let two = vec![
        fetched_path("/openapi.json"),
        fetched_path("/v2/openapi.json"),
    ];
    assert_eq!(fetched(cx, &a), two);
    for link in [OTHER_PORT, HTTPS_LINK] {
        arrives(cx, &a, link);
        start_send(cx, &a);
        wait_real(cx, |cx| asked(cx, &a));
        nothing_more_goes_out_while_asked(cx, &a, &two);
        answer(cx, &a, "contract-fetch-skip");
        finished(cx, &a.model);
        assert_eq!(note(cx, &a).as_deref(), Some(REFUSED), "{link}");
        // Asked once: the session keeps the Not now.
        start_send(cx, &a);
        finished(cx, &a.model);
        assert!(!asked(cx, &a), "{link}");
        assert_eq!(kept_for(&a, link), None, "{link}");
    }
    assert_eq!(fetched(cx, &a), two);
}

/// Holds the open question a while and asserts no description fetch beyond `before` went out.
#[track_caller]
fn nothing_more_goes_out_while_asked(
    cx: &mut TestAppContext,
    a: &App,
    before: &[(String, String)],
) {
    let until = std::time::Instant::now() + Duration::from_millis(300);
    while std::time::Instant::now() < until {
        cx.run_until_parked();
        assert_eq!(
            fetched(cx, a),
            before,
            "nothing is fetched before the answer"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(asked(cx, a), "the question is still open");
}

#[gpui_kit::test]
fn never_refuses_another_port_on_the_host_without_asking(cx: &mut TestAppContext) {
    let a = app(cx);
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    answer(cx, &a, "contract-fetch-never");
    finished(cx, &a.model);
    wait_real(cx, |_| kept(&a) == Some(false));
    for link in [OTHER_PORT, HTTPS_LINK] {
        arrives(cx, &a, link);
        start_send(cx, &a);
        finished(cx, &a.model);
        assert!(!asked(cx, &a), "{link}");
        assert_eq!(note(cx, &a).as_deref(), Some(REFUSED), "{link}");
    }
    assert!(served(cx, &a.specs).is_empty(), "never fetches nothing");
}

#[gpui_kit::test]
fn an_allowance_an_older_build_kept_for_the_host_asks_once(cx: &mut TestAppContext) {
    let a = app_serving(cx, BROKEN, ResponseTemplate::new(200).set_body_string(SPEC));
    let (trust, root) = (a.trust.clone(), a.s.root.clone());
    ScriptTrust::update(&trust, |t| {
        t.set_contract_fetch_origin(&root, &origin(LINK), Some(false))
    })
    .unwrap();
    // The older build's file: the same host entry, answered yes.
    let text = std::fs::read_to_string(&trust).unwrap();
    let (no, yes) = (
        "\"specs.example.invalid\": false",
        "\"specs.example.invalid\": true",
    );
    assert!(text.contains(no), "{text}");
    std::fs::write(&trust, text.replace(no, yes)).unwrap();
    assert_eq!(
        kept(&a),
        None,
        "a yes for the host is no answer for an address"
    );
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    answer(cx, &a, "contract-fetch-allow");
    assert!(finished(cx, &a.model).contract_failed());
    wait_real(cx, |_| kept(&a) == Some(true));
    let text = std::fs::read_to_string(&trust).unwrap();
    assert!(!text.contains("\"contract_hosts\""), "{text}");
    a.s.ws
        .update(cx, |w, cx| w.send(&a.s.root, Command::ContractRetry, cx));
    cx.run_until_parked();
    start_send(cx, &a);
    assert!(finished(cx, &a.model).contract_failed());
    assert!(!asked(cx, &a), "asked once, then not again");
    assert_eq!(served(cx, &a.specs).len(), 2);
}

#[gpui_kit::test]
fn a_link_with_user_info_is_no_address_and_is_never_asked_about(cx: &mut TestAppContext) {
    let description = ResponseTemplate::new(200).set_body_string(SPEC);
    let link = "http://user:pw@specs.example.invalid/openapi.json";
    let a = app_over(cx, GOOD, description, &on_with(link));
    start_send(cx, &a);
    assert!(finished(cx, &a.model).contract.is_none());
    assert!(!asked(cx, &a));
    let invalid = "Not checked: the OpenAPI description could not be fetched: not a valid URL";
    assert_eq!(note(cx, &a).as_deref(), Some(invalid));
    assert!(served(cx, &a.specs).is_empty());
}

/// Writes the script trust file by hand: `hosts` as the refusals, beside an allowance for
/// `LINK`'s address.
fn refused_by_hand(a: &App, hosts: serde_json::Value) {
    let root = std::fs::canonicalize(&a.s.root).unwrap();
    let mut file = serde_json::json!({"version": 1, "collections": {}});
    file["collections"][root.to_string_lossy().as_ref()] = serde_json::json!({
        "contract_hosts": hosts,
        "contract_origins": ["http://specs.example.invalid"]
    });
    std::fs::create_dir_all(a.trust.parent().unwrap()).unwrap();
    std::fs::write(&a.trust, file.to_string()).unwrap();
}

#[gpui_kit::test]
fn a_never_written_by_hand_refuses_without_a_fetch(cx: &mut TestAppContext) {
    let a = app(cx);
    refused_by_hand(
        &a,
        serde_json::json!({"https://Specs.Example.invalid/": false}),
    );
    start_send(cx, &a);
    finished(cx, &a.model);
    assert!(!asked(cx, &a));
    assert_eq!(note(cx, &a).as_deref(), Some(REFUSED));
    assert!(served(cx, &a.specs).is_empty(), "never fetches nothing");
}

#[gpui_kit::test]
fn a_refusal_that_names_no_host_asks_before_any_fetch(cx: &mut TestAppContext) {
    let a = app(cx);
    refused_by_hand(&a, serde_json::json!({"*.example.invalid": false}));
    start_send(cx, &a);
    wait_real(cx, |cx| asked(cx, &a));
    nothing_goes_out_while_asked(cx, &a);
    answer(cx, &a, "contract-fetch-allow");
    finished(cx, &a.model);
    wait_real(cx, |_| kept(&a) == Some(true));
    assert_eq!(served(cx, &a.specs), ["/openapi.json"]);
}
