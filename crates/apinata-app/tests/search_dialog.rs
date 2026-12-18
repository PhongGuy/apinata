//! The Search collection dialog: opening, listing hits grouped by request, keyboard and
//! click selection, focus return and secret hygiene.

use crate::support;

use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::script_section::ScriptSection;
use apinata_app::search_dialog::{Latest, script_for, script_hit_label, section_for, summary};
use apinata_core::{RequestKind, ScriptPhase, SearchField};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use support::*;

fn files() -> Vec<(&'static str, String)> {
    let with_header = "info:\n  name: b\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://x/b\"\n  headers:\n    - name: X-Needle\n      value: needle-value\n";
    vec![
        ("opencollection.yml", ROOT.to_owned()),
        ("a.yml", request("a", "http://x/needle")),
        ("b.yml", with_header.to_owned()),
    ]
}

fn collection() -> tempfile::TempDir {
    let owned = files();
    let refs: Vec<(&str, &str)> = owned.iter().map(|(p, t)| (*p, t.as_str())).collect();
    write_tree(&refs)
}

fn open_search(cx: &mut TestAppContext, s: &Started) {
    cx.simulate_keystrokes(s.win, &key("shift-f"));
    frame(cx, s.win);
}

fn type_query(cx: &mut TestAppContext, s: &Started, text: &str) {
    cx.update_window(s.win, |_, w, cx| w.input(text, cx))
        .unwrap();
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "search-summary")
    });
}

fn label(
    cx: &mut TestAppContext,
    s: &Started,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    let id = id.into();
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn dialog_open(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

#[gpui_kit::test]
fn the_shortcut_opens_the_dialog(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    assert!(dialog_open(cx, &s));
    assert!(present(cx, s.win, "collection-search"));
}

#[gpui_kit::test]
fn the_empty_query_names_everything_search_covers(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    assert_eq!(
        label(cx, &s, "search-input").as_deref(),
        Some("Search the collection")
    );
}

#[gpui_kit::test]
fn hits_are_grouped_under_their_request(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "NEEDLE");
    assert_eq!(label(cx, &s, "search-summary").as_deref(), Some("3 hits"));
    assert_eq!(
        label(cx, &s, ("search-group", 0usize)).as_deref(),
        Some("a.yml")
    );
    assert_eq!(
        label(cx, &s, ("search-group", 1usize)).as_deref(),
        Some("b.yml")
    );
    assert_eq!(
        label(cx, &s, ("search-hit", 0usize)).as_deref(),
        Some("URL: http://x/needle")
    );
    assert_eq!(
        label(cx, &s, ("search-hit", 1usize)).as_deref(),
        Some("Header name: X-Needle")
    );
}

#[gpui_kit::test]
fn enter_opens_the_first_hit_and_closes_the_dialog(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "needle");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s));
    assert_eq!(tab_names(cx, &s.ws), ["a.yml"]);
}

#[gpui_kit::test]
fn down_moves_the_selection_before_enter(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "needle");
    cx.simulate_keystrokes(s.win, "down enter");
    frame(cx, s.win);
    assert_eq!(tab_names(cx, &s.ws), ["b.yml"]);
}

#[gpui_kit::test]
fn clicking_a_hit_opens_it(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "needle");
    cx.update_window(s.win, |_, w, cx| w.click(("search-hit", 1usize), cx))
        .unwrap();
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s));
    assert_eq!(tab_names(cx, &s.ws), ["b.yml"]);
}

#[gpui_kit::test]
fn opening_a_header_hit_shows_the_headers_section(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "needle-value");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    let section = s.shell.read_with(cx, |sh, cx| {
        let tab = sh.workspace().read(cx).tabs().active().unwrap().id;
        sh.tab_area()
            .read(cx)
            .editor(tab)
            .map(|e| e.read(cx).section())
    });
    assert_eq!(section, Some(Section::Headers));
}

// ---- script hits ----

const MCP_SCRIPTS: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"http://127.0.0.1:9/mcp\"\nruntime:\n  scripts:\n    - type: mcp:before-connect\n      code: \"// \u{fc}\u{e9}\\nbc_marker()\"\n    - type: after-response\n      code: x()\n    - type: mcp:after-close\n      code: ac_marker()\n";
const HTTP_SCRIPTS: &str = "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://x/h\"\nruntime:\n  scripts:\n    - type: before-request\n      code: p()\n    - type: tests\n      code: \"t();\\ntests_marker()\"\n";
const GRPC_SCRIPTS: &str = "info:\n  name: g\n  type: grpc\n  seq: 3\n\ngrpc:\n  url: \"grpc://127.0.0.1:1\"\n  method: /demo.Demo/Get\n  methodType: unary\n  auth: inherit\nruntime:\n  scripts:\n    - type: grpc:before-call-start\n      code: s()\n    - type: grpc:after-call-end\n      code: \"e();\\nhook_end()\"\n    - type: tests\n      code: \"t();\\ngt_marker()\"\n";

fn script_collection() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("m.yml", MCP_SCRIPTS),
        ("h.yml", HTTP_SCRIPTS),
        ("g.yml", GRPC_SCRIPTS),
    ])
}

// Searches for `query` and opens the first hit.
fn open_first_hit(cx: &mut TestAppContext, s: &Started, query: &str) {
    open_search(cx, s);
    type_query(cx, s, query);
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    frame(cx, s.win);
}

fn active_editor(cx: &mut TestAppContext, s: &Started) -> Entity<RequestEditor> {
    s.shell.read_with(cx, |sh, cx| {
        let tab = sh.workspace().read(cx).tabs().active().unwrap().id;
        sh.tab_area().read(cx).editor(tab).cloned().expect("editor")
    })
}

// The side on show and `phase`'s selected text and range.
fn picked(
    cx: &mut TestAppContext,
    section: &Entity<ScriptSection>,
    phase: ScriptPhase,
) -> (Option<ScriptPhase>, std::ops::Range<usize>, String) {
    let shown = section.read_with(cx, |s, _| s.shown());
    let code = section
        .read_with(cx, |s, _| s.code(phase).cloned())
        .unwrap();
    let (sel, value) = code.read_with(cx, |c, _| (c.selected_range(), c.value().to_string()));
    (shown, sel, value)
}

#[test]
fn a_script_hit_carries_its_phase_and_range() {
    let dir = script_collection();
    let c = apinata_core::Collection::open(dir.path()).expect("opens");
    let hits = c.search("ac_marker").hits;
    let hit = hits
        .iter()
        .find(|h| h.field == SearchField::Script)
        .unwrap();
    assert_eq!(script_for(hit), Some((ScriptPhase::AfterClose, 0..9)));
    let name = &c.search("Tools").hits[0];
    assert_eq!(name.field, SearchField::Name);
    assert_eq!(script_for(name), None);
}

#[gpui_kit::test]
fn opening_a_before_connect_hit_selects_it_in_a_fresh_tab(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    open_first_hit(cx, &s, "bc_marker");
    assert_eq!(tab_names(cx, &s.ws), ["m.yml"]);
    let e = active_editor(cx, &s);
    assert_eq!(e.read_with(cx, |e, _| e.section()), Section::Script);
    let mcp = e.read_with(cx, |e, _| e.mcp_script().clone());
    let (shown, sel, value) = picked(cx, &mcp, ScriptPhase::BeforeConnect);
    assert_eq!(shown, Some(ScriptPhase::BeforeConnect));
    let at = value.find("bc_marker").unwrap();
    assert_ne!(at, value[..at].chars().count());
    assert_eq!(sel, at..at + 9);
}

#[gpui_kit::test]
fn opening_an_after_close_hit_switches_to_its_tab(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    open_first_hit(cx, &s, "ac_marker");
    let e = active_editor(cx, &s);
    let mcp = e.read_with(cx, |e, _| e.mcp_script().clone());
    let (shown, sel, value) = picked(cx, &mcp, ScriptPhase::AfterClose);
    // The first load alone would show Before connect, the first side with a script.
    assert_eq!(shown, Some(ScriptPhase::AfterClose));
    assert_eq!(&value[sel], "ac_marker");
}

#[gpui_kit::test]
fn a_second_hit_in_an_open_tab_moves_the_side_and_selection(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    open_first_hit(cx, &s, "ac_marker");
    open_first_hit(cx, &s, "bc_marker");
    assert_eq!(tab_names(cx, &s.ws), ["m.yml"]);
    let e = active_editor(cx, &s);
    let mcp = e.read_with(cx, |e, _| e.mcp_script().clone());
    let (shown, sel, value) = picked(cx, &mcp, ScriptPhase::BeforeConnect);
    assert_eq!(shown, Some(ScriptPhase::BeforeConnect));
    assert_eq!(&value[sel], "bc_marker");
}

#[gpui_kit::test]
fn opening_an_http_tests_hit_shows_the_post_response_side(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    open_first_hit(cx, &s, "tests_marker");
    let e = active_editor(cx, &s);
    assert_eq!(e.read_with(cx, |e, _| e.section()), Section::Script);
    let http = e.read_with(cx, |e, _| e.script().clone());
    let (shown, sel, value) = picked(cx, &http, ScriptPhase::Tests);
    assert_eq!(shown, Some(ScriptPhase::PostResponse));
    assert_eq!(&value[sel], "tests_marker");
}

// In a short window, as under a shown response, the tests editor stacks below the fold of the
// section body, so opening a tests hit must scroll the body until the selected match shows.
#[gpui_kit::test]
fn opening_a_tests_hit_scrolls_the_stacked_editor_into_view(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(500.)));
    frame(cx, s.win);
    open_first_hit(cx, &s, "tests_marker");
    let http = active_editor(cx, &s).read_with(cx, |e, _| e.script().clone());
    let (body, tests) = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            (
                w.find("section-body").bounds(),
                w.find("script-tests-code").bounds(),
            )
        })
        .unwrap();
    let caret = http.read_with(cx, |h, cx| h.caret(cx)).expect("a caret");
    // Bounds land on sub-pixel edges, so the caret may overhang the body by less than a pixel.
    let half = gpui_kit::px(0.5);
    assert!(
        body.top() <= caret.top() + half && caret.bottom() <= body.bottom() + half,
        "caret {caret:?} of the tests editor {tests:?} lies outside the body {body:?}"
    );
}

use apinata_app::config_editor::{ConfigEditor, ConfigSection};
use apinata_app::search_dialog::OpenSearchHit;
use apinata_app::tabs::TabKind;
use apinata_core::SearchItem;

const CONFIG_ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\nrequest:\n  scripts:\n    - type: tests\n      code: \"t();\\nc_marker()\"\n";
const CONFIG_USERS: &str = "info:\n  name: Users\n  type: folder\nrequest:\n  scripts:\n    - type: before-request\n      code: \"p();\\nf_marker()\"\n    - type: after-response\n      code: post_marker()\n";

fn config_collection() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", CONFIG_ROOT),
        ("users/folder.yml", CONFIG_USERS),
        ("users/r.yml", &request("r", "http://x/r")),
    ])
}

// The active tab's kind and its settings editor.
fn active_config(cx: &mut TestAppContext, s: &Started) -> (TabKind, Entity<ConfigEditor>) {
    s.shell.read_with(cx, |sh, cx| {
        let tab = sh.workspace().read(cx).tabs().active().unwrap().clone();
        let editor =
            (sh.tab_area().read(cx).config_editor(tab.id).cloned()).expect("a settings editor");
        (tab.kind, editor)
    })
}

#[gpui_kit::test]
fn opening_a_folder_script_hit_selects_it_in_the_folder_settings(cx: &mut TestAppContext) {
    let s = started(cx, &config_collection());
    open_first_hit(cx, &s, "f_marker");
    let (kind, editor) = active_config(cx, &s);
    assert_eq!(kind, TabKind::Folder(ip("users")));
    assert_eq!(
        editor.read_with(cx, |e, _| e.section()),
        ConfigSection::Script
    );
    let script = editor.read_with(cx, |e, _| e.script().clone());
    let (shown, sel, value) = picked(cx, &script, ScriptPhase::PreRequest);
    assert_eq!(shown, Some(ScriptPhase::PreRequest));
    assert_eq!(&value[sel], "f_marker");
}

#[gpui_kit::test]
fn a_second_folder_hit_moves_the_side_in_the_same_tab(cx: &mut TestAppContext) {
    let s = started(cx, &config_collection());
    open_first_hit(cx, &s, "f_marker");
    open_first_hit(cx, &s, "post_marker");
    assert_eq!(s.ws.read_with(cx, |w, _| w.tabs().entries().len()), 1);
    let (_, editor) = active_config(cx, &s);
    let script = editor.read_with(cx, |e, _| e.script().clone());
    let (shown, sel, value) = picked(cx, &script, ScriptPhase::PostResponse);
    assert_eq!(shown, Some(ScriptPhase::PostResponse));
    assert_eq!(&value[sel], "post_marker");
}

#[gpui_kit::test]
fn opening_a_collection_tests_hit_shows_the_tests_section(cx: &mut TestAppContext) {
    let s = started(cx, &config_collection());
    open_first_hit(cx, &s, "c_marker");
    let (kind, editor) = active_config(cx, &s);
    assert_eq!(kind, TabKind::Collection);
    assert_eq!(
        editor.read_with(cx, |e, _| e.section()),
        ConfigSection::Tests
    );
    let tests = editor.read_with(cx, |e, _| e.tests_script().clone());
    let (_, sel, value) = picked(cx, &tests, ScriptPhase::Tests);
    assert_eq!(&value[sel], "c_marker");
}

#[gpui_kit::test]
fn a_hit_on_a_vanished_folder_opens_nothing(cx: &mut TestAppContext) {
    let s = started(cx, &config_collection());
    cx.dispatch_action(
        s.win,
        OpenSearchHit {
            root: s.root.clone(),
            item: SearchItem::Folder,
            path: ip("gone"),
            section: None,
            script: Some((ScriptPhase::PreRequest, 0..1)),
        },
    );
    frame(cx, s.win);
    assert!(s.ws.read_with(cx, |w, _| w.tabs().entries().is_empty()));
}

#[gpui_kit::test]
fn the_shortcut_opens_the_dialog_from_a_focused_script_editor(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    open_first_hit(cx, &s, "ac_marker");
    let mcp = active_editor(cx, &s).read_with(cx, |e, _| e.mcp_script().clone());
    let code = mcp.read_with(cx, |s, _| s.code(ScriptPhase::AfterClose).cloned());
    let handle = code
        .unwrap()
        .read_with(cx, gpui_kit::Focusable::focus_handle);
    assert!(
        cx.update_window(s.win, |_, w, _| handle.is_focused(w))
            .unwrap()
    );
    open_search(cx, &s);
    assert!(dialog_open(cx, &s));
}

#[gpui_kit::test]
fn escape_closes_the_dialog(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "needle");
    cx.simulate_keystrokes(s.win, "escape");
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s));
}

#[gpui_kit::test]
fn a_query_without_hits_says_so(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "zzzz-none");
    assert_eq!(label(cx, &s, "search-summary").as_deref(), Some("No hits"));
    assert!(!present(cx, s.win, ("search-hit", 0usize)));
}

// Clicks a toggle, then waits for the summary to show `want`.
fn toggle_until(cx: &mut TestAppContext, s: &Started, toggle: &'static str, want: &str) {
    cx.update_window(s.win, |_, w, cx| w.click(toggle, cx))
        .unwrap();
    wait_real(cx, |cx| {
        frame(cx, s.win);
        label(cx, s, "search-summary").is_some_and(|l| l.starts_with(want))
    });
    let got = label(cx, s, "search-summary");
    assert!(
        got.as_deref().is_some_and(|l| l.starts_with(want)),
        "summary {got:?}, wanted {want:?}"
    );
}

#[gpui_kit::test]
fn the_dialog_offers_case_and_regex_toggles(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    assert_eq!(label(cx, &s, "search-case").as_deref(), Some("Match case"));
    assert_eq!(label(cx, &s, "search-regex").as_deref(), Some("Regex"));
}

#[gpui_kit::test]
fn the_case_toggle_reruns_the_search_case_sensitively(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "NEEDLE");
    assert_eq!(label(cx, &s, "search-summary").as_deref(), Some("3 hits"));
    toggle_until(cx, &s, "search-case", "No hits");
    toggle_until(cx, &s, "search-case", "3 hits");
}

#[gpui_kit::test]
fn the_regex_toggle_reruns_the_search_as_a_pattern(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "nee.le");
    assert_eq!(label(cx, &s, "search-summary").as_deref(), Some("No hits"));
    toggle_until(cx, &s, "search-regex", "3 hits");
}

#[gpui_kit::test]
fn an_invalid_regex_shows_its_error_instead_of_no_hits(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "(");
    assert_eq!(label(cx, &s, "search-summary").as_deref(), Some("No hits"));
    toggle_until(cx, &s, "search-regex", "invalid regular expression");
    assert!(!present(cx, s.win, ("search-hit", 0usize)));
}

#[gpui_kit::test]
fn a_secret_value_in_dot_env_is_never_found(cx: &mut TestAppContext) {
    let owned = files();
    let mut refs: Vec<(&str, &str)> = owned.iter().map(|(p, t)| (*p, t.as_str())).collect();
    refs.push((
        "environments/dev.yml",
        "name: dev\nvariables:\n  - secret: true\n    name: token\n",
    ));
    refs.push((".env", "token=s3cr3t-dotenv-value\n"));
    let s = started(cx, &write_tree(&refs));
    open_search(cx, &s);
    type_query(cx, &s, "s3cr3t-dotenv-value");
    assert_eq!(label(cx, &s, "search-summary").as_deref(), Some("No hits"));
}

#[gpui_kit::test]
fn the_note_says_only_secret_variable_values_are_excluded(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    let note = label(cx, &s, "search-note").unwrap_or_default();
    assert!(note.contains("secret variable values"), "{note}");
    assert!(!note.contains("credentials"), "{note}");
}

#[gpui_kit::test]
fn the_note_says_unsaved_edits_are_searched(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    let note = label(cx, &s, "search-note").unwrap_or_default();
    assert!(note.contains("unsaved"), "{note}");
}

#[gpui_kit::test]
fn a_form_field_name_with_a_colon_keeps_its_label(cx: &mut TestAppContext) {
    let form = "info:\n  name: f\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"http://x/f\"\n  body:\n    type: form-urlencoded\n    data:\n      - name: \"k: v\"\n        value: zebra\n";
    let s = started(
        cx,
        &write_tree(&[("opencollection.yml", ROOT), ("f.yml", form)]),
    );
    open_search(cx, &s);
    type_query(cx, &s, "zebra");
    assert_eq!(
        label(cx, &s, ("search-what", 0usize)).as_deref(),
        Some("Body k: v")
    );
}

#[gpui_kit::test]
fn the_first_group_header_is_visible_after_a_search(cx: &mut TestAppContext) {
    // Enough requests that the hit list overflows and scrolls.
    let many: Vec<(String, String)> = (0..40)
        .map(|i| {
            (
                format!("r{i:02}.yml"),
                request(&format!("r{i:02}"), "http://x/needle"),
            )
        })
        .collect();
    let mut refs: Vec<(&str, &str)> = vec![("opencollection.yml", ROOT)];
    refs.extend(many.iter().map(|(p, t)| (p.as_str(), t.as_str())));
    let s = started(cx, &write_tree(&refs));
    open_search(cx, &s);
    type_query(cx, &s, "needle");
    frame(cx, s.win);
    let (header, list) = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            (
                w.find(("search-group", 0usize)).bounds(),
                w.find("search-hits").bounds(),
            )
        })
        .unwrap();
    assert!(
        header.top() >= list.top() && header.bottom() <= list.bottom(),
        "header {header:?} outside list {list:?}"
    );
}

/// Twelve requests with three hits each (url, header name, header value), so hit `n` is in group `n / 3` and multiples of 3 are first.
fn two_hit_groups_unsearched(cx: &mut TestAppContext) -> Started {
    let two = |name: &str| {
        format!(
            "info:\n  name: {name}\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://x/needle\"\n  headers:\n    - name: X-Needle\n      value: needle-value\n"
        )
    };
    let many: Vec<(String, String)> = (0..12)
        .map(|i| (format!("r{i:02}.yml"), two(&format!("r{i:02}"))))
        .collect();
    let mut refs: Vec<(&str, &str)> = vec![("opencollection.yml", ROOT)];
    refs.extend(many.iter().map(|(p, t)| (p.as_str(), t.as_str())));
    let s = started(cx, &write_tree(&refs));
    open_search(cx, &s);
    s
}

/// The same collection, searched for "needle".
fn two_hit_groups(cx: &mut TestAppContext) -> Started {
    let s = two_hit_groups_unsearched(cx);
    type_query(cx, &s, "needle");
    s
}

/// Asserts the selected hit's row is inside the list, and for a group's first hit that the
/// header is inside it too, directly above the row.
fn assert_visible(cx: &mut TestAppContext, s: &Started, hit: usize) {
    frame(cx, s.win);
    frame(cx, s.win);
    let (row, header, list) = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            (
                w.find(("search-hit", hit)).bounds(),
                hit.is_multiple_of(3)
                    .then(|| w.find(("search-group", hit / 3)).bounds()),
                w.find("search-hits").bounds(),
            )
        })
        .unwrap();
    assert!(
        row.top() >= list.top() && row.bottom() <= list.bottom(),
        "hit {hit} {row:?} outside list {list:?}"
    );
    if let Some(header) = header {
        assert!(
            header.top() >= list.top() && header.bottom() <= row.top(),
            "header of hit {hit} {header:?} not above {row:?} inside {list:?}"
        );
    }
}

#[gpui_kit::test]
fn the_selected_hit_stays_fully_visible_while_stepping_down_across_groups(cx: &mut TestAppContext) {
    let s = two_hit_groups(cx);
    for step in 1..30usize {
        cx.simulate_keystrokes(s.win, "down");
        assert_visible(cx, &s, step);
    }
}

#[gpui_kit::test]
fn the_selected_hit_stays_fully_visible_while_stepping_up(cx: &mut TestAppContext) {
    let s = two_hit_groups(cx);
    for _ in 0..32 {
        cx.simulate_keystrokes(s.win, "down");
    }
    frame(cx, s.win);
    assert_visible(cx, &s, 32);
    for hit in (0..32usize).rev() {
        cx.simulate_keystrokes(s.win, "up");
        assert_visible(cx, &s, hit);
    }
}

#[gpui_kit::test]
fn a_new_query_while_scrolled_shows_the_selected_hit(cx: &mut TestAppContext) {
    let s = two_hit_groups(cx);
    for _ in 0..15 {
        cx.simulate_keystrokes(s.win, "down");
    }
    frame(cx, s.win);
    type_query(cx, &s, "-value");
    assert_visible(cx, &s, 0);
}

#[test]
fn the_summary_counts_and_notes_the_cap() {
    assert_eq!(summary(0, false), "No hits");
    assert_eq!(summary(1, false), "1 hit");
    assert_eq!(summary(7, false), "7 hits");
    assert_eq!(summary(500, true), "500 hits, showing the first 500");
}

#[test]
fn a_stale_answer_is_dropped() {
    let mut latest = Latest::default();
    let first = latest.start();
    let second = latest.start();
    assert!(!latest.accepts(first));
    assert!(latest.accepts(second));
}

#[test]
fn hits_pick_the_section_that_holds_them() {
    assert_eq!(section_for(SearchField::Name), None);
    assert_eq!(section_for(SearchField::Url), None);
    assert_eq!(
        section_for(SearchField::HeaderValue),
        Some(Section::Headers)
    );
    assert_eq!(section_for(SearchField::PathParam), Some(Section::Params));
    assert_eq!(section_for(SearchField::Body), Some(Section::Body));
    // Every script slot, the tests among them, lives under the Scripts tab.
    assert_eq!(section_for(SearchField::Script), Some(Section::Script));
    assert_eq!(section_for(SearchField::Docs), Some(Section::Docs));
}

#[gpui_kit::test]
fn escape_returns_focus_to_where_it_was(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    let handle = s.shell.read_with(cx, gpui_kit::Focusable::focus_handle);
    cx.update_window(s.win, |_, w, cx| handle.focus(w, cx))
        .unwrap();
    open_search(cx, &s);
    assert!(
        !cx.update_window(s.win, |_, w, _| handle.is_focused(w))
            .unwrap()
    );
    cx.simulate_keystrokes(s.win, "escape");
    frame(cx, s.win);
    assert!(
        cx.update_window(s.win, |_, w, _| handle.is_focused(w))
            .unwrap()
    );
}

// ---- replace ----

use apinata_app::search_dialog::replace_notes;
use apinata_core::ReplaceReport;

fn report(skipped: &[&str], failed: &[(&str, &str)]) -> ReplaceReport {
    let mut r = ReplaceReport::default();
    r.skipped_unsaved = skipped.iter().map(|s| (*s).to_owned()).collect();
    r.failed = failed
        .iter()
        .map(|(n, w)| ((*n).to_owned(), (*w).to_owned()))
        .collect();
    r
}

#[test]
fn a_clean_replace_shows_only_the_summary() {
    let r = report(&[], &[]);
    assert_eq!(replace_notes(&r), vec![r.summary()]);
}

#[test]
fn skipped_requests_are_named_after_the_summary() {
    let r = report(&["A", "B"], &[]);
    assert_eq!(
        replace_notes(&r),
        vec![r.summary(), "Skipped, unsaved edits: A, B".to_owned()]
    );
}

#[test]
fn more_than_five_skipped_names_are_capped() {
    let r = report(&["a", "b", "c", "d", "e", "f", "g"], &[]);
    assert_eq!(
        replace_notes(&r)[1],
        "Skipped, unsaved edits: a, b, c, d, e and 2 more"
    );
}

#[test]
fn failed_requests_are_named_with_their_reason() {
    let r = report(&[], &[("A", "read only"), ("B", "gone")]);
    assert_eq!(
        replace_notes(&r)[1],
        "Could not replace in: A (read only); B (gone)"
    );
}

fn replace_toggle(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| w.click("search-replace-toggle", cx))
        .unwrap();
    frame(cx, s.win);
}

fn type_replacement(cx: &mut TestAppContext, s: &Started, text: &str) {
    cx.update_window(s.win, |_, w, cx| w.input(text, cx))
        .unwrap();
    frame(cx, s.win);
}

fn toasts(cx: &mut TestAppContext, s: &Started) -> usize {
    cx.update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

fn on_disk(s: &Started, rel: &str) -> String {
    std::fs::read_to_string(s.root.join(rel)).unwrap()
}

fn click_id(cx: &mut TestAppContext, s: &Started, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
}

// Searches `query`, opens the replace row and types `with` into it.
fn ready(cx: &mut TestAppContext, s: &Started, query: &str, with: &str) {
    open_search(cx, s);
    type_query(cx, s, query);
    replace_toggle(cx, s);
    type_replacement(cx, s, with);
}

#[gpui_kit::test]
fn replace_is_hidden_until_the_toggle_shows_it(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    open_search(cx, &s);
    type_query(cx, &s, "needle");
    assert_eq!(
        label(cx, &s, "search-replace-toggle").as_deref(),
        Some("Show replace")
    );
    for id in [
        "search-replace-input",
        "search-replace-hint",
        "search-replace-all",
    ] {
        assert!(!present(cx, s.win, id), "{id} hidden");
    }
    assert!(!present(cx, s.win, ("search-replace-hit", 0usize)));
    replace_toggle(cx, &s);
    assert_eq!(
        label(cx, &s, "search-replace-toggle").as_deref(),
        Some("Hide replace")
    );
    for id in [
        "search-replace-input",
        "search-replace-hint",
        "search-replace-all",
    ] {
        assert!(present(cx, s.win, id), "{id} shown");
    }
    assert_eq!(
        label(cx, &s, "search-replace-hint").as_deref(),
        Some("Changes are written to disk. Revert them with git.")
    );
    assert_eq!(
        label(cx, &s, ("search-replace-hit", 0usize)).as_deref(),
        Some("Replace this match")
    );
    assert_eq!(
        label(cx, &s, "search-replace-all").as_deref(),
        Some("Replace all")
    );
    replace_toggle(cx, &s);
    assert!(!present(cx, s.win, "search-replace-input"));
}

#[gpui_kit::test]
fn replacing_one_match_writes_it_and_refreshes_the_hits(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    ready(cx, &s, "needle", "pin");
    let shown = toasts(cx, &s);
    click_id(cx, &s, ("search-replace-hit", 0usize));
    wait_real(cx, |cx| {
        frame(cx, s.win);
        label(cx, &s, "search-summary").as_deref() == Some("2 hits")
    });
    assert!(on_disk(&s, "a.yml").contains("http://x/pin"));
    assert!(
        on_disk(&s, "b.yml").contains("X-Needle"),
        "other files stay"
    );
    assert!(dialog_open(cx, &s), "the dialog stays open");
    assert!(tab_names(cx, &s.ws).is_empty(), "the hit was not opened");
    assert_eq!(toasts(cx, &s), shown + 1);
}

#[gpui_kit::test]
fn replace_all_rewrites_every_file_and_reports_it(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    ready(cx, &s, "needle", "pin");
    let shown = toasts(cx, &s);
    click_id(cx, &s, "search-replace-all");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        label(cx, &s, "search-summary").as_deref() == Some("No hits")
    });
    assert!(on_disk(&s, "a.yml").contains("http://x/pin"));
    let b = on_disk(&s, "b.yml");
    assert!(b.contains("X-pin") && b.contains("pin-value"), "{b}");
    assert!(dialog_open(cx, &s));
    assert_eq!(toasts(cx, &s), shown + 1, "one summary toast");
}

#[gpui_kit::test]
fn a_request_with_unsaved_edits_is_skipped_and_named(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    s.ws.update(cx, |ws, cx| {
        ws.send(&s.root, edit_url("a.yml", "http://x/needle-edited"), cx)
    });
    cx.run_until_parked();
    ready(cx, &s, "needle", "pin");
    let shown = toasts(cx, &s);
    click_id(cx, &s, "search-replace-all");
    wait_real(cx, |_| on_disk(&s, "b.yml").contains("X-pin"));
    cx.run_until_parked();
    assert!(
        on_disk(&s, "a.yml").contains("http://x/needle"),
        "a untouched"
    );
    assert!(!on_disk(&s, "a.yml").contains("pin"));
    assert_eq!(toasts(cx, &s), shown + 2, "summary and the skipped names");
}

#[gpui_kit::test]
fn an_invalid_regex_replaces_nothing(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    open_search(cx, &s);
    click_id(cx, &s, "search-regex");
    type_query(cx, &s, "(");
    replace_toggle(cx, &s);
    type_replacement(cx, &s, "pin");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        label(cx, &s, "search-summary").is_some_and(|l| l.contains("invalid regular expression"))
    });
    let shown = toasts(cx, &s);
    click_id(cx, &s, "search-replace-all");
    cx.run_until_parked();
    assert_eq!(on_disk(&s, "a.yml"), request("a", "http://x/needle"));
    assert_eq!(on_disk(&s, "b.yml"), files()[2].1);
    assert_eq!(toasts(cx, &s), shown, "nothing to report");
}

#[gpui_kit::test]
fn the_published_snapshot_shows_the_replaced_text(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    ready(cx, &s, "needle", "pin");
    click_id(cx, &s, "search-replace-all");
    wait_real(cx, |cx| {
        url(&ws_snap(cx, &s.ws, &s.root), "a.yml") == "http://x/pin"
    });
}

// Replaces every hit from a focused Replace all, which then locks with nothing left to replace.
fn replace_all_by_key(cx: &mut TestAppContext, s: &Started) {
    ready(cx, s, "needle", "pin");
    enter_on(cx, s.win, "search-replace-all-button");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        label(cx, s, "search-summary").as_deref() == Some("No hits")
    });
    assert!(on_disk(s, "a.yml").contains("http://x/pin"));
}

#[gpui_kit::test]
fn replace_all_locking_its_button_moves_focus_to_the_query(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    replace_all_by_key(cx, &s);
    assert!(
        holds_focus(cx, s.win, "search-input"),
        "the query input takes focus"
    );
    press_key(cx, s.win, "escape");
    assert!(!dialog_open(cx, &s), "Escape closes the dialog");
}

// Once Replace all locks, Tab still moves within the dialog and Escape still closes it.
#[gpui_kit::test]
fn replace_all_with_no_hits_keeps_keys_alive(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    replace_all_by_key(cx, &s);
    let focused =
        |cx: &mut TestAppContext| cx.update_window(s.win, |_, w, cx| w.focused(cx)).unwrap();
    let before = focused(cx);
    press_key(cx, s.win, "tab");
    assert_ne!(focused(cx), before, "Tab moves focus");
    assert!(dialog_open(cx, &s));
    press_key(cx, s.win, "escape");
    assert!(!dialog_open(cx, &s), "Escape closes the dialog");
}

#[gpui_kit::test]
fn enter_on_the_focused_case_toggle_reruns_the_search(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "NEEDLE");
    enter_on(cx, s.win, "search-case-button");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        label(cx, &s, "search-summary").is_some_and(|l| l.starts_with("No hits"))
            || !dialog_open(cx, &s)
    });
    assert!(dialog_open(cx, &s), "the dialog stays open");
    assert_eq!(label(cx, &s, "search-summary").as_deref(), Some("No hits"));
}

#[gpui_kit::test]
fn enter_on_the_focused_replace_toggle_shows_the_replace_row(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    enter_on(cx, s.win, "search-replace-toggle-button");
    frame(cx, s.win);
    assert!(dialog_open(cx, &s), "the dialog stays open");
    assert!(present(cx, s.win, "search-replace-input"));
}

// A click on a toggle leaves Enter to the query, which has no hit to open: the dialog stays.
#[gpui_kit::test]
fn enter_after_clicking_a_toggle_keeps_the_dialog(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "zzzz-none");
    toggle_until(cx, &s, "search-case", "No hits");
    cx.update_window(s.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(dialog_open(cx, &s), "Enter after a click keeps the dialog");
    cx.update_window(s.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s), "Escape closes");
}

// A click on the summary text puts focus on no control; Enter still keeps the dialog.
#[gpui_kit::test]
fn enter_after_clicking_the_summary_keeps_the_dialog(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "zzzz-none");
    cx.update_window(s.win, |_, w, cx| w.click("search-summary", cx))
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(dialog_open(cx, &s), "Enter after a click keeps the dialog");
}

/// The text a replace toast carries, by its place among the toasts of one replace.
fn note(cx: &mut TestAppContext, s: &Started, ix: usize) -> Option<String> {
    label(cx, s, ("search-replace-note", ix))
}

#[gpui_kit::test]
fn the_skipped_names_reach_the_toast(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    s.ws.update(cx, |ws, cx| {
        ws.send(&s.root, edit_url("a.yml", "http://x/needle-edited"), cx)
    });
    cx.run_until_parked();
    ready(cx, &s, "needle", "pin");
    click_id(cx, &s, "search-replace-all");
    wait_real(cx, |cx| note(cx, &s, 1).is_some());
    assert_eq!(
        note(cx, &s, 0).as_deref(),
        Some("Replaced 2 in 1 file; skipped 1 with unsaved edits")
    );
    assert_eq!(
        note(cx, &s, 1).as_deref(),
        Some("Skipped, unsaved edits: a")
    );
}

// The toast quotes a request's name from its file, so it is drawn and announced marked.
#[gpui_kit::test]
fn a_skipped_name_with_a_hidden_character_reaches_the_toast_marked(cx: &mut TestAppContext) {
    let mut owned = files();
    owned[1].1 = request("\"in\\u202Evoice\"", "http://x/needle");
    let refs: Vec<(&str, &str)> = owned.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let col = write_tree(&refs);
    let s = started(cx, &col);
    s.ws.update(cx, |ws, cx| {
        ws.send(&s.root, edit_url("a.yml", "http://x/needle-edited"), cx)
    });
    cx.run_until_parked();
    ready(cx, &s, "needle", "pin");
    click_id(cx, &s, "search-replace-all");
    wait_real(cx, |cx| note(cx, &s, 1).is_some());
    assert_eq!(
        note(cx, &s, 1).as_deref(),
        Some("Skipped, unsaved edits: in\u{fffd}voice")
    );
}

#[gpui_kit::test]
fn an_invalid_regex_replace_toasts_the_actors_error(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    open_search(cx, &s);
    click_id(cx, &s, "search-regex");
    type_query(cx, &s, "needle");
    wait_real(cx, |cx| {
        label(cx, &s, "search-summary").as_deref() == Some("3 hits")
    });
    replace_toggle(cx, &s);
    type_replacement(cx, &s, "pin");
    // The query turns invalid and Replace all is pressed before the new search answers, so
    // the old hits keep the button live and only the actor can refuse the pattern.
    cx.update_window(s.win, |_, w, cx| {
        w.click("search-input", cx);
        w.input("(", cx);
        w.click("search-replace-all", cx);
    })
    .unwrap();
    wait_real(cx, |cx| note(cx, &s, 0).is_some());
    let text = note(cx, &s, 0).unwrap();
    assert!(text.starts_with("invalid regular expression"), "{text}");
    assert!(present(cx, s.win, "toast-error"), "an error toast");
    assert_eq!(on_disk(&s, "a.yml"), request("a", "http://x/needle"));
    assert_eq!(on_disk(&s, "b.yml"), files()[2].1);
}

#[gpui_kit::test]
fn a_clean_open_tab_follows_a_replace(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    cx.run_until_parked();
    frame(cx, s.win);
    let editor = editor_of(cx, &s, tab);
    assert_eq!(editor.read_with(cx, |e, cx| e.url(cx)), "http://x/needle");
    ready(cx, &s, "needle", "pin");
    click_id(cx, &s, "search-replace-all");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        editor.read_with(cx, |e, cx| e.url(cx)) == "http://x/pin"
    });
    cx.run_until_parked();
    assert!(
        on_disk(&s, "a.yml").contains("http://x/pin"),
        "the tab wrote nothing back"
    );
}

#[gpui_kit::test]
fn the_first_frame_with_hits_shows_the_first_group_header(cx: &mut TestAppContext) {
    // The first answer also adds the summary above the list, moving it. Tasks run one at a
    // time, so the frame that first draws the hits is read before any later update redraws it.
    let s = two_hit_groups_unsearched(cx);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input("needle", cx))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let shown = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, _| {
            w.try_find(("search-group", 0usize))
                .map(|header| (header.bounds(), w.find("search-hits").bounds()))
        })
        .unwrap()
    };
    let (header, list) = loop {
        if let Some(found) = shown(cx) {
            break found;
        }
        if !cx.executor().tick() {
            assert!(std::time::Instant::now() < deadline, "no hits drawn");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    assert!(
        header.top() >= list.top() && header.bottom() <= list.bottom(),
        "header {header:?} outside list {list:?}"
    );
}

#[gpui_kit::test]
fn a_replace_in_a_read_only_team_folder_only_says_it_is_read_only(cx: &mut TestAppContext) {
    use crate::support::team::{shared_origin, start_team_as, team_started};
    let (sb, col) = (crate::git_support::Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    http_ready(cx);
    let s = team_started(cx, &sb, &col, |_, _| {}).0;
    start_team_as(
        cx,
        &sb,
        &s,
        apinata_core::team::Role::Read,
        std::time::Duration::from_millis(50),
    );
    ready(cx, &s, "needle", "pin");
    let shown = toasts(cx, &s);
    click_id(cx, &s, "search-replace-all");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        toasts(cx, &s) > shown
    });
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(toasts(cx, &s), shown + 1, "only the read-only toast");
    assert!(on_disk(&s, "a.yml").contains("http://x/needle"));
}

fn pressed(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Option<bool> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| w.try_find(id).and_then(|e| e.checked()))
        .unwrap()
}

#[gpui_kit::test]
fn the_dialog_toggles_report_whether_they_are_on(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    for id in [
        "search-case-button",
        "search-regex-button",
        "search-replace-toggle-button",
    ] {
        assert_eq!(pressed(cx, &s, id), Some(false), "{id} starts off");
        cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
        cx.run_until_parked();
        assert_eq!(pressed(cx, &s, id), Some(true), "{id} after a click");
    }
}

#[test]
fn script_hits_are_labelled_by_phase_and_kind() {
    use ScriptPhase::*;
    assert_eq!(
        script_hit_label(BeforeConnect, RequestKind::Mcp),
        "Before-connect script"
    );
    assert_eq!(
        script_hit_label(AfterClose, RequestKind::Mcp),
        "After-close script"
    );
    assert_eq!(
        script_hit_label(PostResponse, RequestKind::Mcp),
        "After-call script"
    );
    assert_eq!(script_hit_label(Tests, RequestKind::Mcp), "Test script");
    assert_eq!(
        script_hit_label(PreRequest, RequestKind::Http),
        "Pre-request script"
    );
    assert_eq!(
        script_hit_label(PostResponse, RequestKind::Http),
        "Post-response script"
    );
    assert_eq!(script_hit_label(Tests, RequestKind::Http), "Test script");
    assert_eq!(
        script_hit_label(BeforeCallStart, RequestKind::Grpc),
        "Before-call-start hook"
    );
    assert_eq!(
        script_hit_label(AfterCallEnd, RequestKind::Grpc),
        "After-call-end hook"
    );
}

#[gpui_kit::test]
fn mcp_session_script_hits_show_their_phase(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    open_search(cx, &s);
    type_query(cx, &s, "c_marker");
    assert_eq!(
        label(cx, &s, ("search-what", 0usize)).as_deref(),
        Some("Before-connect script")
    );
    assert_eq!(
        label(cx, &s, ("search-what", 1usize)).as_deref(),
        Some("After-close script")
    );
}

// Width of `text` shaped in the window's default text style, which a hit row's label uses.
fn text_width(w: &mut gpui_kit::Window, text: &str) -> gpui_kit::Pixels {
    let size = w.text_style().font_size.to_pixels(w.rem_size());
    let run = w.text_style().to_run(text.len());
    w.text_system()
        .shape_line(text.to_owned().into(), size, &[run], None)
        .width
}

#[gpui_kit::test]
fn every_fixed_hit_label_fits_its_column(cx: &mut TestAppContext) {
    use ScriptPhase::*;
    let kinds = [
        RequestKind::Http,
        RequestKind::Graphql,
        RequestKind::Websocket,
        RequestKind::SocketIo,
        RequestKind::Mcp,
        RequestKind::Grpc,
    ];
    let phases = [
        PreRequest,
        PostResponse,
        Tests,
        BeforeCallStart,
        AfterCallEnd,
        BeforeConnect,
        AfterClose,
    ];
    let mut labels = vec!["Name", "URL", "Header name", "Body", "Docs", "Match"];
    for kind in kinds {
        labels.extend(phases.iter().map(|p| script_hit_label(*p, kind)));
    }
    let s = started(cx, &collection());
    open_search(cx, &s);
    type_query(cx, &s, "needle");
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let column = w.find(("search-what", 0usize)).bounds().size.width;
        for label in &labels {
            let text = text_width(w, label);
            assert!(
                text <= column,
                "{label:?} is {text:?} wide in a column of {column:?}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn config_hits_group_under_collection_settings_and_the_folder(cx: &mut TestAppContext) {
    let s = started(cx, &config_collection());
    open_search(cx, &s);
    type_query(cx, &s, "marker");
    assert_eq!(label(cx, &s, "search-summary").as_deref(), Some("3 hits"));
    assert_eq!(
        label(cx, &s, ("search-group", 0usize)).as_deref(),
        Some("opencollection.yml")
    );
    assert_eq!(
        label(cx, &s, ("search-group-name", 0usize)).as_deref(),
        Some("Collection settings")
    );
    assert_eq!(
        label(cx, &s, ("search-group", 1usize)).as_deref(),
        Some("users/folder.yml")
    );
    assert_eq!(
        label(cx, &s, ("search-group-name", 1usize)).as_deref(),
        Some("Users")
    );
    assert_eq!(
        label(cx, &s, ("search-hit", 0usize)).as_deref(),
        Some("Test script: t(); c_marker()")
    );
    assert_eq!(
        label(cx, &s, ("search-hit", 1usize)).as_deref(),
        Some("Pre-request script: p(); f_marker()")
    );
    assert_eq!(
        label(cx, &s, ("search-hit", 2usize)).as_deref(),
        Some("Post-response script: post_marker()")
    );
}

#[gpui_kit::test]
fn the_note_says_folder_and_collection_scripts_are_searched(cx: &mut TestAppContext) {
    let s = started(cx, &collection());
    open_search(cx, &s);
    assert_eq!(
        label(cx, &s, "search-note").as_deref(),
        Some(
            "Searches request text and folder and collection scripts, including unsaved \
             edits. Only secret variable values are left out."
        )
    );
}

#[gpui_kit::test]
fn an_open_folder_settings_tab_shows_the_replaced_script(cx: &mut TestAppContext) {
    // Bound so the directory outlives the replace, which saves to it.
    let col = config_collection();
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| {
            w.open_settings(&s.root, TabKind::Folder(ip("users")), cx)
        })
        .expect("a settings tab");
    cx.run_until_parked();
    frame(cx, s.win);
    let editor = s.shell.read_with(cx, |sh, cx| {
        sh.tab_area()
            .read(cx)
            .config_editor(tab)
            .cloned()
            .expect("built")
    });
    let script = editor.read_with(cx, |e, _| e.script().clone());
    assert!(
        picked(cx, &script, ScriptPhase::PreRequest)
            .2
            .contains("f_marker")
    );
    ready(cx, &s, "f_marker", "g_marker");
    click_id(cx, &s, "search-replace-all");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        picked(cx, &script, ScriptPhase::PreRequest)
            .2
            .contains("g_marker")
    });
    assert!(on_disk(&s, "users/folder.yml").contains("g_marker()"));
}

#[gpui_kit::test]
fn opening_a_grpc_tests_hit_shows_the_after_call_end_side(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    open_first_hit(cx, &s, "gt_marker");
    assert_eq!(tab_names(cx, &s.ws), ["g.yml"]);
    let e = active_editor(cx, &s);
    assert_eq!(e.read_with(cx, |e, _| e.section()), Section::Script);
    let grpc = e.read_with(cx, |e, _| e.grpc_script().clone());
    let (shown, sel, value) = picked(cx, &grpc, ScriptPhase::Tests);
    // The first load alone would show Before call start, which holds a script.
    assert_eq!(shown, Some(ScriptPhase::AfterCallEnd));
    assert_eq!(&value[sel], "gt_marker");
}

#[gpui_kit::test]
fn opening_a_grpc_after_call_end_hit_selects_it_on_that_side(cx: &mut TestAppContext) {
    http_ready(cx);
    let s = started(cx, &script_collection());
    open_first_hit(cx, &s, "hook_end");
    assert_eq!(tab_names(cx, &s.ws), ["g.yml"]);
    let e = active_editor(cx, &s);
    assert_eq!(e.read_with(cx, |e, _| e.section()), Section::Script);
    let grpc = e.read_with(cx, |e, _| e.grpc_script().clone());
    let (shown, sel, value) = picked(cx, &grpc, ScriptPhase::AfterCallEnd);
    assert_eq!(shown, Some(ScriptPhase::AfterCallEnd));
    assert_eq!(&value[sel], "hook_end");
}
