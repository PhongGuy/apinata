//! The editors' word wrap: a Preferences default, a per-editor toggle, a live default change;
//! and the line numbers every code editor shows or hides with Preferences.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::body_section::{BodyMode, BodySection};
use apinata_app::request_editor::Section;
use apinata_app::script_section::ScriptSection;
use apinata_app::settings::Settings;
use apinata_core::BodySpec;
use apinata_core::ScriptPhase::{PostResponse, PreRequest, Tests};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext as _, TestAppContext};
use std::path::{Path, PathBuf};
use support::*;

#[test]
fn wrap_defaults_on_and_round_trips() {
    assert!(Settings::default().wrap_editors);
    let off = Settings {
        wrap_editors: false,
        ..Settings::default()
    };
    let json = serde_json::to_string(&off).unwrap();
    let back: Settings = serde_json::from_str(&json).unwrap();
    assert!(!back.wrap_editors);
}

#[test]
fn an_old_settings_file_without_the_field_wraps() {
    let old: Settings = serde_json::from_str(r#"{"autosave":true}"#).unwrap();
    assert!(old.wrap_editors);
}

#[gpui_kit::test]
fn the_body_toggle_flips_that_editor(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| BodySection::new(PathBuf::from("/c"), w, cx));
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&BodySpec::Json("{}".into()), w, cx))
    })
    .unwrap();
    frame(cx, win);
    assert_eq!(s.read_with(cx, |s, _| s.mode()), Some(BodyMode::Json));
    assert!(s.read_with(cx, |s, _| s.wrap()));
    cx.update_window(win, |_, w, cx| w.click("body-wrap-toggle", cx))
        .unwrap();
    frame(cx, win);
    assert!(!s.read_with(cx, |s, _| s.wrap()));
}

#[gpui_kit::test]
fn each_script_phase_toggles_on_its_own(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PreRequest, PostResponse], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click("script-wrap-toggle", cx))
        .unwrap();
    frame(cx, win);
    s.read_with(cx, |s, _| {
        assert!(!s.wrap(PreRequest) && s.wrap(PostResponse));
    });
}

#[gpui_kit::test]
fn the_tests_editor_has_a_toggle(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| ScriptSection::new(&[Tests], w, cx));
    let s = host.read_with(cx, |h, _| h.view.clone());
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click("script-wrap-toggle", cx))
        .unwrap();
    assert!(!s.read_with(cx, |s, _| s.wrap(Tests)));
}

#[gpui_kit::test]
fn changing_the_default_reaches_open_editors(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x")),
    ]);
    let st = started(cx, &col);
    let (win, ed) = editor_for(cx, &st.ws, &st.root, "a.yml", false);
    frame(cx, win);
    let (body, script) = ed.read_with(cx, |e, _| (e.body().clone(), e.script().clone()));
    assert!(body.read_with(cx, |b, _| b.wrap()));
    let settings = cx.update(|cx| cx.global::<AppState>().settings.clone());
    settings.update(cx, |p, cx| p.update(cx, |s| s.wrap_editors = false));
    frame(cx, win);
    assert!(!body.read_with(cx, |b, _| b.wrap()));
    assert!(!script.read_with(cx, |s, _| s.wrap(PreRequest)));
}

const JSON_BODY: &str = "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: http://x/0\n  body:\n    type: json\n    data: '{\"a\": 1}'\n";

#[test]
fn line_numbers_default_on_and_an_old_settings_file_shows_them() {
    assert!(Settings::default().line_numbers);
    let old: Settings = serde_json::from_str(r#"{"autosave":true}"#).unwrap();
    assert!(old.line_numbers);
}

#[gpui_kit::test]
fn the_line_number_preference_reaches_an_open_body_editor(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", JSON_BODY)]);
    let st = started(cx, &col);
    let settings = cx.update(|cx| cx.global::<AppState>().settings.clone());
    settings.update(cx, |p, cx| p.update(cx, |s| s.line_numbers = false));
    let (win, ed) = editor_for(cx, &st.ws, &st.root, "a.yml", false);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Body as usize), cx)
    })
    .unwrap();
    frame(cx, win);
    // The kit keeps the fold column and a gap when the numbers are off, so the gutter shrinks
    // to that rather than to zero.
    let code = ed.read_with(cx, |e, cx| e.body().read(cx).code().clone());
    let width = |cx: &mut TestAppContext| code.read_with(cx, |c, _| c.line_number_width());
    let hidden = width(cx);
    settings.update(cx, |p, cx| p.update(cx, |s| s.line_numbers = true));
    frame(cx, win);
    let shown = width(cx);
    assert!(shown > hidden, "{shown:?} shown, {hidden:?} hidden");
    settings.update(cx, |p, cx| p.update(cx, |s| s.line_numbers = false));
    frame(cx, win);
    assert_eq!(width(cx), hidden);
}

// A code editor built without following the preference would keep its numbers whatever the
// user chose, so every construction site must call the follower close by.
#[test]
fn every_code_editor_follows_the_line_number_preference() {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("src is readable") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut sites = 0;
    let mut missing = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).expect("source is utf-8");
        for (at, _) in text.match_indices("EditorState::new(") {
            sites += 1;
            let near: String = text[at..].lines().take(25).collect();
            if !near.contains("follow_line_numbers(") {
                let line = text[..at].lines().count();
                missing.push(format!("{}:{line}", path.display()));
            }
        }
    }
    assert!(sites > 0, "the scan found no editors");
    assert!(
        missing.is_empty(),
        "editors ignoring line numbers: {missing:#?}"
    );
}

#[gpui_kit::test]
fn the_toggle_command_flips_the_preference(cx: &mut TestAppContext) {
    use apinata_app::keymap::ToggleLineNumbers;
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let shown = |cx: &mut TestAppContext| {
        cx.update(|cx| cx.global::<AppState>().settings.read(cx).get().line_numbers)
    };
    assert!(shown(cx));
    gpui_kit::VisualTestContext::from_window(s.win, cx).dispatch_action(ToggleLineNumbers);
    assert!(!shown(cx));
    gpui_kit::VisualTestContext::from_window(s.win, cx).dispatch_action(ToggleLineNumbers);
    assert!(shown(cx));
}
