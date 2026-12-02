//! A save grants a typed script only when its editor started empty or from a granted text;
//! an edit to a text someone else wrote only approves it.

use crate::script_capabilities::{grant_code, scripted_collection};
use crate::script_grants::{READS, shows, start, trust};
use crate::support;

use apinata_app::config_editor::ConfigSection;
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::tabs::TabKind;
use apinata_core::{ScriptFs, ScriptPhase, ScriptTrust, script_code, script_hash, script_snippets};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use support::*;
use wiremock::ResponseTemplate;

const OTHER: &str = "let other = 2";

// An undecided collection with a read grant whose `a.yml` holds READS as written on disk by
// someone else; `granted` seeds READS' grant.
fn disk_script(
    cx: &mut TestAppContext,
    granted: bool,
) -> (wiremock::MockServer, tempfile::TempDir, Started) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = scripted_collection(&server.uri(), READS);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        ScriptTrust::update(p.script_trust.clone(), |t| {
            t.set_script_fs(&root, ScriptFs::Read)
        })
        .unwrap()
        .unwrap();
        if granted {
            grant_code(p, &root, READS);
        }
    });
    (server, col, s)
}

fn open_script(cx: &mut TestAppContext, s: &Started) -> (AnyWindowHandle, Entity<RequestEditor>) {
    let (win, ed) = editor_for(cx, &s.ws, &s.root, "a.yml", false);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Script as usize), cx)
    })
    .unwrap();
    frame(cx, win);
    (win, ed)
}

fn type_then_undo(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    cx.update_window(win, |_, w, cx| {
        w.click(id, cx);
        w.press(&secondary("end"), cx);
        w.input("x", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.click(id, cx);
        w.press(&secondary("z"), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn save(cx: &mut TestAppContext, win: AnyWindowHandle, ed: &Entity<RequestEditor>) {
    cx.update_window(win, |_, w, cx| ed.update(cx, |e, cx| e.save(w, cx)))
        .unwrap();
}

fn pre_request(cx: &mut TestAppContext, ed: &Entity<RequestEditor>) -> String {
    ed.read_with(cx, |e, cx| {
        let code = e.script().read(cx).code(ScriptPhase::PreRequest).cloned();
        code.unwrap().read(cx).value().to_string()
    })
}

fn is_approved(s: &Started, text: &str) -> bool {
    ScriptTrust::load(s.files.path().join("script-trust.json"))
        .map(|t| t.is_approved(&s.root, &script_hash(script_code(text))))
        .unwrap_or(false)
}

fn is_granted(s: &Started, text: &str) -> bool {
    trust(s)
        .granted(&s.root)
        .contains(&script_hash(script_code(text)))
}

// Waits for the save's approval of `text`, then reports whether it was also granted.
fn saved_granted(cx: &mut TestAppContext, s: &Started, text: &str) -> bool {
    wait_real(cx, |_| is_approved(s, text));
    settle(cx);
    is_granted(s, text)
}

#[gpui_kit::test]
fn type_and_undo_over_a_disk_script_approves_without_granting(cx: &mut TestAppContext) {
    let (_server, _col, s) = disk_script(cx, false);
    let (win, ed) = open_script(cx, &s);
    type_then_undo(cx, win, "script-pre-request-code");
    assert_eq!(pre_request(cx, &ed), READS);
    save(cx, win, &ed);
    assert!(!saved_granted(cx, &s, READS));
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-trust-run-ungranted"));
    cx.simulate_keystrokes(s.win, "escape");
    finished(cx, &model);
}

#[gpui_kit::test]
fn a_snippet_over_a_disk_script_approves_without_granting(cx: &mut TestAppContext) {
    let (_server, _col, s) = disk_script(cx, false);
    let (win, ed) = open_script(cx, &s);
    let snip = script_snippets()
        .iter()
        .find(|s| s.id == "set-var")
        .unwrap();
    cx.update_window(win, |_, w, cx| {
        ed.update(cx, |e, cx| {
            e.insert_snippet(ScriptPhase::PreRequest, snip, w, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    let text = pre_request(cx, &ed);
    assert!(text.contains(READS) && text != READS, "{text}");
    save(cx, win, &ed);
    assert!(!saved_granted(cx, &s, &text));
}

#[gpui_kit::test]
fn a_generated_test_over_a_disk_script_approves_without_granting(cx: &mut TestAppContext) {
    let (_server, _col, s) = disk_script(cx, false);
    let (win, ed) = open_script(cx, &s);
    // The generated block lands as one appended replace, as the schema test's click does.
    let text = format!("{READS}\n// generated");
    let script = ed.read_with(cx, |e, _| e.script().clone());
    cx.update_window(win, |_, w, cx| {
        script.update(cx, |sc, cx| {
            sc.append_text(ScriptPhase::PreRequest, &text, w, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    save(cx, win, &ed);
    assert!(!saved_granted(cx, &s, &text));
}

#[gpui_kit::test]
fn a_script_typed_into_an_empty_editor_is_granted(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x")),
    ]);
    let s = started(cx, &col);
    let (win, ed) = open_script(cx, &s);
    replace_code(
        cx,
        win,
        Some("script-section"),
        "script-pre-request-code",
        OTHER,
    );
    cx.run_until_parked();
    save(cx, win, &ed);
    assert!(saved_granted(cx, &s, OTHER));
}

fn autosave_on(cx: &mut TestAppContext, s: &Started) {
    let auto = s.shell.read_with(cx, |v, _| v.autosave().clone());
    auto.update(cx, |a, cx| a.set_enabled(true, cx));
    cx.run_until_parked();
}

fn type_in_tab(cx: &mut TestAppContext, s: &Started, text: &str) {
    replace_code(
        cx,
        s.win,
        Some("script-section"),
        "script-pre-request-code",
        text,
    );
    cx.run_until_parked();
    cx.executor()
        .advance_clock(apinata_app::autosave::AUTOSAVE_DELAY * 2);
    cx.run_until_parked();
}

fn open_tab_script(cx: &mut TestAppContext, s: &Started) {
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click(("section", Section::Script as usize), cx)
    })
    .unwrap();
    frame(cx, s.win);
}

#[gpui_kit::test]
fn edits_of_a_granted_script_stay_granted_across_autosaves(cx: &mut TestAppContext) {
    let (_server, _col, s) = disk_script(cx, true);
    open_tab_script(cx, &s);
    autosave_on(cx, &s);
    type_in_tab(cx, &s, "let first = 1");
    assert!(saved_granted(cx, &s, "let first = 1"));
    type_in_tab(cx, &s, "let second = 2");
    assert!(saved_granted(cx, &s, "let second = 2"));
}

#[gpui_kit::test]
fn a_granted_script_rewritten_on_disk_then_edited_is_only_approved(cx: &mut TestAppContext) {
    let (server, _col, s) = disk_script(cx, true);
    let (win, ed) = open_script(cx, &s);
    let file = s.root.join("a.yml");
    let rewritten = scripted_collection(&server.uri(), OTHER);
    std::fs::write(
        &file,
        std::fs::read(rewritten.path().join("a.yml")).unwrap(),
    )
    .unwrap();
    s.ws.update(cx, |w, cx| {
        w.send(
            &s.root,
            apinata_app::command::Command::Reload(vec![file.clone()]),
            cx,
        )
    });
    wait_real(cx, |cx| pre_request(cx, &ed) == OTHER);
    replace_code(
        cx,
        win,
        Some("script-section"),
        "script-pre-request-code",
        "let mine = 3",
    );
    cx.run_until_parked();
    save(cx, win, &ed);
    assert!(!saved_granted(cx, &s, "let mine = 3"));
}

#[gpui_kit::test]
fn a_script_granted_in_the_question_then_edited_is_granted(cx: &mut TestAppContext) {
    let (_server, _col, s) = disk_script(cx, false);
    let (win, ed) = open_script(cx, &s);
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-trust-run"));
    cx.update_window(s.win, |_, w, cx| w.click("script-trust-run", cx))
        .unwrap();
    finished(cx, &model);
    assert!(is_granted(&s, READS));
    replace_code(
        cx,
        win,
        Some("script-section"),
        "script-pre-request-code",
        "let after = 4",
    );
    cx.run_until_parked();
    save(cx, win, &ed);
    assert!(saved_granted(cx, &s, "let after = 4"));
}

#[gpui_kit::test]
fn type_and_undo_over_a_disk_collection_script_approves_without_granting(cx: &mut TestAppContext) {
    let code = "bru.setVar('c', 1)";
    let col = write_tree(&[(
        "opencollection.yml",
        &format!(
            "{ROOT}request:\n  scripts:\n    - type: before-request\n      code: \"{code}\"\n"
        ),
    )]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| {
            w.open_settings(&s.root, TabKind::Collection, cx)
        })
        .unwrap();
    frame(cx, s.win);
    let ed = s
        .shell
        .read_with(cx, |v, cx| {
            v.tab_area().read(cx).config_editor(tab).cloned()
        })
        .unwrap();
    let ix = ed.read_with(cx, |e, _| {
        e.sections()
            .iter()
            .position(|x| *x == ConfigSection::Script)
    });
    cx.update_window(s.win, |_, w, cx| {
        w.click(("config-section", ix.unwrap()), cx)
    })
    .unwrap();
    frame(cx, s.win);
    type_then_undo(cx, s.win, "script-pre-request-code");
    assert_eq!(
        ed.read_with(cx, |e, cx| e.typed_scripts(cx)).len(),
        1,
        "the undone typing still counts as typed"
    );
    ed.update(cx, |e, cx| e.save(cx));
    assert!(!saved_granted(cx, &s, code));
}

// `record` grants from an empty or granted baseline, or a text already granted, and only
// approves an edit of any other text.
#[test]
fn record_grants_only_from_an_empty_or_granted_baseline() {
    use apinata_app::script_approve::{SavedScript, record};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("script-trust.json");
    let root = dir.path().join("c");
    ScriptTrust::update(path.clone(), |t| t.grant(&root, [script_hash("let g = 0")])).unwrap();
    record(
        &path,
        &root,
        &[
            SavedScript::new("let a = 1", ""),
            SavedScript::new("let b = 2", "let g = 0"),
            SavedScript::new("  let g = 0  ", "let other = 9"),
            SavedScript::new("let c = 3", "let other = 9"),
            SavedScript::new("   ", "let other = 9"),
        ],
    );
    let t = ScriptTrust::load(path).unwrap();
    let granted = t.granted(&root);
    for text in ["let a = 1", "let b = 2", "let g = 0"] {
        assert!(
            granted.contains(&script_hash(text)),
            "{text} was not granted"
        );
    }
    assert!(t.is_approved(&root, &script_hash("let c = 3")));
    assert!(!granted.contains(&script_hash("let c = 3")));
    assert!(!t.is_approved(&root, &script_hash("")));
}
