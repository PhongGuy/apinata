//! The collection's Script trust settings: one labelled row, explained.

use crate::support;

use apinata_app::script_settings::ScriptSettingsView;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use support::*;

fn view(cx: &mut TestAppContext, files: &tempfile::TempDir) -> AnyWindowHandle {
    support::init(cx);
    let (file, root) = (
        files.path().join("script-trust.json"),
        files.path().join("c"),
    );
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|cx| ScriptSettingsView::new(file, root, cx))
            })
        })
        .unwrap();
    frame(cx, win);
    win
}

#[gpui_kit::test]
fn the_choice_has_its_label_on_the_left(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let win = view(cx, &files);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let label = w.within("script-decision-row").find("form-label").bounds();
        let group = w.find("script-decision").bounds();
        assert!(label.right() <= group.left(), "{label:?} {group:?}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_note_says_when_ask_asks(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let win = view(cx, &files);
    let note = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find("script-decision-note").label().map(str::to_owned)
        })
        .unwrap()
        .unwrap_or_default();
    assert_eq!(
        note,
        "Ask: before a send runs scripts you did not write in the app, you choose whether to \
         run them. Run scripts: always run them, unless Run scripts is set to Never in \
         Preferences. Never: never run them."
    );
}

#[gpui_kit::test]
fn the_outside_files_box_records_the_choice_in_the_trust_file(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    std::fs::create_dir(files.path().join("c")).unwrap();
    let win = view(cx, &files);
    let (file, root) = (
        files.path().join("script-trust.json"),
        files.path().join("c"),
    );
    let access = || {
        apinata_core::ScriptTrust::load(&file)
            .unwrap()
            .file_access(&root)
    };
    assert_eq!(access(), apinata_core::FileAccess::Collection);
    cx.update_window(win, |_, w, cx| w.click("outside-files", cx))
        .unwrap();
    frame(cx, win);
    assert_eq!(access(), apinata_core::FileAccess::Anywhere);
    cx.update_window(win, |_, w, cx| w.click("outside-files", cx))
        .unwrap();
    frame(cx, win);
    assert_eq!(access(), apinata_core::FileAccess::Collection);
}

fn trust(files: &tempfile::TempDir) -> apinata_core::ScriptTrust {
    apinata_core::ScriptTrust::load(files.path().join("script-trust.json")).unwrap()
}

#[gpui_kit::test]
fn the_packages_box_records_the_grant(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    std::fs::create_dir(files.path().join("c")).unwrap();
    let root = files.path().join("c");
    let win = view(cx, &files);
    assert!(!trust(&files).packages(&root));
    cx.update_window(win, |_, w, cx| w.click("script-packages", cx))
        .unwrap();
    frame(cx, win);
    assert!(trust(&files).packages(&root));
    cx.update_window(win, |_, w, cx| w.click("script-packages", cx))
        .unwrap();
    frame(cx, win);
    assert!(!trust(&files).packages(&root));
}

#[gpui_kit::test]
fn the_files_box_grants_reading(cx: &mut TestAppContext) {
    use apinata_core::ScriptFs;
    let files = tempfile::tempdir().unwrap();
    std::fs::create_dir(files.path().join("c")).unwrap();
    let root = files.path().join("c");
    let win = view(cx, &files);
    assert_eq!(trust(&files).script_fs(&root), ScriptFs::Off);
    cx.update_window(win, |_, w, cx| w.click("script-files", cx))
        .unwrap();
    frame(cx, win);
    assert_eq!(trust(&files).script_fs(&root), ScriptFs::Read);
}

#[gpui_kit::test]
fn unticking_the_files_box_drops_the_write_folder(cx: &mut TestAppContext) {
    use apinata_core::ScriptFs;
    let files = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(files.path().join("c/out")).unwrap();
    let root = files.path().join("c");
    // Seeded before the view opens, so it loads with the box ticked and a folder set.
    apinata_core::ScriptTrust::update(files.path().join("script-trust.json"), |t| {
        t.set_script_fs(&root, ScriptFs::ReadWrite("out".into()))
    })
    .unwrap()
    .unwrap();
    let win = view(cx, &files);
    cx.update_window(win, |_, w, cx| w.click("script-files", cx))
        .unwrap();
    frame(cx, win);
    assert_eq!(trust(&files).script_fs(&root), ScriptFs::Off);
}

#[gpui_kit::test]
fn the_capabilities_note_says_what_the_boxes_grant(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let win = view(cx, &files);
    let note = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find("script-capabilities-note")
                .label()
                .map(str::to_owned)
        })
        .unwrap()
        .unwrap_or_default();
    assert_eq!(
        note,
        "Turn these on only for a collection you trust. Its scripts can then run code from its \
         node_modules folder and read any file in it except names starting with a dot."
    );
}
