//! The console dock, the example view, the response timeline, the history dropdown and the
//! report dialogs draw and announce hidden and direction-changing characters marked. What is
//! logged, copied and kept holds its real bytes.

use crate::hidden_chars_labels::{assert_marked, seen};
use crate::support::Opened as _;
use crate::support::*;

use std::time::{Duration, SystemTime};

use apinata_app::console_dock::{ConsoleDock, DockTab};
use apinata_app::import_report::{ReportIds, open_report};
use apinata_app::last_response::KeptSend;
use apinata_app::response_pane::{ResponsePane, ResponseTab, history_row};
use apinata_core::{ConsoleLevel, ExecOptions, Executor, SessionLog};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, WindowOptions};
use wiremock::ResponseTemplate;

pub(crate) const MARK: char = '\u{fffd}';
pub(crate) const FAMILY: &str = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
pub(crate) const PERSIAN: &str = "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}";

#[track_caller]
pub(crate) fn assert_unmarked(all: &[String], wants: &[&str]) {
    for want in wants {
        assert!(all.iter().any(|t| t.contains(want)), "{want:?} in {all:?}");
    }
    let marked: Vec<&String> = all.iter().filter(|t| t.contains(MARK)).collect();
    assert!(marked.is_empty(), "{marked:?}");
}

// A dock window over `log`, polling, on `tab`.
pub(crate) fn dock(
    cx: &mut TestAppContext,
    log: &SessionLog,
    tab: DockTab,
) -> (AnyWindowHandle, Entity<ConsoleDock>) {
    let log = log.clone();
    let (win, dock) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ConsoleDock::new(log, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    dock.update(cx, |d, cx| {
        d.set_polling(true, cx);
        d.set_tab(tab, cx);
    });
    cx.run_until_parked();
    (win, dock)
}

// Sends `body` to `uri` as `method` through an executor that logs to `log`.
fn send(cx: &mut TestAppContext, log: &SessionLog, method: &str, uri: &str, body: &str) {
    let a = format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: \"{method}\"\n  url: \"{uri}\"\n  body:\n    type: text\n    data: \"{body}\"\n"
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a)]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let ctx = apinata_core::VarContext::new(&c, apinata_core::ContextOptions::new()).unwrap();
    let req = apinata_core::resolve(c.request(&ip("a.yml")).unwrap(), &ctx).unwrap();
    let exec = Executor::new(ExecOptions::new().session_log(log.clone())).unwrap();
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let _ = handle.block_on(exec.send(&req));
}

// The dock's Network tab with the one logged exchange selected.
pub(crate) fn network_detail(cx: &mut TestAppContext, log: &SessionLog) -> AnyWindowHandle {
    let (win, dock) = dock(cx, log, DockTab::Network);
    dock.update(cx, |d, cx| {
        d.poll(cx);
        let seq = d.network_shown()[0].seq;
        d.select(Some(seq), cx);
    });
    win
}

#[gpui_kit::test]
fn a_console_line_is_drawn_marked_and_copied_as_logged(cx: &mut TestAppContext) {
    crate::support::init(cx);
    let log = SessionLog::new();
    log.note(
        "scr\u{202e}ipt",
        ConsoleLevel::Info,
        "re\u{202e}fund sh\u{200b}op",
    );
    let (win, dock) = dock(cx, &log, DockTab::Console);
    dock.update(cx, |d, cx| d.poll(cx));
    let all = seen(cx, win);
    assert_marked(&all, &["re\u{fffd}fund sh\u{fffd}op"]);
    cx.update_window(win, |_, w, cx| w.click("dock-console-copy", cx))
        .unwrap();
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()));
    let copied = copied.expect("the console text");
    assert!(copied.contains("re\u{202e}fund sh\u{200b}op"), "{copied:?}");
}

#[gpui_kit::test]
fn a_network_row_and_its_detail_are_drawn_marked(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let server = mock_server(
        cx,
        ResponseTemplate::new(200).set_body_string("po\u{202e}ng z\u{200b}w"),
    );
    let log = SessionLog::new();
    let uri = format!("{}/o\\u202Ek?q=x\\u200By", server.uri());
    send(cx, &log, "POST", &uri, "se\\u202Ent b\\u200By");
    let win = network_detail(cx, &log);
    let all = seen(cx, win);
    assert_marked(
        &all,
        &["po\u{fffd}ng z\u{fffd}w", "se\u{fffd}nt b\u{fffd}y"],
    );
    let entry = &log.network_since(0).entries[0];
    assert_eq!(entry.response_body.text, "po\u{202e}ng z\u{200b}w");
    assert_eq!(entry.request_body.text, "se\u{202e}nt b\u{200b}y");
}

#[gpui_kit::test]
fn a_custom_method_is_drawn_marked_in_the_network_tab(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let log = SessionLog::new();
    // The send fails on its method, and the log keeps the method as typed.
    send(
        cx,
        &log,
        "PA\\u200BTCH",
        "http://127.0.0.1:1/a\\u202Eb",
        "x",
    );
    let win = network_detail(cx, &log);
    let all = seen(cx, win);
    assert_marked(&all, &["PA\u{fffd}TCH"]);
}

#[gpui_kit::test]
fn the_dock_draws_real_scripts_and_emoji_as_written(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_string(PERSIAN));
    let log = SessionLog::new();
    log.note("script", ConsoleLevel::Info, FAMILY);
    send(cx, &log, "POST", &server.uri(), FAMILY);
    let (win, dock) = dock(cx, &log, DockTab::Console);
    dock.update(cx, |d, cx| d.poll(cx));
    assert_unmarked(&seen(cx, win), &[FAMILY]);
    let win = network_detail(cx, &log);
    assert_unmarked(&seen(cx, win), &[FAMILY, PERSIAN]);
}

fn example(name: &str, path: &str, body: &str) -> String {
    format!(
        "info:\n  name: Users\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: http://x/users\nexamples:\n  - name: \"{name}\"\n    description: \"about {name}\"\n    request:\n      url: \"http://x/{path}\"\n      method: \"GET\"\n      body:\n        type: text\n        data: \"{body}\"\n    response:\n      status: 200\n      statusText: OK\n"
    )
}

fn example_seen(cx: &mut TestAppContext, file: &str) -> Vec<String> {
    let col = write_tree(&[("opencollection.yml", ROOT), ("users.yml", file)]);
    let s = started(cx, &col);
    s.ws.update(cx, |w, cx| {
        w.open_example(&s.root, ip("users.yml"), 0, false, cx)
    })
    .expect("an example tab");
    settle(cx);
    seen(cx, s.win)
}

#[gpui_kit::test]
fn an_example_marks_a_direction_override_in_its_name_request_and_body(cx: &mut TestAppContext) {
    let file = example("in\\u202Evoice", "us\\u202Eers", "bo\\u202Edy text");
    let all = example_seen(cx, &file);
    assert_marked(
        &all,
        &[
            "in\u{fffd}voice",
            "about in\u{fffd}voice",
            "http://x/us\u{fffd}ers",
            "bo\u{fffd}dy text",
        ],
    );
}

#[gpui_kit::test]
fn an_example_marks_a_zero_width_space_in_its_name_request_and_body(cx: &mut TestAppContext) {
    let file = example("re\\u200Bfund", "sh\\u200Bop", "bo\\u200Bdy text");
    let all = example_seen(cx, &file);
    assert_marked(
        &all,
        &[
            "re\u{fffd}fund",
            "about re\u{fffd}fund",
            "http://x/sh\u{fffd}op",
            "bo\u{fffd}dy text",
        ],
    );
}

#[gpui_kit::test]
fn an_example_draws_real_scripts_and_emoji_as_written(cx: &mut TestAppContext) {
    let all = example_seen(cx, &example(FAMILY, PERSIAN, FAMILY));
    assert_unmarked(&all, &[FAMILY, PERSIAN]);
}

// The response pane's Timeline after a send to `url` that nothing answered. The URL goes
// out percent-encoded, so the line has no hidden character left to mark.
fn unanswered(cx: &mut TestAppContext, url: &str) -> (Vec<String>, String) {
    http_ready(cx);
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &request("a", url))]);
    let s = started_with(cx, &col, |p| {
        apinata_app::persist::save_json(&p.settings, &test_settings()).unwrap()
    });
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    let sent = result.unanswered.as_ref().map(|r| r.url.clone());
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |w, cx| {
                cx.new(|cx| ResponsePane::new(model.clone(), w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    view.update(cx, |p, cx| p.set_tab(ResponseTab::Timeline, cx));
    (seen(cx, win), sent.expect("the request left unanswered"))
}

#[gpui_kit::test]
fn an_unanswered_request_line_draws_no_hidden_character(cx: &mut TestAppContext) {
    let (all, sent) = unanswered(cx, "http://127.0.0.1:1/a\\u202Eb?q=c\\u200Bd");
    assert_marked(&all, &["No response"]);
    assert!(
        sent.contains("/a%E2%80%AEb?q=c%E2%80%8Bd"),
        "what was sent keeps its bytes, encoded: {sent}"
    );
}

fn kept(url: &str) -> KeptSend {
    KeptSend {
        seq: 0,
        saved_at: SystemTime::UNIX_EPOCH,
        status: 200,
        time: Duration::from_millis(5),
        size: 2,
        method: "GET".into(),
        url: url.into(),
        tls_unverified: false,
    }
}

#[test]
fn a_history_row_marks_a_direction_override_in_its_address() {
    let line = history_row(&kept("http://h/a\u{202e}b"), SystemTime::UNIX_EPOCH);
    assert_eq!(line.target, "GET http://h/a\u{fffd}b");
    assert!(
        line.tip.starts_with("GET http://h/a\u{fffd}b\n"),
        "{}",
        line.tip
    );
}

#[test]
fn a_history_row_marks_a_zero_width_space_in_its_address() {
    let line = history_row(&kept("http://h/a\u{200b}b"), SystemTime::UNIX_EPOCH);
    assert_eq!(line.target, "GET http://h/a\u{fffd}b");
    assert!(
        line.tip.starts_with("GET http://h/a\u{fffd}b\n"),
        "{}",
        line.tip
    );
}

#[test]
fn a_history_row_leaves_real_scripts_and_emoji_alone() {
    let url = format!("http://h/{FAMILY}/{PERSIAN}");
    let line = history_row(&kept(&url), SystemTime::UNIX_EPOCH);
    assert_eq!(line.target, format!("GET {url}"));
}

const REPORT: ReportIds = ReportIds {
    summary: "t-summary",
    group: "t-group",
    note: "t-note",
    scroll: "t-scroll",
    close: "t-close",
};

fn report_seen(cx: &mut TestAppContext, summary: &str, line: &str) -> Vec<String> {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let (summary, line) = (summary.to_owned(), line.to_owned());
    cx.update_window(s.win, |_, w, cx| {
        open_report("Report", REPORT, summary, vec![(None, vec![line])], w, cx)
    })
    .unwrap();
    cx.run_until_parked();
    seen(cx, s.win)
}

#[gpui_kit::test]
fn a_report_marks_a_direction_override_it_quotes(cx: &mut TestAppContext) {
    let all = report_seen(
        cx,
        "Imported in\u{202e}voice.",
        "Skipped\nPeo\u{202e}ple, in pa\u{202e}th.yml",
    );
    assert_marked(
        &all,
        &[
            "Imported in\u{fffd}voice.",
            "Peo\u{fffd}ple, in ",
            "pa\u{fffd}th.yml",
        ],
    );
}

#[gpui_kit::test]
fn a_report_marks_a_zero_width_space_it_quotes(cx: &mut TestAppContext) {
    let all = report_seen(
        cx,
        "Imported re\u{200b}fund.",
        "Skipped\nsh\u{200b}op, in re\u{200b}ad.yml",
    );
    assert_marked(
        &all,
        &[
            "Imported re\u{fffd}fund.",
            "sh\u{fffd}op, in ",
            "re\u{fffd}ad.yml",
        ],
    );
}

#[gpui_kit::test]
fn a_report_draws_real_scripts_and_emoji_as_written(cx: &mut TestAppContext) {
    let line = format!("Skipped\n{PERSIAN}");
    let all = report_seen(cx, &format!("Imported {FAMILY}."), &line);
    assert_unmarked(&all, &[FAMILY, PERSIAN]);
}
