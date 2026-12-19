use crate::support;

use apinata_app::broken_view::{RAW_CAP, raw_preview};
use apinata_app::tabs::TabKind;
use apinata_app::workspace::WorkspaceEvent;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use std::time::{Duration, Instant};
use support::*;

const BROKEN: &str = "info: [\n  name: half typed\n";

#[test]
fn the_preview_keeps_short_text_whole() {
    let shown = raw_preview(b"info: [\n", RAW_CAP);
    assert_eq!((shown.text.as_str(), shown.cut), ("info: [\n", false));
}

#[test]
fn the_preview_cuts_at_the_cap_without_splitting_a_character() {
    let mut bytes = vec![b'a'; 9];
    bytes.extend("é tail".as_bytes());
    let shown = raw_preview(&bytes, 10);
    assert_eq!((shown.text.as_str(), shown.cut), ("aaaaaaaaa", true));
}

#[test]
fn the_preview_decodes_invalid_bytes_lossily() {
    let shown = raw_preview(b"a\xffb", RAW_CAP);
    assert_eq!((shown.text.as_str(), shown.cut), ("a\u{fffd}b", false));
}

fn open_broken(cx: &mut TestAppContext, a: &Area, rel: &str) -> Option<apinata_app::tabs::TabId> {
    let id =
        a.ws.update(cx, |w, cx| w.open_broken(&a.root, ip(rel), false, cx));
    frame(cx, a.win);
    id
}

#[gpui_kit::test]
fn a_broken_request_opens_read_only_with_its_error_and_text(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("bad.yml", BROKEN),
        ("ok.yml", &request("ok", "http://x/ok")),
    ]);
    let a = open_area_of(cx, col);
    let tab = open_broken(cx, &a, "bad.yml").expect("a broken tab");
    let kind =
        a.ws.read_with(cx, |w, _| w.tabs().get(tab).unwrap().kind.clone());
    assert_eq!(kind, TabKind::Broken(ip("bad.yml")));
    for id in [
        "broken-view",
        "broken-error",
        "broken-raw",
        "broken-open-external",
        "broken-show-in-file-manager",
        "broken-copy-path",
        "broken-rename",
        "broken-delete",
    ] {
        assert!(present(cx, a.win, id), "{id}");
    }
    assert!(!present(cx, a.win, "broken-cut"));
    let view = a
        .view
        .read_with(cx, |t, _| t.broken_view(tab).cloned())
        .expect("the view");
    assert_eq!(view.read_with(cx, |v, cx| v.raw_text(cx)), BROKEN);
    let label = a.view.read_with(cx, |t, cx| {
        let entry = a.ws.read(cx).tabs().get(tab).unwrap().clone();
        t.tab_label(&entry, cx)
    });
    assert_eq!(label, "bad.yml");
}

#[gpui_kit::test]
fn only_a_failed_file_opens_as_broken(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("ok.yml", &request("ok", "http://x/ok")),
    ]);
    let a = open_area_of(cx, col);
    assert!(open_broken(cx, &a, "missing.yml").is_none());
    // A file that loads again by the time it is opened opens as the request it is.
    let tab = open_broken(cx, &a, "ok.yml").expect("a tab");
    let kind =
        a.ws.read_with(cx, |w, _| w.tabs().get(tab).unwrap().kind.clone());
    assert_eq!(kind, TabKind::Request(ip("ok.yml")));
}

#[gpui_kit::test]
fn a_broken_folder_file_offers_no_rename_or_delete(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("f/folder.yml", BROKEN)]);
    let a = open_area_of(cx, col);
    open_broken(cx, &a, "f/folder.yml").expect("a broken tab");
    for id in [
        "broken-error",
        "broken-copy-path",
        "broken-show-in-file-manager",
    ] {
        assert!(present(cx, a.win, id), "{id}");
    }
    for id in ["broken-rename", "broken-delete"] {
        assert!(!present(cx, a.win, id), "{id}");
    }
}

#[gpui_kit::test]
fn a_large_file_shows_its_start_and_says_it_was_cut(cx: &mut TestAppContext) {
    let line = "  - key: a value long enough to fill a line of text\n";
    let text = format!("info: [\n{}", line.repeat(4 * RAW_CAP / line.len()));
    let col = write_tree(&[("opencollection.yml", ROOT), ("big.yml", &text)]);
    let a = open_area_of(cx, col);
    let started = Instant::now();
    let tab = open_broken(cx, &a, "big.yml").expect("a broken tab");
    frame(cx, a.win);
    let took = started.elapsed();
    assert!(present(cx, a.win, "broken-cut"));
    let view = a
        .view
        .read_with(cx, |t, _| t.broken_view(tab).cloned())
        .expect("the view");
    let shown = view.read_with(cx, |v, cx| v.raw_text(cx));
    assert!(
        shown.len() <= RAW_CAP && shown.len() > RAW_CAP - 4,
        "{}",
        shown.len()
    );
    assert!(text.starts_with(&shown));
    // Laying out the capped text must not stall the window.
    eprintln!("opening and drawing {RAW_CAP} bytes took {took:?}");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

#[gpui_kit::test]
fn delete_and_rename_from_the_tab_go_through_the_sidebar(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("bad.yml", BROKEN)]);
    let a = open_area_of(cx, col);
    let seen = events(cx, &a.ws);
    open_broken(cx, &a, "bad.yml").expect("a broken tab");
    cx.update_window(a.win, |_, w, cx| w.click("broken-delete", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(seen.borrow().iter().any(|e| matches!(
        e,
        WorkspaceEvent::DeleteItem { item, .. } if *item == ip("bad.yml")
    )));
    cx.update_window(a.win, |_, w, cx| {
        w.click("broken-rename", cx);
        w.press("secondary-a", cx);
        w.input("fixed", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(seen.borrow().iter().any(|e| matches!(
        e,
        WorkspaceEvent::RenameItem { item, name, .. } if *item == ip("bad.yml") && name == "fixed"
    )));
}

#[gpui_kit::test]
fn the_sidebar_trashes_a_broken_request_and_its_tab_closes(cx: &mut TestAppContext) {
    let trash = std::sync::Arc::new(fake_trash::FakeTrash::new());
    let mut files = sidebar_files();
    files.push(("bad.yml", BROKEN.to_owned()));
    let h = open_sidebar_trash(cx, files, Some(trash));
    let root = h.root.clone();
    h.ws.update(cx, |w, cx| w.open_broken(&root, ip("bad.yml"), false, cx))
        .expect("a broken tab");
    cx.update_window(h.win, |_, w, cx| {
        h.view
            .update(cx, |s, cx| s.delete_item(&root, &ip("bad.yml"), w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!h.col.path().join("bad.yml").exists());
    let open = h.ws.read_with(cx, |w, _| w.tabs().entries().len());
    assert_eq!(open, 0);
}

#[gpui_kit::test]
fn the_sidebar_renames_a_broken_request_and_its_tab_follows(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("bad.yml", BROKEN.to_owned()));
    let h = open_sidebar_with(cx, files);
    let root = h.root.clone();
    let tab =
        h.ws.update(cx, |w, cx| w.open_broken(&root, ip("bad.yml"), false, cx))
            .expect("a broken tab");
    h.view.update(cx, |s, cx| {
        s.rename_item(&root, ip("bad.yml"), "fixed".into(), cx)
    });
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(h.col.path().join("fixed.yml")).unwrap(),
        BROKEN
    );
    let kind =
        h.ws.read_with(cx, |w, _| w.tabs().get(tab).unwrap().kind.clone());
    assert_eq!(kind, TabKind::Broken(ip("fixed.yml")));
}

#[gpui_kit::test]
fn the_rename_field_marks_hidden_characters(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("bad.yml", BROKEN)]);
    let a = open_area_of(cx, col);
    open_broken(cx, &a, "bad.yml").expect("a broken tab");
    cx.update_window(a.win, |_, w, cx| w.click("broken-rename", cx))
        .unwrap();
    frame(cx, a.win);
    assert_focused_marks_hidden_as(cx, a.win, "broken-rename-field", "broken-rename-field");
}
