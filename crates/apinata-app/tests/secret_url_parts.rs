//! The URLs the app keeps on disk hide the parts a secret that URL parsing rewrote stands in.

use crate::support;
use crate::support::Opened as _;
use crate::support::*;

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use apinata_app::body_view::BodyView;
use apinata_app::compare_source::side_of_response;
use apinata_app::last_response::{Limits, ResponseStore};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, RequestResult, RunOptions,
    VarContext, send_one,
};
use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};
use wiremock::ResponseTemplate;

fn sent(cx: &mut TestAppContext, base: &str) -> RequestResult {
    sent_to(cx, &format!("{base}/{{{{token}}}}/x"), "Zq9kWx/../Pp5RrHh")
}

fn sent_to(cx: &mut TestAppContext, url: &str, secret: &str) -> RequestResult {
    sent_file(cx, &request("a", url), secret)
}

fn sent_file(cx: &mut TestAppContext, file: &str, secret: &str) -> RequestResult {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("a.yml", file)]);
    let c = Collection::open(dir.path()).expect("opens");
    let options = ContextOptions::new().sensitive_env_var("token", secret);
    let ctx = VarContext::new(&c, options).unwrap();
    let exec = Arc::new(Executor::new(ExecOptions::new()).unwrap());
    let request = c.tree().requests().first().expect("a.yml").clone();
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(send_one(
        ip("a.yml"),
        &request,
        &ctx,
        &exec,
        &RunOptions::new(),
        &CancelHandle::new(),
    ))
}

// Everything the store wrote, as one text.
fn kept(store: &ResponseStore) -> String {
    (std::fs::read_dir(store.dir()).unwrap())
        .map(|e| std::fs::read(e.unwrap().path()).unwrap())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect()
}

#[gpui_kit::test]
fn a_kept_response_and_a_kept_failure_hide_a_rewritten_secret(cx: &mut TestAppContext) {
    cx.update(apinata_app::tokio_bridge::init);
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_string("api"));
    let dir = tempfile::tempdir().unwrap();
    let store = ResponseStore::new(dir.path().join("responses"));
    let (root, item, limits) = (dir.path(), ip("a.yml"), Limits::default());

    let answered = sent(cx, &format!("{}/api", server.uri()));
    store
        .save_redacted(root, &item, &answered, &[], UNIX_EPOCH, limits)
        .unwrap();
    let url = format!("http://127.0.0.1:{}/{{{{token}}}}/x", dead_port());
    let failed = sent_to(cx, &url, "Zq9kWx/../Pp5RrHh");
    assert!(failed.response.is_none(), "{failed:?}");
    let kept_failure = store
        .save_failure(root, &item, &failed, "GET", &[], UNIX_EPOCH, limits, None)
        .unwrap();
    assert!(kept_failure);
    let text = kept(&store);
    assert!(text.contains("/[redacted]"), "{text}");
    assert!(!text.contains("Pp5R"), "{text}");
}

// The save dialog names the file from the URL only where the URL shows that name.
#[gpui_kit::test]
fn the_save_dialog_suggests_no_piece_of_a_rewritten_secret(cx: &mut TestAppContext) {
    cx.update(apinata_app::tokio_bridge::init);
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_string("{}"));
    let url = format!("{}/{{{{token}}}}", server.uri());
    let result = Arc::new(sent_to(cx, &url, "Zq9k/../Pp5R.json"));
    assert!(result.response.is_some(), "{result:?}");
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(result), w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    let name = view.read_with(cx, |v, _| v.save_suggestion());
    assert!(!name.contains("Pp5R"), "{name}");
}

// A redirect the send did not follow keeps its Location, which names a URL of the send.
#[gpui_kit::test]
fn a_kept_and_a_compared_location_hide_a_rewritten_secret(cx: &mut TestAppContext) {
    cx.update(apinata_app::tokio_bridge::init);
    let moved = ResponseTemplate::new(302).insert_header("location", "/api/Pp5RrHh/x/");
    let server = mock_server(cx, moved);
    let url = format!("{}/api/{{{{token}}}}/x", server.uri());
    let file = format!(
        "{}settings:\n  followRedirects: false\n",
        request("a", &url)
    );
    let stopped = sent_file(cx, &file, "Zq9kWx/../Pp5RrHh");
    let response = stopped.response.as_ref().expect("answered");
    assert_eq!(response.status(), 302);

    let dir = tempfile::tempdir().unwrap();
    let store = ResponseStore::new(dir.path().join("responses"));
    let (root, item) = (dir.path(), ip("a.yml"));
    store
        .save_redacted(root, &item, &stopped, &[], UNIX_EPOCH, Limits::default())
        .unwrap();
    let text = kept(&store);
    assert!(!text.contains("Pp5R"), "{text}");
    let back = store.load(root, &item).expect("kept");
    let headers = back.result.response.as_ref().expect("a response").headers();
    assert!(!format!("{headers:?}").contains("Pp5R"), "{headers:?}");

    let side = side_of_response(response, &[], &[], None, None);
    let shown: Vec<&str> = side.headers.iter().map(|h| h.shown.as_str()).collect();
    assert!(!format!("{shown:?}").contains("Pp5R"), "{shown:?}");
}
