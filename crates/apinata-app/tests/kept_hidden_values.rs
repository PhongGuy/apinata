//! Every store a send is kept in hides the values the session log hides for it, even ones the
//! caller's secret list leaves out, such as a value a script tainted.

use crate::support::*;

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use apinata_app::last_response::{Limits, ResponseStore, SendExtra};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, MemoryStore, RequestResult,
    RunOptions, ScriptOptions, SecretStore, VarContext, send_one,
};
use gpui_kit::TestAppContext;
use wiremock::ResponseTemplate;

const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
const TOKEN: &str = "hidden-Tok3n-value";

// The app's tokio runtime, which the mock server and the send run on.
fn runtime(cx: &mut TestAppContext) {
    cx.update(apinata_app::tokio_bridge::init);
}

// `a.yml` sent once to `{base}/{{token}}` with `dev` holding `token`: a live result.
fn sent(cx: &mut TestAppContext, base: &str) -> RequestResult {
    let file = request("a", &format!("{base}/{{{{token}}}}"));
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("a.yml", &file),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let secrets = MemoryStore::new();
    secrets.set(&c.secret_key("dev", "token"), TOKEN).unwrap();
    let options = ContextOptions::new().env("dev").secrets(Arc::new(secrets));
    let ctx = VarContext::new(&c, options).unwrap();
    let exec = Arc::new(Executor::new(ExecOptions::new()).unwrap());
    let request = c.tree().requests().first().expect("a.yml").clone();
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let result = handle.block_on(send_one(
        ip("a.yml"),
        &request,
        &ctx,
        &exec,
        &RunOptions::new(),
        &CancelHandle::new(),
    ));
    assert!(result.hidden_values().iter().any(|v| v == TOKEN));
    result
}

// The files under `dir` that hold `needle`.
fn holding(dir: &std::path::Path, needle: &str) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let bytes = std::fs::read(p).unwrap();
            bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
        })
        .map(|p| p.display().to_string())
        .collect()
}

#[gpui_kit::test]
fn a_kept_response_hides_a_value_only_the_session_log_knows(cx: &mut TestAppContext) {
    runtime(cx);
    let server = mock_server(
        cx,
        ResponseTemplate::new(200).set_body_string(format!("echo {TOKEN}")),
    );
    let result = sent(cx, &server.uri());
    assert!(result.response.is_some());
    let dir = tempfile::tempdir().unwrap();
    let store = ResponseStore::new(dir.path().join("responses"));
    store
        .save_redacted(
            dir.path(),
            &ip("a.yml"),
            &result,
            &[],
            UNIX_EPOCH,
            Limits::default(),
        )
        .unwrap();
    let leaks = holding(store.dir(), TOKEN);
    assert!(leaks.is_empty(), "{leaks:?}");
}

#[gpui_kit::test]
fn a_kept_snapshot_hides_a_value_only_the_session_log_knows(cx: &mut TestAppContext) {
    runtime(cx);
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_string("ok"));
    let result = sent(cx, &server.uri());
    let dir = tempfile::tempdir().unwrap();
    let store = ResponseStore::new(dir.path().join("responses"));
    let snapshot =
        serde_json::json!({"http": {"method": "GET", "url": format!("http://x/{TOKEN}")}});
    let extra = SendExtra {
        request: Some(snapshot.to_string()),
        origin: None,
    };
    let seq = store
        .save_send(
            dir.path(),
            &ip("a.yml"),
            &result,
            &[],
            UNIX_EPOCH,
            Limits::default(),
            &extra,
        )
        .unwrap()
        .expect("kept");
    let json = store
        .request_json(dir.path(), &ip("a.yml"), seq)
        .expect("a snapshot");
    assert!(!json.contains(TOKEN), "{json}");
}

#[gpui_kit::test]
fn a_kept_failure_hides_a_value_only_the_session_log_knows(cx: &mut TestAppContext) {
    runtime(cx);
    let result = sent(cx, "http://127.0.0.1:1");
    assert!(result.response.is_none());
    let dir = tempfile::tempdir().unwrap();
    let store = ResponseStore::new(dir.path().join("responses"));
    let kept = store
        .save_failure(
            dir.path(),
            &ip("a.yml"),
            &result,
            "GET",
            &[],
            UNIX_EPOCH,
            Limits::default(),
            None,
        )
        .unwrap();
    assert!(kept);
    let leaks = holding(store.dir(), TOKEN);
    assert!(leaks.is_empty(), "{leaks:?}");
}

const LITERAL: &str = "Lit3ral-file-token";

// `a.yml` with a literal bearer token its script replaces before the send. Its url comes from
// the script too, so no scan of the file alone resolves it.
fn sent_scripted(cx: &mut TestAppContext, base: &str) -> RequestResult {
    let file = format!(
        "{}  auth:\n    type: bearer\n    token: {LITERAL}\nruntime:\n  scripts:\n    - type: before-request\n      code: |-\n        req.setUrl('{base}/ok');\n        req.setHeader('Authorization', 'Bearer Scr1pted-token');\n",
        request("a", "{{unset}}/ok")
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &file)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    let exec = Arc::new(Executor::new(ExecOptions::new()).unwrap());
    let request = c.tree().requests().first().expect("a.yml").clone();
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(send_one(
        ip("a.yml"),
        &request,
        &ctx,
        &exec,
        &RunOptions::new().scripts(ScriptOptions::new().enabled(true)),
        &CancelHandle::new(),
    ))
}

#[gpui_kit::test]
fn a_kept_snapshot_hides_a_literal_credential_a_script_replaced(cx: &mut TestAppContext) {
    runtime(cx);
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_string("ok"));
    let result = sent_scripted(cx, &server.uri());
    assert!(result.response.is_some(), "{:?}", result.error);
    let dir = tempfile::tempdir().unwrap();
    let store = ResponseStore::new(dir.path().join("responses"));
    let snapshot = serde_json::json!({"http": {
        "method": "GET",
        "url": format!("http://x/?file={LITERAL}&script=Scr1pted-token"),
    }});
    let extra = SendExtra {
        request: Some(snapshot.to_string()),
        origin: None,
    };
    let (item, limits) = (ip("a.yml"), Limits::default());
    let seq = store
        .save_send(dir.path(), &item, &result, &[], UNIX_EPOCH, limits, &extra)
        .unwrap()
        .expect("kept");
    let json = store.request_json(dir.path(), &item, seq).unwrap();
    for token in [LITERAL, "Scr1pted-token"] {
        assert!(!json.contains(token), "{json}");
    }
}
