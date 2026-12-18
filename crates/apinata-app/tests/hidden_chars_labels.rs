//! Names from a collection file and text from a server are drawn and announced with their
//! hidden and direction-changing characters marked, outside editable fields. What is stored,
//! matched and retyped keeps its real bytes.

use crate::support::*;

use apinata_app::command::NoticeKind;
use apinata_app::grpc_call_model::{GrpcCallPhase, call_badge};
use apinata_app::kv_grid::KvColumn;
use apinata_app::palette::request_entries;
use apinata_app::runner_view::{failure_detail, failure_reason, row_label, row_name};
use apinata_app::shell::notice_message;
use apinata_app::sidebar::model::{Expanded, Node, build, to_tree_items};
use apinata_app::snapshot::SnapshotCache;
use apinata_app::ui::{KvCell, kv_view, status_pill};
use apinata_app::ws_model::{WsPhase, badge};
use apinata_core::{
    ClosedBy, Collection, ConnectCause, ExecError, ItemPath, Outcome, RequestResult, ResolveError,
    RunError,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, Window, WindowOptions, div,
};

const RLO: char = '\u{202e}';
const ZWSP: char = '\u{200b}';
const MARK: char = '\u{fffd}';
// A family emoji held together by joiners, and Persian with a zero-width non-joiner.
const FAMILY: &str = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
const PERSIAN: &str = "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}";

fn raw(text: &str) -> bool {
    text.contains([RLO, ZWSP])
}

// A collection whose every name holds a hidden character, written as YAML escapes.
fn disguised() -> tempfile::TempDir {
    write_tree(&[
        (
            "opencollection.yml",
            "opencollection: 1.0.0\ninfo:\n  name: \"sh\\u200Bop\"\n",
        ),
        ("users/folder.yml", &folder("\"Peo\\u202Eple\"")),
        (
            "users/get.yml",
            &request("\"in\\u202Evoice\"", "http://127.0.0.1:1/"),
        ),
        (
            "top.yml",
            &request("\"re\\u200Bfund\"", "http://127.0.0.1:1/"),
        ),
        // An environment is named by its file, so the character sits in the file name.
        ("environments/st\u{202e}age.yml", "name: stage\n"),
    ])
}

// Every accessible label and description, and every observed text, of the last frame.
pub(crate) fn seen(cx: &mut TestAppContext, win: AnyWindowHandle) -> Vec<String> {
    use gpui_kit::base::test_support::{snapshots, texts};
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        let mut all: Vec<String> = Vec::new();
        for e in snapshots(w) {
            all.extend(e.label().map(str::to_owned));
            all.extend(e.description().map(str::to_owned));
        }
        all.extend(texts(w).iter().map(|t| t.text().to_owned()));
        all
    })
    .unwrap()
}

#[track_caller]
pub(crate) fn assert_marked(seen: &[String], wants: &[&str]) {
    let leaked: Vec<&String> = seen.iter().filter(|t| raw(t)).collect();
    assert!(leaked.is_empty(), "drawn as written: {leaked:?}");
    for want in wants {
        assert!(
            seen.iter().any(|t| t.contains(want)),
            "{want:?} is not shown in {seen:?}"
        );
    }
}

fn nodes(dir: &tempfile::TempDir, name: &str) -> Vec<Node> {
    let content = SnapshotCache::new().build(&Collection::open(dir.path()).unwrap());
    build(
        &[(dir.path(), name, Some(&content))],
        &[],
        &Expanded::new(),
        "",
        None,
    )
}

#[test]
fn a_sidebar_row_shows_its_name_marked_and_keeps_the_real_one() {
    let dir = disguised();
    let n = nodes(&dir, "sh\u{200b}op");
    let top = (n[0].children.iter())
        .find(|c| c.path.as_str() == "top.yml")
        .expect("the request row");
    assert_eq!(top.name, "re\u{200b}fund", "a rename starts from this");
    assert_eq!(top.shown_name().as_ref(), "re\u{fffd}fund");
    assert_eq!(n[0].shown_name().as_ref(), "sh\u{fffd}op");
    let items = to_tree_items(&n);
    assert_eq!(items[0].label.as_ref(), "sh\u{fffd}op");
    let labels: Vec<String> = (items[0].children.iter())
        .map(|i| i.label.to_string())
        .collect();
    assert!(labels.contains(&"re\u{fffd}fund".to_owned()), "{labels:?}");
    assert!(labels.contains(&"Peo\u{fffd}ple".to_owned()), "{labels:?}");
}

#[test]
fn a_sidebar_row_leaves_real_scripts_and_emoji_alone() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request(FAMILY, "http://127.0.0.1:1/")),
        ("b.yml", &request(PERSIAN, "http://127.0.0.1:1/")),
    ]);
    let n = nodes(&dir, "c");
    let labels: Vec<String> = (to_tree_items(&n)[0].children.iter())
        .map(|i| i.label.to_string())
        .collect();
    assert_eq!(labels, [FAMILY, PERSIAN]);
    assert_eq!(n[0].children[0].shown_name().as_ref(), FAMILY);
}

#[gpui_kit::test]
fn the_sidebar_tab_and_breadcrumb_mark_hidden_characters(cx: &mut TestAppContext) {
    let col = disguised();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "users/get.yml");
    settle(cx);
    let all = seen(cx, s.win);
    assert_marked(
        &all,
        &[
            "in\u{fffd}voice",
            "re\u{fffd}fund",
            "Peo\u{fffd}ple",
            "sh\u{fffd}op",
            "Rename request in\u{fffd}voice",
        ],
    );
    // The file's own name is untouched: it is what a rename, a save and a search work on.
    let stored = ws_snap(cx, &s.ws, &s.root).content.requests[&ip("users/get.yml")]
        .name
        .clone();
    assert_eq!(stored, "in\u{202e}voice");
}

#[gpui_kit::test]
fn real_scripts_and_emoji_are_drawn_as_written(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request(FAMILY, "http://127.0.0.1:1/")),
        ("b.yml", &request(PERSIAN, "http://127.0.0.1:1/")),
    ]);
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "b.yml");
    settle(cx);
    let all = seen(cx, s.win);
    assert!(all.iter().any(|t| t == FAMILY), "{all:?}");
    assert!(all.iter().any(|t| t == PERSIAN), "{all:?}");
    let marked: Vec<&String> = all.iter().filter(|t| t.contains(MARK)).collect();
    assert!(marked.is_empty(), "{marked:?}");
}

#[gpui_kit::test]
fn a_rename_in_the_sidebar_starts_from_the_real_name(cx: &mut TestAppContext) {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_owned()),
            (
                "top.yml",
                request("\"re\\u200Bfund\"", "http://127.0.0.1:1/"),
            ),
        ],
    );
    let (view, root) = (h.view.clone(), h.root.clone());
    cx.update_window(h.win, |_, w, cx| {
        view.update(cx, |s, cx| s.start_rename(&root, &ip("top.yml"), w, cx))
    })
    .unwrap();
    frame(cx, h.win);
    // Enter on the untouched field sends nothing, so the name on disk is still the real one.
    cx.update_window(h.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    let text = std::fs::read_to_string(h.root.join("top.yml")).unwrap();
    assert!(text.contains("re\\u200Bfund"), "{text}");
    assert_eq!(
        ws_snap(cx, &h.ws, &h.root).content.requests[&ip("top.yml")].name,
        "re\u{200b}fund"
    );
}

#[gpui_kit::test]
fn the_palette_marks_a_request_and_keeps_its_real_name_to_open_by(cx: &mut TestAppContext) {
    let col = disguised();
    let s = started(cx, &col);
    cx.simulate_keystrokes(s.win, &key("shift-p"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input("voice", cx))
        .unwrap();
    let all = seen(cx, s.win);
    assert_marked(&all, &["in\u{fffd}voice"]);
    let entries = s.ws.read_with(cx, request_entries);
    assert!(
        entries.iter().any(|e| e.label == "in\u{202e}voice"),
        "the entry keeps the real name"
    );
}

#[gpui_kit::test]
fn the_environment_picker_marks_a_name_and_selects_the_real_one(cx: &mut TestAppContext) {
    let col = disguised();
    let s = started(cx, &col);
    let root = s.root.clone();
    let listed = s.ws.read_with(cx, |w, cx| w.environments(&root, cx));
    assert_eq!(listed, ["st\u{202e}age"], "the list keeps the real name");
    s.ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("st\u{202e}age".to_owned()), cx)
    });
    settle(cx);
    frame(cx, s.win);
    let button = cx
        .update_window(s.win, |_, w, _| {
            (w.within("title-bar").find("env-select").label()).map(str::to_owned)
        })
        .unwrap()
        .unwrap_or_default();
    assert!(button.ends_with("st\u{fffd}age"), "{button:?}");
    cx.update_window(s.win, |_, w, cx| {
        w.within("title-bar").click("env-select", cx)
    })
    .unwrap();
    let all = seen(cx, s.win);
    assert_marked(&all, &["st\u{fffd}age"]);
    assert_eq!(
        s.ws.read_with(cx, |w, cx| w.selected_environment(&s.root, cx)),
        Some("st\u{202e}age".to_owned())
    );
}

#[test]
fn a_notice_marks_the_error_it_quotes() {
    let kind = NoticeKind::Failed {
        target: None,
        message: "could not read in\u{202e}voice.yml".into(),
        row: None,
    };
    assert_eq!(
        notice_message(&kind).as_deref(),
        Some("could not read in\u{fffd}voice.yml")
    );
    let kind = NoticeKind::Failed {
        target: None,
        message: format!("could not read {PERSIAN}"),
        row: None,
    };
    assert_eq!(
        notice_message(&kind),
        Some(format!("could not read {PERSIAN}"))
    );
}

#[test]
fn a_close_reason_and_a_status_message_are_marked() {
    let closed = WsPhase::Closed {
        code: Some(1000),
        reason: "by\u{202e}e".into(),
        by: ClosedBy::Server,
    };
    assert_eq!(badge(&closed), "Closed 1000 by\u{fffd}e");
    assert_eq!(
        badge(&WsPhase::Failed("no\u{200b}pe".into())),
        "Failed: no\u{fffd}pe"
    );
    let ended = GrpcCallPhase::Ended {
        status: 5,
        message: "mis\u{202e}sing".into(),
    };
    assert_eq!(call_badge(&ended), "NOT_FOUND: mis\u{fffd}sing");
    let ended = GrpcCallPhase::Ended {
        status: 5,
        message: PERSIAN.into(),
    };
    assert_eq!(call_badge(&ended), format!("NOT_FOUND: {PERSIAN}"));
}

#[test]
fn the_status_pill_marks_a_reason_phrase() {
    assert_eq!(
        status_pill(200, "O\u{202e}K").text().as_ref(),
        "200 O\u{fffd}K"
    );
    assert_eq!(status_pill(200, "OK").text().as_ref(), "200 OK");
}

struct Table;

impl Render for Table {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let columns = vec![
            KvColumn::flex("h-head-name", "h-name", "Name"),
            KvColumn::flex("h-head-value", "h-value", "Value"),
        ];
        let rows = vec![
            vec![
                KvCell::Text("x-na\u{200b}me".into()),
                KvCell::Text("va\u{202e}lue".into()),
            ],
            vec![KvCell::Text("x-who".into()), KvCell::Muted(FAMILY.into())],
        ];
        div().size_full().child(kv_view("h", columns, rows))
    }
}

#[gpui_kit::test]
fn a_read_only_table_marks_names_and_values(cx: &mut TestAppContext) {
    crate::support::init(cx);
    let (win, _) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Table)))
        .opened(cx)
        .unwrap();
    let all = seen(cx, win);
    assert_marked(&all, &["x-na\u{fffd}me", "va\u{fffd}lue"]);
    assert!(all.iter().any(|t| t == FAMILY), "{all:?}");
}

#[test]
fn a_runner_row_marks_the_name_it_shows() {
    assert_eq!(row_name("in\u{202e}voice", None), "in\u{fffd}voice");
    assert_eq!(
        row_label("get", "re\u{200b}fund", None),
        "GET re\u{fffd}fund"
    );
    assert_eq!(row_label("ge\u{202e}t", "a", None), "GE\u{fffd}T a");
    assert_eq!(row_name(PERSIAN, None), PERSIAN);
}

#[test]
fn a_runner_row_marks_the_error_it_quotes() {
    let path = ItemPath::new("a.yml").expect("a valid item path");
    let mut r = RequestResult::from_parts(path, "a", Outcome::Errored, None, Vec::new());
    r.error = Some(RunError::Resolve(ResolveError::UndefinedVariable {
        name: "mis\u{202e}sing".into(),
        hint: None,
    }));
    let reason = failure_reason(&r, None).expect("a reason");
    assert!(reason.contains("mis\u{fffd}sing"), "{reason:?}");
    r.error = Some(RunError::Exec(ExecError::connect(
        "http://127.0.0.1:1/",
        "tcp\u{200b} connect error",
        ConnectCause::Refused,
    )));
    let full = failure_detail(&r).expect("the whole chain");
    assert!(full.contains("tcp\u{fffd} connect error"), "{full:?}");
}
