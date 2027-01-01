//! A tab, a sidebar row and the Save button show every kind of unsaved work.

use crate::env_editor::save_filled;
use crate::env_secret_retry::files_with;
use crate::support;
use crate::unsaved_state::{a, apply, hold_back, replace_secret, typed_secret};

use std::fs;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::keymap::DiscardChanges;
use apinata_app::sidebar::marker_id;
use apinata_app::tabs::TabKind;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, ElementId, Focusable as _, TestAppContext};
use support::*;

const LABEL: &str = "Unsaved changes";

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Option<String> {
    let id = id.into();
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .expect("the window is open")
}

// `a.yml` in a tab behind `b.yml`, with the pointer away from both.
fn behind(cx: &mut TestAppContext) -> Area {
    let area = open_area(cx);
    open_tab(cx, &area.ws, &area.root, "a.yml");
    open_tab(cx, &area.ws, &area.root, "b.yml");
    cx.run_until_parked();
    cx.update_window(area.win, |_, w, cx| w.hover("url", cx))
        .expect("hovers");
    assert!(!present(cx, area.win, ("dirty", 0usize)));
    area
}

#[gpui_kit::test]
fn a_tab_with_held_back_edits_shows_the_dot(cx: &mut TestAppContext) {
    let area = behind(cx);
    hold_back(cx, &area.ws, &area.root, "a.yml");
    assert_eq!(
        label(cx, area.win, ("dirty", 0usize)).as_deref(),
        Some(LABEL)
    );
    apply(cx, &area.ws, &area.root, Command::DiscardStale(a()));
    assert!(!present(cx, area.win, ("dirty", 0usize)));
}

#[gpui_kit::test]
fn a_tab_with_a_replaced_secret_shows_the_dot_until_it_is_saved(cx: &mut TestAppContext) {
    let area = behind(cx);
    replace_secret(cx, &area.ws, &area.root, &a());
    assert!(present(cx, area.win, ("dirty", 0usize)));
    apply(cx, &area.ws, &area.root, Command::Save(a()));
    assert!(!present(cx, area.win, ("dirty", 0usize)));
}

#[gpui_kit::test]
fn the_collection_settings_tab_shows_the_dot_for_a_replaced_secret(cx: &mut TestAppContext) {
    let area = open_area(cx);
    area.ws
        .update(cx, |w, cx| {
            w.open_settings(&area.root, TabKind::Collection, cx)
        })
        .expect("opens");
    open_tab(cx, &area.ws, &area.root, "b.yml");
    cx.run_until_parked();
    cx.update_window(area.win, |_, w, cx| w.hover("url", cx))
        .expect("hovers");
    assert!(!present(cx, area.win, ("dirty", 0usize)));
    replace_secret(cx, &area.ws, &area.root, &Target::Collection);
    assert!(present(cx, area.win, ("dirty", 0usize)));
}

#[gpui_kit::test]
fn a_request_with_a_replaced_secret_offers_save(cx: &mut TestAppContext) {
    let area = open_area(cx);
    open_tab(cx, &area.ws, &area.root, "a.yml");
    cx.run_until_parked();
    let shown = |cx: &mut TestAppContext| {
        frame(cx, area.win);
        cx.update_window(area.win, |_, w, _| {
            w.try_find("save-request").is_some_and(|e| e.visible())
        })
        .expect("the window is open")
    };
    assert!(!shown(cx));
    replace_secret(cx, &area.ws, &area.root, &a());
    assert!(shown(cx));
    apply(cx, &area.ws, &area.root, Command::Save(a()));
    assert!(!shown(cx));
}

#[gpui_kit::test]
fn discard_changes_drops_a_replaced_secret_and_held_back_edits(cx: &mut TestAppContext) {
    for secret in [true, false] {
        let col = two_requests();
        let s = started(cx, &col);
        open_tab(cx, &s.ws, &s.root, "a.yml");
        frame(cx, s.win);
        match secret {
            true => replace_secret(cx, &s.ws, &s.root, &a()),
            false => hold_back(cx, &s.ws, &s.root, "a.yml"),
        }
        let shell = s.shell.clone();
        cx.update_window(s.win, |_, w, cx| {
            shell.read(cx).focus_handle(cx).focus(w, cx);
            w.dispatch_action(Box::new(DiscardChanges), cx);
        })
        .expect("dispatches");
        cx.run_until_parked();
        assert!(confirm_open(cx), "secret: {secret}");
        answer_confirm(cx, "confirm-discard");
        cx.run_until_parked();
        let snap = ws_snap(cx, &s.ws, &s.root);
        assert!(snap.secrets_unsaved.is_empty() && snap.stale.is_empty());
        cx.update_window(s.win, |_, w, _| w.remove_window())
            .expect("closes");
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn sidebar_rows_show_held_back_edits_and_replaced_secrets(cx: &mut TestAppContext) {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_owned()),
            ("a.yml", request("a", "http://x/0")),
            ("b.yml", request("b", "http://x/0")),
            ("f/folder.yml", folder("F")),
            ("f/z.yml", request("Z", "http://x/0")),
        ],
    );
    let dot = |rel: &str| marker_id("dirty", &row(rel));
    let rolled = marker_id("rollup", &row("f"));
    assert!(!shown(cx, h.win, dot("a.yml")) && !shown(cx, h.win, rolled.clone()));
    hold_back(cx, &h.ws, &h.root, "a.yml");
    replace_secret(cx, &h.ws, &h.root, &Target::Request(ip("f/z.yml")));
    assert_eq!(label(cx, h.win, dot("a.yml")).as_deref(), Some(LABEL));
    assert!(
        shown(cx, h.win, rolled.clone()),
        "the closed folder tells of z.yml"
    );
    assert!(!shown(cx, h.win, dot("b.yml")));
    apply(cx, &h.ws, &h.root, Command::DiscardStale(a()));
    let z = Target::Request(ip("f/z.yml"));
    apply(cx, &h.ws, &h.root, Command::Save(z));
    assert!(!shown(cx, h.win, dot("a.yml")), "discarded");
    assert!(!shown(cx, h.win, rolled), "stored");
}

#[gpui_kit::test]
fn a_draft_row_shows_an_edit_and_a_secret_alike(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let (draft, key) = new_draft_at(cx, &s, apinata_core::ItemPath::root());
    let dot = marker_id("dirty", &row(&draft));
    assert!(!shown(cx, s.win, dot.clone()));
    let target = Target::Request(ip(&draft));
    apply(cx, &s.ws, &s.root, typed_secret(target, "typed-s3cret"));
    assert!(shown(cx, s.win, dot));
    wait_save(cx);
    assert!(draft_path(&s, &key).is_file(), "the draft is kept");
    for dir in [col.path(), s.files.path()] {
        assert!(files_with(dir, "typed-s3cret").is_empty());
    }
    assert!(!files_with(s.files.path(), "svc").is_empty(), "it is read");
}

#[gpui_kit::test]
fn a_folder_tab_shows_the_dot_for_held_back_edits(cx: &mut TestAppContext) {
    let area = open_area_of(
        cx,
        write_tree(&[
            ("opencollection.yml", ROOT),
            ("b.yml", &request("b", "http://x/0")),
            ("f/folder.yml", &folder("F")),
        ]),
    );
    area.ws
        .update(cx, |w, cx| {
            w.open_settings(&area.root, TabKind::Folder(ip("f")), cx)
        })
        .expect("opens");
    open_tab(cx, &area.ws, &area.root, "b.yml");
    cx.run_until_parked();
    cx.update_window(area.win, |_, w, cx| w.hover("url", cx))
        .expect("hovers");
    let file = area.root.join("f/folder.yml");
    fs::write(&file, format!("{}docs: outside\n", folder("F"))).expect("writes");
    area.ws.update(cx, |w, cx| {
        w.send(&area.root, Command::Reload(vec![file]), cx);
        let (target, edit) = (Target::Folder(ip("f")), Edit::Docs("mine".into()));
        w.send(&area.root, Command::Edit { target, edit }, cx);
    });
    cx.run_until_parked();
    assert!(present(cx, area.win, ("dirty", 0usize)));
}

// Presses `button`, whose question is answered with Discard changes.
fn discard_with(cx: &mut TestAppContext, win: AnyWindowHandle, button: &'static str) {
    cx.update_window(win, |_, w, cx| w.click(button, cx))
        .expect("clicks");
    cx.run_until_parked();
    assert!(confirm_open(cx), "{button} asks first");
    answer_confirm(cx, "confirm-discard");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_collection_settings_offer_save_and_discard_for_a_replaced_secret(cx: &mut TestAppContext) {
    let area = open_area(cx);
    area.ws
        .update(cx, |w, cx| {
            w.open_settings(&area.root, TabKind::Collection, cx)
        })
        .expect("opens");
    cx.run_until_parked();
    assert!(!present(cx, area.win, "config-save-button"));
    replace_secret(cx, &area.ws, &area.root, &Target::Collection);
    assert!(present(cx, area.win, "config-save-button"));
    discard_with(cx, area.win, "config-discard-button");
    assert!(ws_snap(cx, &area.ws, &area.root).secrets_unsaved.is_empty());
    assert!(!present(cx, area.win, "config-save-button"));
}

#[gpui_kit::test]
fn an_environment_with_held_back_edits_offers_save_and_discard(cx: &mut TestAppContext) {
    const DEV: &str = "name: dev\n";
    let area = open_area_of(
        cx,
        write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", DEV)]),
    );
    area.ws
        .update(cx, |w, cx| {
            w.open_settings(&area.root, TabKind::Environments, cx)
        })
        .expect("opens");
    cx.run_until_parked();
    // Save is always pressable, so its fill says whether it has something to save.
    let offered = |cx: &mut TestAppContext| {
        frame(cx, area.win);
        let primary = cx.update(|cx| cx.theme().primary);
        let discard = cx
            .update_window(area.win, |_, w, _| w.find("env-discard").disabled())
            .expect("the window is open");
        (save_filled(cx, area.win, primary), discard != Some(true))
    };
    assert_eq!(offered(cx), (false, false));
    let target = Target::Environment("dev".into());
    let file = area.root.join("environments/dev.yml");
    fs::write(&file, format!("{DEV}color: \"#00ff00\"\n")).expect("writes");
    area.ws.update(cx, |w, cx| {
        w.send(&area.root, Command::Reload(vec![file]), cx);
        let edit = Edit::Color(Some("#ff0000".into()));
        let target = target.clone();
        w.send(&area.root, Command::Edit { target, edit }, cx);
    });
    cx.run_until_parked();
    let held = |cx: &mut TestAppContext| {
        let snap = ws_snap(cx, &area.ws, &area.root);
        snap.stale.contains_key(&target)
    };
    assert!(held(cx), "held back");
    assert_eq!(offered(cx), (true, true));
    discard_with(cx, area.win, "env-discard");
    assert!(!held(cx));
    assert_eq!(offered(cx), (false, false));
}

#[gpui_kit::test]
fn unsaved_settings_mark_the_row_of_their_collection_or_folder(cx: &mut TestAppContext) {
    for (target, id) in [
        (Target::Collection, row("")),
        (Target::Folder(ip("f")), row("f")),
    ] {
        let h = open_sidebar_with(
            cx,
            vec![
                ("opencollection.yml", ROOT.to_owned()),
                ("f/folder.yml", folder("F")),
                ("f/z.yml", request("Z", "http://x/0")),
            ],
        );
        let (dot, rolled) = (marker_id("dirty", &id), marker_id("rollup", &id));
        assert!(!shown(cx, h.win, dot.clone()), "{id}: saved");
        let edit = Command::Edit {
            target: target.clone(),
            edit: Edit::Docs("new".into()),
        };
        apply(cx, &h.ws, &h.root, edit);
        assert_eq!(
            label(cx, h.win, dot.clone()).as_deref(),
            Some(LABEL),
            "{id}"
        );
        assert!(!shown(cx, h.win, rolled), "{id}: nothing inside is unsaved");
        apply(cx, &h.ws, &h.root, Command::Save(target));
        assert!(!shown(cx, h.win, dot), "{id}: saved again");
    }
}

#[gpui_kit::test]
fn the_buttons_of_a_marked_collection_leave_its_dot_free(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, vec![("opencollection.yml", ROOT.to_owned())]);
    let edit = Command::Edit {
        target: Target::Collection,
        edit: Edit::Docs("new".into()),
    };
    apply(cx, &h.ws, &h.root, edit);
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| {
        w.hover(row(""), cx);
        w.render_frame(cx);
        let dot = w.find(marker_id("dirty", &row(""))).bounds();
        let button = w.find(("new-request", 0usize)).bounds();
        assert!(!dot.intersects(&button), "{dot:?} {button:?}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_two_dots_of_a_closed_collection_stay_apart(cx: &mut TestAppContext) {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_owned()),
            ("a.yml", request("a", "http://x/0")),
        ],
    );
    for target in [Target::Collection, a()] {
        let edit = Command::Edit {
            target,
            edit: Edit::Docs("new".into()),
        };
        apply(cx, &h.ws, &h.root, edit);
    }
    cx.update_window(h.win, |_, w, cx| w.click(row(""), cx))
        .unwrap();
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, _| {
        let inside = w.find(marker_id("rollup", &row(""))).bounds();
        let own = w.find(marker_id("dirty", &row(""))).bounds();
        assert!(inside.right() < own.left(), "{inside:?} {own:?}");
    })
    .unwrap();
}
