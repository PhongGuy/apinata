//! The URLs the app keeps on disk hide the parts a secret that URL parsing rewrote stands in.

use crate::support::*;

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use apinata_app::last_response::{Limits, ResponseStore};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, RequestResult, RunOptions,
    VarContext, send_one,
};
use gpui_kit::TestAppContext;
use wiremock::ResponseTemplate;

fn sent(cx: &mut TestAppContext, base: &str) -> RequestResult {
    let file = request("a", &format!("{base}/{{{{token}}}}/x"));
    let dir = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &file)]);
    let c = Collection::open(dir.path()).expect("opens");
    let options = ContextOptions::new().sensitive_env_var("token", "Zq9kWx/../Pp5RrHh");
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
    let text = kept(&store);
    assert!(text.contains("/[redacted]"), "{text}");
    assert!(!text.contains("Pp5R"), "{text}");
}
