//! The New collection dialog: name and location rules, and the "Create a git repository" box,
//! offered only where a new repository may start and run once the collection exists.

use crate::git_support::Sandbox;
use crate::support::*;

use std::fs;
use std::path::{Path, PathBuf};

use apinata_app::new_collection_dialog::{self, NewCollectionView};
use apinata_app::shell::NewCollection;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};

/// The real app over a collection, with git on through the sandbox when `git` is set.
fn app(cx: &mut TestAppContext, sb: &Sandbox, git: bool) -> (tempfile::TempDir, Started) {
    cx.executor().allow_parking();
    let col = collection();
    let s = started(cx, &col);
    if git {
        s.ws.update(cx, |w, cx| w.set_git(Some(sb.options()), cx));
    }
    frame(cx, s.win);
    (col, s)
}

/// Opens the dialog through the command and points it at `location`.
fn open(cx: &mut TestAppContext, s: &Started, location: &Path) -> Entity<NewCollectionView> {
    cx.update_window(s.win, |_, w, cx| {
        w.dispatch_action(Box::new(NewCollection), cx)
    })
    .unwrap();
    frame(cx, s.win);
    let view = cx
        .update(|cx| new_collection_dialog::current(cx))
        .expect("the dialog is open");
    let (v, location) = (view.clone(), location.to_path_buf());
    cx.update_window(s.win, |_, w, cx| {
        v.update(cx, |v, cx| v.set_location(&location, w, cx))
    })
    .unwrap();
    view
}

fn name(cx: &mut TestAppContext, s: &Started, view: &Entity<NewCollectionView>, text: &str) {
    let view = view.clone();
    cx.update_window(s.win, |_, w, cx| {
        view.update(cx, |v, cx| v.set_name(text, w, cx))
    })
    .unwrap();
    frame(cx, s.win);
}

/// Waits for the location's repository check and says whether the box is offered.
fn offered(cx: &mut TestAppContext, s: &Started, view: &Entity<NewCollectionView>) -> bool {
    wait_for(cx, "the location check", |cx| {
        view.read_with(cx, |v, _| v.git_offered().is_some())
    });
    frame(cx, s.win);
    let drawn = cx
        .update_window(s.win, |_, w, _| w.try_find("new-collection-git").is_some())
        .unwrap();
    let offered = view.read_with(cx, |v, _| v.git_offered()) == Some(true);
    assert_eq!(drawn, offered, "the box is drawn exactly when offered");
    offered
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, win);
}

fn toasts(cx: &mut TestAppContext, win: AnyWindowHandle) -> usize {
    cx.update_window(win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

fn dialog_open(cx: &mut TestAppContext, win: AnyWindowHandle) -> bool {
    cx.update_window(win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

fn wait_opened(cx: &mut TestAppContext, s: &Started, root: &Path) {
    wait_for(cx, "the new collection to open", |cx| {
        s.ws.read_with(cx, |w, _| w.collections().iter().any(|c| c.root() == root))
    });
    frame(cx, s.win);
}

/// A plain folder in the sandbox, outside any repository.
fn place(sb: &Sandbox) -> PathBuf {
    let p = sb.path().join("place");
    fs::create_dir_all(&p).unwrap();
    p
}

#[gpui_kit::test]
fn the_box_is_offered_and_ticked_outside_a_repository(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, true);
    let view = open(cx, &s, &place(&sb));
    assert!(offered(cx, &s, &view));
    assert!(view.read_with(cx, |v, _| v.git_checked()));
}

#[gpui_kit::test]
fn the_box_is_hidden_inside_a_repository(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, true);
    let view = open(cx, &s, &sb.repo("r"));
    assert!(!offered(cx, &s, &view));
}

#[gpui_kit::test]
fn the_box_is_hidden_while_git_is_off(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, false);
    let view = open(cx, &s, &place(&sb));
    assert!(!offered(cx, &s, &view));
}

#[gpui_kit::test]
fn the_box_follows_a_changed_location(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, true);
    let view = open(cx, &s, &sb.repo("r"));
    assert!(!offered(cx, &s, &view));
    let (v, location) = (view.clone(), place(&sb));
    cx.update_window(s.win, |_, w, cx| {
        v.update(cx, |v, cx| v.set_location(&location, w, cx))
    })
    .unwrap();
    assert!(offered(cx, &s, &view));
}

#[gpui_kit::test]
fn create_with_the_box_ticked_makes_a_repository(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, true);
    let location = place(&sb);
    let view = open(cx, &s, &location);
    assert!(offered(cx, &s, &view));
    name(cx, &s, &view, "shop");
    click(cx, s.win, "new-collection-create");
    let root = location.join("shop");
    wait_opened(cx, &s, &root);
    assert!(!dialog_open(cx, s.win));
    assert!(root.join("opencollection.yml").is_file());
    assert!(root.join(".git").is_dir());
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        ".env\n"
    );
    assert_eq!(toasts(cx, s.win), 0);
}

#[gpui_kit::test]
fn create_with_the_box_cleared_makes_no_repository(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, true);
    let location = place(&sb);
    let view = open(cx, &s, &location);
    assert!(offered(cx, &s, &view));
    click(cx, s.win, "new-collection-git");
    assert!(!view.read_with(cx, |v, _| v.git_checked()));
    name(cx, &s, &view, "shop");
    click(cx, s.win, "new-collection-create");
    let root = location.join("shop");
    wait_opened(cx, &s, &root);
    assert!(!root.join(".git").exists());
    assert!(!root.join(".gitignore").exists());
}

#[gpui_kit::test]
fn a_failed_init_still_opens_the_collection_with_a_toast(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, true);
    let location = place(&sb);
    let view = open(cx, &s, &location);
    assert!(offered(cx, &s, &view));
    // The location becomes a repository after the check, so the init is refused.
    sb.git(&location, &["init", "-q"]);
    name(cx, &s, &view, "shop");
    click(cx, s.win, "new-collection-create");
    let root = location.join("shop");
    wait_opened(cx, &s, &root);
    wait_for(cx, "the toast", |cx| toasts(cx, s.win) == 1);
    assert!(!root.join(".git").exists());
}

#[gpui_kit::test]
fn an_empty_name_blocks_create(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, false);
    let location = place(&sb);
    let view = open(cx, &s, &location);
    name(cx, &s, &view, "  ");
    assert!(view.read_with(cx, |v, cx| v.problem(cx)).is_some());
    click(cx, s.win, "new-collection-create");
    assert!(dialog_open(cx, s.win));
    assert_eq!(fs::read_dir(&location).unwrap().count(), 0);
}

#[gpui_kit::test]
fn an_existing_folder_blocks_create_with_an_inline_error(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s) = app(cx, &sb, false);
    let location = place(&sb);
    fs::create_dir(location.join("shop")).unwrap();
    let view = open(cx, &s, &location);
    name(cx, &s, &view, "shop");
    let problem = view.read_with(cx, |v, cx| v.problem(cx)).unwrap();
    // The folder is named, not its full path, so the line stays short in the dialog.
    assert!(
        problem.starts_with("A folder named shop already exists here."),
        "{problem}"
    );
    let shown = cx
        .update_window(s.win, |_, w, _| {
            w.try_find("new-collection-error").is_some()
        })
        .unwrap();
    assert!(shown);
    click(cx, s.win, "new-collection-create");
    assert!(dialog_open(cx, s.win));
    assert!(!location.join("shop").join("opencollection.yml").exists());
}
