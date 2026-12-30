//! A stopped capture imported into the open collection: a new folder, secrets masked, and the
//! refusals that write nothing.

use crate::capture_model::{
    DOTENV_SECRET, TOKEN, captured_collection, model, start_on_free_port, state, stopped, via_proxy,
};
use crate::support;

use apinata_app::capture_model::{CaptureState, ImportState};
use apinata_app::command::Command;
use apinata_app::model::CollectionModel;
use apinata_core::import::Placed;
use gpui_kit::{Entity, TestAppContext};
use std::path::{Path, PathBuf};
use support::*;
use wiremock::ResponseTemplate;

fn har() -> String {
    format!(
        r#"{{"log":{{"version":"1.2","creator":{{"name":"t","version":"1"}},"pages":[],"entries":[{{"startedDateTime":"2026-10-10T00:00:00Z","time":1,"request":{{"method":"GET","url":"http://127.0.0.1:9/users/{DOTENV_SECRET}","httpVersion":"HTTP/1.1","headersSize":-1,"bodySize":0}},"response":{{"status":200}},"cache":{{}},"timings":{{"wait":1}}}}]}}}}"#
    )
}

fn files_under(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_under(&path));
        } else {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            out.push((path, text));
        }
    }
    out
}

pub(crate) fn import(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    into: &[&str],
) -> Result<Vec<Placed>, String> {
    let (reply, answer) = async_channel::bounded(1);
    let into = into.iter().map(|s| (*s).to_owned()).collect();
    send(
        cx,
        model,
        Command::ImportCapture {
            har: har().into(),
            into,
            reply,
        },
    );
    cx.run_until_parked();
    answer.try_recv().expect("the actor replied")
}

#[gpui_kit::test]
fn the_actor_places_a_capture_in_a_new_folder_with_secrets_masked(cx: &mut TestAppContext) {
    let dir = captured_collection("http://127.0.0.1:9");
    let model = open(cx, &dir);
    let placed = import(cx, &model, &["captures"]).expect("imported");
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].folder.as_str(), "captures/Capture");
    assert_eq!(placed[0].requests, 1);
    let files = files_under(&dir.path().join("captures"));
    assert!(
        files
            .iter()
            .any(|(p, _)| p.extension().is_some_and(|e| e == "yml")
                && p.file_name().is_some_and(|n| n != "folder.yml")),
        "{files:?}"
    );
    for (path, text) in &files {
        assert!(!text.contains(DOTENV_SECRET), "{}: {text}", path.display());
    }
    let snapshot = snap(cx, &model);
    assert!(
        snapshot
            .content
            .requests
            .keys()
            .any(|k| k.as_str().starts_with("captures/Capture/")),
        "the snapshot shows the imported request"
    );
}

#[gpui_kit::test]
fn unsaved_edits_refuse_the_import_and_write_nothing(cx: &mut TestAppContext) {
    let dir = captured_collection("http://127.0.0.1:9");
    let model = open(cx, &dir);
    send(cx, &model, edit_url("a.yml", "http://127.0.0.1:9/changed"));
    cx.run_until_parked();
    let err = import(cx, &model, &["captures"]).unwrap_err();
    assert_eq!(
        err,
        "Save or discard your unsaved edits in this collection first"
    );
    assert!(!dir.path().join("captures").exists());
}

#[gpui_kit::test]
fn a_folder_path_that_leaves_the_collection_is_refused(cx: &mut TestAppContext) {
    let dir = captured_collection("http://127.0.0.1:9");
    let model = open(cx, &dir);
    let err = import(cx, &model, &[".."]).unwrap_err();
    assert!(err.starts_with("folder path "), "{err}");
    assert!(!dir.path().join("Capture").exists());
}

#[gpui_kit::test]
fn a_stopped_capture_imports_into_the_chosen_folder(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = captured_collection(&server.uri());
    let (_state, m) = model(cx, &col);
    let addr = start_on_free_port(cx, &m);
    via_proxy(
        addr,
        &format!("{}/ok/{DOTENV_SECRET}?token={TOKEN}", server.uri()),
    );
    wait_real(cx, |cx| m.read_with(cx, |m, _| m.exchanges() == 1));
    assert!(!m.read_with(cx, |m, _| m.can_import()), "not while it runs");
    stopped(cx, &m);
    assert!(m.read_with(cx, |m, _| m.can_import()));
    m.update(cx, |m, cx| m.import(" /traffic/today/ ", cx));
    wait_real(cx, |cx| {
        matches!(
            m.read_with(cx, |m, _| m.import_state().clone()),
            ImportState::Done { .. } | ImportState::Failed(_)
        )
    });
    assert_eq!(
        m.read_with(cx, |m, _| m.import_state().clone()),
        ImportState::Done {
            folders: vec!["traffic/today/Capture".into()],
            requests: 1
        }
    );
    for (path, text) in files_under(&col.path().join("traffic/today/Capture")) {
        assert!(!text.contains(DOTENV_SECRET), "{}: {text}", path.display());
        assert!(!text.contains(TOKEN), "{}: {text}", path.display());
    }
}

#[gpui_kit::test]
fn an_empty_capture_offers_no_import(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = captured_collection("http://127.0.0.1:9");
    let (_state, m) = model(cx, &col);
    start_on_free_port(cx, &m);
    stopped(cx, &m);
    assert_eq!(state(cx, &m), CaptureState::Stopped);
    assert!(!m.read_with(cx, |m, _| m.can_import()));
    m.update(cx, |m, cx| m.import("captures", cx));
    assert_eq!(
        m.read_with(cx, |m, _| m.import_state().clone()),
        ImportState::Failed("Nothing was recorded to import".into())
    );
    assert!(!col.path().join("captures").exists());
}

#[gpui_kit::test]
fn an_import_in_flight_locks_a_second_one(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = captured_collection(&server.uri());
    let (_state, m) = model(cx, &col);
    let addr = start_on_free_port(cx, &m);
    via_proxy(addr, &format!("{}/ok", server.uri()));
    wait_real(cx, |cx| m.read_with(cx, |m, _| m.exchanges() == 1));
    stopped(cx, &m);
    m.update(cx, |m, cx| m.import("captures", cx));
    assert_eq!(
        m.read_with(cx, |m, _| m.import_state().clone()),
        ImportState::Importing
    );
    assert!(
        !m.read_with(cx, |m, _| m.can_import()),
        "not while importing"
    );
    // A second press while the first is in flight sends nothing, so one folder is placed.
    m.update(cx, |m, cx| m.import("captures", cx));
    assert_eq!(
        m.read_with(cx, |m, _| m.import_state().clone()),
        ImportState::Importing
    );
    wait_real(cx, |cx| {
        matches!(
            m.read_with(cx, |m, _| m.import_state().clone()),
            ImportState::Done { .. } | ImportState::Failed(_)
        )
    });
    assert_eq!(
        m.read_with(cx, |m, _| m.import_state().clone()),
        ImportState::Done {
            folders: vec!["captures/Capture".into()],
            requests: 1
        }
    );
    cx.run_until_parked();
    assert!(!col.path().join("captures/Capture 1").exists());
}
