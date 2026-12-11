//! The Visualize tab: listed after Body while the shown send has a visualization, drawn
//! through the HTML preview with the send's secrets masked.

use crate::support;
use crate::support::Opened as _;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use apinata_app::open_external::{self, FileOpener, INERT_CSP};
use apinata_app::response_pane::{ResponsePane, ResponseTab, VISUALIZE_SCRIPTS_NOTE};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, WindowOptions};
use support::*;
use wiremock::ResponseTemplate;

const SECRET: &str = "Vis-S3cret-58";

// A collection whose `a.yml` runs `code` after the response, trusted, with the environment
// `dev` selected and its secret `token` set to SECRET.
fn app(cx: &mut TestAppContext, code: &str) -> (tempfile::TempDir, Started, impl Sized + use<>) {
    support::init(cx);
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let a = format!(
        "{}runtime:\n  scripts:\n    - type: after-response\n      code: \"{code}\"\n",
        request("a", &format!("{}/ok", server.uri()))
    );
    let dev = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("a.yml", &a),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let secrets = apinata_core::MemoryStore::new();
    apinata_core::SecretStore::set(&secrets, &c.secret_key("dev", "token"), SECRET).unwrap();
    let root = col.path().to_path_buf();
    let s = started_on(cx, &col, |p| allow_scripts(p, &root), Arc::new(secrets));
    s.ws.update(cx, |w, cx| {
        w.select_environment(&s.root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    (col, s, server)
}

// Sends `a.yml` once and opens a response pane on the send model.
fn send_and_pane(
    cx: &mut TestAppContext,
    s: &Started,
) -> (
    Entity<apinata_app::send_model::SendModel>,
    AnyWindowHandle,
    Entity<ResponsePane>,
) {
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    assert!(result.error.is_none(), "{:?}", result.error);
    let pane_model = model.clone();
    let (win, pane) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |w, cx| {
                cx.new(|cx| ResponsePane::new(pane_model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    (model, win, pane)
}

#[gpui_kit::test]
fn the_tab_shows_after_body_only_while_the_send_visualized(cx: &mut TestAppContext) {
    // Only the first send visualizes, so the re-send drops the tab.
    let code = "const n = (bru.getVar('n') || 0) + 1; bru.setVar('n', n); if (n === 1) bru.visualize('<p>first rows</p>');";
    let (_col, s, _server) = app(cx, code);
    let (model, win, pane) = send_and_pane(cx, &s);
    let tabs = pane.read_with(cx, |p, cx| p.shown_tabs(cx));
    assert_eq!(&tabs[..2], [ResponseTab::Body, ResponseTab::Visualize]);
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Visualize, cx));
    frame(cx, win);
    assert!(present(cx, win, "response-visualize"));
    let page = pane.read_with(cx, |p, cx| p.visualization_markdown(cx));
    assert!(page.is_some_and(|m| m.contains("first rows")));
    assert!(!present(cx, win, "response-visualize-scripts"));

    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    finished(cx, &model);
    frame(cx, win);
    let tabs = pane.read_with(cx, |p, cx| p.shown_tabs(cx));
    assert!(!tabs.contains(&ResponseTab::Visualize), "{tabs:?}");
    assert!(!present(cx, win, "response-visualize"));
    assert!(pane.read_with(cx, |p, cx| p.visualization_markdown(cx).is_none()));
}

#[gpui_kit::test]
fn a_value_the_script_read_shows_redacted(cx: &mut TestAppContext) {
    let code = "bru.visualize('<table><tr><td>' + bru.getEnvVar('token') + '</td></tr></table>');";
    let (_col, s, _server) = app(cx, code);
    let (_model, win, pane) = send_and_pane(cx, &s);
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Visualize, cx));
    frame(cx, win);
    let page = pane
        .read_with(cx, |p, cx| p.visualization_markdown(cx))
        .expect("a page");
    // The Markdown escapes the mask's brackets.
    assert!(page.contains(r"\[redacted\]"), "{page}");
    assert!(!page.contains(SECRET), "{page}");
}

#[gpui_kit::test]
fn a_page_with_a_script_says_scripts_do_not_run(cx: &mut TestAppContext) {
    let code = "bru.visualize('<p>chart</p><SCRIPT>draw()</SCRIPT>');";
    let (_col, s, _server) = app(cx, code);
    let (_model, win, pane) = send_and_pane(cx, &s);
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Visualize, cx));
    frame(cx, win);
    let note = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find("response-visualize-scripts")
                .map(|e| e.label().unwrap_or_default().to_owned())
        })
        .unwrap();
    assert_eq!(note.as_deref(), Some(VISUALIZE_SCRIPTS_NOTE));
    assert_eq!(VISUALIZE_SCRIPTS_NOTE, "Scripts and charts don't run here.");
}

#[gpui_kit::test]
fn open_in_browser_writes_an_inert_copy_without_the_secret(cx: &mut TestAppContext) {
    let code = "bru.visualize('<p>tok ' + bru.getEnvVar('token') + '</p><script>send()</script>');";
    let (_col, s, _server) = app(cx, code);
    // A recorder stands in for the browser, so nothing is launched.
    let base = tempfile::tempdir().unwrap();
    let seen: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let log = seen.clone();
    let opener: FileOpener = Arc::new(move |path, _| log.lock().unwrap().push(path.to_path_buf()));
    cx.update(|cx| open_external::install(opener, base.path().to_path_buf(), cx));
    cx.run_until_parked();
    let (_model, win, pane) = send_and_pane(cx, &s);
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Visualize, cx));
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("response-visualize-open", cx)
    })
    .unwrap();
    cx.run_until_parked();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].extension().and_then(|e| e.to_str()), Some("html"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&seen[0]).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let written = std::fs::read_to_string(&seen[0]).unwrap();
    assert!(written.contains(INERT_CSP), "{written}");
    assert!(written.contains("tok"), "{written}");
    assert!(!written.contains(SECRET), "{written}");
    assert!(!written.contains("<script"), "{written}");
}

#[gpui_kit::test]
fn the_page_is_prepared_off_the_ui_thread(cx: &mut TestAppContext) {
    let (_col, s, _server) = app(cx, "bru.visualize('<p>later</p>');");
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    finished(cx, &model);
    let pane_model = model.clone();
    let (win, pane) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |w, cx| {
                cx.new(|cx| ResponsePane::new(pane_model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Visualize, cx));
    // Until the background job lands, the tab says it is preparing and has no page.
    assert!(pane.read_with(cx, |p, cx| p.visualization_markdown(cx).is_none()));
    let preparing = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find("response-visualize-preparing").is_some()
        })
        .unwrap();
    assert!(preparing);
    frame(cx, win);
    let page = pane.read_with(cx, |p, cx| p.visualization_markdown(cx));
    assert!(page.is_some_and(|m| m.contains("later")));
    assert!(!present(cx, win, "response-visualize-preparing"));
}
