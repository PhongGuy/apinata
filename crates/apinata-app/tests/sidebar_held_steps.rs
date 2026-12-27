//! A refused undo is passed over: Ctrl+Z undoes the older steps that have nothing to do with it,
//! and leaves alone those that would fail or take its place away.

use crate::sidebar_refused_restore::{F_IS_GONE, reload, said, swap, undo};
use crate::sidebar_trash::{
    delete_then_ctrl_z_at_once, expire_toasts, press, select_and_delete, shell_with_trash_files,
};
use crate::support::fake_trash::FakeTrash;
use crate::support::*;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, point};
use std::fs;
use std::path::Path;
use std::sync::Arc;

pub(crate) type Harness = (SidebarHarness, Arc<FakeTrash>);

pub(crate) fn open(cx: &mut TestAppContext, more: Vec<(&'static str, String)>) -> Harness {
    let mut files = vec![
        ("opencollection.yml", ROOT.to_string()),
        ("a.yml", request("a", "http://x/a")),
        ("f/folder.yml", folder("f")),
        ("f/x.yml", request("x", "http://x/x")),
        ("f/z.yml", request("z", "http://x/z")),
        ("g/folder.yml", folder("g")),
        ("g/w.yml", request("w", "http://x/w")),
    ];
    files.extend(more);
    let (h, bin) = shell_with_trash_files(cx, files);
    // The lower one first, so that the upper one's rows do not move it.
    for dir in ["g", "f"] {
        expand(cx, &h, dir);
    }
    (h, bin)
}

pub(crate) fn expand(cx: &mut TestAppContext, h: &SidebarHarness, dir: &str) {
    cx.update_window(h.win, |_, w, cx| w.click(row(dir), cx))
        .unwrap();
    frame(cx, h.win);
}

pub(crate) fn rename(cx: &mut TestAppContext, h: &SidebarHarness, path: &str, name: &str) {
    let root = h.root.clone();
    cx.update_window(h.win, |_, w, cx| {
        (h.view).update(cx, |v, cx| v.start_rename(&root, &ip(path), w, cx))
    })
    .unwrap();
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| {
        w.input(name, cx);
        w.press("enter", cx);
    })
    .unwrap();
    frame(cx, h.win);
}

fn drag(cx: &mut TestAppContext, h: &SidebarHarness, from: &str, onto: &str) {
    cx.update_window(h.win, |_, w, cx| {
        w.render_frame(cx);
        let start = w.find(row(from)).bounds().center();
        let b = w.find(row(onto)).bounds();
        w.drag(start, point(b.center().x, b.center().y), cx);
    })
    .unwrap();
    frame(cx, h.win);
}

/// Every file of the collection by path, without what a link leads to.
fn tree(root: &Path) -> Vec<String> {
    let (mut found, mut open) = (Vec::new(), vec![root.to_path_buf()]);
    while let Some(dir) = open.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                open.push(entry.path());
            } else {
                let path = entry.path();
                found.push(path.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    found.sort();
    found
}

#[gpui_kit::test]
fn older_steps_in_a_folder_that_is_gone_wait_for_it(cx: &mut TestAppContext) {
    type Step = fn(&mut TestAppContext, &SidebarHarness);
    let steps: [Step; 4] = [
        |cx, h| drag(cx, h, "f/z.yml", "g"),
        |cx, h| rename(cx, h, "f/z.yml", "zz"),
        |cx, h| drag(cx, h, "g/w.yml", "f"),
        |cx, h| select_and_delete(cx, h, "f/z.yml"),
    ];
    for step in steps {
        let (h, _bin) = open(cx, vec![]);
        let start = tree(&h.root);
        step(cx, &h);
        let stepped = tree(&h.root);
        assert_ne!(stepped, start);
        select_and_delete(cx, &h, "f/x.yml");
        let swapped = swap(h.root.join("f"));
        reload(cx, &h);
        let linked = tree(&h.root);
        for _ in 0..3 {
            undo(cx, &h);
            assert_eq!(said(cx), F_IS_GONE);
            assert_eq!(tree(&h.root), linked);
        }
        swapped.put_right(cx, &h);
        undo(cx, &h);
        assert_eq!(tree(&h.root), stepped);
        undo(cx, &h);
        assert_eq!(tree(&h.root), start);
    }
}

#[gpui_kit::test]
fn a_step_that_has_nothing_to_do_with_it_is_undone_past_it(cx: &mut TestAppContext) {
    let (h, _bin) = open(cx, vec![]);
    let start = tree(&h.root);
    rename(cx, &h, "a.yml", "aa");
    let renamed = tree(&h.root);
    select_and_delete(cx, &h, "f/x.yml");
    let deleted = tree(&h.root);
    let swapped = swap(h.root.join("f"));
    undo(cx, &h);
    assert!(h.root.join("aa.yml").exists());
    undo(cx, &h);
    assert!(h.root.join("a.yml").exists(), "the older rename is undone");
    swapped.put_right(cx, &h);
    undo(cx, &h);
    assert_eq!(tree(&h.root), start);
    // Redo takes them back in the order they were undone.
    focus_tree(cx, &h);
    press(cx, &h, &secondary("shift-z"));
    assert!(h.root.join("a.yml").exists() && !h.root.join("f/x.yml").exists());
    press(cx, &h, &secondary("shift-z"));
    assert_eq!(tree(&h.root), deleted);
    undo(cx, &h);
    undo(cx, &h);
    assert_eq!(tree(&h.root), start);
    assert_ne!(renamed, start);
}

#[gpui_kit::test]
fn the_rename_that_made_its_folder_waits_with_it(cx: &mut TestAppContext) {
    let (h, _bin) = open(cx, vec![]);
    let start = tree(&h.root);
    rename(cx, &h, "f", "k");
    let renamed = tree(&h.root);
    select_and_delete(cx, &h, "k/x.yml");
    let swapped = swap(h.root.join("k"));
    for _ in 0..3 {
        undo(cx, &h);
        assert_eq!(said(cx), F_IS_GONE.replace("\"f\"", "\"k\""));
        assert!(!h.root.join("f").exists());
    }
    swapped.put_right(cx, &h);
    undo(cx, &h);
    assert_eq!(tree(&h.root), renamed);
    undo(cx, &h);
    assert_eq!(tree(&h.root), start);
}

// The rename of `a` is known only through the move, which is held by the delete.
#[gpui_kit::test]
fn the_steps_that_brought_the_item_there_wait_in_a_row(cx: &mut TestAppContext) {
    let (h, _bin) = open(cx, vec![]);
    let start = tree(&h.root);
    rename(cx, &h, "a.yml", "b");
    drag(cx, &h, "b.yml", "f");
    select_and_delete(cx, &h, "f/b.yml");
    let swapped = swap(h.root.join("f"));
    for _ in 0..4 {
        undo(cx, &h);
    }
    assert!(!h.root.join("a.yml").exists() && !h.root.join("b.yml").exists());
    swapped.put_right(cx, &h);
    for _ in 0..3 {
        undo(cx, &h);
    }
    assert_eq!(tree(&h.root), start);
}

#[gpui_kit::test]
fn only_the_nested_folder_that_is_gone_holds_steps(cx: &mut TestAppContext) {
    let nested = vec![
        ("o/folder.yml", folder("o")),
        ("o/b/folder.yml", folder("b")),
        ("o/b/x.yml", request("x", "http://x/x")),
        ("o/z.yml", request("z", "http://x/z")),
    ];
    let (h, _bin) = open(cx, nested);
    let start = tree(&h.root);
    rename(cx, &h, "o", "p");
    let renamed = tree(&h.root);
    if !shown(cx, &h, "p/b") {
        expand(cx, &h, "p");
    }
    expand(cx, &h, "p/b");
    rename(cx, &h, "p/z.yml", "zz");
    select_and_delete(cx, &h, "p/b/x.yml");
    let swapped = swap(h.root.join("p/b"));
    undo(cx, &h);
    assert_eq!(said(cx), F_IS_GONE.replace("\"f\"", "\"p/b\""));
    undo(cx, &h);
    assert!(h.root.join("p/z.yml").exists(), "beside the folder");
    undo(cx, &h);
    assert!(h.root.join("p").exists(), "above it");
    swapped.put_right(cx, &h);
    undo(cx, &h);
    assert_eq!(tree(&h.root), renamed);
    undo(cx, &h);
    assert_eq!(tree(&h.root), start);
}

fn shown(cx: &mut TestAppContext, h: &SidebarHarness, path: &str) -> bool {
    cx.update_window(h.win, |_, w, _| w.try_find(row(path)).is_some())
        .unwrap()
}

#[gpui_kit::test]
fn a_taken_name_does_not_hold_its_neighbours(cx: &mut TestAppContext) {
    let (h, _bin) = open(cx, vec![]);
    let start = tree(&h.root);
    rename(cx, &h, "f/z.yml", "zz");
    select_and_delete(cx, &h, "f/x.yml");
    let taken = h.root.join("f/x.yml");
    fs::write(&taken, request("newer", "http://x/9")).unwrap();
    undo(cx, &h);
    undo(cx, &h);
    assert_eq!(tree(&h.root), start, "the neighbour has its name back");
    let text = fs::read_to_string(&taken).unwrap();
    assert!(text.contains("newer") && text.contains("http://x/9"));
    fs::remove_file(&taken).unwrap();
    undo(cx, &h);
    assert!(fs::read_to_string(&taken).unwrap().contains("http://x/x"));
}

#[gpui_kit::test]
fn newer_steps_never_push_a_refused_one_out(cx: &mut TestAppContext) {
    let cap = apinata_app::sidebar::UNDO_DELETE_CAP;
    let names: Vec<&'static str> = (0..=cap)
        .map(|i| &*Box::leak(format!("r{i:02}.yml").into_boxed_str()))
        .collect();
    let more = names.iter().map(|n| (*n, request(n, "http://x/r")));
    let (h, bin) = open(cx, more.collect());
    select_and_delete(cx, &h, "f/x.yml");
    let swapped = swap(h.root.join("f"));
    undo(cx, &h);
    for name in &names {
        select_and_delete(cx, &h, name);
        expire_toasts(cx, &h);
    }
    // The cap still lets the oldest of the others go.
    for _ in 0..cap {
        undo(cx, &h);
    }
    assert!(!h.root.join(names[0]).exists());
    assert!(names[1..].iter().all(|n| h.root.join(n).exists()));
    undo(cx, &h);
    assert_eq!(said(cx), F_IS_GONE);
    swapped.put_right(cx, &h);
    undo(cx, &h);
    assert!(h.root.join("f/x.yml").exists());
    assert_eq!(bin.len(), 1);
}

// The first key claims the delete that is still landing, so the second one must not take the
// folder's name away before that delete is restored.
#[gpui_kit::test]
fn a_key_pressed_after_claiming_a_landing_delete_leaves_the_rename_alone(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    let start = tree(&h.root);
    rename(cx, &h, "f", "k");
    let renamed = tree(&h.root);
    delete_then_ctrl_z_at_once(cx, &h, "k/x.yml", 2);
    assert_eq!(tree(&h.root), renamed);
    assert_eq!(bin.len(), 0);
    undo(cx, &h);
    assert_eq!(tree(&h.root), start);
}

// The newer delete is meant by both keys, and it needs the name the older one would take.
#[gpui_kit::test]
fn a_claimed_delete_goes_back_before_an_older_one_of_the_same_path(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    let a = h.root.join("a.yml");
    select_and_delete(cx, &h, "a.yml");
    fs::write(&a, request("newer", "http://x/9")).unwrap();
    reload(cx, &h);
    delete_then_ctrl_z_at_once(cx, &h, "a.yml", 2);
    let text = |at: &Path| fs::read_to_string(at).unwrap();
    assert!(text(&a).contains("http://x/9"), "{}", text(&a));
    assert_eq!(bin.len(), 1);
    fs::remove_file(&a).unwrap();
    undo(cx, &h);
    assert!(text(&a).contains("http://x/a"), "the older one was kept");
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn a_refused_delete_holds_no_step_of_another_collection(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    let other = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("f")),
        ("f/y.yml", &request("y", "http://x/y")),
    ]);
    let root = other.path().to_path_buf();
    h.ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| {
        (h.view).update(cx, |v, cx| v.start_rename(&root, &ip("f"), w, cx))
    })
    .unwrap();
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| {
        w.input("k", cx);
        w.press("enter", cx);
    })
    .unwrap();
    frame(cx, h.win);
    assert!(root.join("k/y.yml").exists());
    select_and_delete(cx, &h, "f/x.yml");
    let swapped = swap(h.root.join("f"));
    undo(cx, &h);
    assert_eq!(said(cx), F_IS_GONE);
    undo(cx, &h);
    assert!(root.join("f/y.yml").exists(), "its own f has its name back");
    swapped.put_right(cx, &h);
    undo(cx, &h);
    assert!(h.root.join("f/x.yml").exists());
    assert_eq!(bin.len(), 0);
}
