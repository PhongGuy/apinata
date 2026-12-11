//! The collection's Script trust settings: one labelled row, explained.

use crate::support;
use crate::support::Opened as _;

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
        .opened(cx)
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

fn with_files_on(cx: &mut TestAppContext, files: &tempfile::TempDir) -> gpui_kit::AnyWindowHandle {
    std::fs::create_dir_all(files.path().join("c/out")).unwrap();
    std::fs::create_dir_all(files.path().join("c/.git")).unwrap();
    let win = view(cx, files);
    cx.update_window(win, |_, w, cx| w.click("script-files", cx))
        .unwrap();
    frame(cx, win);
    win
}

fn pick(cx: &mut TestAppContext, win: gpui_kit::AnyWindowHandle, folder: std::path::PathBuf) {
    cx.update_window(win, |_, w, cx| w.click("script-write-folder-pick", cx))
        .unwrap();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(move |o| {
        assert!(o.directories && !o.files && !o.multiple);
        Some(vec![folder])
    });
    cx.run_until_parked();
    frame(cx, win);
}

fn label(cx: &mut TestAppContext, win: gpui_kit::AnyWindowHandle, id: &'static str) -> String {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.find(id).label().map(str::to_owned)
    })
    .unwrap()
    .unwrap_or_default()
}

#[gpui_kit::test]
fn the_write_folder_row_shows_only_while_files_are_on(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    std::fs::create_dir(files.path().join("c")).unwrap();
    let win = view(cx, &files);
    assert!(!present(cx, win, "script-write-folder-pick"));
    cx.update_window(win, |_, w, cx| w.click("script-files", cx))
        .unwrap();
    frame(cx, win);
    assert!(present(cx, win, "script-write-folder-pick"));
    assert_eq!(
        label(cx, win, "script-write-folder-note"),
        "None: scripts can read files but not write them."
    );
}

#[gpui_kit::test]
fn a_picked_folder_becomes_the_write_folder_and_clear_removes_it(cx: &mut TestAppContext) {
    use apinata_core::ScriptFs;
    let files = tempfile::tempdir().unwrap();
    let win = with_files_on(cx, &files);
    let root = files.path().join("c");
    pick(cx, win, root.join("out"));
    assert_eq!(
        apinata_core::ScriptTrust::load(files.path().join("script-trust.json"))
            .unwrap()
            .script_fs(&root),
        ScriptFs::ReadWrite("out".into())
    );
    assert_eq!(
        label(cx, win, "script-write-folder-note"),
        "Scripts may create, change and delete any file in out."
    );
    cx.update_window(win, |_, w, cx| w.click("script-write-folder-clear", cx))
        .unwrap();
    frame(cx, win);
    assert_eq!(
        apinata_core::ScriptTrust::load(files.path().join("script-trust.json"))
            .unwrap()
            .script_fs(&root),
        ScriptFs::Read
    );
}

#[gpui_kit::test]
fn a_folder_that_breaks_the_rules_is_refused_with_its_reason(cx: &mut TestAppContext) {
    use apinata_core::ScriptFs;
    let files = tempfile::tempdir().unwrap();
    let win = with_files_on(cx, &files);
    let root = files.path().join("c");
    let elsewhere = tempfile::tempdir().unwrap();
    for (folder, reason) in [
        (root.join(".git"), "starts with a dot"),
        (root.clone(), "cannot be the collection root"),
        (
            elsewhere.path().to_path_buf(),
            "must be inside the collection",
        ),
    ] {
        pick(cx, win, folder);
        let error = label(cx, win, "config-scripts-error");
        assert!(
            error.starts_with("The write folder was not changed: "),
            "{error}"
        );
        assert!(error.contains(reason), "{error}");
        assert_eq!(
            apinata_core::ScriptTrust::load(files.path().join("script-trust.json"))
                .unwrap()
                .script_fs(&root),
            ScriptFs::Read
        );
    }
}

// The workspace keeps a root opened through a link as given, while the picker answers with the
// resolved path, so a folder inside must still be accepted; a link inside stays refused.
#[cfg(unix)]
#[gpui_kit::test]
fn a_folder_picked_under_a_linked_root_is_stored(cx: &mut TestAppContext) {
    use apinata_core::ScriptFs;
    let files = tempfile::tempdir().unwrap();
    let real = files.path().join("real");
    std::fs::create_dir_all(real.join("out")).unwrap();
    std::os::unix::fs::symlink(real.join("out"), real.join("linked")).unwrap();
    std::os::unix::fs::symlink(&real, files.path().join("c")).unwrap();
    let win = view(cx, &files);
    cx.update_window(win, |_, w, cx| w.click("script-files", cx))
        .unwrap();
    frame(cx, win);
    let resolved = real.canonicalize().unwrap();
    let stored = |files: &tempfile::TempDir| {
        apinata_core::ScriptTrust::load(files.path().join("script-trust.json"))
            .unwrap()
            .script_fs(&files.path().join("c"))
    };

    pick(cx, win, resolved.join("linked"));
    let error = label(cx, win, "config-scripts-error");
    assert!(error.contains("symbolic link"), "{error}");
    assert_eq!(stored(&files), ScriptFs::Read);

    pick(cx, win, resolved.join("out"));
    assert!(!present(cx, win, "config-scripts-error"));
    assert_eq!(stored(&files), ScriptFs::ReadWrite("out".into()));
}

#[gpui_kit::test]
fn the_forget_question_is_safe_by_default(_cx: &mut TestAppContext) {
    let ask = apinata_app::confirm::forget_launches_ask();
    assert_eq!(&*ask.title, "Forget approved commands?");
    assert_eq!(
        ask.detail.as_deref(),
        Some(
            "Local commands of MCP requests in this collection ask for approval again. Their \
             open sessions close."
        )
    );
    let ids: Vec<_> = ask
        .choices
        .iter()
        .map(|c| (c.id, c.label.to_string()))
        .collect();
    assert_eq!(
        ids,
        [
            ("confirm-cancel", "Cancel".to_owned()),
            ("confirm-forget", "Forget".to_owned())
        ]
    );
    assert_eq!(
        (ask.default, ask.cancel),
        (0, 0),
        "Cancel must be the default"
    );
}

#[gpui_kit::test]
fn the_forget_notice_counts_the_closed_sessions(_cx: &mut TestAppContext) {
    use apinata_app::script_settings::forgotten_note;
    assert_eq!(
        forgotten_note(0),
        "Approved commands forgotten. No sessions were open."
    );
    assert_eq!(
        forgotten_note(1),
        "Approved commands forgotten. 1 open session closed."
    );
    assert_eq!(
        forgotten_note(3),
        "Approved commands forgotten. 3 open sessions closed."
    );
}

#[gpui_kit::test]
fn cancelling_the_forget_question_leaves_the_file_alone(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().unwrap();
    let file = files.path().join("script-trust.json");
    std::fs::write(&file, "{\"collections\":{}}").unwrap();
    let before = std::fs::read(&file).unwrap();
    let win = view(cx, &files);
    cx.update_window(win, |_, w, cx| w.click("forget-launches", cx))
        .unwrap();
    assert!(confirm_open(cx), "forgetting did not ask first");
    answer_confirm(cx, "confirm-cancel");
    frame(cx, win);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert!(!present(cx, win, "forget-launches-done"));
}
