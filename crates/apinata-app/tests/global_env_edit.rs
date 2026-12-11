//! Creating, renaming, deleting and saving global environments from the app.

use crate::support;
use crate::support::Opened as _;

use apinata_app::env_picker::{
    EnvPicker, global_option_id as option_id, manage_global_environments,
};
use apinata_app::env_table::{EnvRow, EnvTableEvent};
use apinata_app::global_env_editor::open_global_env_editor;
use apinata_app::workspace::{GlobalOp, Workspace};
use apinata_core::{EnvVariable, VarValue};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Pixels, TestAppContext, WindowOptions};
use support::*;

struct Blank;
impl gpui_kit::Render for Blank {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
    }
}

fn start(
    cx: &mut TestAppContext,
    files: &[(&str, &str)],
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    tempfile::TempDir,
    Entity<Workspace>,
) {
    let col = collection();
    let globals = write_tree(files);
    let (state, ws, _root) = open_dir(cx, &col);
    let dir = globals.path().to_path_buf();
    ws.update(cx, |w, cx| w.set_global_dir(dir, cx));
    cx.run_until_parked();
    (col, globals, state, ws)
}

fn edit(cx: &mut TestAppContext, ws: &Entity<Workspace>, op: GlobalOp) {
    ws.update(cx, |w, cx| w.edit_globals(op, cx));
    cx.run_until_parked();
}

fn names(cx: &mut TestAppContext, ws: &Entity<Workspace>) -> Vec<String> {
    ws.read_with(cx, |w, _| w.global_environments())
}

fn saved_global(cx: &mut TestAppContext, ws: &Entity<Workspace>) -> Option<String> {
    let session = ws.read_with(cx, |w, _| w.session().clone());
    session_value(cx, &session).global_environment
}

#[gpui_kit::test]
fn create_rename_and_delete_carry_the_selection(cx: &mut TestAppContext) {
    let (_c, g, _s, ws) = start(cx, &[("g.yml", "name: g\n")]);
    edit(cx, &ws, GlobalOp::Create("n".into()));
    assert_eq!(names(cx, &ws), ["g", "n"]);
    assert!(g.path().join("n.yml").is_file());
    ws.update(cx, |w, cx| {
        w.select_global_environment(Some("n".into()), cx)
    });
    edit(
        cx,
        &ws,
        GlobalOp::Rename {
            from: "n".into(),
            to: "m".into(),
        },
    );
    assert_eq!(names(cx, &ws), ["g", "m"]);
    assert!(!g.path().join("n.yml").exists() && g.path().join("m.yml").is_file());
    assert_eq!(
        ws.read_with(cx, |w, _| w.selected_global_environment())
            .as_deref(),
        Some("m")
    );
    assert_eq!(saved_global(cx, &ws).as_deref(), Some("m"));
    edit(cx, &ws, GlobalOp::Delete("m".into()));
    assert_eq!(names(cx, &ws), ["g"]);
    assert!(!g.path().join("m.yml").exists());
    assert_eq!(
        ws.read_with(cx, |w, _| w.selected_global_environment()),
        None
    );
    assert_eq!(saved_global(cx, &ws), None);
}

#[gpui_kit::test]
fn rename_points_extending_globals_at_the_new_name(cx: &mut TestAppContext) {
    let (_c, g, _s, ws) = start(
        cx,
        &[
            ("base.yml", "name: base\n"),
            ("dev.yml", "name: dev\nextends: base\n"),
        ],
    );
    edit(
        cx,
        &ws,
        GlobalOp::Rename {
            from: "base".into(),
            to: "root".into(),
        },
    );
    let dev = std::fs::read_to_string(g.path().join("dev.yml")).unwrap();
    assert!(dev.contains("extends: root"), "{dev}");
}

#[gpui_kit::test]
fn a_failed_operation_keeps_the_set_and_reports(cx: &mut TestAppContext) {
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", "name: g\n"), ("h.yml", "name: h\n")]);
    edit(
        cx,
        &ws,
        GlobalOp::Rename {
            from: "g".into(),
            to: "h".into(),
        },
    );
    assert_eq!(names(cx, &ws), ["g", "h"]);
    assert!(ws.read_with(cx, |w, _| w.global_error().is_some()));
    edit(cx, &ws, GlobalOp::Create("k".into()));
    assert!(
        ws.read_with(cx, |w, _| w.global_error().is_none()),
        "a success clears it"
    );
}

#[gpui_kit::test]
fn a_stale_reload_does_not_undo_a_rename(cx: &mut TestAppContext) {
    let (_c, _g, _s, ws) = start(cx, &[("n.yml", "name: n\n")]);
    ws.update(cx, |w, cx| {
        w.select_global_environment(Some("n".into()), cx)
    });
    cx.run_until_parked();
    // Both start before either finishes; the reload began first, so its result is stale.
    ws.update(cx, |w, cx| {
        w.reload_globals(cx);
        w.edit_globals(
            GlobalOp::Rename {
                from: "n".into(),
                to: "m".into(),
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(names(cx, &ws), ["m"]);
    assert_eq!(
        ws.read_with(cx, |w, _| w.selected_global_environment())
            .as_deref(),
        Some("m")
    );
    assert_eq!(saved_global(cx, &ws).as_deref(), Some("m"));
}

#[gpui_kit::test]
fn a_rename_then_an_immediate_save_both_land(cx: &mut TestAppContext) {
    let (_c, g, _s, ws) = start(cx, &[("n.yml", "name: n\n"), ("o.yml", "name: o\n")]);
    ws.update(cx, |w, cx| {
        w.select_global_environment(Some("n".into()), cx)
    });
    cx.run_until_parked();
    // Queued in one update, so the save's reopen must see the rename's write.
    ws.update(cx, |w, cx| {
        w.edit_globals(
            GlobalOp::Rename {
                from: "n".into(),
                to: "m".into(),
            },
            cx,
        );
        let variables = vec![EnvVariable::new("host", VarValue::Text("h".into()))];
        w.edit_globals(
            GlobalOp::Save {
                name: "m".into(),
                variables,
                secrets: Vec::new(),
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(names(cx, &ws), ["m", "o"]);
    assert_eq!(
        ws.read_with(cx, |w, _| w.selected_global_environment())
            .as_deref(),
        Some("m")
    );
    assert_eq!(saved_global(cx, &ws).as_deref(), Some("m"));
    assert!(ws.read_with(cx, |w, _| w.global_error().is_none()));
    let text = std::fs::read_to_string(g.path().join("m.yml")).unwrap();
    assert!(text.contains("value: h"), "{text}");
}

#[gpui_kit::test]
fn save_writes_the_file_and_the_secret_store(cx: &mut TestAppContext) {
    let (_c, g, _s, ws) = start(cx, &[("g.yml", "name: g\n")]);
    let variables = vec![
        EnvVariable::new("host", VarValue::Text("h.example".into())),
        EnvVariable::secret("tok"),
    ];
    let op = GlobalOp::Save {
        name: "g".into(),
        variables,
        secrets: vec![("tok".into(), "s3".into())],
    };
    edit(cx, &ws, op);
    let text = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(
        text.contains("h.example") && text.contains("secret: true"),
        "{text}"
    );
    assert!(
        !text.contains("s3"),
        "a secret value never reaches the file"
    );
    let (store, globals) =
        ws.read_with(cx, |w, _| (w.store().clone(), w.globals().expect("loaded")));
    assert_eq!(
        store
            .get(&globals.secret_key("g", "tok"))
            .unwrap()
            .as_deref(),
        Some("s3")
    );
}

#[gpui_kit::test]
fn the_editor_loads_rows_and_saves_them(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, g, _s, ws) = start(
        cx,
        &[
            (
                "g.yml",
                "name: g\nvariables:\n  - name: host\n    value: a\n",
            ),
            ("broken.yml", "name: [unclosed\n"),
        ],
    );
    let (win, _) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Blank)))
        .opened(cx)
        .unwrap();
    let shared = ws.clone();
    let editor = cx
        .update_window(win, |_, w, cx| open_global_env_editor(shared, w, cx))
        .unwrap();
    cx.run_until_parked();
    assert!(present(cx, win, "global-env-editor"));
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.select("g", w, cx))
    })
    .unwrap();
    assert!(
        present(cx, win, ("global-env-load-error", 0usize)),
        "the broken file is listed"
    );
    let rows = editor.read_with(cx, |e, cx| e.table().read(cx).rows(cx));
    assert_eq!(
        rows.iter()
            .map(|r| (r.name.as_str(), r.value.as_str()))
            .collect::<Vec<_>>(),
        [("host", "a")]
    );
    let mut changed = rows.clone();
    changed[0].value = "b".into();
    cx.update_window(win, |_, w, cx| {
        let table = editor.read(cx).table().clone();
        table.update(cx, |t, cx| t.load(changed, w, cx));
        editor.update(cx, |e, cx| e.save(cx));
    })
    .unwrap();
    cx.run_until_parked();
    let text = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(text.contains("value: b"), "{text}");
    // An empty name is invalid, so the rename fails and its message shows in the dialog.
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.rename("", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert!(present(cx, win, "global-env-error"));
}

// A refused operation's message shows with a capital first letter, as other alerts do.
#[gpui_kit::test]
fn a_rename_onto_an_existing_name_shows_a_capitalised_error(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", "name: g\n"), ("h.yml", "name: h\n")]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    edit(
        cx,
        &ws,
        GlobalOp::Rename {
            from: "g".into(),
            to: "h".into(),
        },
    );
    let shown = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find("global-env-error").label().map(str::to_owned)
        })
        .unwrap();
    let shown = shown.expect("the error line is labelled");
    assert!(shown.starts_with("Environment "), "{shown}");
}

#[gpui_kit::test]
fn the_manage_row_opens_the_editor(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", "name: g\n")]);
    let (win, _) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Blank)))
        .opened(cx)
        .unwrap();
    let shared = ws.clone();
    let sel = cx
        .update_window(win, |_, w, cx| cx.new(|cx| EnvPicker::new(shared, w, cx)))
        .unwrap();
    frame(cx, win);
    let sections = sel.read_with(cx, |s, cx| s.sections(cx));
    let actions = &sections.last().expect("an actions section").1;
    assert_eq!(
        actions.last().map(|s| s.as_ref()),
        Some(manage_global_environments())
    );
    cx.update_window(win, |_, w, cx| {
        sel.update(cx, |s, cx| {
            s.choose_global(manage_global_environments(), w, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    assert!(present(cx, win, "global-env-editor"));
    assert_eq!(
        ws.read_with(cx, |w, _| w.selected_global_environment()),
        None,
        "managing selects nothing"
    );
}

#[gpui_kit::test]
fn toggling_secret_moves_the_value_between_file_and_store(cx: &mut TestAppContext) {
    let (_c, g, _s, ws) = start(
        cx,
        &[(
            "g.yml",
            "name: g\nvariables:\n  - name: tok\n    value: s3\n",
        )],
    );
    let op = |secret| GlobalOp::SetSecret {
        name: "g".into(),
        variable: "tok".into(),
        secret,
    };
    edit(cx, &ws, op(true));
    assert!(ws.read_with(cx, |w, _| w.global_error().is_none()));
    let text = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(
        text.contains("secret: true") && !text.contains("s3"),
        "{text}"
    );
    let (store, globals) =
        ws.read_with(cx, |w, _| (w.store().clone(), w.globals().expect("loaded")));
    assert_eq!(
        store
            .get(&globals.secret_key("g", "tok"))
            .unwrap()
            .as_deref(),
        Some("s3")
    );
    edit(cx, &ws, op(false));
    let text = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(
        text.contains("value: s3") && !text.contains("secret: true"),
        "{text}"
    );
}

#[gpui_kit::test]
fn the_editor_reveals_a_stored_global_secret(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(
        cx,
        &[(
            "g.yml",
            "name: g\nvariables:\n  - name: tok\n    secret: true\n",
        )],
    );
    let (store, globals) =
        ws.read_with(cx, |w, _| (w.store().clone(), w.globals().expect("loaded")));
    store.set(&globals.secret_key("g", "tok"), "s3").unwrap();
    let (win, _) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Blank)))
        .opened(cx)
        .unwrap();
    let shared = ws.clone();
    let editor = cx
        .update_window(win, |_, w, cx| open_global_env_editor(shared, w, cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.select("g", w, cx))
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.reveal("tok", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    let table = editor.read_with(cx, |e, _| e.table().clone());
    assert!(table.read_with(cx, |t, _| t.revealed(0)));
    let shown = table.read_with(cx, |t, cx| {
        t.value_input(0).unwrap().read(cx).value().to_string()
    });
    assert_eq!(shown, "s3");
}

// Random scheduling lets the reload's read land before the rename's write in some iterations.
#[gpui_kit::test(iterations = 50)]
fn a_reload_started_during_an_edit_does_not_undo_it(cx: &mut TestAppContext) {
    let (_c, _g, _s, ws) = start(cx, &[("n.yml", "name: n\n")]);
    ws.update(cx, |w, cx| {
        w.select_global_environment(Some("n".into()), cx)
    });
    cx.run_until_parked();
    ws.update(cx, |w, cx| {
        w.edit_globals(
            GlobalOp::Rename {
                from: "n".into(),
                to: "m".into(),
            },
            cx,
        );
        w.reload_globals(cx);
    });
    cx.run_until_parked();
    assert_eq!(names(cx, &ws), ["m"]);
    assert_eq!(
        ws.read_with(cx, |w, _| w.selected_global_environment())
            .as_deref(),
        Some("m")
    );
    assert_eq!(saved_global(cx, &ws).as_deref(), Some("m"));
}

#[test]
fn a_save_op_never_prints_its_secret_values() {
    let op = GlobalOp::Save {
        name: "g".into(),
        variables: vec![EnvVariable::secret("tok")],
        secrets: vec![("tok".into(), "sentinel-s3cr3t".into())],
    };
    let printed = format!("{op:?}");
    assert!(printed.contains("tok"), "{printed}");
    assert!(!printed.contains("sentinel-s3cr3t"), "{printed}");
}

// Opens the editor over a blank window with `env` selected.
fn open_editor(
    cx: &mut TestAppContext,
    ws: &Entity<Workspace>,
    env: &str,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<apinata_app::global_env_editor::GlobalEnvEditor>,
) {
    let (win, _) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Blank)))
        .opened(cx)
        .unwrap();
    let shared = ws.clone();
    let editor = cx
        .update_window(win, |_, w, cx| open_global_env_editor(shared, w, cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.select(env, w, cx))
    })
    .unwrap();
    (win, editor)
}

fn toggle_secret(
    cx: &mut TestAppContext,
    editor: &Entity<apinata_app::global_env_editor::GlobalEnvEditor>,
    name: &str,
) {
    let table = editor.read_with(cx, |e, _| e.table().clone());
    table.update(cx, |_, cx| {
        cx.emit(EnvTableEvent::SetSecret {
            name: name.into(),
            secret: true,
        })
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn toggling_secret_keeps_other_rows_unsaved_edits(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, g, _s, ws) = start(
        cx,
        &[(
            "g.yml",
            "name: g\nvariables:\n  - name: host\n    value: a\n  - name: tok\n    value: s3\n",
        )],
    );
    let (win, editor) = open_editor(cx, &ws, "g");
    let mut rows = editor.read_with(cx, |e, cx| e.table().read(cx).rows(cx));
    rows[0].value = "b".into();
    cx.update_window(win, |_, w, cx| {
        let table = editor.read(cx).table().clone();
        table.update(cx, |t, cx| t.load(rows, w, cx));
    })
    .unwrap();
    toggle_secret(cx, &editor, "tok");
    assert!(ws.read_with(cx, |w, _| w.global_error().is_none()));
    let rows = editor.read_with(cx, |e, cx| e.table().read(cx).rows(cx));
    assert_eq!(rows[0].value, "b", "the typing in host survives the toggle");
    assert!(rows[1].secret);
    let text = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(
        text.contains("value: b") && text.contains("secret: true") && !text.contains("s3"),
        "{text}"
    );
}

#[gpui_kit::test]
fn toggling_secret_on_a_row_not_yet_saved_succeeds(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, g, _s, ws) = start(
        cx,
        &[(
            "g.yml",
            "name: g\nvariables:\n  - name: host\n    value: a\n",
        )],
    );
    let (win, editor) = open_editor(cx, &ws, "g");
    let mut rows = editor.read_with(cx, |e, cx| e.table().read(cx).rows(cx));
    rows.push(EnvRow {
        name: "tok".into(),
        value: "s3".into(),
        enabled: true,
        ..EnvRow::default()
    });
    cx.update_window(win, |_, w, cx| {
        let table = editor.read(cx).table().clone();
        table.update(cx, |t, cx| t.load(rows, w, cx));
    })
    .unwrap();
    toggle_secret(cx, &editor, "tok");
    assert_eq!(
        ws.read_with(cx, |w, _| w.global_error().map(str::to_owned)),
        None
    );
    let text = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(
        text.contains("name: tok") && text.contains("secret: true") && !text.contains("s3"),
        "{text}"
    );
    let (store, globals) =
        ws.read_with(cx, |w, _| (w.store().clone(), w.globals().expect("loaded")));
    assert_eq!(
        store
            .get(&globals.secret_key("g", "tok"))
            .unwrap()
            .as_deref(),
        Some("s3")
    );
}

#[gpui_kit::test]
fn a_failed_save_keeps_the_typed_secrets_for_the_next(cx: &mut TestAppContext) {
    support::init(cx);
    let file = "name: g\nvariables:\n  - name: tok\n    secret: true\n";
    let (_c, g, _s, ws) = start(cx, &[("g.yml", file)]);
    let (win, editor) = open_editor(cx, &ws, "g");
    let table = editor.read_with(cx, |e, _| e.table().clone());
    cx.update_window(win, |_, w, cx| {
        let input = table.read(cx).value_input(0).unwrap().clone();
        input.update(cx, |s, cx| s.set_value("s3", w, cx));
    })
    .unwrap();
    // The file is gone when the save runs, so it fails; it is back for the retry.
    let path = g.path().join("g.yml");
    std::fs::remove_file(&path).unwrap();
    editor.update(cx, |e, cx| e.save(cx));
    cx.run_until_parked();
    assert!(ws.read_with(cx, |w, _| w.global_error().is_some()));
    std::fs::write(&path, file).unwrap();
    editor.update(cx, |e, cx| e.save(cx));
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(cx, |w, _| w.global_error().map(str::to_owned)),
        None
    );
    let (store, globals) =
        ws.read_with(cx, |w, _| (w.store().clone(), w.globals().expect("loaded")));
    assert_eq!(
        store
            .get(&globals.secret_key("g", "tok"))
            .unwrap()
            .as_deref(),
        Some("s3")
    );
}

// Enter in the name input must commit the name, not confirm (and close) the dialog.
#[gpui_kit::test]
fn enter_in_the_name_input_commits_and_keeps_the_dialog(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, g, _s, ws) = start(cx, &[("staging.yml", "name: staging\n")]);
    let (win, editor) = open_editor(cx, &ws, "staging");
    let name = |cx: &mut TestAppContext, keys: &str| {
        cx.simulate_keystrokes(win, &secondary("a"));
        cx.simulate_input(win, keys);
        cx.simulate_keystrokes(win, "enter");
        cx.run_until_parked();
    };
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        global_rename_in(w, cx);
    })
    .unwrap();
    name(cx, "qa");
    assert!(
        present(cx, win, "global-env-editor"),
        "Rename keeps the dialog"
    );
    assert_eq!(names(cx, &ws), ["qa"]);
    assert!(g.path().join("qa.yml").is_file());
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("global-env-create", cx);
    })
    .unwrap();
    name(cx, "prod");
    assert!(
        present(cx, win, "global-env-editor"),
        "New keeps the dialog"
    );
    assert_eq!(names(cx, &ws), ["prod", "qa"]);
    assert_eq!(
        editor
            .read_with(cx, |e, _| e.selected().map(str::to_owned))
            .as_deref(),
        Some("prod")
    );
}

#[gpui_kit::test]
fn the_manage_row_fits_the_menu(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", "name: g\n")]);
    let shared = ws.clone();
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| EnvPicker::new(shared, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("env-select", cx);
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let picker = w.find("popup-menu").bounds();
        let row = w.find("global-env-manage").bounds();
        // The row's box is cut to the menu, so the label's own width, shaped at the menu's
        // small text size, must fit it.
        let style = w.text_style();
        let size = gpui_kit::rems(0.875).to_pixels(w.rem_size());
        let run = style.to_run(manage_global_environments().len());
        let label = w
            .text_system()
            .shape_line(manage_global_environments().into(), size, &[run], None)
            .width;
        assert!(
            row.right() <= picker.right(),
            "row {row:?} picker {picker:?}"
        );
        assert!(label <= row.size.width, "label {label:?} row {row:?}");
    })
    .unwrap();
}

// Committing a name hides its input; focus stays in the dialog so Escape still closes it.
#[gpui_kit::test]
fn escape_closes_the_dialog_after_a_name_is_committed(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("staging.yml", "name: staging\n")]);
    let (win, _editor) = open_editor(cx, &ws, "staging");
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("global-env-create", cx);
    })
    .unwrap();
    cx.simulate_input(win, "qa");
    cx.simulate_keystrokes(win, "enter");
    cx.run_until_parked();
    assert_eq!(names(cx, &ws), ["qa", "staging"]);
    assert!(present(cx, win, "global-env-editor"));
    cx.simulate_keystrokes(win, "escape");
    cx.run_until_parked();
    assert!(
        !present(cx, win, "global-env-editor"),
        "Escape closes the dialog"
    );
}

// The global editor shares the table: lock in the value cell, and no parent control.
#[gpui_kit::test]
fn the_global_table_has_the_lock_but_no_parent(cx: &mut TestAppContext) {
    support::init(cx);
    let vars =
        "name: g\nvariables:\n  - name: host\n    value: a\n  - secret: true\n    name: token\n";
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", vars)]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        for (ix, secret) in [(0usize, false), (1, true)] {
            let cell = w.find(("env-value-cell", ix)).bounds();
            let lock = w.find(("env-secret", ix));
            assert_eq!(lock.checked(), Some(secret));
            assert!(lock.bounds().right() <= cell.right());
        }
        assert!(w.try_find("env-extends").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_menus_duplicate_copies_the_selected_global_environment(cx: &mut TestAppContext) {
    support::init(cx);
    let body = "name: g\nvariables:\n  - name: host\n    value: a\n";
    let (_c, g, _s, ws) = start(cx, &[("g.yml", body)]);
    let (win, _) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Blank)))
        .opened(cx)
        .unwrap();
    let shared = ws.clone();
    let editor = cx
        .update_window(win, |_, w, cx| open_global_env_editor(shared, w, cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.select("g", w, cx))
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        global_menu_in(
            w,
            cx,
            apinata_app::global_env_editor::GLOBAL_ENV_MENU_DUPLICATE,
        )
    })
    .unwrap();
    wait_for(cx, "copy selected", |cx| {
        editor
            .read_with(cx, |e, _| e.selected().map(str::to_owned))
            .as_deref()
            == Some("g copy")
    });
    assert_eq!(
        std::fs::read_to_string(g.path().join("g copy.yml")).expect("copy"),
        body.replacen("name: g\n", "name: g copy\n", 1)
    );
}

#[gpui_kit::test]
fn enter_on_the_focused_new_button_asks_for_a_name(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", "name: g\n")]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    cx.update(apinata_app::keymap::init);
    enter_on(cx, win, "global-env-create");
    frame(cx, win);
    assert!(
        present(cx, win, "global-env-name-input"),
        "Enter pressed New"
    );
}

#[gpui_kit::test]
fn deleting_an_extended_global_environment_offers_only_cancel(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, g, _s, ws) = start(
        cx,
        &[
            ("base.yml", "name: base\n"),
            ("dev.yml", "name: dev\nextends: base\n"),
        ],
    );
    let (win, _editor) = open_editor(cx, &ws, "base");
    let shown = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find(id).is_some()
        })
        .unwrap()
    };
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        global_delete_in(w, cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(shown(cx, "confirm-ok"));
    assert!(!shown(cx, "confirm-delete"));
    assert!(shown(cx, "confirm-detail"));
    let title = cx
        .update_window(win, |_, w, _| {
            w.find("confirm-dialog").label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(
        title.as_deref(),
        Some("Global environment \"base\" is extended by \"dev\"")
    );
    answer_confirm(cx, "confirm-ok");
    assert!(g.path().join("base.yml").is_file());
}

#[gpui_kit::test]
fn deleting_an_extended_global_environment_reports_the_refusal_and_keeps_the_file(
    cx: &mut TestAppContext,
) {
    let (_c, g, _s, ws) = start(
        cx,
        &[
            ("base.yml", "name: base\n"),
            ("dev.yml", "name: dev\nextends: base\n"),
        ],
    );
    edit(cx, &ws, GlobalOp::Delete("base".into()));
    let error = ws.read_with(cx, |w, _| w.global_error().map(str::to_owned));
    assert!(
        error.as_deref().is_some_and(|e| e.contains("`dev`")),
        "{error:?}"
    );
    assert!(g.path().join("base.yml").is_file());
    assert_eq!(names(cx, &ws), ["base", "dev"]);
}

const TOK: &str = "name: g\nvariables:\n  - name: tok\n    secret: true\n";

// `g` open with `typed` in its secret `tok`, neither committed nor saved, after `files` were
// rewritten outside and the globals reloaded. Returns the editor and the input's text.
fn typed_then_reloaded(
    cx: &mut TestAppContext,
    files: &[(&str, &str)],
) -> (
    tempfile::TempDir,
    Entity<Workspace>,
    Entity<apinata_app::global_env_editor::GlobalEnvEditor>,
    String,
) {
    support::init(cx);
    let (_c, g, _s, ws) = start(cx, &[("g.yml", TOK), ("h.yml", "name: h\n")]);
    let (win, editor) = open_editor(cx, &ws, "g");
    cx.run_until_parked();
    let table = editor.read_with(cx, |e, _| e.table().clone());
    let input = table.read_with(cx, |t, _| t.value_input(0).unwrap().clone());
    cx.update_window(win, |_, w, cx| {
        input.update(cx, |s, cx| s.set_value("typed", w, cx))
    })
    .unwrap();
    for (rel, text) in files {
        std::fs::write(g.path().join(rel), text).unwrap();
    }
    ws.update(cx, |w, cx| w.reload_globals(cx));
    cx.run_until_parked();
    let table = editor.read_with(cx, |e, _| e.table().clone());
    let shown = table.read_with(cx, |t, cx| {
        t.value_input(0).unwrap().read(cx).value().to_string()
    });
    (g, ws, editor, shown)
}

fn var_count(cx: &mut TestAppContext, ws: &Entity<Workspace>, env: &str) -> usize {
    ws.read_with(cx, |w, _| {
        let globals = w.globals().expect("loaded");
        globals.environment(env).map_or(0, |e| e.variables().len())
    })
}

fn stored_tok(cx: &mut TestAppContext, ws: &Entity<Workspace>) -> Option<String> {
    let (store, globals) =
        ws.read_with(cx, |w, _| (w.store().clone(), w.globals().expect("loaded")));
    store.get(&globals.secret_key("g", "tok")).unwrap()
}

#[gpui_kit::test]
fn unsent_global_secret_typing_survives_a_change_to_another_variable(cx: &mut TestAppContext) {
    let more = format!("{TOK}  - name: host\n    value: a\n");
    let (_g, ws, editor, shown) = typed_then_reloaded(cx, &[("g.yml", &more)]);
    assert_eq!(var_count(cx, &ws, "g"), 2, "the reload landed");
    assert_eq!(shown, "typed", "the reload replaced the typing");
    editor.update(cx, |e, cx| e.save(cx));
    cx.run_until_parked();
    assert_eq!(stored_tok(cx, &ws).as_deref(), Some("typed"));
}

#[gpui_kit::test]
fn unsent_global_secret_typing_survives_a_change_to_another_file(cx: &mut TestAppContext) {
    let h = "name: h\nvariables:\n  - name: host\n    value: b\n";
    let (_g, ws, editor, shown) = typed_then_reloaded(cx, &[("h.yml", h)]);
    assert_eq!(var_count(cx, &ws, "h"), 1, "the reload landed");
    assert_eq!(shown, "typed", "the reload replaced the typing");
    editor.update(cx, |e, cx| e.save(cx));
    cx.run_until_parked();
    assert_eq!(stored_tok(cx, &ws).as_deref(), Some("typed"));
}

// Renamed on disk, the secret the typing belonged to is gone, so the typing goes with it.
#[gpui_kit::test]
fn an_outside_rename_of_the_global_secret_replaces_the_typing(cx: &mut TestAppContext) {
    let renamed = TOK.replace("name: tok", "name: key");
    let (_g, _ws, _editor, shown) = typed_then_reloaded(cx, &[("g.yml", &renamed)]);
    assert_eq!(shown, "");
}

// A global environment's value in the open editor's first row.
fn first_value(
    cx: &mut TestAppContext,
    editor: &Entity<apinata_app::global_env_editor::GlobalEnvEditor>,
) -> String {
    let rows = editor.read_with(cx, |e, cx| e.table().read(cx).rows(cx));
    rows.first().map(|r| r.value.clone()).unwrap_or_default()
}

const HOST_A: &str = "name: g\nvariables:\n  - name: host\n    value: a\n";
const HOST_OUTSIDE: &str = "name: g\nvariables:\n  - name: host\n    value: outside\n";

// The watched global directory carries another program's rewrite into the open editor.
#[gpui_kit::test]
fn an_outside_edit_shows_in_the_open_global_editor_without_a_click(cx: &mut TestAppContext) {
    support::init(cx);
    cx.executor().allow_parking();
    let (_c, g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx)
    });
    let (_win, editor) = open_editor(cx, &ws, "g");
    assert_eq!(first_value(cx, &editor), "a");
    settle(cx);
    std::fs::write(g.path().join("g.yml"), HOST_OUTSIDE).unwrap();
    wait_for(cx, "the outside value in the global editor", |cx| {
        first_value(cx, &editor) == "outside"
    });
}

// The watcher's reload keeps a secret's unsent typing through a change to another variable.
#[gpui_kit::test]
fn a_watched_outside_edit_keeps_unsent_global_secret_typing(cx: &mut TestAppContext) {
    support::init(cx);
    cx.executor().allow_parking();
    let (_c, g, _s, ws) = start(cx, &[("g.yml", TOK)]);
    ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx)
    });
    let (win, editor) = open_editor(cx, &ws, "g");
    settle(cx);
    let table = editor.read_with(cx, |e, _| e.table().clone());
    let input = table.read_with(cx, |t, _| t.value_input(0).unwrap().clone());
    cx.update_window(win, |_, w, cx| {
        input.update(cx, |s, cx| s.set_value("typed", w, cx))
    })
    .unwrap();
    let more = format!("{TOK}  - name: host\n    value: a\n");
    std::fs::write(g.path().join("g.yml"), more).unwrap();
    wait_for(cx, "the outside variable in the global editor", |cx| {
        table.read_with(cx, |t, cx| t.rows(cx).len()) == 2
    });
    let shown = input.read_with(cx, |i, _| i.value().to_string());
    assert_eq!(shown, "typed");
}

// `g` open under the watched global directory with `typed` over its plain `host`, after
// another program rewrote the file to `outside` and the banner rose.
fn plain_typing_under_a_watched_edit(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    gpui_kit::AnyWindowHandle,
    Entity<apinata_app::global_env_editor::GlobalEnvEditor>,
) {
    support::init(cx);
    cx.executor().allow_parking();
    let (_c, g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx)
    });
    let (win, editor) = open_editor(cx, &ws, "g");
    settle(cx);
    let table = editor.read_with(cx, |e, _| e.table().clone());
    let input = table.read_with(cx, |t, _| t.value_input(0).unwrap().clone());
    cx.update_window(win, |_, w, cx| {
        input.update(cx, |s, cx| s.set_value("typed", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    std::fs::write(g.path().join("g.yml"), HOST_OUTSIDE).unwrap();
    wait_for(cx, "the changed-on-disk banner", |cx| {
        present(cx, win, "banner-changed")
    });
    (g, win, editor)
}

// The watcher's reload under plain typing keeps the draft and says the file changed.
#[gpui_kit::test]
fn a_watched_outside_edit_keeps_plain_global_typing_under_the_banner(cx: &mut TestAppContext) {
    let (_g, _win, editor) = plain_typing_under_a_watched_edit(cx);
    assert_eq!(first_value(cx, &editor), "typed");
    assert!(editor.read_with(cx, |e, cx| e.has_edits(cx)));
}

// The banner's Reload takes the file's values and drops the typing.
#[gpui_kit::test]
fn the_global_banner_reload_takes_the_outside_values(cx: &mut TestAppContext) {
    let (_g, win, editor) = plain_typing_under_a_watched_edit(cx);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("banner-reload", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(first_value(cx, &editor), "outside");
    assert!(!present(cx, win, "banner-changed"));
}

// The banner's Overwrite writes the typing over the outside edit.
#[gpui_kit::test]
fn the_global_banner_overwrite_saves_the_typing(cx: &mut TestAppContext) {
    let (g, win, editor) = plain_typing_under_a_watched_edit(cx);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("banner-overwrite", cx);
    })
    .unwrap();
    wait_for(cx, "the typing on disk", |_| {
        std::fs::read_to_string(g.path().join("g.yml")).is_ok_and(|t| t.contains("typed"))
    });
    settle(cx);
    assert_eq!(first_value(cx, &editor), "typed");
    assert!(!present(cx, win, "banner-changed"));
}

// A global directory that cannot be watched says so, as the collection beside it does.
#[gpui_kit::test]
fn a_global_watch_that_cannot_start_is_a_watch_failure(cx: &mut TestAppContext) {
    let (_c, g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    let seen = events(cx, &ws);
    let broken: apinata_app::watch::set::WatchFactory =
        std::sync::Arc::new(|_| Err("no inotify".to_string()));
    ws.update(cx, |w, cx| w.set_watch_factory(Some(broken), cx));
    cx.run_until_parked();
    let failed: Vec<_> = seen
        .borrow()
        .iter()
        .filter(|e| {
            matches!(e, apinata_app::workspace::WorkspaceEvent::WatchFailed { root, .. }
                if root == g.path())
        })
        .cloned()
        .collect();
    assert_eq!(
        failed,
        [apinata_app::workspace::WorkspaceEvent::WatchFailed {
            root: g.path().to_path_buf(),
            message: "no inotify".into()
        }]
    );
}

// An edit between the first load and the watch being placed has no event, so placing the
// watch reads the directory once.
#[gpui_kit::test]
fn placing_the_global_watch_reads_an_edit_made_before_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (_c, g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    std::fs::write(g.path().join("g.yml"), HOST_OUTSIDE).unwrap();
    ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx)
    });
    cx.run_until_parked();
    let value = ws.read_with(cx, |w, _| {
        let globals = w.globals().expect("loaded");
        let vars = globals.environment("g").map(|e| e.variables()).unwrap();
        vars[0].value.clone()
    });
    assert!(
        value == VarValue::Text("outside".into()),
        "the outside value was read"
    );
}

// Another program's rewrite reaches the open global editor well inside the watcher's budget.
#[gpui_kit::test]
fn an_outside_edit_reaches_the_open_global_editor_promptly(cx: &mut TestAppContext) {
    support::init(cx);
    cx.executor().allow_parking();
    let (_c, g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx)
    });
    let (_win, editor) = open_editor(cx, &ws, "g");
    settle(cx);
    let written = std::time::Instant::now();
    std::fs::write(g.path().join("g.yml"), HOST_OUTSIDE).unwrap();
    wait_for(cx, "the outside value in the global editor", |cx| {
        first_value(cx, &editor) == "outside"
    });
    assert!(written.elapsed() < std::time::Duration::from_secs(3));
}

// The app's own reads of the watched global directory never set off another reload, so an
// idle workspace publishes nothing and each collection keeps its snapshot.
#[gpui_kit::test]
fn an_idle_watched_global_directory_reloads_nothing(cx: &mut TestAppContext) {
    support::init(cx);
    cx.executor().allow_parking();
    let (c, _g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx)
    });
    let root = c.path().to_path_buf();
    settle(cx);
    let before = ws_snap(cx, &ws, &root).seq;
    settle(cx);
    assert_eq!(ws_snap(cx, &ws, &root).seq, before);
}

// The empty dialog arranges its message and actions as the collection editor's empty state
// does: the actions below the message, both centred in the pane.
#[gpui_kit::test]
fn the_empty_dialog_stacks_its_action_under_its_message_like_the_editor(cx: &mut TestAppContext) {
    use gpui_kit::px;
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[]);
    let (win, _editor) = open_editor_unselected(cx, &ws);
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let pane = w.find("global-env-empty-pane").bounds();
        let label = w.find("global-env-empty-label").bounds();
        let button = w.find("global-env-empty-actions").bounds();
        assert!(button.top() >= label.bottom(), "{button:?} below {label:?}");
        for part in [label, button] {
            assert!(
                (part.center().x - pane.center().x).abs() < px(1.),
                "{part:?} centred in {pane:?}"
            );
            assert!(part.size.width < pane.size.width, "{part:?} hugs its text");
        }
        assert_centred_vertically(pane, label, button);
        // With nothing to list there is no list beside it, so it is centred in the dialog.
        let editor = w.find("global-env-editor").bounds();
        assert!(
            (pane.center().x - editor.center().x).abs() < px(1.),
            "{pane:?} centred in {editor:?}"
        );
    })
    .unwrap();
}

// The label and button together sit in the middle of the pane's height.
fn assert_centred_vertically(
    pane: gpui_kit::Bounds<gpui_kit::Pixels>,
    label: gpui_kit::Bounds<gpui_kit::Pixels>,
    button: gpui_kit::Bounds<gpui_kit::Pixels>,
) {
    use gpui_kit::px;
    let (top, bottom) = (
        label.top().min(button.top()),
        label.bottom().max(button.bottom()),
    );
    let middle = (top + bottom) / 2.;
    assert!(
        (middle - pane.center().y).abs() < px(1.),
        "{label:?} and {button:?} centred in {pane:?}"
    );
    assert!(
        pane.size.height > bottom - top,
        "{pane:?} taller than its content"
    );
}

// Choosing a small environment does not change the dialog body's height.
#[gpui_kit::test]
fn the_dialog_body_keeps_its_height_between_empty_and_one_environment(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[]);
    let (win, _e) = open_editor_unselected(cx, &ws);
    frame(cx, win);
    let empty = cx
        .update_window(win, |_, w, _| {
            w.find("global-env-editor").bounds().size.height
        })
        .unwrap();
    let (_c, _g, _s, ws) = start(
        cx,
        &[(
            "g.yml",
            "name: g
variables:
  - name: a
    value: b
",
        )],
    );
    let (win, _e) = open_editor(cx, &ws, "g");
    frame(cx, win);
    let chosen = cx
        .update_window(win, |_, w, _| {
            w.find("global-env-editor").bounds().size.height
        })
        .unwrap();
    assert_eq!(empty, chosen);
}

// Pins the collection editor to the same arrangement, so the two cannot drift apart.
#[gpui_kit::test]
fn the_collection_editor_empty_state_has_the_same_arrangement(cx: &mut TestAppContext) {
    use gpui_kit::px;
    let col = write_tree(&[(
        "opencollection.yml",
        "opencollection: 1.0.0
info:
  name: c
",
    )]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = env_editor(cx, &ws, &root);
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let pane = w.find("env-empty-pane").bounds();
        let label = w.find("env-empty-label").bounds();
        let button = w.find("env-empty-create").bounds();
        assert!(button.top() >= label.bottom(), "{button:?} below {label:?}");
        for part in [label, button] {
            assert!((part.center().x - pane.center().x).abs() < px(1.));
            assert!(part.size.width < pane.size.width, "{part:?} hugs its text");
        }
        assert_centred_vertically(pane, label, button);
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_empty_dialog_action_starts_naming_a_new_environment(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[]);
    let (win, _editor) = open_editor_unselected(cx, &ws);
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click("global-env-empty-create", cx))
        .unwrap();
    frame(cx, win);
    assert!(present(cx, win, "global-env-name-input"));
}

// Opens the editor over a blank window and selects nothing.
fn open_editor_unselected(
    cx: &mut TestAppContext,
    ws: &Entity<Workspace>,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<apinata_app::global_env_editor::GlobalEnvEditor>,
) {
    let (win, _) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Blank)))
        .opened(cx)
        .unwrap();
    let shared = ws.clone();
    let editor = cx
        .update_window(win, |_, w, cx| open_global_env_editor(shared, w, cx))
        .unwrap();
    cx.run_until_parked();
    (win, editor)
}

// A watch that hands each handler to the test, so it can deliver any batch it likes.
struct Quiet;
impl apinata_app::watch::set::Watch for Quiet {
    fn watch(&mut self, _: &std::path::Path) -> Result<(), apinata_app::watch::set::WatchError> {
        Ok(())
    }
    fn unwatch(&mut self, _: &std::path::Path) {}
}

type Handlers = std::sync::Arc<std::sync::Mutex<Vec<apinata_app::watch::set::EventHandler>>>;

fn capturing() -> (apinata_app::watch::set::WatchFactory, Handlers) {
    let handlers: Handlers = Default::default();
    let kept = handlers.clone();
    let factory: apinata_app::watch::set::WatchFactory = std::sync::Arc::new(move |handler| {
        kept.lock().unwrap().push(handler);
        Ok(Box::new(Quiet) as Box<dyn apinata_app::watch::set::Watch>)
    });
    (factory, handlers)
}

fn global_failures(
    seen: &std::cell::RefCell<Vec<apinata_app::workspace::WorkspaceEvent>>,
    dir: &std::path::Path,
) -> Vec<apinata_app::workspace::WorkspaceEvent> {
    (seen.borrow().iter())
        .filter(|e| {
            matches!(e, apinata_app::workspace::WorkspaceEvent::WatchFailed { root, .. }
                if root == dir)
        })
        .cloned()
        .collect()
}

// The watch limit reached after the global watch started stops it and says so, once.
#[gpui_kit::test]
fn a_global_watch_that_fails_later_is_a_watch_failure(cx: &mut TestAppContext) {
    use notify_debouncer_full::notify::{Error, ErrorKind};
    let (_c, g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    let seen = events(cx, &ws);
    let (factory, handlers) = capturing();
    ws.update(cx, |w, cx| w.set_watch_factory(Some(factory), cx));
    cx.run_until_parked();
    assert!(global_failures(&seen, g.path()).is_empty());
    let limit = Error::new(ErrorKind::MaxFilesWatch);
    let message = limit.to_string();
    for handler in handlers.lock().unwrap().iter_mut() {
        handler(Err(vec![Error::new(ErrorKind::MaxFilesWatch)]));
        handler(Err(vec![Error::new(ErrorKind::MaxFilesWatch)]));
    }
    cx.run_until_parked();
    assert_eq!(
        global_failures(&seen, g.path()),
        [apinata_app::workspace::WorkspaceEvent::WatchFailed {
            root: g.path().to_path_buf(),
            message
        }]
    );
}

// Once the file is back to what the editor loaded, the changed-on-disk banner goes away.
#[gpui_kit::test]
fn the_global_banner_clears_when_the_file_returns_to_base(cx: &mut TestAppContext) {
    let (g, win, editor) = plain_typing_under_a_watched_edit(cx);
    std::fs::write(g.path().join("g.yml"), HOST_A).unwrap();
    wait_for(cx, "the banner to clear", |cx| {
        !present(cx, win, "banner-changed")
    });
    assert_eq!(first_value(cx, &editor), "typed");
}

// The notify message ends its own sentence before the advice, in both arms.
#[test]
fn a_watch_failure_reads_as_two_sentences() {
    use apinata_app::shell::watch_failed_text;
    assert_eq!(
        watch_failed_text(None, "no inotify"),
        "Stopped watching global environments: no inotify. \
         Reopen Global environments to pick up changes."
    );
    assert_eq!(
        watch_failed_text(Some("col"), "no inotify"),
        "Stopped watching col: no inotify. Use Reload collection to pick up changes."
    );
    let advice = "Use Reload collection to pick up changes.";
    for (message, shown) in [
        (
            "OS file watch limit reached.",
            "OS file watch limit reached.",
        ),
        ("is it gone?", "is it gone?"),
        ("stop!", "stop!"),
        ("no inotify \n ", "no inotify."),
    ] {
        assert_eq!(
            watch_failed_text(Some("col"), message),
            format!("Stopped watching col: {shown} {advice}")
        );
    }
    assert_eq!(
        watch_failed_text(Some("col"), " "),
        format!("Stopped watching col. {advice}")
    );
    assert_eq!(
        watch_failed_text(None, ""),
        "Stopped watching global environments. Reopen Global environments to pick up changes."
    );
}

// Watching makes a missing global directory, so another program's first file there reaches
// an editor already open, with no save or reload in between.
#[gpui_kit::test]
fn watching_makes_the_global_directory_and_sees_the_first_outside_file(cx: &mut TestAppContext) {
    support::init(cx);
    cx.executor().allow_parking();
    let (_c, base, _s, ws) = start(cx, &[]);
    let dir = base.path().join("environments");
    let seen = events(cx, &ws);
    let set = dir.clone();
    ws.update(cx, |w, cx| w.set_global_dir(set, cx));
    ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx)
    });
    cx.run_until_parked();
    assert!(dir.is_dir(), "watching did not make the directory");
    assert!(global_failures(&seen, &dir).is_empty());
    let (_win, editor) = open_editor(cx, &ws, "g");
    settle(cx);
    std::fs::write(dir.join("g.yml"), HOST_A).unwrap();
    wait_for(cx, "the outside environment in the open editor", |cx| {
        first_value(cx, &editor) == "a"
    });
}

// A change that arrives with the watch failure is still read before the watch stops.
#[gpui_kit::test]
fn a_change_batched_with_a_watch_failure_is_still_reloaded(cx: &mut TestAppContext) {
    use notify_debouncer_full::DebouncedEvent;
    use notify_debouncer_full::notify::event::{CreateKind, EventKind};
    use notify_debouncer_full::notify::{Error, ErrorKind, Event};
    cx.executor().allow_parking();
    let (_c, g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    let seen = events(cx, &ws);
    let (factory, handlers) = capturing();
    ws.update(cx, |w, cx| w.set_watch_factory(Some(factory), cx));
    cx.run_until_parked();
    let file = g.path().join("g.yml");
    std::fs::write(&file, HOST_OUTSIDE).unwrap();
    let created = Event::new(EventKind::Create(CreateKind::File)).add_path(file);
    for handler in handlers.lock().unwrap().iter_mut() {
        handler(Ok(vec![DebouncedEvent::new(
            created.clone(),
            std::time::Instant::now(),
        )]));
        handler(Err(vec![Error::new(ErrorKind::MaxFilesWatch)]));
    }
    cx.run_until_parked();
    assert_eq!(global_failures(&seen, g.path()).len(), 1);
    let value = ws.read_with(cx, |w, _| {
        let globals = w.globals().expect("loaded");
        globals.environment("g").map(|e| e.variables()).unwrap()[0]
            .value
            .clone()
    });
    assert!(
        value == VarValue::Text("outside".into()),
        "the change was read"
    );
}

// Escape, pressed as the platform sends it, closes the dialog opened from the picker after
// each step of the empty-pane flow: opening, naming (whose first Escape cancels the name),
// creating and deleting.
#[gpui_kit::test]
fn escape_closes_the_dialog_after_each_step_from_the_empty_pane(cx: &mut TestAppContext) {
    let keys = |cx: &mut TestAppContext, win, keys: &[&str]| {
        for key in keys {
            platform_press(cx, win, key);
            settle_frames(cx, win);
        }
    };
    for steps in 0..4 {
        let col = write_tree(&[("opencollection.yml", ROOT)]);
        let s = started(cx, &col);
        let win = s.win;
        cx.update_window(win, |_, w, _| w.activate_window())
            .unwrap();
        platform_click(cx, win, "env-select");
        settle_frames(cx, win);
        cx.update_window(win, |_, w, cx| {
            w.within("popup-menu").click("global-env-manage", cx)
        })
        .unwrap();
        settle_frames(cx, win);
        if steps >= 1 {
            platform_click(cx, win, "global-env-empty-create");
            settle_frames(cx, win);
            assert!(present(cx, win, "global-env-name-input"));
        }
        if steps == 1 {
            keys(cx, win, &["escape"]);
            assert!(
                !present(cx, win, "global-env-name-input"),
                "the first Escape cancels naming"
            );
            assert!(
                present(cx, win, "global-env-editor"),
                "and keeps the dialog"
            );
        }
        if steps >= 2 {
            keys(cx, win, &["g", "1", "enter"]);
            assert_eq!(names(cx, &s.ws), ["g1"]);
        }
        if steps >= 3 {
            platform_click(cx, win, "global-env-more");
            settle_frames(cx, win);
            platform_click(cx, win, "global-env-menu-delete");
            settle_frames(cx, win);
            platform_click(cx, win, "confirm-delete");
            settle_frames(cx, win);
            assert!(names(cx, &s.ws).is_empty(), "g1 is deleted");
            assert!(present(cx, win, "global-env-empty-create"));
        }
        keys(cx, win, &["escape"]);
        assert!(
            !present(cx, win, "global-env-editor"),
            "Escape closes the dialog after {steps} steps"
        );
        cx.update_window(win, |_, w, _| w.remove_window()).unwrap();
        cx.run_until_parked();
    }
}

// Lets the dialogs' open and close animations finish, then draws.
fn settle_frames(cx: &mut TestAppContext, win: gpui_kit::AnyWindowHandle) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    next_frame(cx, win);
    next_frame(cx, win);
}

#[gpui_kit::test]
fn discard_changes_restores_the_saved_global_environment(cx: &mut TestAppContext) {
    support::init(cx);
    let body = "name: g\nvariables:\n  - name: host\n    value: a\n";
    let (_c, g, _s, ws) = start(cx, &[("g.yml", body)]);
    let (win, editor) = open_editor(cx, &ws, "g");
    let disabled = |cx: &mut TestAppContext| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find("global-env-discard").disabled() == Some(true)
        })
        .unwrap()
    };
    assert!(disabled(cx), "nothing to discard");
    let mut rows = editor.read_with(cx, |e, cx| e.table().read(cx).rows(cx));
    rows[0].value = "b".into();
    cx.update_window(win, |_, w, cx| {
        let table = editor.read(cx).table().clone();
        table.update(cx, |t, cx| t.load(rows, w, cx));
    })
    .unwrap();
    cx.run_until_parked();
    assert!(editor.read_with(cx, |e, cx| e.has_edits(cx)));
    assert!(!disabled(cx));
    cx.update_window(win, |_, w, cx| {
        assert_eq!(
            w.find("global-env-discard").label(),
            Some("Discard changes")
        );
        w.click("global-env-discard", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(confirm_open(cx), "discarding asks first");
    answer_confirm(cx, "confirm-discard");
    assert!(!editor.read_with(cx, |e, cx| e.has_edits(cx)));
    let rows = editor.read_with(cx, |e, cx| e.table().read(cx).rows(cx));
    assert_eq!(rows[0].value, "a");
    assert!(disabled(cx));
    assert_eq!(
        std::fs::read_to_string(g.path().join("g.yml")).unwrap(),
        body
    );
}

const ONE_VAR: &str = "name: g\nvariables:\n  - name: host\n    value: a\n";

// Duplicate copies the file as saved, so it is off while edits are unsaved and its tip says
// why, as in the collection editor.
#[gpui_kit::test]
fn duplicate_is_off_with_its_reason_while_edits_are_unsaved(cx: &mut TestAppContext) {
    use apinata_app::env_editor::RENAME_LOCKED_REASON;
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", ONE_VAR)]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    replace_input(cx, win, None, ("env-value", 0usize), "b");
    cx.update_window(win, |_, w, cx| {
        global_menu_in(
            w,
            cx,
            apinata_app::global_env_editor::GLOBAL_ENV_MENU_DUPLICATE,
        );
        w.render_frame(cx);
        let duplicate = w.find("env-duplicate-locked");
        assert_eq!(duplicate.label(), Some(RENAME_LOCKED_REASON));
    })
    .unwrap();
    frame(cx, win);
    assert!(!present(cx, win, "confirm-save"), "no prompt");
    assert_eq!(names(cx, &ws), ["g"]);
}

// The header is the collection editor's: the name, the "…" menu, Discard changes and Save on
// one line, with Rename, Duplicate, Export all and Delete in the menu.
#[gpui_kit::test]
fn the_header_is_the_name_then_the_menu_and_save_on_one_line(cx: &mut TestAppContext) {
    use apinata_app::env_editor::MORE_ACTIONS;
    use apinata_app::global_env_editor::{
        GLOBAL_ENV_MENU_DELETE, GLOBAL_ENV_MENU_DUPLICATE, GLOBAL_ENV_MENU_EXPORT_ALL,
        GLOBAL_ENV_MENU_RENAME,
    };
    support::init(cx);
    let (_c, g, _s, ws) = start(cx, &[("g.yml", ONE_VAR), ("h.yml", "name: h\n")]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let title = w.find("global-env-title");
        assert_eq!(title.label(), Some("g"));
        assert_eq!(w.find("global-env-more").label(), Some(MORE_ACTIONS));
        let row: Vec<_> = [
            "global-env-title",
            "global-env-more",
            "global-env-discard",
            "global-env-save",
        ]
        .into_iter()
        .map(|id| w.find(id).bounds())
        .collect();
        for pair in row.windows(2) {
            assert!(pair[0].right() <= pair[1].left(), "{pair:?} in order");
            assert!(
                (pair[0].center().y - pair[1].center().y).abs() < gpui_kit::px(1.),
                "{pair:?} on one line"
            );
        }
        for gone in [
            "global-env-rename",
            "global-env-duplicate",
            "global-env-export",
            "global-env-delete",
        ] {
            assert!(w.try_find(gone).is_none(), "{gone} moved into the menu");
        }
        w.click("global-env-more", cx);
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        let menu = w.within("popup-menu");
        assert_eq!(menu.find(GLOBAL_ENV_MENU_RENAME).label(), Some("Rename"));
        assert_eq!(
            menu.find(GLOBAL_ENV_MENU_DUPLICATE).label(),
            Some("Duplicate")
        );
        assert_eq!(
            menu.find(GLOBAL_ENV_MENU_EXPORT_ALL).label(),
            Some("Export all to Postman…")
        );
        assert_eq!(menu.find("global-env-menu-delete").label(), Some("Delete"));
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        w.within("popup-menu").click(GLOBAL_ENV_MENU_DELETE, cx)
    })
    .unwrap();
    cx.run_until_parked();
    answer_confirm(cx, "confirm-delete");
    assert_eq!(names(cx, &ws), ["h"]);
    assert!(!g.path().join("g.yml").exists());
}

// Import… in the "…" menu asks for files and adds each as a new global environment, a
// Postman globals file named Globals when it carries no name.
#[gpui_kit::test]
fn import_in_the_menu_adds_a_globals_file_to_the_list(cx: &mut TestAppContext) {
    use apinata_app::global_env_editor::GLOBAL_ENV_MENU_IMPORT;
    support::init(cx);
    let (_c, g, _s, ws) = start(cx, &[("g.yml", ONE_VAR)]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("global-env-more", cx);
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        let mut menu = w.within("popup-menu");
        assert_eq!(menu.find(GLOBAL_ENV_MENU_IMPORT).label(), Some("Import…"));
        menu.click(GLOBAL_ENV_MENU_IMPORT, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths(), "the import asks for files");
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../apinata-core/tests/fixtures/postman/environments/postman-globals.json");
    cx.simulate_path_prompt_response(move |o| {
        assert!(o.files && o.multiple && !o.directories);
        Some(vec![file])
    });
    cx.run_until_parked();
    assert_eq!(names(cx, &ws), ["g", "Globals"]);
    let text = std::fs::read_to_string(g.path().join("Globals.yml")).unwrap();
    assert!(!text.contains("globals-s3cret"), "{text}");
}

fn globals_fixture() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../apinata-core/tests/fixtures/postman/environments/postman-globals.json")
}

// Clicks the empty pane's Import… and answers the file prompt with `files`.
fn import_from_empty_pane(
    cx: &mut TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    files: Vec<std::path::PathBuf>,
) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("global-env-empty-import").label(), Some("Import…"));
        w.click("global-env-empty-import", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths(), "the import asks for files");
    cx.simulate_path_prompt_response(move |_| Some(files));
    cx.run_until_parked();
}

// Opens the "…" menu, chooses Import… and answers the file prompt with `files`.
fn import_from_menu(
    cx: &mut TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    files: Vec<std::path::PathBuf>,
) {
    use apinata_app::global_env_editor::GLOBAL_ENV_MENU_IMPORT;
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("global-env-more", cx);
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("popup-menu").click(GLOBAL_ENV_MENU_IMPORT, cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths(), "the import asks for files");
    cx.simulate_path_prompt_response(move |_| Some(files));
    cx.run_until_parked();
}

// The first import is the one with nothing listed yet, so the empty pane offers it, and the
// new environment is selected once it lands.
#[gpui_kit::test]
fn import_works_with_no_global_environment_and_selects_the_new_one(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[]);
    let (win, editor) = open_editor_unselected(cx, &ws);
    import_from_empty_pane(cx, win, vec![globals_fixture()]);
    assert_eq!(names(cx, &ws), ["Globals"]);
    assert_eq!(
        editor
            .read_with(cx, |e, _| e.selected().map(str::to_owned))
            .as_deref(),
        Some("Globals")
    );
    let shown = editor
        .read_with(cx, |e, _| e.last_import().map(str::to_owned))
        .unwrap();
    assert!(shown.starts_with("Imported Globals ("), "{shown}");
    let (store, globals) =
        ws.read_with(cx, |w, _| (w.store().clone(), w.globals().expect("loaded")));
    assert_eq!(
        store.get(&globals.secret_key("Globals", "token")).unwrap(),
        Some("globals-s3cret".to_owned())
    );
}

// A file whose write fails stops the import, and the toast counts only what was written.
#[gpui_kit::test]
fn a_failed_import_write_leaves_its_variables_out_of_the_count(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[]);
    let src = tempfile::tempdir().unwrap();
    let reserved = src.path().join("reserved.postman_globals.json");
    std::fs::write(
        &reserved,
        r#"{"name":"CON","values":[{"key":"a","value":"1"},{"key":"s","value":"x","type":"secret"}],"_postman_variable_scope":"globals"}"#,
    )
    .unwrap();
    let (win, editor) = open_editor_unselected(cx, &ws);
    import_from_empty_pane(cx, win, vec![globals_fixture(), reserved]);
    assert_eq!(names(cx, &ws), ["Globals"]);
    let shown = editor
        .read_with(cx, |e, _| e.last_import().map(str::to_owned))
        .unwrap();
    assert_eq!(
        shown,
        "Imported Globals (3 variables, 1 secret kept out of the file)"
    );
}

// A taken name and a secret without a value are both named in what the import shows, and the
// new environment is selected.
#[gpui_kit::test]
fn an_import_shows_the_renamed_and_needs_input_notes(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("Globals.yml", "name: Globals\n")]);
    let src = tempfile::tempdir().unwrap();
    let blank = src.path().join("blank.postman_globals.json");
    std::fs::write(
        &blank,
        r#"{"name":"Blank","values":[{"key":"s","value":"","type":"secret"}],"_postman_variable_scope":"globals"}"#,
    )
    .unwrap();
    let (win, editor) = open_editor(cx, &ws, "Globals");
    import_from_menu(cx, win, vec![globals_fixture(), blank]);
    let listed = names(cx, &ws);
    assert_eq!(listed.len(), 3, "{listed:?}");
    let shown = editor
        .read_with(cx, |e, _| e.last_import().map(str::to_owned))
        .unwrap();
    assert!(shown.contains("already exists"), "{shown}");
    assert!(shown.contains("has no value"), "{shown}");
}

// With no secret, and so no eye, the Value input runs to the lock and Remove follows it
// with no empty slot between them.
#[gpui_kit::test]
fn the_value_input_fills_its_column(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", ONE_VAR)]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let gap = |a: gpui_kit::Bounds<gpui_kit::Pixels>, b: gpui_kit::Bounds<gpui_kit::Pixels>| {
            b.left() - a.right()
        };
        let (head, value, lock, delete) = (
            w.find("env-head-value").bounds(),
            w.find(("env-value", 0usize)).bounds(),
            w.find(("env-secret", 0usize)).bounds(),
            w.find(("env-delete", 0usize)).bounds(),
        );
        assert!(w.try_find(("env-action-slot", 0usize)).is_none());
        assert!(
            gap(value, lock) <= gpui_kit::px(12.),
            "{value:?} to {lock:?}"
        );
        assert!(
            gap(lock, delete) <= gpui_kit::px(16.),
            "{lock:?} to {delete:?}"
        );
        assert!(head.right() <= lock.right(), "{head:?} ends at the lock");
    })
    .unwrap();
}

// With no environments the pane's button is the one New.
#[gpui_kit::test]
fn the_empty_dialog_has_a_single_new_button(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[]);
    let (win, _editor) = open_editor_unselected(cx, &ws);
    frame(cx, win);
    assert!(present(cx, win, "global-env-empty-create"));
    assert!(!present(cx, win, "global-env-create"), "no second New");
}

// A coloured global environment shows its bar in the list, as the collection editor's does.
#[gpui_kit::test]
fn a_coloured_global_shows_its_bar_in_the_list(cx: &mut TestAppContext) {
    support::init(cx);
    let red = "name: g\ncolor: \"#CE4F3B\"\n";
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", red), ("h.yml", "name: h\n")]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let row = w.within(("global-env-item", 0usize));
        assert!(row.try_find("env-item-color").is_some(), "g has a bar");
    })
    .unwrap();
}

// The Color row's swatches set the global's colour, and it is saved to its file.
#[gpui_kit::test]
fn the_colour_picker_sets_and_saves_a_global_colour(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, g, _s, ws) = start(cx, &[("g.yml", "name: g\n")]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("global-env-color-row").is_some(), "a Color row");
        w.click(("env-swatch", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let color = |cx: &mut TestAppContext| {
        ws.read_with(cx, |w, _| {
            w.globals()
                .and_then(|g| g.environment("g").and_then(|e| e.color()))
        })
    };
    assert_eq!(color(cx).as_deref(), Some("#CE4F3B"));
    let file = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(file.contains("#CE4F3B"), "saved: {file}");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let swatch = w.within(("env-swatch", 0usize));
        assert!(
            swatch.try_find("env-swatch-ring").is_some(),
            "Red is ringed"
        );
        w.click("env-swatch-none", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(color(cx), None);
}

// The globals dialog and the collection tab share one form, so the Color row's swatches sit at
// the same offset from their label in both, though the dialog's pane is the narrower.
#[gpui_kit::test]
fn the_colour_row_lays_out_alike_in_the_dialog_and_the_tab(cx: &mut TestAppContext) {
    fn swatch_offset(w: &mut gpui_kit::Window, row: &'static str) -> (Pixels, Pixels) {
        let label = w.within(row).find("form-label").bounds();
        let swatches = w.within(row).find("env-swatches").bounds();
        (swatches.left() - label.left(), swatches.top() - label.top())
    }
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", "name: g\n")]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    let global = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            swatch_offset(w, "global-env-color-row")
        })
        .unwrap();
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", "name: dev\n"),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = env_editor(cx, &ws, &root);
    frame(cx, win);
    let tab = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            swatch_offset(w, "env-color-row")
        })
        .unwrap();
    assert_eq!(global, tab, "swatch offset from the label: dialog vs tab");
}

// While the first global is being named, the empty state's message and button give way to a
// line saying what a global environment is for, which stays where it was.
#[gpui_kit::test]
fn naming_the_first_global_replaces_the_empty_state(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[]);
    let (win, _editor) = open_editor_unselected(cx, &ws);
    frame(cx, win);
    let about_x = |cx: &mut TestAppContext| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find("global-env-about").bounds().center().x
        })
        .unwrap()
    };
    let before = about_x(cx);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("global-env-empty-create", cx);
    })
    .unwrap();
    frame(cx, win);
    assert!(present(cx, win, "global-env-name-input"));
    assert!(!present(cx, win, "global-env-empty-label"));
    assert!(!present(cx, win, "global-env-empty-create"));
    assert!(present(cx, win, "global-env-about"));
    let after = about_x(cx);
    assert!(
        (f32::from(after) - f32::from(before)).abs() < 1.,
        "the line moved sideways while naming: {before:?} to {after:?}"
    );
    cx.simulate_keystrokes(win, "escape");
    frame(cx, win);
    assert!(
        present(cx, win, "global-env-empty-label"),
        "Cancel brings it back"
    );
}

// The list bar keeps the collection list's gap before the name.
#[gpui_kit::test]
fn the_global_list_bar_has_a_gap_before_the_name(cx: &mut TestAppContext) {
    support::init(cx);
    let red = "name: g\ncolor: \"#CE4F3B\"\n";
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", red)]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let gap_want = apinata_app::style::resolve(apinata_app::style::SPACE_1, w);
        let row = w.within(("global-env-item", 0usize));
        let dot = row.find("env-item-color").bounds();
        let name = w.find(("global-env-item-name", 0usize)).bounds();
        assert_eq!(name.left() - dot.right(), gap_want, "{dot:?} {name:?}");
    })
    .unwrap();
}

// The title bar's globals picker draws a coloured global's dot, as the environment picker does.
#[gpui_kit::test]
fn the_globals_picker_row_shows_the_dot(cx: &mut TestAppContext) {
    support::init(cx);
    let red = "name: g\ncolor: \"#CE4F3B\"\n";
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", red), ("h.yml", "name: h\n")]);
    let shared = ws.clone();
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| EnvPicker::new(shared, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("env-select", cx);
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let mut dotted = |item: &str| {
            w.within(option_id(item))
                .try_find("global-env-row-dot")
                .is_some()
        };
        assert!(dotted("g"), "g is coloured");
        assert!(!dotted("h"), "h has no colour");
        let mut left = |item: &str| {
            w.within(option_id(item))
                .find("global-env-row-name")
                .bounds()
                .left()
        };
        let g = left("g");
        assert_eq!(left("h"), g, "names line up");
    })
    .unwrap();
}

// A colour pick saves only the colour: typed values stay unsaved in the editor, and Discard
// takes them back without losing the colour.
#[gpui_kit::test]
fn a_colour_pick_keeps_unsaved_typing_out_of_the_file(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, g, _s, ws) = start(cx, &[("g.yml", HOST_A)]);
    let (win, editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    let table = editor.read_with(cx, |e, _| e.table().clone());
    let input = table.read_with(cx, |t, _| t.value_input(0).unwrap().clone());
    cx.update_window(win, |_, w, cx| {
        input.update(cx, |s, cx| s.set_value("typed", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click(("env-swatch", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let file = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(file.contains("#CE4F3B"), "the colour is saved: {file}");
    assert!(
        file.contains("value: a") && !file.contains("typed"),
        "{file}"
    );
    assert_eq!(first_value(cx, &editor), "typed");
    assert!(editor.read_with(cx, |e, cx| e.has_edits(cx)), "still dirty");
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("global-env-discard", cx)
    })
    .unwrap();
    cx.run_until_parked();
    answer_confirm(cx, "confirm-discard");
    assert_eq!(first_value(cx, &editor), "a");
    assert!(!editor.read_with(cx, |e, cx| e.has_edits(cx)));
    let file = std::fs::read_to_string(g.path().join("g.yml")).unwrap();
    assert!(file.contains("#CE4F3B"), "Discard keeps the colour: {file}");
}

// Active is a form row like Color: its label in the label column, the box in the control column.
#[gpui_kit::test]
fn the_active_row_lines_up_with_the_colour_row(cx: &mut TestAppContext) {
    support::init(cx);
    let (_c, _g, _s, ws) = start(cx, &[("g.yml", "name: g\n")]);
    let (win, _editor) = open_editor(cx, &ws, "g");
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let color_label = w.within("global-env-color-row").find("form-label").bounds();
        let swatches = w
            .within("global-env-color-row")
            .find("env-swatches")
            .bounds();
        let active_label = w
            .within("global-env-active-row")
            .find("form-label")
            .bounds();
        let active_box = w.find("global-env-active").bounds();
        assert_eq!(active_label.left(), color_label.left(), "labels");
        assert_eq!(active_box.left(), swatches.left(), "controls");
        assert_eq!(w.find("global-env-active").label(), Some("Active"));
    })
    .unwrap();
}
