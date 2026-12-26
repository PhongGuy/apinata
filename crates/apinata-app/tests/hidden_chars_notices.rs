//! Confirm dialogs, alerts, the method tag and the WebSocket send error are drawn and
//! announced with hidden and direction-changing characters marked. What the action behind
//! them works on keeps its real bytes.

use crate::hidden_chars_labels::{assert_marked, seen};
use crate::support::Opened as _;
use crate::support::ws_script::Then;
use crate::support::*;
use crate::ws_connect::{connect, live, wait_phase};

use apinata_app::command::{Command, Edit, Target};
use apinata_app::confirm::{Ask, Choice, Quoted, ask};
use apinata_app::request_editor::method_rows;
use apinata_app::script_grant_dialog::GrantView;
use apinata_app::sidebar::batch::single_delete_ask;
use apinata_app::ui;
use apinata_app::ws_log_view::WsLogView;
use apinata_app::ws_model::WsPhase;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::select::SelectItem as _;
use gpui_kit::{AppContext as _, TestAppContext};

const MARK: char = '\u{fffd}';
// A family emoji held together by joiners, and Persian with a zero-width non-joiner.
const FAMILY: &str = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
const PERSIAN: &str = "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}";
// Text with a direction override and a zero-width space, and how it is shown.
const DISGUISED: &str = "pa\u{202e}th re\u{200b}ad";
const SHOWN: &str = "pa\u{fffd}th re\u{fffd}ad";

fn two_requests() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("A", "http://127.0.0.1:1/")),
    ])
}

#[track_caller]
fn assert_unmarked(all: &[String], wants: &[&str]) {
    for want in wants {
        assert!(all.iter().any(|t| t.contains(want)), "{want:?} in {all:?}");
    }
    let marked: Vec<&String> = all.iter().filter(|t| t.contains(MARK)).collect();
    assert!(marked.is_empty(), "{marked:?}");
}

fn question(title: &str, detail: &str) -> Ask {
    Ask {
        title: title.to_owned().into(),
        detail: Some(detail.to_owned().into()),
        choices: vec![Choice {
            id: "confirm-cancel",
            label: format!("Keep {title}").into(),
            danger: false,
        }],
        default: 0,
        cancel: 0,
    }
}

#[gpui_kit::test]
fn a_confirm_dialog_marks_its_title_and_detail(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let spec = question("Delete \"in\u{202e}voice\"?", "From sh\u{200b}op.");
    let _rx = cx
        .update_window(s.win, |_, w, cx| ask(spec, w, cx))
        .unwrap();
    let win = confirm_window(cx).expect("the dialog opened");
    let all = seen(cx, win);
    assert_marked(
        &all,
        &[
            "Delete \"in\u{fffd}voice\"?",
            "From sh\u{fffd}op.",
            "Keep Delete \"in\u{fffd}voice\"?",
        ],
    );
}

// The launch and script dialogs draw an `Ask` over their own lists.
#[gpui_kit::test]
fn the_launch_and_grant_dialogs_mark_their_question(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let spec = question("Start \"in\u{202e}voice\"?", "From sh\u{200b}op.");
    let _launch = cx
        .update_window(s.win, |_, w, cx| {
            apinata_app::mcp_launch_dialog::open(spec, Vec::new(), w, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let all = seen(cx, s.win);
    assert_marked(&all, &["Start \"in\u{fffd}voice\"?", "From sh\u{fffd}op."]);
    cx.update_window(s.win, |_, w, cx| w.close_all_dialogs(cx))
        .unwrap();
    frame(cx, s.win);
    let spec = question("Run \"in\u{202e}voice\"?", "From sh\u{200b}op.");
    let view = GrantView {
        scripts: Vec::new(),
        modules: Vec::new(),
    };
    let _grant = cx
        .update_window(s.win, |_, w, cx| {
            apinata_app::script_grant_dialog::open(spec, view, w, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let all = seen(cx, s.win);
    assert_marked(&all, &["Run \"in\u{fffd}voice\"?", "From sh\u{fffd}op."]);
}

#[gpui_kit::test]
fn a_confirm_dialog_draws_real_scripts_and_emoji_as_written(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let spec = question(FAMILY, PERSIAN);
    let _rx = cx
        .update_window(s.win, |_, w, cx| ask(spec, w, cx))
        .unwrap();
    let win = confirm_window(cx).expect("the dialog opened");
    let all = seen(cx, win);
    assert_unmarked(&all, &[FAMILY, PERSIAN]);
}

#[gpui_kit::test]
fn an_alert_marks_its_title_and_description(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, cx| {
        ui::alert(
            format!("title {DISGUISED}"),
            format!("body {DISGUISED}"),
            w,
            cx,
        )
    })
    .unwrap();
    cx.run_until_parked();
    let all = seen(cx, s.win);
    assert_marked(&all, &[&format!("title {SHOWN}"), &format!("body {SHOWN}")]);
}

// The sidebar's delete prompt quotes the request's name; the delete acts on its file.
#[gpui_kit::test]
fn deleting_a_disguised_request_asks_with_the_marked_name_and_deletes_its_file(
    cx: &mut TestAppContext,
) {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_owned()),
            (
                "a.yml",
                request("\"in\\u202Evoice\"", "http://127.0.0.1:1/"),
            ),
            ("b.yml", request("B", "http://127.0.0.1:1/")),
        ],
    );
    // The question is built from the real name, and marked only where it is drawn.
    let built = single_delete_ask("in\u{202e}voice", false, true, false);
    assert_eq!(built.title.as_ref(), "Delete \"in\u{202e}voice\"?");
    crate::sidebar_trash::select_and_delete(cx, &h, "a.yml");
    let win = confirm_window(cx).expect("no trash keeps the prompt");
    let all = seen(cx, win);
    assert_marked(&all, &["Delete \"in\u{fffd}voice\"?"]);
    answer_confirm(cx, "confirm-delete");
    frame(cx, h.win);
    assert!(!h.root.join("a.yml").exists(), "the named file is deleted");
    assert!(h.root.join("b.yml").exists());
}

// A collection that fails to open is reported with its path, which may be disguised.
#[gpui_kit::test]
fn a_failed_open_marks_the_path_it_quotes(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let missing = col.path().join("go\u{202e}ne");
    s.ws.update(cx, |w, cx| w.open(missing.clone(), cx));
    settle(cx);
    let all = seen(cx, s.win);
    assert_marked(&all, &["Could not open collection", "go\u{fffd}ne"]);
}

#[test]
fn a_custom_method_is_abbreviated_with_its_hidden_characters_marked() {
    assert_eq!(ui::short_method("pu\u{202e}rge").as_ref(), "PU\u{fffd}R");
    let tag = ui::method_tag("L\u{200b}INK");
    assert_eq!(tag.label().as_ref(), "L\u{fffd}IN");
    assert_eq!(ui::short_method("delete").as_ref(), "DEL");
    assert_eq!(ui::short_method("PURGE").as_ref(), "PURG");
}

#[test]
fn the_method_select_shows_a_custom_method_marked_and_picks_the_real_one() {
    let rows = method_rows("PU\u{202e}RGE");
    let custom = rows.last().expect("the custom row");
    assert_eq!(custom.title().as_ref(), "PU\u{fffd}RGE");
    assert_eq!(custom.value().as_ref(), "PU\u{202e}RGE");
}

#[gpui_kit::test]
fn a_sidebar_row_marks_a_custom_method_from_its_file(cx: &mut TestAppContext) {
    let custom = "info:\n  name: Odd\n  type: http\n  seq: 1\nhttp:\n  method: \
                  \"PU\\u202ERGE\"\n  url: \"http://127.0.0.1:1/\"\n";
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_owned()),
            ("odd.yml", custom.to_owned()),
        ],
    );
    let all = seen(cx, h.win);
    assert_marked(&all, &["PU\u{fffd}R"]);
    // The method a send would use is the file's own.
    let stored = ws_snap(cx, &h.ws, &h.root).content.requests[&ip("odd.yml")]
        .method
        .clone();
    assert_eq!(stored, "PU\u{202e}RGE");
}

// A send that names an undefined variable says so under the log, quoting the variable.
#[gpui_kit::test]
fn a_websocket_send_error_is_shown_marked_and_kept_as_written(cx: &mut TestAppContext) {
    let l = live(cx, Then::Echo, "/ws");
    connect(cx, &l);
    wait_phase(cx, &l, |p| *p == WsPhase::Open);
    let list = view_of(cx, &l.ws, &l.root, "echo.yml")
        .ws
        .clone()
        .unwrap()
        .messages;
    let edit = Command::Edit {
        target: Target::Request(ip("echo.yml")),
        edit: Edit::WsMessages(apinata_app::ws_messages::set_data(
            &list,
            0,
            "{{mis\u{202e}sing}}",
        )),
    };
    l.ws.update(cx, |w, cx| w.send(&l.root, edit, cx));
    cx.run_until_parked();
    l.model
        .update(cx, |m, cx| m.send_selected(&l.root, ip("echo.yml"), cx));
    let error = |cx: &mut TestAppContext| {
        l.model
            .read_with(cx, |m, _| m.send_error().map(str::to_owned))
    };
    wait_real(cx, |cx| error(cx).is_some());
    let kept = error(cx).unwrap();
    assert!(kept.contains("mis\u{202e}sing"), "{kept:?}");
    let shown = l
        .model
        .read_with(cx, |m, _| m.shown_send_error())
        .expect("an error is shown");
    assert!(shown.contains("mis\u{fffd}sing"), "{shown:?}");
    assert!(!shown.contains('\u{202e}'), "{shown:?}");
    // The line under the log draws and announces the marked text.
    crate::support::init(cx);
    let model = l.model.clone();
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| WsLogView::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let all = seen(cx, win);
    assert_marked(&all, &["mis\u{fffd}sing"]);
}

// Resolves only while `T` is neither an element nor shared text: were it either, both impls
// below would apply and the call in the test would not compile.
trait NotDrawable<Marker> {
    fn holds() {}
}
impl<T> NotDrawable<()> for T {}
impl<T: gpui_kit::IntoElement> NotDrawable<u8> for T {}
impl<T: Into<gpui_kit::SharedString>> NotDrawable<u16> for T {}

#[test]
fn a_questions_text_cannot_be_drawn_before_it_is_marked() {
    <Quoted as NotDrawable<_>>::holds();
    let title = Quoted::from("Delete \"in\u{202e}voice\"?");
    assert_eq!(title.shown().as_ref(), "Delete \"in\u{fffd}voice\"?");
    assert_eq!(
        &*title, "Delete \"in\u{202e}voice\"?",
        "what it compares by"
    );
    assert_eq!(Quoted::from(FAMILY).shown().as_ref(), FAMILY);
    assert_eq!(Quoted::from(PERSIAN).shown().as_ref(), PERSIAN);
}
