//! Runner sends land in history, tagged as a run, under the same scrubbing and switch.

use crate::support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use apinata_app::app::AppState;
use apinata_app::last_response::{ResponseStore, install};
use apinata_app::runner_model::{RunState, RunnerModel};
use apinata_app::workspace::Workspace;
use apinata_core::{MemoryStore, SecretStore as _};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use support::*;
use wiremock::ResponseTemplate;

const SECRET: &str = "Run-S3cret-5";

/// `api/one` and `api/two`, each calling `<uri>/<name><query>`.
fn suite(uri: &str, query: &str) -> tempfile::TempDir {
    let req = |name: &str, seq: u32| {
        format!(
            "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{uri}/{name}{query}\"\n"
        )
    };
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("api/folder.yml", &folder("api")),
        ("api/one.yml", &req("one", 1)),
        ("api/two.yml", &req("two", 2)),
    ])
}

fn run_to_end(
    cx: &mut TestAppContext,
    ws: &Entity<Workspace>,
    root: &Path,
    target: &str,
    data: Option<PathBuf>,
) {
    let (ws, root) = (ws.clone(), root.to_path_buf());
    let m = cx.new(|_| RunnerModel::new(ws, root, ip(target)));
    if data.is_some() {
        m.update(cx, |m, cx| m.set_data_file(data, cx));
    }
    assert!(m.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    assert!(m.read_with(cx, |m, _| matches!(m.state(), RunState::Finished(_))));
}

#[gpui_kit::test]
fn a_runs_requests_are_kept_with_the_run_origin(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri(), "");
    let (state, ws, root) = open_dir(cx, &col);
    let store = ResponseStore::new(state.path().join("responses"));
    cx.update(|cx| install(store.clone(), cx));
    run_to_end(cx, &ws, &root, "api", None);
    wait_real(cx, |_| {
        store.recent(std::slice::from_ref(&root), 10).len() == 2
    });
    let mut got: Vec<(String, Option<String>)> = store
        .recent(std::slice::from_ref(&root), 10)
        .into_iter()
        .map(|r| (r.item.as_str().to_owned(), r.origin))
        .collect();
    got.sort();
    let run = Some("run".to_owned());
    assert_eq!(
        got,
        [
            ("api/one.yml".to_owned(), run.clone()),
            ("api/two.yml".to_owned(), run)
        ]
    );
    assert_eq!(store.request_json(&root, &ip("api/one.yml"), 0), None);
}

#[gpui_kit::test]
fn a_run_with_remembering_off_keeps_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri(), "");
    let s = started(cx, &col);
    cx.update(|cx| {
        let settings = cx.global::<AppState>().settings.clone();
        settings.update(cx, |p, cx| p.update(cx, |v| v.remember_responses = false));
    });
    run_to_end(cx, &s.ws, &s.root, "api", None);
    cx.run_until_parked();
    let store = cx.update(|cx| cx.global::<ResponseStore>().clone());
    assert!(!store.dir().exists());
}

#[gpui_kit::test]
fn a_run_never_keeps_a_secret_variable(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri(), "?t={{token}}");
    std::fs::create_dir_all(col.path().join("environments")).unwrap();
    std::fs::write(
        col.path().join("environments/dev.yml"),
        "name: dev\nvariables:\n  - name: token\n    secret: true\n",
    )
    .unwrap();
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let secrets = MemoryStore::new();
    secrets.set(&c.secret_key("dev", "token"), SECRET).unwrap();
    let s = started_with_store(cx, &col, Arc::new(secrets));
    s.ws.update(cx, |w, cx| {
        w.select_environment(&s.root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    run_to_end(cx, &s.ws, &s.root, "api", None);
    let store = ResponseStore::new(s.files.path().join("responses"));
    wait_real(cx, |_| {
        store.recent(std::slice::from_ref(&s.root), 10).len() == 2
    });
    let leaks: Vec<String> = std::fs::read_dir(store.dir())
        .unwrap()
        .filter_map(|e| {
            let path = e.ok()?.path();
            std::fs::read_to_string(&path)
                .ok()?
                .contains(SECRET)
                .then(|| path.display().to_string())
        })
        .collect();
    assert!(leaks.is_empty(), "{leaks:?}");
}

#[gpui_kit::test]
fn a_refused_request_is_not_kept(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = suite("http://127.0.0.1:1", "");
    let (state, ws, root) = open_dir(cx, &col);
    let store = ResponseStore::new(state.path().join("responses"));
    cx.update(|cx| install(store.clone(), cx));
    run_to_end(cx, &ws, &root, "api", None);
    cx.run_until_parked();
    assert!(store.recent(std::slice::from_ref(&root), 10).is_empty());
}
#[gpui_kit::test]
fn a_data_driven_run_keeps_every_round_of_the_same_request(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let a = format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/a/{{{{id}}}}\"\n",
        server.uri()
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a)]);
    let data = tempfile::tempdir().unwrap();
    let csv = data.path().join("rows.csv");
    std::fs::write(&csv, "id\n1\n2\n3\n").unwrap();
    let (state, ws, root) = open_dir(cx, &col);
    let store = ResponseStore::new(state.path().join("responses"));
    cx.update(|cx| install(store.clone(), cx));
    run_to_end(cx, &ws, &root, "", Some(csv));
    wait_real(cx, |_| store.history(&root, &ip("a.yml")).len() == 3);
    let urls: Vec<String> = store
        .history(&root, &ip("a.yml"))
        .into_iter()
        .map(|k| k.url)
        .collect();
    let base = server.uri();
    assert_eq!(
        urls,
        [
            format!("{base}/a/3"),
            format!("{base}/a/2"),
            format!("{base}/a/1")
        ]
    );
    let origins: Vec<Option<String>> = store
        .recent(std::slice::from_ref(&root), 10)
        .into_iter()
        .map(|r| r.origin)
        .collect();
    assert_eq!(
        origins,
        [
            Some("run".to_owned()),
            Some("run".to_owned()),
            Some("run".to_owned())
        ]
    );
}

/// Answers `/login` slowly with a new token each time, and any other path with the
/// `Authorization` header it got.
struct EchoAuth(std::sync::atomic::AtomicUsize);

impl wiremock::Respond for EchoAuth {
    fn respond(&self, req: &wiremock::Request) -> ResponseTemplate {
        if req.url.path() == "/login" {
            let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"tok": format!("login-token-{n}")}))
                .set_delay(std::time::Duration::from_millis(200));
        }
        let auth = req.headers.get("authorization");
        let auth = auth.map_or("none", |v| v.to_str().unwrap());
        ResponseTemplate::new(200).set_body_string(format!("got {auth}"))
    }
}

fn echo_server(cx: &mut TestAppContext) -> wiremock::MockServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let server = handle.block_on(wiremock::MockServer::builder().start());
    let mock = wiremock::Mock::given(wiremock::matchers::any());
    handle.block_on(mock.respond_with(EchoAuth(0.into())).mount(&server));
    server
}

/// `api/use`, a GET of `<uri>/use` with bearer auth `token`, run after `api/login`, whose
/// reply sets `tok`.
fn bearer_suite(uri: &str, token: &str) -> tempfile::TempDir {
    let req = |name: &str, seq: u32, extra: &str| {
        format!(
            "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{uri}/{name}\"\n{extra}"
        )
    };
    let capture = "runtime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: res.body.tok\n        method: jsonq\n      variable:\n        name: tok\n        scope: runtime\n";
    let auth = format!("  auth:\n    type: bearer\n    token: \"{token}\"\n");
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("api/folder.yml", &folder("api")),
        ("api/login.yml", &req("login", 1, capture)),
        ("api/use.yml", &req("use", 2, &auth)),
    ])
}

/// The kept bodies of `api/use.yml`, oldest first.
fn used(store: &ResponseStore, root: &Path) -> Vec<String> {
    let item = ip("api/use.yml");
    let mut seqs: Vec<u64> = (store.history(root, &item).iter()).map(|s| s.seq).collect();
    seqs.sort_unstable();
    seqs.into_iter()
        .filter_map(|seq| store.peek_send(root, &item, seq))
        .filter_map(|s| Some(s.result.response?.text().to_owned()))
        .collect()
}

#[gpui_kit::test]
fn a_run_masks_an_echoed_token_from_its_data_file(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = echo_server(cx);
    let col = bearer_suite(&server.uri(), "{{rowToken}}");
    let data = col.path().join("rows.csv");
    std::fs::write(&data, "rowToken\nrow-token-one\nrow-token-two\n").unwrap();
    let (state, ws, root) = open_dir(cx, &col);
    let store = ResponseStore::new(state.path().join("responses"));
    cx.update(|cx| install(store.clone(), cx));
    run_to_end(cx, &ws, &root, "api", Some(data));
    wait_real(cx, |_| used(&store, &root).len() == 2);
    // The mask takes the whole header value, scheme included.
    assert_eq!(used(&store, &root), ["got [redacted]", "got [redacted]"]);
}

#[gpui_kit::test]
fn a_run_masks_a_token_a_later_login_replaced(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = echo_server(cx);
    let col = bearer_suite(&server.uri(), "{{tok}}");
    let (state, ws, root) = open_dir(cx, &col);
    let store = ResponseStore::new(state.path().join("responses"));
    cx.update(|cx| install(store.clone(), cx));
    let (w, r) = (ws.clone(), root.clone());
    let m = cx.new(|_| RunnerModel::new(w, r, ip("api")));
    m.update(cx, |m, cx| m.set_iteration_count(Some(2), cx));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    // The app stops applying results at the first login, so both iterations have been sent
    // by the time it sees the first one's.
    wait_real(cx, |cx| !served(cx, &server).is_empty());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while served(cx, &server).len() < 4 {
        assert!(std::time::Instant::now() < deadline, "the run stalled");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(m.read_with(cx, |m, _| m.is_running()));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    wait_real(cx, |_| used(&store, &root).len() == 2);
    assert_eq!(used(&store, &root), ["got [redacted]", "got [redacted]"]);
}

#[gpui_kit::test]
fn a_run_masks_a_secret_only_another_of_its_requests_holds(cx: &mut TestAppContext) {
    http_ready(cx);
    let body = "leaked other-request-token";
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_string(body));
    let col = bearer_suite(&server.uri(), "other-request-token");
    let (state, ws, root) = open_dir(cx, &col);
    let store = ResponseStore::new(state.path().join("responses"));
    cx.update(|cx| install(store.clone(), cx));
    run_to_end(cx, &ws, &root, "api", None);
    let login = ip("api/login.yml");
    wait_real(cx, |_| store.load(&root, &login).is_some());
    let kept = store.load(&root, &login).unwrap().result.response.unwrap();
    assert_eq!(kept.text(), "leaked [redacted]");
}
