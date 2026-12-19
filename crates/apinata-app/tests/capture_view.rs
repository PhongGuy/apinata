//! The Capture tab: the CLI's options as inputs, start and stop, live rows, import, and a
//! close that stops the proxy.

use crate::capture_model::via_proxy;
use crate::support;

use apinata_app::capture_model::{CaptureState, ImportState};
use apinata_app::capture_view::CaptureView;
use apinata_app::session::{SavedPanelKind, Session};
use apinata_app::tabs::TabKind;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext};
use std::net::TcpStream;
use std::time::Duration;
use support::*;
use wiremock::ResponseTemplate;

pub(crate) fn capture_tab(cx: &mut TestAppContext, s: &Started) -> Entity<CaptureView> {
    let tab =
        s.ws.update(cx, |w, cx| w.open_capture(&s.root, cx))
            .expect("a capture tab");
    frame(cx, s.win);
    s.shell
        .read_with(cx, |v, cx| v.tab_area().read(cx).capture(tab).cloned())
        .expect("a capture view")
}

fn click(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, s.win);
}

fn running(cx: &mut TestAppContext, view: &Entity<CaptureView>) -> std::net::SocketAddr {
    let m = view.read_with(cx, |v, _| v.model().clone());
    wait_real(cx, |cx| {
        matches!(
            m.read_with(cx, |m, _| m.state().clone()),
            CaptureState::Running(_)
        )
    });
    match m.read_with(cx, |m, _| m.state().clone()) {
        CaptureState::Running(addr) => addr,
        other => panic!("not running: {other:?}"),
    }
}

#[gpui_kit::test]
fn the_tab_shows_the_cli_options_and_start(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    capture_tab(cx, &s);
    for id in [
        "capture-bind",
        "capture-port",
        "capture-allow-non-loopback",
        "capture-upstream",
        "capture-insecure",
        "capture-body-bytes",
        "capture-max-entries",
        "capture-max-bytes",
        "capture-start",
    ] {
        assert!(present(cx, s.win, id), "{id}");
    }
    assert!(!present(cx, s.win, "capture-stop"));
    assert!(!present(cx, s.win, "capture-import"));
}

#[gpui_kit::test]
fn the_inputs_write_the_settings(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let view = capture_tab(cx, &s);
    replace_input(cx, s.win, None, "capture-port", "0");
    replace_input(cx, s.win, None, "capture-upstream", "http://127.0.0.1:9");
    replace_input(cx, s.win, None, "capture-max-entries", "12");
    replace_input(cx, s.win, None, "capture-body-bytes", "2MiB");
    click(cx, &s, "capture-insecure");
    let settings = view.read_with(cx, |v, cx| v.model().read(cx).settings().clone());
    assert_eq!(settings.port, "0");
    assert_eq!(settings.upstream, "http://127.0.0.1:9");
    assert_eq!(settings.max_entries, "12");
    assert_eq!(settings.body_bytes, "2MiB");
    assert!(settings.insecure);
    assert!(!settings.allow_non_loopback);
}

#[gpui_kit::test]
fn start_watch_stop_and_import_from_the_tab(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let view = capture_tab(cx, &s);
    let m = view.read_with(cx, |v, _| v.model().clone());
    replace_input(cx, s.win, None, "capture-port", "0");
    click(cx, &s, "capture-start");
    let addr = running(cx, &view);
    frame(cx, s.win);
    assert!(present(cx, s.win, "capture-address"));
    assert!(present(cx, s.win, "capture-stop"));
    via_proxy(addr, &format!("{}/ok", server.uri()));
    wait_real(cx, |cx| m.read_with(cx, |m, _| m.exchanges() == 1));
    frame(cx, s.win);
    assert!(present(cx, s.win, ("capture-row", 0usize)));
    click(cx, &s, "capture-stop");
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.state() == CaptureState::Stopped)
    });
    frame(cx, s.win);
    replace_input(cx, s.win, None, "capture-import-folder", "captures");
    click(cx, &s, "capture-import");
    wait_real(cx, |cx| {
        matches!(
            m.read_with(cx, |m, _| m.import_state().clone()),
            ImportState::Done { .. } | ImportState::Failed(_)
        )
    });
    assert!(
        matches!(
            m.read_with(cx, |m, _| m.import_state().clone()),
            ImportState::Done { .. }
        ),
        "{:?}",
        m.read_with(cx, |m, _| m.import_state().clone())
    );
    frame(cx, s.win);
    assert!(present(cx, s.win, "capture-import-result"));
    assert!(col.path().join("captures/Capture").is_dir());
}

#[gpui_kit::test]
fn closing_the_tab_stops_the_proxy(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let view = capture_tab(cx, &s);
    replace_input(cx, s.win, None, "capture-port", "0");
    click(cx, &s, "capture-start");
    let addr = running(cx, &view);
    drop(view);
    cx.dispatch_action(s.win, apinata_app::tab_area::CloseTab);
    frame(cx, s.win);
    wait_real(cx, |_| {
        TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err()
    });
}

#[gpui_kit::test]
fn the_capture_tab_is_not_remembered(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    capture_tab(cx, &s);
    let kinds = s.ws.read_with(cx, |w, _| {
        w.tabs()
            .entries()
            .iter()
            .map(|e| e.kind.clone())
            .collect::<Vec<_>>()
    });
    assert!(kinds.contains(&TabKind::Capture));
    assert_eq!(SavedPanelKind::from_tab_kind(&TabKind::Capture), None);
}

#[gpui_kit::test]
fn a_closed_capture_tab_is_not_remembered_for_reopen(cx: &mut TestAppContext) {
    let a = open_area(cx);
    let id =
        a.ws.update(cx, |w, cx| w.open_capture(&a.root, cx))
            .expect("a capture tab");
    a.ws.update(cx, |w, cx| w.update_tabs(cx, |t| t.close(id)));
    assert_eq!(a.ws.update(cx, |w, cx| w.reopen_tab(cx)), None);
    assert!(a.ws.read_with(cx, |w, cx| w.closed_tabs(cx)).is_empty());
}

#[gpui_kit::test]
fn the_session_never_records_or_restores_a_capture_tab(cx: &mut TestAppContext) {
    let col = two_requests();
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, Session::default());
    let ws = workspace(cx, &session);
    let root = col.path().to_path_buf();
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    ws.update(cx, |w, cx| w.open_item(&root, ip("a.yml"), false, cx))
        .expect("a request tab");
    ws.update(cx, |w, cx| w.open_capture(&root, cx))
        .expect("a capture tab");
    cx.run_until_parked();
    let saved = session_value(cx, &session);
    let collection = saved.collections.get(&root).cloned().unwrap_or_default();
    assert_eq!(collection.tabs, ["a.yml"], "only the request tab is saved");
    assert!(collection.panels.is_empty(), "{:?}", collection.panels);

    // A fresh window over that session brings back the request tab and nothing else.
    let again = session_at(cx, &state, saved);
    let ws = workspace(cx, &again);
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    let kinds = ws.read_with(cx, |w, _| {
        w.tabs()
            .entries()
            .iter()
            .map(|e| e.kind.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(kinds, [TabKind::Request(ip("a.yml"))]);
}

const SETTINGS: [&str; 8] = [
    "capture-bind",
    "capture-port",
    "capture-allow-non-loopback",
    "capture-upstream",
    "capture-insecure",
    "capture-body-bytes",
    "capture-max-entries",
    "capture-max-bytes",
];

// A text input reports its lock through its state; a checkbox through the window tree.
fn disabled(
    cx: &mut TestAppContext,
    s: &Started,
    view: &Entity<CaptureView>,
    id: &'static str,
) -> bool {
    let input = view.read_with(cx, |v, _| v.input(id).cloned());
    match input {
        Some(input) => input.read_with(cx, |i, _| i.presentation().is_disabled()),
        None => cx
            .update_window(s.win, |_, w, _| w.find(id).disabled() == Some(true))
            .unwrap(),
    }
}

#[gpui_kit::test]
fn the_settings_lock_while_the_proxy_runs(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let view = capture_tab(cx, &s);
    let m = view.read_with(cx, |v, _| v.model().clone());
    for id in SETTINGS {
        assert!(!disabled(cx, &s, &view, id), "{id} is open while idle");
    }
    replace_input(cx, s.win, None, "capture-port", "0");
    click(cx, &s, "capture-start");
    running(cx, &view);
    frame(cx, s.win);
    for id in SETTINGS {
        assert!(disabled(cx, &s, &view, id), "{id} is locked while running");
    }
    // A click on a locked switch leaves the setting the proxy runs with.
    click(cx, &s, "capture-allow-non-loopback");
    assert!(!m.read_with(cx, |m, _| m.settings().allow_non_loopback));
    click(cx, &s, "capture-stop");
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.state() == CaptureState::Stopped)
    });
    frame(cx, s.win);
    for id in SETTINGS {
        assert!(
            !disabled(cx, &s, &view, id),
            "{id} is open again once stopped"
        );
    }
}

fn dispatch(cx: &mut TestAppContext, s: &Started, action: impl gpui_kit::Action) {
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.dispatch_action(action.boxed_clone(), cx)
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_command_opens_the_current_collections_capture_tab(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    dispatch(cx, &s, apinata_app::shell::CaptureTraffic);
    frame(cx, s.win);
    let active =
        s.ws.read_with(cx, |w, _| w.tabs().active().map(|t| t.kind.clone()));
    assert_eq!(active, Some(apinata_app::tabs::TabKind::Capture));
    assert!(present(cx, s.win, "capture-start"));
}

#[test]
fn the_command_is_in_the_palette_and_scoped_to_a_collection() {
    let ids: Vec<&str> = apinata_app::commands::registry()
        .iter()
        .map(|c| c.id)
        .collect();
    assert!(ids.contains(&"collection.capture"));
    assert!(apinata_app::palette::collection_scoped_ids().contains(&"collection.capture"));
}

#[gpui_kit::test]
fn the_collection_menu_opens_its_capture_tab(cx: &mut TestAppContext) {
    use apinata_app::sidebar::menu::MenuEntry;
    use apinata_app::sidebar::model::NodeKind;
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    assert_eq!(MenuEntry::CaptureTraffic.label(), "Capture traffic");
    choose_menu(
        cx,
        s.win,
        "",
        NodeKind::Collection,
        MenuEntry::CaptureTraffic,
    );
    frame(cx, s.win);
    let active = s.ws.read_with(cx, |w, _| {
        w.tabs().active().map(|t| (t.root.clone(), t.kind.clone()))
    });
    assert_eq!(active, Some((s.root.clone(), TabKind::Capture)));
    assert!(present(cx, s.win, "capture-start"));
}

#[gpui_kit::test]
fn the_intercept_controls_write_the_settings(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let view = capture_tab(cx, &s);
    assert!(present(cx, s.win, "capture-intercept"));
    assert!(present(cx, s.win, "capture-intercept-hosts"));
    click(cx, &s, "capture-intercept");
    replace_input(
        cx,
        s.win,
        None,
        "capture-intercept-hosts",
        "localhost, a.test",
    );
    let settings = view.read_with(cx, |v, cx| v.model().read(cx).settings().clone());
    assert!(settings.intercept);
    assert_eq!(settings.intercept_hosts, "localhost, a.test");
    assert!(!present(cx, s.win, "capture-ca-path"), "no CA before start");
}

#[gpui_kit::test]
fn a_running_intercept_shows_the_ca_its_copy_and_the_recipes(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let view = capture_tab(cx, &s);
    replace_input(cx, s.win, None, "capture-port", "0");
    click(cx, &s, "capture-intercept");
    replace_input(cx, s.win, None, "capture-intercept-hosts", "localhost");
    click(cx, &s, "capture-start");
    running(cx, &view);
    frame(cx, s.win);
    let file = view
        .read_with(cx, |v, cx| {
            v.model().read(cx).ca_file().map(|p| p.to_path_buf())
        })
        .expect("a CA file");
    assert!(
        file.starts_with(s.files.path().join("capture-ca")),
        "{file:?}"
    );
    assert!(present(cx, s.win, "capture-ca-path"));
    assert!(present(cx, s.win, "capture-recipes"));
    let shown =
        apinata_core::capture::trust_recipes(&file, "p", "127.0.0.1:1".parse().unwrap()).len();
    for i in 0..shown {
        assert!(
            present(cx, s.win, ("capture-recipe", i)),
            "recipe {i} rendered"
        );
    }
    assert!(
        !present(cx, s.win, ("capture-recipe", shown)),
        "one row per recipe"
    );
    click(cx, &s, "capture-ca-copy");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some(file.to_string_lossy().into_owned())
    );
    click(cx, &s, "capture-stop");
    let m = view.read_with(cx, |v, _| v.model().clone());
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.state() == CaptureState::Stopped)
    });
    frame(cx, s.win);
    assert!(!present(cx, s.win, "capture-ca-path"), "gone after stop");
    assert!(!file.exists());
}

#[gpui_kit::test]
fn the_intercept_controls_lock_while_running(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let view = capture_tab(cx, &s);
    replace_input(cx, s.win, None, "capture-port", "0");
    click(cx, &s, "capture-start");
    running(cx, &view);
    frame(cx, s.win);
    assert!(
        disabled(cx, &s, &view, "capture-intercept"),
        "the toggle locks"
    );
    assert!(
        disabled(cx, &s, &view, "capture-intercept-hosts"),
        "the hosts input locks"
    );
    click(cx, &s, "capture-intercept");
    let settings = view.read_with(cx, |v, cx| v.model().read(cx).settings().clone());
    assert!(
        !settings.intercept,
        "a locked toggle does not change the setting"
    );
}

#[gpui_kit::test]
fn the_capture_options_mark_hidden_characters(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    capture_tab(cx, &s);
    for id in [
        "capture-bind",
        "capture-port",
        "capture-upstream",
        "capture-body-bytes",
        "capture-max-entries",
        "capture-max-bytes",
    ] {
        assert_marks_hidden(cx, s.win, id);
    }
}
