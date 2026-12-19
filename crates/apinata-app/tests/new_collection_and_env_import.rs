//! New collection through its dialog, and environment files imported into the open collection.

use crate::support;
use crate::support::Opened as _;

use apinata_app::env_picker::{IMPORT_ENVIRONMENT, MANAGE_ENVIRONMENTS, NO_ENVIRONMENT, option_id};
use apinata_app::session::Session;
use apinata_app::shell::Shell;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext,
    WindowOptions,
};
use std::fs;
use std::path::PathBuf;
use support::*;

const DEV: &str = r#"{"name":"dev","values":[{"key":"host","value":"x.test","enabled":true},{"key":"token","value":"s3","type":"secret","enabled":true}],"_postman_variable_scope":"environment"}"#;
const STAGE: &str = r#"{"name":"stage","values":[{"key":"host","value":"y.test"}]}"#;

/// A shell over a fresh workspace, with `col` open when given.
fn shell(
    cx: &mut TestAppContext,
    col: Option<&tempfile::TempDir>,
) -> (tempfile::TempDir, AnyWindowHandle, Entity<Shell>) {
    support::init(cx);
    let files = tempfile::tempdir().unwrap();
    let session = session_at(cx, &files, Session::default());
    let ws = workspace(cx, &session);
    if let Some(col) = col {
        ws.update(cx, |w, cx| w.open(col.path().to_path_buf(), cx));
    }
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| Shell::new(ws, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    (files, win, view)
}

fn opened(cx: &mut TestAppContext, view: &Entity<Shell>) -> Vec<PathBuf> {
    view.read_with(cx, |v, cx| {
        v.workspace()
            .read(cx)
            .collections()
            .iter()
            .map(|c| c.root().to_path_buf())
            .collect()
    })
}

fn dialog(cx: &mut TestAppContext, win: AnyWindowHandle) -> bool {
    cx.update_window(win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

/// Fills the open New collection dialog with `dir`'s parent and name, then presses Create.
fn create_in(cx: &mut TestAppContext, win: AnyWindowHandle, dir: &std::path::Path) {
    let view = cx
        .update(|cx| apinata_app::new_collection_dialog::current(cx))
        .expect("the dialog is open");
    let (location, name) = (
        dir.parent().unwrap().to_path_buf(),
        dir.file_name().unwrap(),
    );
    let name = name.to_string_lossy().into_owned();
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| {
            v.set_location(&location, w, cx);
            v.set_name(&name, w, cx);
        })
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click("new-collection-create", cx))
        .unwrap();
    cx.run_until_parked();
}

/// Chooses the environment dropdown's import entry, as a click on it does.
fn import_env(cx: &mut TestAppContext, win: AnyWindowHandle, view: &Entity<Shell>) {
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    cx.update_window(win, |_, w, cx| {
        sel.update(cx, |s, cx| s.choose(IMPORT_ENVIRONMENT, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
}

fn choose_files(cx: &mut TestAppContext, files: Vec<PathBuf>) {
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(move |o| {
        assert!(o.files && o.multiple && !o.directories);
        Some(files)
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn new_collection_creates_and_opens_it(cx: &mut TestAppContext) {
    let (_files, win, view) = shell(cx, None);
    let parent = tempfile::tempdir().unwrap();
    let chosen = parent.path().join("Fresh");
    switcher_click(cx, win, "switcher-new-collection");
    assert!(!cx.did_prompt_for_new_path(), "no system prompt");
    create_in(cx, win, &chosen);
    assert_eq!(opened(cx, &view), std::slice::from_ref(&chosen));
    let root = fs::read_to_string(chosen.join("opencollection.yml")).unwrap();
    assert!(root.contains("name: Fresh"), "{root}");
}

#[gpui_kit::test]
fn new_collection_over_an_existing_directory_is_refused(cx: &mut TestAppContext) {
    let (_files, win, view) = shell(cx, None);
    let parent = tempfile::tempdir().unwrap();
    let existing = parent.path().join("Taken");
    fs::create_dir(&existing).unwrap();
    switcher_click(cx, win, "switcher-new-collection");
    create_in(cx, win, &existing);
    assert!(opened(cx, &view).is_empty());
    assert!(dialog(cx, win));
    assert!(!existing.join("opencollection.yml").exists());
}

#[gpui_kit::test]
fn the_key_starts_a_new_collection(cx: &mut TestAppContext) {
    let (_files, win, view) = shell(cx, None);
    cx.update(apinata_app::keymap::init);
    {
        let mut v = VisualTestContext::from_window(win, cx);
        v.update(|w, cx| view.read(cx).focus_handle(cx).focus(w, cx));
        v.simulate_keystrokes(&key("shift-n"));
        v.run_until_parked();
    }
    assert!(
        cx.update(|cx| apinata_app::new_collection_dialog::current(cx))
            .is_some()
    );
}

#[gpui_kit::test]
fn chosen_environment_files_are_imported(cx: &mut TestAppContext) {
    let col = collection();
    let (files, win, view) = shell(cx, Some(&col));
    let dev = files.path().join("dev.json");
    let stage = files.path().join("stage.json");
    fs::write(&dev, DEV).unwrap();
    fs::write(&stage, STAGE).unwrap();
    import_env(cx, win, &view);
    choose_files(cx, vec![dev, stage]);
    for name in ["dev", "stage"] {
        assert!(
            col.path()
                .join(format!("environments/{name}.yml"))
                .is_file(),
            "{name}"
        );
    }
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    let report = sel
        .read_with(cx, |s, _| s.last_import().cloned())
        .expect("imported");
    assert_eq!(report.environments, ["dev", "stage"]);
    assert_eq!(sel.read_with(cx, |s, cx| s.collection_items(cx)).len(), 3);
    assert!(!dialog(cx, win), "no notes, no report");
}

#[gpui_kit::test]
fn a_clean_import_says_so_and_use_it_selects_the_environment(cx: &mut TestAppContext) {
    let col = collection();
    let (files, win, view) = shell(cx, Some(&col));
    let dev = files.path().join("dev.json");
    fs::write(&dev, DEV).unwrap();
    import_env(cx, win, &view);
    choose_files(cx, vec![dev]);
    assert!(!dialog(cx, win), "no notes, no report");
    assert_eq!(label(cx, win, "env-import-use").as_deref(), Some("Use it"));
    assert_eq!(label(cx, win, "env-import-open").as_deref(), Some("Open"));
    let selected = |cx: &mut TestAppContext| {
        view.read_with(cx, |v, cx| {
            let w = v.workspace().read(cx);
            w.selected_environment(col.path(), cx)
        })
    };
    assert_eq!(selected(cx), None);
    cx.update_window(win, |_, w, cx| w.click("env-import-use", cx))
        .unwrap();
    // Let the dismissed toast finish closing.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(selected(cx).as_deref(), Some("dev"));
    assert!(!present(cx, win, "env-import-use"), "the toast closes");
}

#[gpui_kit::test]
fn open_in_the_import_toast_opens_the_environment_editor(cx: &mut TestAppContext) {
    let col = collection();
    let (files, win, view) = shell(cx, Some(&col));
    assert!(!present(cx, win, "env-list"));
    let stage = files.path().join("stage.json");
    fs::write(&stage, STAGE).unwrap();
    import_env(cx, win, &view);
    choose_files(cx, vec![stage]);
    cx.update_window(win, |_, w, cx| w.click("env-import-open", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(
        present(cx, win, "env-list"),
        "the environment editor is open"
    );
}

#[test]
fn the_import_toast_counts_variables_and_secrets() {
    use apinata_app::env_picker::imported_text;
    let one = vec!["PM Env".to_owned()];
    assert_eq!(
        imported_text(&one, 2, 1),
        "Imported PM Env (2 variables, 1 secret kept out of the file)"
    );
    assert_eq!(imported_text(&one, 1, 0), "Imported PM Env (1 variable)");
    let two = vec!["dev".to_owned(), "stage".to_owned()];
    assert_eq!(
        imported_text(&two, 3, 2),
        "Imported 2 environments (3 variables, 2 secrets kept out of the file)"
    );
}

fn label(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> Option<String> {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_file_that_is_not_an_environment_imports_nothing(cx: &mut TestAppContext) {
    let col = collection();
    let (files, win, view) = shell(cx, Some(&col));
    let bad = files.path().join("bad.json");
    let stage = files.path().join("stage.json");
    fs::write(&bad, r#"{"info":{}}"#).unwrap();
    fs::write(&stage, STAGE).unwrap();
    import_env(cx, win, &view);
    choose_files(cx, vec![bad, stage]);
    assert!(dialog(cx, win));
    assert!(!col.path().join("environments/stage.yml").exists());
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    assert!(sel.read_with(cx, |s, _| s.last_import().is_none()));
}

#[gpui_kit::test]
fn a_write_failing_after_another_keeps_what_was_written(cx: &mut TestAppContext) {
    let col = collection();
    let (files, win, view) = shell(cx, Some(&col));
    assert!(!present(cx, win, "env-list"));
    let stage = files.path().join("stage.json");
    let dots = files.path().join("dots.json");
    fs::write(&stage, STAGE).unwrap();
    fs::write(&dots, r#"{"name":"...","values":[]}"#).unwrap();
    import_env(cx, win, &view);
    choose_files(cx, vec![stage, dots]);
    assert!(col.path().join("environments/stage.yml").is_file());
    assert!(dialog(cx, win));
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    let report = sel
        .read_with(cx, |s, _| s.last_import().cloned())
        .expect("stage was written");
    assert_eq!(report.environments, ["stage"]);
}

#[gpui_kit::test]
fn a_failed_environment_write_reads_like_other_import_failures(cx: &mut TestAppContext) {
    support::init(cx);
    let col = collection();
    let model = open(cx, &col);
    // A file where the environments directory belongs makes the write fail.
    let blocker = col.path().join("environments");
    fs::write(&blocker, "").unwrap();
    let env = apinata_core::import::parse_environments(None, STAGE.as_bytes())
        .unwrap()
        .remove(0);
    let (reply, replies) = async_channel::bounded(1);
    send(
        cx,
        &model,
        apinata_app::command::Command::ImportEnvironment { env, reply },
    );
    cx.run_until_parked();
    let message = replies
        .try_recv()
        .expect("replied")
        .expect_err("the write fails");
    assert!(message.starts_with(char::is_uppercase), "{message}");
    let shown = blocker.display().to_string();
    assert_eq!(message.matches(&shown).count(), 1, "{message}");
}

#[gpui_kit::test]
fn import_environment_without_a_collection_does_nothing(cx: &mut TestAppContext) {
    let (_files, win, view) = shell(cx, None);
    import_env(cx, win, &view);
    assert!(!cx.did_prompt_for_paths());
}

#[gpui_kit::test]
fn the_environment_dropdown_ends_with_import(cx: &mut TestAppContext) {
    let col = collection();
    let (_files, _win, view) = shell(cx, Some(&col));
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    let listed = listed(cx, &sel);
    let at = |item: &str| listed.iter().position(|i| i.as_ref() == item);
    let (manage, import) = (
        at(MANAGE_ENVIRONMENTS).unwrap(),
        at(IMPORT_ENVIRONMENT).unwrap(),
    );
    assert_eq!(import, manage + 1, "{listed:?}");
    let envs = sel.read_with(cx, |s, cx| s.collection_items(cx));
    assert_eq!(&listed[..envs.len()], &envs[..]);
    assert!(!IMPORT_ENVIRONMENT.to_lowercase().contains("bruno"));
}

#[gpui_kit::test]
fn without_a_collection_the_dropdown_offers_no_import(cx: &mut TestAppContext) {
    let (_files, _win, view) = shell(cx, None);
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    let listed = listed(cx, &sel);
    assert!(
        listed.iter().all(|i| i.as_ref() != IMPORT_ENVIRONMENT),
        "{listed:?}"
    );
    assert!(
        listed.iter().all(|i| i.as_ref() != MANAGE_ENVIRONMENTS),
        "{listed:?}"
    );
}

#[gpui_kit::test]
fn choosing_import_keeps_the_selected_environment(cx: &mut TestAppContext) {
    let col = collection();
    let (files, win, view) = shell(cx, Some(&col));
    assert!(!present(cx, win, "env-list"));
    let stage = files.path().join("stage.json");
    fs::write(&stage, STAGE).unwrap();
    import_env(cx, win, &view);
    choose_files(cx, vec![stage]);
    assert!(col.path().join("environments/stage.yml").is_file());
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    assert_eq!(
        sel.read_with(cx, |s, cx| s.label(cx)),
        NO_ENVIRONMENT,
        "the import entry is never shown as selected"
    );
    let selected = view.read_with(cx, |v, cx| {
        v.workspace().read(cx).selected_environment(col.path(), cx)
    });
    assert_eq!(selected, None);
}

#[gpui_kit::test]
fn picking_import_in_the_select_keeps_the_previous_environment(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: host\n    value: x\n",
        ),
    ]);
    let (_files, win, view) = shell(cx, Some(&col));
    let ws = view.read_with(cx, |v, _| v.workspace().clone());
    ws.update(cx, |w, cx| {
        w.select_environment(col.path(), Some("dev".into()), cx)
    });
    frame(cx, win);
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    assert_eq!(sel.read_with(cx, |s, cx| s.label(cx)), "dev");
    cx.update_window(win, |_, w, cx| w.click("env-select", cx))
        .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("popup-menu")
            .click(option_id(IMPORT_ENVIRONMENT), cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths(), "the import prompt opened");
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    frame(cx, win);
    assert_eq!(sel.read_with(cx, |s, cx| s.label(cx)), "dev");
    assert_eq!(sel.read_with(cx, |s, cx| s.checked(cx).0), "dev");
    let chosen = ws.read_with(cx, |w, cx| w.selected_environment(col.path(), cx));
    assert_eq!(chosen.as_deref(), Some("dev"));
}

// Every row of the picker's menu, sections in order.
fn listed(
    cx: &mut TestAppContext,
    sel: &gpui_kit::Entity<apinata_app::env_picker::EnvPicker>,
) -> Vec<gpui_kit::SharedString> {
    let sections = sel.read_with(cx, |s, cx| s.sections(cx));
    sections.into_iter().flat_map(|(_, rows)| rows).collect()
}

#[test]
fn dropdown_row_ids_never_collide() {
    assert_eq!(option_id(NO_ENVIRONMENT), "env-none");
    assert_eq!(option_id(IMPORT_ENVIRONMENT), "env-import");
    assert_eq!(option_id(MANAGE_ENVIRONMENTS), "env-manage");
    assert_eq!(option_id("none"), "env-option-none");
    assert_eq!(option_id("dev"), "env-option-dev");
}

#[gpui_kit::test]
fn dropdown_rows_are_observed_and_a_click_chooses_one(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", "name: dev\n"),
        ("environments/prod.yml", "name: prod\n"),
    ]);
    let (_files, win, view) = shell(cx, Some(&col));
    assert!(
        !present(cx, win, "env-option-dev"),
        "a closed dropdown lists nothing"
    );
    cx.update_window(win, |_, w, cx| w.click("env-select", cx))
        .unwrap();
    frame(cx, win);
    for id in [
        "env-none",
        "env-option-dev",
        "env-option-prod",
        "env-import",
    ] {
        assert!(present(cx, win, id), "{id} is in the tree");
    }
    cx.update_window(win, |_, w, cx| w.click("env-option-prod", cx))
        .unwrap();
    frame(cx, win);
    let sel = view.read_with(cx, |v, _| v.env_picker().clone());
    assert_eq!(sel.read_with(cx, |s, cx| s.label(cx)), "prod");
    let ws = view.read_with(cx, |v, _| v.workspace().clone());
    let chosen = ws.read_with(cx, |w, cx| {
        w.current_root()
            .and_then(|r| w.selected_environment(&r, cx))
    });
    assert_eq!(chosen.as_deref(), Some("prod"));
}

// The first-launch screen offers New collection beside Open and Import; its dialog opens the
// collection made there.
#[gpui_kit::test]
fn the_empty_window_offers_new_collection(cx: &mut TestAppContext) {
    let (_files, win, view) = shell(cx, None);
    let parent = tempfile::tempdir().unwrap();
    let chosen = parent.path().join("Fresh");
    let offered = cx
        .update_window(win, |_, w, _| {
            let welcome = w.within("no-collection");
            (1..4usize)
                .filter(|ix| welcome.try_find(("empty-action", *ix)).is_some())
                .count()
        })
        .unwrap();
    assert_eq!(offered, 3, "Open, New and Import collection");
    cx.update_window(win, |_, w, cx| {
        w.within("no-collection")
            .click(("empty-action", 2usize), cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        cx.update(|cx| apinata_app::new_collection_dialog::current(cx))
            .is_some(),
        "the second action is New collection"
    );
    create_in(cx, win, &chosen);
    assert_eq!(opened(cx, &view), std::slice::from_ref(&chosen));
}

// The welcome screen's buttons and the switcher's actions open a dialog, so they read as the
// commands they duplicate, ellipsis included.
#[gpui_kit::test]
fn the_welcome_and_switcher_collection_actions_end_in_an_ellipsis(cx: &mut TestAppContext) {
    let (_files, win, _view) = shell(cx, None);
    let welcome = cx
        .update_window(win, |_, w, _| {
            let scope = w.within("no-collection-actions");
            (1..4usize)
                .map(|ix| scope.find(("empty-action", ix)).label().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap();
    let expected = ["Open collection…", "New collection…", "Import collection…"];
    assert_eq!(welcome, expected.map(|l| Some(l.to_owned())));
    cx.update_window(win, |_, w, cx| {
        w.within("title-bar").click("collection-switcher", cx)
    })
    .unwrap();
    frame(cx, win);
    let switcher = cx
        .update_window(win, |_, w, _| {
            [
                "switcher-open-collection",
                "switcher-import-collection",
                "switcher-new-collection",
            ]
            .map(|id| w.find(id).label().map(str::to_owned))
        })
        .unwrap();
    let expected = ["Open collection…", "Import collection…", "New collection…"];
    assert_eq!(switcher, expected.map(|l| Some(l.to_owned())));
}

#[gpui_kit::test]
fn the_name_and_location_mark_hidden_characters(cx: &mut TestAppContext) {
    let (_files, win, _view) = shell(cx, None);
    switcher_click(cx, win, "switcher-new-collection");
    frame(cx, win);
    for id in ["new-collection-name", "new-collection-location"] {
        assert_marks_hidden(cx, win, id);
    }
}
