//! The branch picker dialog over a clone of a local bare repository.

use crate::git_support::{Sandbox, path_with, write};
use crate::support::Opened as _;
use crate::support::*;

use apinata_app::branch_dialog;
use apinata_app::branch_picker::{Activity, Notice};
use apinata_app::changes_dialog;
use apinata_app::session::Session;
use apinata_app::workspace::Workspace;
use gpui_kit::AppContext as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext};

struct Rig {
    dir: tempfile::TempDir,
    ws: Entity<Workspace>,
    win: gpui_kit::AnyWindowHandle,
}

/// A clone of the sandbox origin, opened as a collection with git on, in a test window;
/// `prep` runs after the origin exists and before the clone.
fn rig(cx: &mut TestAppContext, sb: &Sandbox, prep: impl FnOnce(&Sandbox)) -> Rig {
    crate::support::init(cx);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let bare = sb.origin();
    prep(sb);
    sb.git(
        sb.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            dir.path().to_str().unwrap(),
        ],
    );
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, Session::default());
    std::mem::forget(state);
    let ws = workspace(cx, &session);
    let options = sb.options();
    ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    let root = dir.path().to_path_buf();
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    wait_for(cx, "the first git status", |cx| {
        ws.read_with(cx, |w, _| w.git_changes(&root).is_some())
    });
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Blank)
            })
        })
        .opened(cx)
        .unwrap();
    Rig { dir, ws, win }
}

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

fn open_dialog(cx: &mut TestAppContext, r: &Rig) {
    let (ws, root) = (r.ws.clone(), r.dir.path().to_path_buf());
    cx.update_window(r.win, |_, w, cx| {
        branch_dialog::open(&ws, root, w, cx);
    })
    .unwrap();
    wait_for(cx, "the branch list", |cx| {
        cx.update(|cx| branch_dialog::current(cx))
            .is_some_and(|p| p.read_with(cx, |p, _| !p.branches().is_empty()))
    });
    frame(cx, r.win);
}

/// The row of local branch `name`, else the remote-only row of `origin/<name>`.
fn row_of(cx: &mut TestAppContext, name: &str) -> usize {
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    picker.read_with(cx, |p, _| {
        let rows = p.branches();
        rows.iter()
            .position(|b| b.local.as_deref() == Some(name))
            .or_else(|| {
                rows.iter().position(|b| {
                    b.local.is_none() && b.upstream.as_ref().is_some_and(|u| u.name == name)
                })
            })
            .expect("listed")
    })
}

fn label_of(cx: &mut TestAppContext, r: &Rig, id: impl Into<gpui_kit::ElementId>) -> String {
    let id = id.into();
    cx.update_window(r.win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
    .unwrap_or_default()
}

/// Writes an untracked file into the clone and waits for the status to count it.
fn dirty(cx: &mut TestAppContext, r: &Rig) {
    write(r.dir.path(), "a.txt", "mine\n");
    let root = r.dir.path().to_path_buf();
    r.ws.update(cx, |w, cx| w.refresh_all_git(cx));
    wait_for(cx, "the status to see the file", |cx| {
        r.ws.read_with(cx, |w, _| {
            w.git_changes(&root).is_some_and(|g| !g.files.is_empty())
        })
    });
}

fn click(cx: &mut TestAppContext, r: &Rig, id: impl Into<gpui_kit::ElementId>) {
    cx.update_window(r.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, r.win);
}

fn dialog_open(cx: &mut TestAppContext, r: &Rig) -> bool {
    cx.update_window(r.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

#[gpui_kit::test]
fn picking_a_branch_switches_and_closes_the_dialog(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    open_dialog(cx, &r);
    assert!(present(cx, r.win, "branch-dialog"));
    let ix = row_of(cx, "feature");
    click(cx, &r, ("branch-row", ix));
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &r));
    assert!(r.dir.path().join("b.txt").is_file());
    assert_eq!(
        sb.git(r.dir.path(), &["branch", "--show-current"]).trim(),
        "feature"
    );
}

#[gpui_kit::test]
fn a_dirty_tree_shows_the_refusal_and_a_button_to_the_changes_dialog(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    dirty(cx, &r);
    open_dialog(cx, &r);
    let ix = row_of(cx, "feature");
    click(cx, &r, ("branch-row", ix));
    wait_for(cx, "the refusal", |cx| present(cx, r.win, "branch-notice"));
    assert_eq!(changes_buttons(cx, &r), 1);
    click(cx, &r, "branch-open-changes");
    assert!(cx.update(|cx| changes_dialog::current(cx).is_some()));
    assert_eq!(
        std::fs::read_to_string(r.dir.path().join("a.txt")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        sb.git(r.dir.path(), &["branch", "--show-current"]).trim(),
        "main"
    );
}

#[gpui_kit::test]
fn fetch_lists_a_branch_pushed_after_the_clone(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "-c", "later", "main"]);
    write(&seed, "later.txt", "x\n");
    sb.commit_all(&seed, "later");
    sb.git(&seed, &["push", "-q", "origin", "later"]);
    open_dialog(cx, &r);
    click(cx, &r, "branch-fetch");
    wait_for(cx, "later to be listed", |cx| {
        let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
        picker.read_with(cx, |p, _| {
            p.branches()
                .iter()
                .any(|b| b.upstream.as_ref().is_some_and(|u| u.name == "later"))
        })
    });
}

#[gpui_kit::test]
fn the_dialog_takes_no_input_while_switching(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    // A git held on the checkout keeps the picker in Switching until the test releases it.
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    r.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    open_dialog(cx, &r);
    let ix = row_of(cx, "feature");
    click(cx, &r, ("branch-row", ix));
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    assert_eq!(
        picker.read_with(cx, |p, _| p.activity()),
        Activity::Switching
    );
    // Fetch, the other rows and Close are inert while the switch runs.
    click(cx, &r, "branch-fetch");
    click(cx, &r, ("branch-row", ix));
    click(cx, &r, "branch-close");
    assert!(dialog_open(cx, &r));
    cx.update_window(r.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    frame(cx, r.win);
    assert!(dialog_open(cx, &r), "Escape is inert while switching");
    assert_eq!(
        picker.read_with(cx, |p, _| p.activity()),
        Activity::Switching
    );
    release_git(&bin);
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &r));
    assert_eq!(
        sb.git(r.dir.path(), &["branch", "--show-current"]).trim(),
        "feature"
    );
}

#[gpui_kit::test]
fn closing_the_window_mid_switch_leaves_a_consistent_session(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    r.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    open_dialog(cx, &r);
    let ix = row_of(cx, "feature");
    click(cx, &r, ("branch-row", ix));
    let root = r.dir.path().to_path_buf();
    assert!(r.ws.read_with(cx, |w, _| w.is_switching(&root)));
    wait_for(cx, "git to reach the checkout", |_| {
        bin.join("reached").is_file()
    });
    // The window goes while git is mid-checkout; the dialog and its model go with it.
    cx.update_window(r.win, |_, w, _| w.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| branch_dialog::current(cx)).is_none());
    assert!(!r.ws.read_with(cx, |w, _| w.is_switching(&root)));
    release_git(&bin);
    std::thread::sleep(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    assert!(!r.ws.read_with(cx, |w, _| w.is_switching(&root)));
    assert!(!r.ws.read_with(cx, |w, _| w.collections().is_empty()));
    let edit = r.ws.update(cx, |w, cx| {
        w.send(
            &root,
            apinata_app::command::Command::Edit {
                target: apinata_app::command::Target::Collection,
                edit: apinata_app::command::Edit::Docs("later".into()),
            },
            cx,
        )
    });
    assert!(edit.is_some(), "edits work again once the lock is gone");
}

#[gpui_kit::test]
fn enter_on_a_focused_branch_row_switches_to_it(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    cx.update(apinata_app::keymap::init);
    open_dialog(cx, &r);
    let ix = row_of(cx, "feature");
    enter_on(cx, r.win, ("branch-row", ix));
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &r));
    assert_eq!(
        sb.git(r.dir.path(), &["branch", "--show-current"]).trim(),
        "feature",
        "Enter pressed the row"
    );
}

#[gpui_kit::test]
fn enter_while_switching_keeps_the_dialog(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    r.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    open_dialog(cx, &r);
    let ix = row_of(cx, "feature");
    click(cx, &r, ("branch-row", ix));
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    assert_eq!(
        picker.read_with(cx, |p, _| p.activity()),
        Activity::Switching
    );
    cx.update_window(r.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, r.win);
    assert!(dialog_open(cx, &r), "Enter is inert while switching");
    release_git(&bin);
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &r));
}

#[gpui_kit::test]
fn the_rows_leave_room_for_the_focus_ring_inside_the_dialog_body(cx: &mut TestAppContext) {
    use apinata_app::style::FOCUS_RING_ROOM;
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    open_dialog(cx, &r);
    cx.update_window(r.win, |_, w, cx| {
        w.render_frame(cx);
        // The kit's dialog body clips with no top padding, so the view's own box is the clip.
        let body = w.find("branch-dialog").bounds();
        let row = w.find(("branch-row", 0usize)).bounds();
        assert!(
            row.top() - FOCUS_RING_ROOM >= body.top(),
            "{row:?} in {body:?}"
        );
        assert!(
            row.left() - FOCUS_RING_ROOM >= body.left(),
            "{row:?} in {body:?}"
        );
        assert!(
            row.right() + FOCUS_RING_ROOM <= body.right(),
            "{row:?} in {body:?}"
        );
    })
    .unwrap();
}

// The footer is the body's last row and the kit body clips flush with its bottom, so the
// footer buttons' rings need room below them inside the view.
#[gpui_kit::test]
fn the_footer_buttons_keep_their_ring_inside_the_dialog_body(cx: &mut TestAppContext) {
    use apinata_app::style::FOCUS_RING_ROOM;
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    open_dialog(cx, &r);
    cx.update_window(r.win, |_, w, cx| {
        w.render_frame(cx);
        let body = w.find("branch-dialog").bounds();
        for id in ["branch-fetch", "branch-close"] {
            let b = w.find(id).bounds();
            assert!(
                b.bottom() + FOCUS_RING_ROOM <= body.bottom(),
                "{id} {b:?} in {body:?}"
            );
            assert!(
                b.top() - FOCUS_RING_ROOM >= body.top(),
                "{id} {b:?} in {body:?}"
            );
        }
    })
    .unwrap();
}

// A click on Fetch leaves Enter to the focused control: it never confirms the list away.
#[gpui_kit::test]
fn enter_after_clicking_fetch_keeps_the_dialog(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    cx.update(apinata_app::keymap::init);
    open_dialog(cx, &r);
    click(cx, &r, "branch-fetch");
    wait_for(cx, "the fetch to end", |cx| {
        let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
        picker.read_with(cx, |p, _| p.activity() == Activity::Idle)
    });
    frame(cx, r.win);
    cx.update_window(r.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, r.win);
    assert!(dialog_open(cx, &r), "Enter after a click keeps the dialog");
    cx.update_window(r.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    frame(cx, r.win);
    assert!(!dialog_open(cx, &r), "Escape closes");
}

// How many Open changes buttons the window draws.
fn changes_buttons(cx: &mut TestAppContext, r: &Rig) -> usize {
    frame(cx, r.win);
    cx.update_window(r.win, |_, w, _| {
        let id = gpui_kit::ElementId::Name("branch-open-changes".into());
        gpui_kit::base::test_support::find_all(w, &[], &id).len()
    })
    .unwrap()
}

// The button is the dialog's own, so a dirty refusal adds no second one beside its text.
#[gpui_kit::test]
fn a_dirty_tree_has_one_changes_button_before_and_after_the_refusal(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    dirty(cx, &r);
    open_dialog(cx, &r);
    assert_eq!(changes_buttons(cx, &r), 1, "before any refusal");
    assert_eq!(label_of(cx, &r, "branch-open-changes"), "Open changes");
    let ix = row_of(cx, "feature");
    click(cx, &r, ("branch-row", ix));
    wait_for(cx, "the refusal", |cx| present(cx, r.win, "branch-notice"));
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    assert_eq!(
        picker.read_with(cx, |p, _| p.notice().cloned()),
        Some(Notice::Dirty)
    );
    assert_eq!(changes_buttons(cx, &r), 1, "beside the refusal");
}

// Show changes has no title bar control in a clean repository, so the dialog offers it there.
#[gpui_kit::test]
fn a_clean_tree_opens_the_changes_dialog_on_no_changes(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    open_dialog(cx, &r);
    assert_eq!(changes_buttons(cx, &r), 1);
    click(cx, &r, "branch-open-changes");
    assert!(cx.update(|cx| changes_dialog::current(cx).is_some()));
    assert_eq!(
        label_of(cx, &r, "changes-empty"),
        "No changes since the last commit"
    );
}

fn locked(cx: &mut TestAppContext, r: &Rig, id: impl Into<gpui_kit::ElementId>) -> bool {
    let id = id.into();
    cx.update_window(r.win, |_, w, _| w.within(id).try_find("locked").is_some())
        .unwrap()
}

fn description_of(
    cx: &mut TestAppContext,
    r: &Rig,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    let id = id.into();
    cx.update_window(r.win, |_, w, _| {
        w.try_find(id)
            .and_then(|e| e.description().map(str::to_owned))
    })
    .unwrap()
}

fn close_dialog(cx: &mut TestAppContext, r: &Rig) {
    cx.update_window(r.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    frame(cx, r.win);
    assert!(!dialog_open(cx, r));
}

#[gpui_kit::test]
fn a_checked_out_local_only_branch_is_marked_and_locked(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(r.dir.path(), &["switch", "-q", "-c", "topic"]);
    open_dialog(cx, &r);
    let ix = row_of(cx, "topic");
    assert_eq!(label_of(cx, &r, ("branch-row", ix)), "topic");
    let marked = cx
        .update_window(r.win, |_, w, _| {
            w.within(("branch-row", ix))
                .try_find("branch-head-check")
                .is_some()
        })
        .unwrap();
    assert!(marked, "the checked-out row carries the check mark");
    assert!(
        locked(cx, &r, ("branch-row", ix)),
        "the checked-out row is locked"
    );
    click(cx, &r, ("branch-row", ix));
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    assert_eq!(picker.read_with(cx, |p, _| p.activity()), Activity::Idle);
    assert!(dialog_open(cx, &r), "a click on the head row does nothing");
    let main = row_of(cx, "main");
    assert_eq!(label_of(cx, &r, ("branch-row", main)), "main");
    let main_marked = cx
        .update_window(r.win, |_, w, _| {
            w.within(("branch-row", main))
                .try_find("branch-head-check")
                .is_some()
        })
        .unwrap();
    assert!(!main_marked, "only the checked-out row is marked");
}

// The rows read as a list: every row spans the list and its name starts at its left edge.
#[gpui_kit::test]
fn the_branch_rows_are_a_left_aligned_list(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(r.dir.path(), &["branch", "a-much-longer-branch-name"]);
    open_dialog(cx, &r);
    let short = row_of(cx, "main");
    let long = row_of(cx, "a-much-longer-branch-name");
    cx.update_window(r.win, |_, w, cx| {
        w.render_frame(cx);
        let (a, b) = (
            w.find(("branch-row", short)).bounds(),
            w.find(("branch-row", long)).bounds(),
        );
        assert_eq!(
            (a.left(), a.right()),
            (b.left(), b.right()),
            "rows share a width"
        );
        for ix in [short, long] {
            let row = w.find(("branch-row", ix)).bounds();
            let name = w.find(("branch-name", ix)).bounds();
            assert!(
                name.left() - row.left() <= gpui_kit::px(16.),
                "{name:?} starts at the left of {row:?}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_repository_without_a_remote_locks_fetch_pull_and_push(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(r.dir.path(), &["remote", "remove", "origin"]);
    open_dialog(cx, &r);
    for id in ["branch-fetch", "branch-pull", "branch-push"] {
        assert!(locked(cx, &r, id), "{id} is locked");
        assert_eq!(
            description_of(cx, &r, id).as_deref(),
            Some("No remote configured"),
            "{id}"
        );
    }
}

// A remote added outside the app counts as soon as the dialog lists again.
#[gpui_kit::test]
fn adding_a_remote_unlocks_fetch_pull_and_push_on_the_next_listing(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    let url = sb.git(r.dir.path(), &["remote", "get-url", "origin"]);
    sb.git(r.dir.path(), &["remote", "remove", "origin"]);
    open_dialog(cx, &r);
    assert!(locked(cx, &r, "branch-push"));
    close_dialog(cx, &r);
    sb.git(r.dir.path(), &["remote", "add", "origin", url.trim()]);
    open_dialog(cx, &r);
    for id in ["branch-fetch", "branch-pull", "branch-push"] {
        assert!(!locked(cx, &r, id), "{id} is open again");
        assert_eq!(description_of(cx, &r, id), None, "{id}");
    }
}

// A branch with no upstream can still be pushed: the push offers to publish it.
#[gpui_kit::test]
fn push_stays_open_for_a_branch_without_an_upstream(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(r.dir.path(), &["switch", "-q", "-c", "fresh"]);
    open_dialog(cx, &r);
    assert!(!locked(cx, &r, "branch-push"));
}

#[gpui_kit::test]
fn a_local_row_names_its_upstream_only_when_the_names_differ(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(
        r.dir.path(),
        &["branch", "--track", "work", "origin/feature"],
    );
    open_dialog(cx, &r);
    let work = row_of(cx, "work");
    assert_eq!(label_of(cx, &r, ("branch-row", work)), "work");
    assert_eq!(
        label_of(cx, &r, ("branch-upstream", work)),
        "origin/feature"
    );
    let main = row_of(cx, "main");
    assert!(!present(cx, r.win, ("branch-upstream", main)));
    // origin/feature is shown through `work`, so it has no row of its own.
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    let rows = picker.read_with(cx, |p, _| p.branches().len());
    assert_eq!(rows, 2);
}

/// Leaves an unsaved in-app edit on the collection, which the picker refuses to switch over.
fn unsaved_edit(cx: &mut TestAppContext, r: &Rig) {
    use apinata_app::command::{Command, Edit, Target};
    let root = r.dir.path().to_path_buf();
    r.ws.update(cx, |w, cx| {
        w.send(
            &root,
            Command::Edit {
                target: Target::Collection,
                edit: Edit::Docs("draft".into()),
            },
            cx,
        )
    });
    cx.run_until_parked();
    assert!(
        !r.ws
            .read_with(cx, |w, cx| w.unsaved(Some(&root), cx))
            .is_empty()
    );
}

#[gpui_kit::test]
fn an_unsaved_edit_shows_its_refusal_in_the_dialog_and_keeps_the_branch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    unsaved_edit(cx, &r);
    open_dialog(cx, &r);
    let ix = row_of(cx, "feature");
    click(cx, &r, ("branch-row", ix));
    wait_for(cx, "the refusal", |cx| present(cx, r.win, "branch-notice"));
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    assert_eq!(
        picker.read_with(cx, |p, _| p.notice().cloned()),
        Some(Notice::Unsaved)
    );
    assert_eq!(
        changes_buttons(cx, &r),
        1,
        "the refusal adds none of its own"
    );
    assert!(dialog_open(cx, &r));
    assert_eq!(
        sb.git(r.dir.path(), &["branch", "--show-current"]).trim(),
        "main"
    );
}

fn branch_of(sb: &Sandbox, r: &Rig) -> String {
    sb.git(r.dir.path(), &["branch", "--show-current"])
        .trim()
        .to_owned()
}

/// Opens the new-branch field from the dialog and types `name` into it.
fn name_new_branch(cx: &mut TestAppContext, r: &Rig, name: &str) {
    assert_eq!(label_of(cx, r, "branch-new"), "New branch from main…");
    click(cx, r, "branch-new");
    type_at_end(cx, r.win, None, "branch-new-name", name);
    frame(cx, r.win);
}

#[gpui_kit::test]
fn a_new_branch_keeps_the_uncommitted_changes(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    write(r.dir.path(), "a.txt", "edited\n");
    let status = sb.git(r.dir.path(), &["status", "--porcelain"]);
    open_dialog(cx, &r);
    name_new_branch(cx, &r, "topic");
    click(cx, &r, "branch-create");
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &r));
    assert_eq!(branch_of(&sb, &r), "topic");
    assert_eq!(sb.git(r.dir.path(), &["status", "--porcelain"]), status);
    assert_eq!(
        std::fs::read_to_string(r.dir.path().join("a.txt")).unwrap(),
        "edited\n"
    );
}

#[gpui_kit::test]
fn enter_in_the_name_field_creates_the_branch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    cx.update(apinata_app::keymap::init);
    open_dialog(cx, &r);
    name_new_branch(cx, &r, "topic");
    cx.update_window(r.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &r));
    assert_eq!(branch_of(&sb, &r), "topic");
}

#[gpui_kit::test]
fn an_invalid_or_taken_name_shows_the_refusal_and_stays_put(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(r.dir.path(), &["branch", "taken"]);
    for name in ["a..b", "taken"] {
        open_dialog(cx, &r);
        name_new_branch(cx, &r, name);
        click(cx, &r, "branch-create");
        wait_for(cx, "the refusal", |cx| present(cx, r.win, "branch-notice"));
        assert!(dialog_open(cx, &r), "{name}");
        assert_eq!(branch_of(&sb, &r), "main", "{name}");
        close_dialog(cx, &r);
    }
}

#[gpui_kit::test]
fn create_waits_for_a_name(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    open_dialog(cx, &r);
    assert!(
        !present(cx, r.win, "branch-new-name"),
        "the field waits for a click"
    );
    name_new_branch(cx, &r, "  ");
    assert!(locked(cx, &r, "branch-create"));
    click(cx, &r, "branch-new-cancel");
    assert!(!present(cx, r.win, "branch-new-name"));
    assert!(dialog_open(cx, &r));
}

#[gpui_kit::test]
fn a_short_list_has_no_filter(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    for i in 0..6 {
        sb.git(r.dir.path(), &["branch", &format!("topic-{i}")]);
    }
    open_dialog(cx, &r);
    assert!(!present(cx, r.win, "branch-filter"));
}

#[gpui_kit::test]
fn the_filter_narrows_a_long_list(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    for i in 0..8 {
        sb.git(r.dir.path(), &["branch", &format!("topic-{i}")]);
    }
    open_dialog(cx, &r);
    assert!(present(cx, r.win, "branch-filter"));
    let (feature, main, topic) = (
        row_of(cx, "feature"),
        row_of(cx, "main"),
        row_of(cx, "topic-3"),
    );
    type_at_end(cx, r.win, None, "branch-filter", "FEAT");
    frame(cx, r.win);
    assert!(
        present(cx, r.win, ("branch-row", feature)),
        "case is ignored"
    );
    assert!(!present(cx, r.win, ("branch-row", main)));
    assert!(!present(cx, r.win, ("branch-row", topic)));
}

#[gpui_kit::test]
fn a_filter_that_matches_nothing_says_so(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    for i in 0..8 {
        sb.git(r.dir.path(), &["branch", &format!("topic-{i}")]);
    }
    open_dialog(cx, &r);
    type_at_end(cx, r.win, None, "branch-filter", "nothing-like-this");
    frame(cx, r.win);
    assert_eq!(label_of(cx, &r, "branch-no-match"), branch_dialog::NO_MATCH);
}

fn has_branch(sb: &Sandbox, r: &Rig, name: &str) -> bool {
    !sb.git(r.dir.path(), &["branch", "--list", name])
        .trim()
        .is_empty()
}

/// Gives `topic` a commit of its own, so it is on no other branch, and goes back to `main`.
fn unmerged_topic(sb: &Sandbox, r: &Rig) {
    let dir = r.dir.path();
    sb.git(dir, &["switch", "-q", "-c", "topic"]);
    write(dir, "t.txt", "t\n");
    sb.commit_all(dir, "topic");
    sb.git(dir, &["switch", "-q", "main"]);
}

fn picker_idle(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| branch_dialog::current(cx))
        .is_some_and(|p| p.read_with(cx, |p, _| p.activity() == Activity::Idle))
}

#[gpui_kit::test]
fn deleting_a_branch_asks_first_then_offers_a_restore(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(
        r.dir.path(),
        &["branch", "-q", "--track", "topic", "origin/feature"],
    );
    let tip = sb.git(r.dir.path(), &["rev-parse", "topic"]);
    open_dialog(cx, &r);
    let ix = row_of(cx, "topic");
    assert_eq!(
        label_of(cx, &r, ("branch-delete", ix)),
        "Delete branch topic"
    );
    click(cx, &r, ("branch-delete", ix));
    assert_eq!(label_of(cx, &r, "confirm-dialog"), "Delete branch topic?");
    answer_confirm(cx, "confirm-delete");
    wait_for(cx, "the branch to go", |cx| {
        picker_idle(cx) && !has_branch(&sb, &r, "topic")
    });
    frame(cx, r.win);
    assert!(dialog_open(cx, &r), "the dialog stays open after a delete");
    assert_eq!(
        label_of(cx, &r, "branch-notice"),
        format!("Deleted topic (was {})", &tip[..7])
    );
    click(cx, &r, "branch-restore");
    wait_for(cx, "the branch to come back", |cx| {
        picker_idle(cx) && has_branch(&sb, &r, "topic")
    });
    assert_eq!(sb.git(r.dir.path(), &["rev-parse", "topic"]), tip);
    assert_eq!(
        sb.git(
            r.dir.path(),
            &["rev-parse", "--abbrev-ref", "topic@{upstream}"]
        )
        .trim(),
        "origin/feature"
    );
}

#[gpui_kit::test]
fn the_current_and_remote_only_rows_have_no_delete_button(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    open_dialog(cx, &r);
    let (main, feature) = (row_of(cx, "main"), row_of(cx, "feature"));
    assert!(!present(cx, r.win, ("branch-delete", main)));
    assert!(!present(cx, r.win, ("branch-delete", feature)));
}

#[gpui_kit::test]
fn an_unmerged_branch_asks_again_and_cancel_keeps_it(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    unmerged_topic(&sb, &r);
    open_dialog(cx, &r);
    let ix = row_of(cx, "topic");
    click(cx, &r, ("branch-delete", ix));
    answer_confirm(cx, "confirm-delete");
    wait_for(cx, "the second prompt", |cx| {
        confirm_window(cx).is_some_and(|win| {
            cx.update_window(win, |_, w, _| {
                w.try_find("confirm-dialog")
                    .and_then(|e| e.label().map(str::to_owned))
            })
            .unwrap()
            .as_deref()
                == Some("topic has commits that are on no other branch. Delete anyway?")
        })
    });
    assert_eq!(
        label_of(cx, &r, "confirm-detail"),
        "Those commits will be lost."
    );
    answer_confirm(cx, "confirm-cancel");
    wait_for(cx, "the picker to settle", picker_idle);
    assert!(has_branch(&sb, &r, "topic"), "Cancel keeps the branch");
    assert!(dialog_open(cx, &r));
    click(cx, &r, ("branch-delete", ix));
    answer_confirm(cx, "confirm-delete");
    wait_for(cx, "the second prompt", |cx| {
        confirm_window(cx).is_some_and(|win| {
            cx.update_window(win, |_, w, _| w.try_find("confirm-delete-anyway").is_some())
                .unwrap()
        })
    });
    answer_confirm(cx, "confirm-delete-anyway");
    wait_for(cx, "the branch to go", |cx| {
        picker_idle(cx) && !has_branch(&sb, &r, "topic")
    });
}

#[gpui_kit::test]
fn delete_on_a_focused_row_asks_to_delete_that_branch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    cx.update(apinata_app::keymap::init);
    sb.git(r.dir.path(), &["branch", "topic"]);
    open_dialog(cx, &r);
    let ix = row_of(cx, "topic");
    key_on(cx, r.win, ("branch-row", ix), "delete");
    assert!(confirm_open(cx));
    assert_eq!(label_of(cx, &r, "confirm-dialog"), "Delete branch topic?");
    answer_confirm(cx, "confirm-cancel");
    assert!(has_branch(&sb, &r, "topic"));
}

#[gpui_kit::test]
fn the_kind_choice_shows_local_or_remote_rows(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(r.dir.path(), &["branch", "topic"]);
    open_dialog(cx, &r);
    let (main, topic, feature) = (
        row_of(cx, "main"),
        row_of(cx, "topic"),
        row_of(cx, "feature"),
    );
    assert!(present(cx, r.win, "branch-kind"));
    click(cx, &r, "branch-kind-local");
    assert!(present(cx, r.win, ("branch-row", main)));
    assert!(present(cx, r.win, ("branch-row", topic)));
    assert!(!present(cx, r.win, ("branch-row", feature)));
    click(cx, &r, "branch-kind-remote");
    assert!(!present(cx, r.win, ("branch-row", topic)));
    assert!(present(cx, r.win, ("branch-row", feature)));
    assert_eq!(label_of(cx, &r, ("branch-row", main)), "origin/main");
    click(cx, &r, ("branch-row", feature));
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &r));
    assert_eq!(
        sb.git(r.dir.path(), &["branch", "--show-current"]).trim(),
        "feature",
        "a remote row still switches"
    );
}

#[gpui_kit::test]
fn the_kind_choice_and_the_text_filter_apply_together(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    for i in 0..8 {
        sb.git(r.dir.path(), &["branch", &format!("topic-{i}")]);
    }
    open_dialog(cx, &r);
    let (topic, other) = (row_of(cx, "topic-3"), row_of(cx, "topic-4"));
    type_at_end(cx, r.win, None, "branch-filter", "topic-3");
    frame(cx, r.win);
    click(cx, &r, "branch-kind-local");
    assert!(present(cx, r.win, ("branch-row", topic)));
    assert!(!present(cx, r.win, ("branch-row", other)));
    click(cx, &r, "branch-kind-remote");
    assert_eq!(label_of(cx, &r, "branch-no-match"), branch_dialog::NO_MATCH);
}

#[gpui_kit::test]
fn a_repository_with_one_kind_has_no_kind_choice(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(r.dir.path(), &["remote", "remove", "origin"]);
    open_dialog(cx, &r);
    assert!(!present(cx, r.win, "branch-kind"));
}

// Under Remote a tracking branch is labelled by its remote name, so a delete there would read
// as deleting the remote branch; only rows labelled with the local name offer it.
#[gpui_kit::test]
fn the_remote_view_offers_no_delete(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    cx.update(apinata_app::keymap::init);
    sb.git(
        r.dir.path(),
        &["branch", "-q", "--track", "topic", "origin/feature"],
    );
    open_dialog(cx, &r);
    let ix = row_of(cx, "topic");
    click(cx, &r, "branch-kind-local");
    assert!(present(cx, r.win, ("branch-delete", ix)), "Local offers it");
    click(cx, &r, "branch-kind-remote");
    assert!(present(cx, r.win, ("branch-row", ix)));
    assert!(!present(cx, r.win, ("branch-delete", ix)));
    key_on(cx, r.win, ("branch-row", ix), "delete");
    assert!(
        !confirm_open(cx),
        "Delete on a remote-labelled row asks nothing"
    );
    assert!(has_branch(&sb, &r, "topic"));
}

#[gpui_kit::test]
fn the_first_delete_prompt_says_the_branch_can_be_restored(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    unmerged_topic(&sb, &r);
    open_dialog(cx, &r);
    let ix = row_of(cx, "topic");
    click(cx, &r, ("branch-delete", ix));
    assert_eq!(
        label_of(cx, &r, "confirm-detail"),
        "You can restore it from this dialog right after."
    );
    answer_confirm(cx, "confirm-cancel");
}

// Restore is a small button at the right end of the notice's own line.
#[gpui_kit::test]
fn restore_sits_at_the_end_of_the_deleted_notice_line(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    sb.git(r.dir.path(), &["branch", "topic"]);
    open_dialog(cx, &r);
    let ix = row_of(cx, "topic");
    click(cx, &r, ("branch-delete", ix));
    answer_confirm(cx, "confirm-delete");
    wait_for(cx, "the branch to go", |cx| {
        picker_idle(cx) && !has_branch(&sb, &r, "topic")
    });
    frame(cx, r.win);
    cx.update_window(r.win, |_, w, cx| {
        w.render_frame(cx);
        let notice = w.find("branch-notice").bounds();
        let button = w.find("branch-restore").bounds();
        let body = w.find("branch-dialog").bounds();
        assert!(
            button.top() < notice.bottom() && notice.top() < button.bottom(),
            "{button:?} shares a line with {notice:?}"
        );
        assert!(
            button.left() >= notice.right(),
            "{button:?} after {notice:?}"
        );
        assert!(
            button.size.width * 2. < body.size.width,
            "{button:?} is a small button in {body:?}"
        );
        assert!(
            body.right() - button.right() <= gpui_kit::px(16.),
            "{button:?} is right-aligned in {body:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_new_branch_name_marks_hidden_characters(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    open_dialog(cx, &r);
    click(cx, &r, "branch-new");
    assert_marks_hidden(cx, r.win, "branch-new-name");
}

// The name comes from a cloned file, and a direction override would turn the way out around.
#[gpui_kit::test]
fn a_refusal_marks_hidden_characters_in_the_name(cx: &mut TestAppContext) {
    use apinata_app::command::{Command, Target};

    let sb = Sandbox::new();
    let r = rig(cx, &sb, |_| {});
    let root = r.dir.path().to_path_buf();
    let text = "opencollection: 1.0.0\ninfo:\n  name: \"c\\u202Ed\"\n";
    write(&root, "opencollection.yml", text);
    let file = root.join("opencollection.yml");
    crate::unsaved_state::apply(cx, &r.ws, &root, Command::Reload(vec![file]));
    crate::unsaved_state::replace_secret(cx, &r.ws, &root, &Target::Collection);
    open_dialog(cx, &r);
    let ix = row_of(cx, "feature");
    click(cx, &r, ("branch-row", ix));
    wait_for(cx, "the refusal", |cx| present(cx, r.win, "branch-notice"));
    assert_eq!(
        label_of(cx, &r, "branch-notice"),
        "\"c\u{fffd}d\" has a secret that is not stored yet; save it or discard its changes first"
    );
}
