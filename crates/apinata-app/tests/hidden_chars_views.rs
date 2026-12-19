//! The console's error and hop lines, the compare dialog, the History palette, a response
//! body shown as rows and the read-only code views draw hidden and direction-changing
//! characters marked. What is stored, searched and copied holds its real bytes.

use crate::hidden_chars_labels::{assert_marked, seen};
use crate::hidden_chars_panels::{PERSIAN, assert_unmarked, network_detail};
use crate::support::Opened as _;
use crate::support::*;

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use apinata_app::body_text::chunk_lines;
use apinata_app::body_view::{BodyView, Shown};
use apinata_app::command::Command;
use apinata_app::history_palette::{HistoryEntry, filter_history, shown_row};
use apinata_app::last_response::ResponseStore;
use apinata_app::ui::MarkedText;
use apinata_core::{
    ExecOptions, Executor, GlobalProxy, NetworkSettings, Outcome, PacSource, RequestResult,
    Response, SessionLog,
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, ElementId, Entity, TestAppContext, WindowOptions,
};
use wiremock::ResponseTemplate;

const RLO: &str = "re\u{202e}fund sh\u{200b}op";
const RLO_SHOWN: &str = "re\u{fffd}fund sh\u{fffd}op";

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Option<String> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

// Lets the kit's wait before it asks an editor for hints pass, then draws what came back.
fn hinted(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    frame(cx, win);
    frame(cx, win);
}

// Sends `a` of a collection whose root file is `root` through an executor that logs to `log`.
fn exchange(cx: &mut TestAppContext, opts: ExecOptions, log: &SessionLog, root: &str, a: &str) {
    let col = write_tree(&[("opencollection.yml", root), ("a.yml", a)]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let ctx = apinata_core::VarContext::new(&c, apinata_core::ContextOptions::new()).unwrap();
    let req = apinata_core::resolve(c.request(&ip("a.yml")).unwrap(), &ctx).unwrap();
    let exec = Executor::new(opts.session_log(log.clone())).unwrap();
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let _ = handle.block_on(exec.send(&req));
}

fn item(method: &str, url: &str) -> String {
    format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: \"{method}\"\n  url: \"{url}\"\n"
    )
}

// A POST to a port nothing listens on, whose body is the file `path` of the collection.
fn file_item(path: &str) -> String {
    format!(
        "{}  body:\n    type: file\n    data:\n      - filePath: \"{path}\"\n        contentType: text/plain\n        selected: true\n",
        item("POST", "http://127.0.0.1:1/a")
    )
}

#[gpui_kit::test]
fn the_network_error_line_is_drawn_marked(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let log = SessionLog::new();
    // The body file is missing, and the error names it as the request does.
    let a = file_item("re\\u202Efund/sh\\u200Bop");
    exchange(cx, ExecOptions::new(), &log, ROOT, &a);
    let logged = log.network_since(0).entries[0].error.clone();
    let logged = logged.expect("the send failed");
    assert!(logged.contains("re\u{202e}fund/sh\u{200b}op"), "{logged:?}");
    let win = network_detail(cx, &log);
    let line = label(cx, win, "dock-error").expect("the error line");
    assert!(line.contains("re\u{fffd}fund/sh\u{fffd}op"), "{line:?}");
    assert_marked(&seen(cx, win), &["re\u{fffd}fund/sh\u{fffd}op"]);
}

#[gpui_kit::test]
fn a_bad_method_is_quoted_escaped_in_the_error_line(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let log = SessionLog::new();
    let a = item("PA\\u202ETC\\u200BH", "http://127.0.0.1:1/a");
    exchange(cx, ExecOptions::new(), &log, ROOT, &a);
    let logged = log.network_since(0).entries[0].error.clone();
    assert_eq!(
        logged.as_deref(),
        Some(r#"invalid request: bad method "PA\u{202e}TC\u{200b}H""#)
    );
}

#[gpui_kit::test]
fn a_pac_script_error_is_drawn_marked_in_the_network_tab(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("odd.pac");
    // The escapes are JavaScript's, so the script throws the characters themselves.
    std::fs::write(
        &script,
        r#"function FindProxyForURL(url, host) { throw new Error("re\u202Efund sh\u200Bop"); }"#,
    )
    .unwrap();
    let source = PacSource::parse(script.to_str().unwrap(), None).expect("a PAC file");
    let opts =
        ExecOptions::new().network(NetworkSettings::new().proxy(GlobalProxy::Pac { source }));
    let log = SessionLog::new();
    exchange(cx, opts, &log, ROOT, &item("GET", &server.uri()));
    let hop = &log.network_since(0).entries[0].hops[0];
    let logged = hop.pac.clone().expect("the hop's PAC line");
    assert!(logged.contains(RLO), "{logged:?}");
    let win = network_detail(cx, &log);
    let line = label(cx, win, ("dock-hop-pac", 0usize)).expect("the PAC line");
    assert!(line.contains(RLO_SHOWN), "{line:?}");
    assert_marked(&seen(cx, win), &[RLO_SHOWN]);
    // Only the drawing is marked: the entry's own text keeps the bytes.
    let entry = &log.network_since(0).entries[0];
    assert!(apinata_app::console_dock::detail_text(entry).contains(RLO));
}

#[gpui_kit::test]
fn a_redirect_to_a_disguised_address_is_not_followed(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    // A Location outside visible ASCII is no usable address, so no hop line can quote it.
    let location = "/n\u{202e}ex\u{200b}t".as_bytes();
    let server = mock_server(
        cx,
        ResponseTemplate::new(302).insert_header("location", location),
    );
    let log = SessionLog::new();
    exchange(
        cx,
        ExecOptions::new(),
        &log,
        ROOT,
        &item("GET", &server.uri()),
    );
    let entry = &log.network_since(0).entries[0];
    assert_eq!(entry.hops.len(), 1, "{:?}", entry.hops);
    let win = network_detail(cx, &log);
    let line = label(cx, win, ("dock-hop", 0usize)).expect("the hop line");
    assert!(line.is_ascii() || line.contains('\u{b7}'), "{line:?}");
    assert_marked(&seen(cx, win), &[" 302 "]);
}

#[gpui_kit::test]
fn a_hop_line_shows_a_disguised_path_encoded(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let log = SessionLog::new();
    let url = format!("{}/n\\u202Eex\\u200Bt", server.uri());
    exchange(cx, ExecOptions::new(), &log, ROOT, &item("GET", &url));
    let win = network_detail(cx, &log);
    let line = label(cx, win, ("dock-hop", 0usize)).expect("the hop line");
    assert!(line.contains("/n%E2%80%AEex%E2%80%8Bt"), "{line:?}");
    assert_marked(&seen(cx, win), &[]);
}

#[gpui_kit::test]
fn a_host_override_line_names_a_plain_host(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let port = server.address().port();
    let hosts = |host: &str| {
        format!(
            "{ROOT}extensions:\n  apinata:\n    hostOverrides:\n      - host: \"{host}\"\n        address: 127.0.0.1\n"
        )
    };
    let log = SessionLog::new();
    let url = format!("http://api.test:{port}/");
    exchange(
        cx,
        ExecOptions::new(),
        &log,
        &hosts("api.test"),
        &item("GET", &url),
    );
    let win = network_detail(cx, &log);
    let line = label(cx, win, ("dock-hop-override", 0usize)).expect("the override line");
    assert_eq!(line, "Host override: api.test -> 127.0.0.1");
    // A row whose host hides a character is refused before anything is sent, so the line
    // can only name a plain host.
    let col = write_tree(&[
        ("opencollection.yml", &hosts("a\\u200Bpi.test")),
        ("a.yml", &item("GET", &url)),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let ctx = apinata_core::VarContext::new(&c, apinata_core::ContextOptions::new()).unwrap();
    let refused = apinata_core::resolve(c.request(&ip("a.yml")).unwrap(), &ctx);
    let why = refused.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(why.contains("the host is not a bare host name"), "{why}");
}

#[gpui_kit::test]
fn a_tls_line_quotes_nothing_of_the_certificate(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let url = crate::response_cards::https_server(cx);
    let log = SessionLog::new();
    let opts = ExecOptions::new().insecure(true);
    exchange(cx, opts, &log, ROOT, &item("GET", &url));
    let win = network_detail(cx, &log);
    let line = label(cx, win, ("dock-hop-tls", 0usize)).expect("the TLS line");
    assert_eq!(line, "TLS 1.3 \u{b7} certificate not verified");
}

#[gpui_kit::test]
fn the_dock_leaves_a_persian_error_alone(cx: &mut TestAppContext) {
    crate::support::init(cx);
    http_ready(cx);
    let log = SessionLog::new();
    exchange(cx, ExecOptions::new(), &log, ROOT, &file_item(PERSIAN));
    let win = network_detail(cx, &log);
    let line = label(cx, win, "dock-error").expect("the error line");
    assert!(line.contains(PERSIAN), "{line:?}");
    assert_unmarked(&seen(cx, win), &[PERSIAN]);
}

fn compare_window(cx: &mut TestAppContext) -> Option<AnyWindowHandle> {
    cx.run_until_parked();
    cx.windows().into_iter().find(|&win| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find("compare-dialog").is_some()
        })
        .unwrap_or(false)
    })
}

#[gpui_kit::test]
fn the_compare_dialog_draws_file_text_marked(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, ed) = editor_for(cx, &ws, &root, "a.yml", false);
    ws.update(cx, |w, cx| {
        w.send(&root, edit_url("a.yml", "http://x/mine"), cx)
    });
    cx.run_until_parked();
    // The file on disk now holds the characters themselves, in its name and its address.
    let path = col.path().join("a.yml");
    let disk = request(RLO, &format!("http://x/{PERSIAN}"));
    std::fs::write(&path, &disk).unwrap();
    ws.update(cx, |w, cx| w.send(&root, Command::Reload(vec![path]), cx));
    cx.run_until_parked();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click("banner-compare", cx))
        .unwrap();
    let dialog_win = compare_window(cx).expect("the dialog is open");
    let all = seen(cx, dialog_win);
    assert_marked(&all, &[RLO_SHOWN, PERSIAN]);
    // The rows themselves keep the file's bytes.
    let dialog = ed.read_with(cx, |e, _| e.compare()).expect("the dialog");
    let rows = dialog.read_with(cx, |d, _| d.rows().to_vec());
    assert!(rows.iter().any(|r| r.text.contains(RLO)), "{rows:?}");
}

fn entry(label: &str, method: &str, url: &str) -> HistoryEntry {
    HistoryEntry {
        root: "/c".into(),
        path: ip("a.yml"),
        seq: 1,
        label: label.into(),
        detail: "200 \u{b7} now".into(),
        target: format!("{method} {url}"),
        tag: None,
        method: method.into(),
        url: url.into(),
        status: 200,
        reason: None,
        unverified: false,
    }
}

#[test]
fn marked_text_moves_an_offset_past_each_mark() {
    // A soft hyphen is two bytes, a bell one and a tag four; each mark is three.
    let text = MarkedText::new("a\u{ad}b\u{7}c\u{e0001}d");
    assert_eq!(text.text().as_ref(), "a\u{fffd}b\u{fffd}c\u{fffd}d");
    assert_eq!(
        [0, 1, 3, 4, 5, 6, 10, 11].map(|raw| text.at(raw)),
        [0, 1, 4, 5, 8, 9, 12, 13]
    );
    assert_eq!(text.range(&(3..6)), 4..9);
    let plain = MarkedText::new(PERSIAN);
    assert_eq!((plain.text().as_ref(), plain.at(5)), (PERSIAN, 5));
}

#[test]
fn a_history_match_after_a_hidden_character_is_highlighted_in_place() {
    let mut e = entry(
        "a\u{ad}b\u{e0001}c \u{202e}orders",
        "GET",
        "http://h/x\u{7}y/or\u{200b}ders",
    );
    e.reason = Some("no\u{ad}pe orders".into());
    e.detail = "no\u{ad}pe orders \u{b7} now".into();
    e.status = 0;
    let found = filter_history(std::slice::from_ref(&e), "ders");
    let row = shown_row(&e, &found[0]);
    assert_eq!(row.name, "a\u{fffd}b\u{fffd}c \u{fffd}orders");
    assert_eq!(row.target, "http://h/x\u{fffd}y/or\u{fffd}ders");
    assert_eq!(row.detail, "no\u{fffd}pe orders \u{b7} now");
    let hits = |text: &str, ranges: &[std::ops::Range<usize>]| -> Vec<String> {
        ranges.iter().map(|r| text[r.clone()].to_owned()).collect()
    };
    assert_eq!(hits(&row.name, &row.name_found), ["ders"]);
    assert_eq!(hits(&row.target, &row.target_found), ["ders"]);
    assert_eq!(hits(&row.detail, &row.detail_found), ["ders"]);
    assert_eq!(&row.detail[..row.split], "no\u{fffd}pe orders");
    // What the search and the confirm read is untouched.
    assert_eq!(e.url, "http://h/x\u{7}y/or\u{200b}ders");
}

#[test]
fn a_history_row_leaves_a_persian_name_alone() {
    let e = entry(PERSIAN, "GET", "http://h/a");
    let found = filter_history(std::slice::from_ref(&e), "\u{62e}\u{648}");
    let row = shown_row(&e, &found[0]);
    assert_eq!(row.name, PERSIAN);
    assert_eq!(&row.name[row.name_found[0].clone()], "\u{62e}\u{648}");
}

fn kept(item: &str, url: &str) -> RequestResult {
    let response = Response::new(200).with_text_body("k").with_url(url);
    RequestResult::from_parts(ip(item), "x", Outcome::Passed, Some(response), Vec::new())
}

#[gpui_kit::test]
fn the_history_palette_draws_its_rows_marked(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &request("Li\u{ad}st \u{202e}orders z\u{200b}w", "http://x/a"),
        ),
        ("b.yml", &request(PERSIAN, "http://x/b")),
    ]);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, move |paths| {
        let store = ResponseStore::new(paths.responses.clone());
        let sends = [("a.yml", "http://h/items"), ("b.yml", "http://h/b")];
        for (i, (item, url)) in sends.into_iter().enumerate() {
            let at = UNIX_EPOCH + Duration::from_millis(1_000 * (i as u64 + 1));
            store.save(&root, &ip(item), &kept(item, url), at).unwrap();
        }
    });
    cx.simulate_keystrokes(s.win, &key("shift-p"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input("History", cx))
        .unwrap();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "history-palette")
    });
    let all = seen(cx, s.win);
    assert_marked(
        &all,
        &[
            "Li\u{fffd}st \u{fffd}orders z\u{fffd}w",
            "http://h/items",
            PERSIAN,
        ],
    );
    // A search that hits after the marks still draws, highlighted, with the same words.
    cx.update_window(s.win, |_, w, cx| w.input("orders", cx))
        .unwrap();
    frame(cx, s.win);
    let name = cx
        .update_window(s.win, |_, w, _| {
            let palette = w.within("history-palette");
            let name = palette.try_find(("history-name-match", 0usize))?;
            name.label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(
        name.as_deref(),
        Some("Li\u{fffd}st \u{fffd}orders z\u{fffd}w")
    );
    assert!(
        cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    );
}

#[test]
fn a_body_row_is_marked_and_its_matches_move_with_the_marks() {
    let rows = chunk_lines("ab\u{ad}cd \u{202e}needle z\u{200b}w", 1_000);
    let shown = rows.shown_row(0);
    assert_eq!(
        shown.text().as_ref(),
        "ab\u{fffd}cd \u{fffd}needle z\u{fffd}w"
    );
    let at = rows.rows[0].find("needle").unwrap();
    let moved = shown.range(&(at..at + 6));
    assert_eq!(&shown.text()[moved], "needle");
}

#[test]
fn a_joiner_cut_to_a_row_start_is_judged_by_the_row_above() {
    // Four bytes hold the first two Persian letters, so the non-joiner starts the next row.
    let rows = chunk_lines(PERSIAN, 4);
    assert!(rows.rows[1].starts_with('\u{200c}'), "{:?}", rows.rows);
    assert_eq!(rows.shown_row(1).text(), &rows.rows[1]);
    // After an ASCII letter the same character hides, so it is marked.
    let rows = chunk_lines("ab\u{200c}cd", 2);
    assert!(rows.rows[1].starts_with('\u{200c}'), "{:?}", rows.rows);
    assert!(rows.shown_row(1).text().starts_with('\u{fffd}'));
    // A second joiner follows a joiner and no letter, so it is marked as in unbroken text.
    let rows = chunk_lines("\u{645}\u{200c}\u{200c}x", 5);
    assert_eq!(rows.rows[1].as_ref(), "\u{200c}x");
    assert_eq!(rows.shown_row(1).text().as_ref(), "\u{fffd}x");
    // The letter a joiner belongs to may lie behind a combining sign, and the cut may fall
    // before the joiner or before the sign.
    for text in [
        "\u{915}\u{94d}\u{200d}\u{937}",
        "abc\u{915}\u{94d}\u{200d}\u{937}",
    ] {
        let rows = chunk_lines(text, 6);
        let shown: String = (0..rows.len())
            .map(|ix| rows.shown_row(ix).text().to_string())
            .collect();
        assert_eq!(shown, text, "{:?}", rows.rows);
    }
    // A letter of a script that never joins lends nothing over the cut either.
    let rows = chunk_lines("\u{e9}\u{200d}b", 4);
    assert_eq!(rows.shown_row(1).text().as_ref(), "\u{fffd}b");
    // A joiner that ends a row is judged with the picture that starts the next one.
    let rows = chunk_lines("ab\u{1f468}\u{200d}\u{1f469}", 9);
    assert_eq!(rows.rows[0].as_ref(), "ab\u{1f468}\u{200d}");
    assert_eq!(rows.shown_row(0).text(), &rows.rows[0]);
    assert_eq!(rows.shown_row(1).text(), &rows.rows[1]);
    // With a letter or a new line after it, it joins nothing.
    for text in ["ab\u{1f468}\u{200d}xyz", "ab\u{1f468}\u{200d}\n\u{1f469}"] {
        let rows = chunk_lines(text, 9);
        assert_eq!(rows.shown_row(0).text().as_ref(), "ab\u{1f468}\u{fffd}");
    }
    // A new line starts afresh, whatever the line above ended with.
    let rows = chunk_lines("\u{645}\n\u{200c}x", 1_000);
    assert_eq!(rows.shown_row(1).text().as_ref(), "\u{fffd}x");
}

fn body_rows(cx: &mut TestAppContext, body: String) -> (AnyWindowHandle, Entity<BodyView>) {
    crate::support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let response = Response::new(200)
        .with_header("content-type", "text/plain")
        .with_text_body(body);
    let r = Arc::new(RequestResult::from_parts(
        ip("a.yml"),
        "a",
        Outcome::Passed,
        Some(response),
        Vec::new(),
    ));
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(r), w, cx))
    })
    .unwrap();
    frame(cx, win);
    assert!(matches!(
        view.read_with(cx, |v, _| v.shown()),
        Shown::Lines(_)
    ));
    (win, view)
}

#[gpui_kit::test]
fn a_body_shown_as_rows_is_drawn_marked_and_copied_as_received(cx: &mut TestAppContext) {
    // Past the editor's size, so the body is drawn as rows.
    let mut body = format!("x\u{ad}y {RLO} needle\n{PERSIAN}\n");
    body.push_str(&"filler line\n".repeat(30_000));
    let (win, view) = body_rows(cx, body.clone());
    let all = seen(cx, win);
    assert_marked(&all, &[&format!("x\u{fffd}y {RLO_SHOWN} needle"), PERSIAN]);
    // A find hit after the marks draws its highlight without leaving the text.
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| {
            v.open_find(w, cx);
            v.set_find_query("needle", w, cx);
        })
    })
    .unwrap();
    wait_real(cx, |cx| {
        frame(cx, win);
        view.read_with(cx, |v, cx| v.find_label(cx)) == "1 of 1"
    });
    assert_marked(&seen(cx, win), &[&format!("x\u{fffd}y {RLO_SHOWN} needle")]);
    cx.update_window(win, |_, w, cx| view.update(cx, |v, cx| v.copy(w, cx)))
        .unwrap();
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some(body.as_str()));
}

#[gpui_kit::test]
fn generated_code_notes_its_hidden_characters_and_copies_them(cx: &mut TestAppContext) {
    let a = "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: http://x.test/ok\n  body:\n    type: text\n    data: \"re\\u202Efund sh\\u200Bop\"\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", a)]);
    let s = started(cx, &col);
    choose_menu(
        cx,
        s.win,
        "a.yml",
        apinata_app::sidebar::model::NodeKind::Request,
        apinata_app::sidebar::menu::MenuEntry::GenerateCode,
    );
    let view = cx
        .update(|cx| apinata_app::generate_code::current(cx))
        .expect("the dialog is open");
    hinted(cx, s.win);
    assert_eq!(
        label(cx, s.win, "generate-code-hidden").as_deref(),
        Some("2 hidden characters. First: U+202E on line 4")
    );
    let (text, shown) = view.read_with(cx, |v, cx| {
        (v.text().to_owned(), v.editor().read(cx).value().to_string())
    });
    assert!(text.contains(RLO), "{text:?}");
    assert_eq!(shown, text, "the editor holds the code as generated");
    cx.update_window(s.win, |_, w, cx| w.click("generate-code-copy", cx))
        .unwrap();
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()), Some(text));
}

#[gpui_kit::test]
fn a_broken_file_notes_its_hidden_characters(cx: &mut TestAppContext) {
    let broken = format!("info: [\n  name: {RLO}\n  about: {PERSIAN}\n");
    let col = write_tree(&[("opencollection.yml", ROOT), ("bad.yml", &broken)]);
    let a = open_area_of(cx, col);
    let tab =
        a.ws.update(cx, |w, cx| w.open_broken(&a.root, ip("bad.yml"), false, cx))
            .expect("a broken tab");
    let view = a
        .view
        .read_with(cx, |t, _| t.broken_view(tab).cloned())
        .expect("the view");
    wait_real(cx, |cx| {
        frame(cx, a.win);
        view.read_with(cx, |v, cx| v.raw_text(cx)) == broken
    });
    hinted(cx, a.win);
    assert_eq!(
        label(cx, a.win, "broken-hidden").as_deref(),
        Some("2 hidden characters. First: U+202E on line 2")
    );
    assert_eq!(view.read_with(cx, |v, cx| v.raw_text(cx)), broken);
}

#[gpui_kit::test]
fn an_mcp_result_block_notes_its_hidden_characters(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let (m, out) = cx.read(|app| {
        let area = s.shell.read(app).tab_area().read(app);
        let editor = area.editor(tab).expect("editor").read(app);
        (editor.mcp_model().clone(), editor.mcp_output().clone())
    });
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.tools().is_empty()));
    let args = serde_json::json!({ "texts": [PERSIAN, RLO] }).to_string();
    assert!(m.update(cx, |m, cx| {
        m.run_saved(&root, ip("tools.yml"), "echo", &args, None, cx)
    }));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    hinted(cx, s.win);
    assert!(!present(cx, s.win, "mcp-block-hidden-0"), "Persian");
    assert_eq!(
        label(cx, s.win, "mcp-block-hidden-1").as_deref(),
        Some("2 hidden characters. First: U+202E on line 1")
    );
    let texts = out.read_with(cx, |o, cx| [o.block_text(0, cx), o.block_text(1, cx)]);
    assert_eq!(texts, [Some(PERSIAN.to_owned()), Some(RLO.to_owned())]);
    // A call the server refuses quotes the tool's name back in its error.
    assert!(m.update(cx, |m, cx| {
        m.run_saved(&root, ip("tools.yml"), RLO, "{}", None, cx)
    }));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    let message = label(cx, s.win, "mcp-result-message").expect("the failure's message");
    assert!(
        message.ends_with(&format!("no tool {RLO_SHOWN}")),
        "{message:?}"
    );
}

#[gpui_kit::test]
fn an_mcp_schema_notes_its_hidden_characters(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served_with(
        cx,
        mcp_fixture::McpScript {
            odd_tool: true,
            ..Default::default()
        },
    );
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let (m, tools) = cx.read(|app| {
        let area = s.shell.read(app).tab_area().read(app);
        let editor = area.editor(tab).expect("editor").read(app);
        (editor.mcp_model().clone(), editor.mcp_tools().clone())
    });
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.tools().is_empty()));
    m.update(cx, |m, cx| m.select_tool("odd", cx));
    hinted(cx, s.win);
    let schema = tools.read_with(cx, |t, cx| t.schema_text(cx));
    assert!(schema.contains(RLO), "{schema:?}");
    let note = label(cx, s.win, "mcp-schema-hidden").expect("the schema's note");
    assert!(
        note.starts_with("2 hidden characters. First: U+202E"),
        "{note}"
    );
}
