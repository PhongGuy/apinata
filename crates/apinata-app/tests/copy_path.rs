//! "Copy path" and "Copy relative path" on sidebar rows: which rows offer them, the text they
//! put on the clipboard and the toast that confirms it.

use crate::support;

use std::path::{MAIN_SEPARATOR_STR, PathBuf};

use apinata_app::commands::registry;
use apinata_app::sidebar::menu::{MenuEntry, menu_entries};
use apinata_app::sidebar::model::NodeKind;
use apinata_app::sidebar::{CopyPath, CopyRelativePath};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, TestAppContext};
use support::*;

#[test]
fn folders_and_requests_offer_both_and_the_root_only_copy_path() {
    let (abs, rel) = (MenuEntry::CopyPath, MenuEntry::CopyRelativePath);
    for kind in [NodeKind::Folder, NodeKind::Request] {
        let e = menu_entries(kind);
        assert!(e.contains(&abs) && e.contains(&rel), "{kind:?}");
    }
    let root = menu_entries(NodeKind::Collection);
    assert!(root.contains(&abs));
    assert!(!root.contains(&rel));
    for kind in [NodeKind::Example, NodeKind::Draft, NodeKind::Invalid] {
        let e = menu_entries(kind);
        assert!(!e.contains(&abs) && !e.contains(&rel), "{kind:?}");
    }
    assert_eq!(abs.label(), "Copy path");
    assert_eq!(rel.label(), "Copy relative path");
    assert_eq!(abs.group(), MenuEntry::ShowInFileManager.group());
    assert_eq!(rel.group(), MenuEntry::ShowInFileManager.group());
}

#[test]
fn the_palette_registry_has_both_commands_unbound() {
    for (id, label) in [
        ("request.copy_path", "Copy path"),
        ("request.copy_relative_path", "Copy relative path"),
    ] {
        let c = registry().into_iter().find(|c| c.id == id).expect(id);
        assert_eq!(c.label, label);
        assert!(c.default_chords.is_empty(), "{id} has no default shortcut");
    }
}

// The sidebar with every folder open, so nested rows can be clicked.
fn expanded(cx: &mut TestAppContext) -> SidebarHarness {
    let h = open_sidebar(cx);
    cx.update_window(h.win, |_, w, cx| w.click("sidebar-expand-all", cx))
        .unwrap();
    frame(cx, h.win);
    h
}

fn clipboard(cx: &mut TestAppContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|c| c.text())
}

fn toasts(cx: &mut TestAppContext, h: &SidebarHarness) -> usize {
    cx.update_window(h.win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

// Picks `e` from `path`'s context menu and returns what landed on the clipboard.
fn choose(cx: &mut TestAppContext, h: &SidebarHarness, path: &str, e: MenuEntry) -> String {
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new()));
    cx.update_window(h.win, |_, w, cx| w.right_click(row(path), cx))
        .unwrap();
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| {
        let ix = menu_index(w, e.label());
        w.within("popup-menu").click(ix, cx)
    })
    .unwrap();
    cx.run_until_parked();
    clipboard(cx).unwrap_or_default()
}

fn native(parts: &[&str]) -> String {
    parts.join(MAIN_SEPARATOR_STR)
}

fn abs(h: &SidebarHarness, parts: &[&str]) -> String {
    let mut p = h.root.clone();
    p.extend(parts);
    p.display().to_string()
}

#[gpui_kit::test]
fn copy_path_copies_the_absolute_path_of_each_row(cx: &mut TestAppContext) {
    let h = expanded(cx);
    let e = MenuEntry::CopyPath;
    let before = toasts(cx, &h);
    assert_eq!(choose(cx, &h, "", e), h.root.display().to_string());
    assert_eq!(choose(cx, &h, "users", e), abs(&h, &["users"]));
    assert_eq!(
        choose(cx, &h, "users/list.yml", e),
        abs(&h, &["users", "list.yml"])
    );
    assert_eq!(choose(cx, &h, "health.yml", e), abs(&h, &["health.yml"]));
    assert_eq!(toasts(cx, &h), before + 4);
}

#[gpui_kit::test]
fn copy_relative_path_copies_from_the_collection_root(cx: &mut TestAppContext) {
    let h = expanded(cx);
    let e = MenuEntry::CopyRelativePath;
    let before = toasts(cx, &h);
    assert_eq!(choose(cx, &h, "users", e), "users");
    assert_eq!(
        choose(cx, &h, "users/list.yml", e),
        native(&["users", "list.yml"])
    );
    assert_eq!(choose(cx, &h, "health.yml", e), "health.yml");
    assert_eq!(toasts(cx, &h), before + 3);
}

#[gpui_kit::test]
fn the_palette_actions_copy_the_selected_row(cx: &mut TestAppContext) {
    let h = expanded(cx);
    cx.update_window(h.win, |_, w, cx| w.click(row("users/list.yml"), cx))
        .unwrap();
    cx.run_until_parked();
    let run = |cx: &mut TestAppContext, relative: bool| {
        cx.update_window(h.win, |_, w, cx| {
            h.view.update(cx, |s, cx| {
                if relative {
                    s.copy_relative_path(&CopyRelativePath, w, cx)
                } else {
                    s.copy_path(&CopyPath, w, cx)
                }
            })
        })
        .unwrap();
        clipboard(cx).unwrap_or_default()
    };
    assert_eq!(run(cx, false), abs(&h, &["users", "list.yml"]));
    assert_eq!(run(cx, true), native(&["users", "list.yml"]));
    // The root has no relative path, so the relative command leaves the clipboard alone.
    cx.update_window(h.win, |_, w, cx| w.click(row(""), cx))
        .unwrap();
    cx.run_until_parked();
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("kept".into()));
    assert_eq!(run(cx, true), "kept");
    assert_eq!(run(cx, false), PathBuf::from(&h.root).display().to_string());
}
