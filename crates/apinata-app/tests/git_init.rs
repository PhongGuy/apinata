//! "Initialise git repository" for a collection outside any repository: offered in the
//! collection row's menu and the palette only there, and gone once the repository exists.

use crate::branch_shell::palette_rows;
use crate::git_support::{Sandbox, write};
use crate::support::*;

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;

use apinata_app::shell::InitGitRepository;
use apinata_app::workspace::{GitWrite, GitWriteDone};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Focusable as _, TestAppContext};

const LABEL: &str = "Initialise git repository";

/// The real app over `col` with git on, discovery stopped above it and `path` as git's PATH
/// when given, after the first status run.
fn with_git(
    cx: &mut TestAppContext,
    sb: &Sandbox,
    col: &tempfile::TempDir,
    path: Option<&Path>,
) -> Started {
    cx.executor().allow_parking();
    let s = started(cx, col);
    let mut options = (sb.options())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", col.path().parent().unwrap());
    if let Some(path) = path {
        options = options.env("PATH", path);
    }
    s.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    let root = s.root.clone();
    wait_for(cx, "the first git status", |cx| {
        s.ws.read_with(cx, |w, _| w.git_runs(&root) > 0)
    });
    frame(cx, s.win);
    s
}

/// A collection committed into a repository of its own.
fn committed(sb: &Sandbox) -> tempfile::TempDir {
    let col = collection();
    sb.git(col.path(), &["init", "-q", "-b", "main"]);
    sb.commit_all(col.path(), "init");
    col
}

fn offered(cx: &mut TestAppContext, s: &Started) -> bool {
    let root = s.root.clone();
    s.ws.read_with(cx, |w, _| w.git_init_offered(&root))
}

/// Whether the collection row's menu lists the entry; the menu is closed again after.
fn in_menu(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.right_click(row(""), cx))
        .unwrap();
    frame(cx, s.win);
    let (open, found) = cx
        .update_window(s.win, |_, w, _| {
            (
                try_menu_index(w, "Close collection").is_some(),
                try_menu_index(w, LABEL).is_some(),
            )
        })
        .unwrap();
    assert!(open, "the menu is open");
    cx.simulate_keystrokes(s.win, "escape");
    frame(cx, s.win);
    found
}

#[gpui_kit::test]
fn a_plain_collection_is_offered_init(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let s = with_git(cx, &sb, &col, None);
    assert!(offered(cx, &s));
    assert!(in_menu(cx, &s));
}

#[gpui_kit::test]
fn a_collection_in_a_repository_is_not_offered_init(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = committed(&sb);
    let s = with_git(cx, &sb, &col, None);
    assert!(!offered(cx, &s));
    assert!(!in_menu(cx, &s));
    assert!(!palette_rows(cx, &s, "init").contains(&LABEL.to_owned()));
}

#[gpui_kit::test]
fn without_git_init_is_not_offered(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let s = with_git(cx, &sb, &col, Some(&sb.empty_bin()));
    assert!(!offered(cx, &s));
}

#[gpui_kit::test]
fn a_broken_git_file_is_not_offered_init(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    write(col.path(), ".git", "gitdir: /nowhere/at/all\n");
    let s = with_git(cx, &sb, &col, None);
    assert!(!offered(cx, &s));
}

#[gpui_kit::test]
fn the_palette_lists_init_outside_a_repository(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let s = with_git(cx, &sb, &col, None);
    assert_eq!(palette_rows(cx, &s, "initialise"), [LABEL]);
}

#[gpui_kit::test]
fn the_init_write_makes_a_repository_and_the_offer_goes(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let s = with_git(cx, &sb, &col, None);
    let root = s.root.clone();
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    s.ws.update(cx, |w, cx| {
        let task = w
            .run_git_write(&root, GitWrite::Init, cx)
            .expect("git is on");
        cx.spawn(async move |_, _| *out.borrow_mut() = Some(task.await))
            .detach();
    });
    wait_for(cx, "the init", |_| slot.borrow().is_some());
    assert_eq!(slot.take(), Some(GitWriteDone::Done));
    wait_for(cx, "the repository's status", |cx| {
        s.ws.read_with(cx, |w, _| w.git_changes(&root).is_some())
    });
    assert!(!offered(cx, &s));
    assert!(root.join(".git").is_dir());
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        ".env\n"
    );
    assert!(!in_menu(cx, &s));
}

#[gpui_kit::test]
fn the_init_command_makes_a_repository_with_a_toast(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let s = with_git(cx, &sb, &col, None);
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.dispatch_action(Box::new(InitGitRepository), cx);
    })
    .unwrap();
    let root = s.root.clone();
    wait_for(cx, "the repository's status", |cx| {
        s.ws.read_with(cx, |w, _| w.git_changes(&root).is_some())
    });
    frame(cx, s.win);
    assert!(root.join(".git").is_dir());
    let toasts = cx
        .update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .unwrap();
    assert_eq!(toasts, 1);
}

#[gpui_kit::test]
fn the_menu_entry_makes_a_repository(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let s = with_git(cx, &sb, &col, None);
    cx.update_window(s.win, |_, w, cx| w.right_click(row(""), cx))
        .unwrap();
    frame(cx, s.win);
    click_menu(cx, s.win, LABEL);
    let root = s.root.clone();
    wait_for(cx, "the repository's status", |cx| {
        s.ws.read_with(cx, |w, _| w.git_changes(&root).is_some())
    });
    assert!(root.join(".git").is_dir());
}

#[gpui_kit::test]
fn a_team_collection_is_not_offered_init(cx: &mut TestAppContext) {
    use apinata_core::team::{Identity, Role, TeamAuth, TeamConfig};
    let sb = Sandbox::new();
    let col = collection();
    let s = with_git(cx, &sb, &col, None);
    assert!(offered(cx, &s));
    let copies = tempfile::tempdir().unwrap();
    let config = TeamConfig::new(
        s.root.clone(),
        copies.path().to_path_buf(),
        TeamAuth::new("http://127.0.0.1:9", "plk_test"),
        Identity::new("Ada", "ada@example.com"),
        Role::Write,
    )
    .base_options(sb.options());
    let root = s.root.clone();
    // Read in the same update as the start, before the loop can report anything.
    let after = s.ws.update(cx, |w, cx| {
        w.start_team(&root, config, None, cx);
        w.git_init_offered(&root)
    });
    assert!(!after);
}
