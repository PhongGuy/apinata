//! The branch picker in the real app: label, chevron, palette command, closing the collection.

use crate::git_support::{Sandbox, path_with};
use crate::support::*;

use apinata_app::app_menu::app_menu_index;
use apinata_app::branch_dialog;
use apinata_app::changes_dialog;
use apinata_app::shell::{ShowChanges, SwitchBranch};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Focusable as _, TestAppContext};

/// The real app over a clone of the sandbox origin, git on; `prep` runs after the origin exists
/// and before the clone.
pub fn app(
    cx: &mut TestAppContext,
    sb: &Sandbox,
    prep: impl FnOnce(&Sandbox),
) -> (tempfile::TempDir, Started) {
    // The picker runs git on its own threads, which the test scheduler must tolerate.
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
    let s = started(cx, &dir);
    let options = sb.options();
    s.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    let root = s.root.clone();
    wait_for(cx, "the first git status", |cx| {
        s.ws.read_with(cx, |w, _| w.git_changes(&root).is_some())
    });
    frame(cx, s.win);
    (dir, s)
}

fn chevron(cx: &mut TestAppContext, s: &Started) -> bool {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        w.within("title-bar")
            .try_find("git-branch-chevron")
            .is_some()
    })
    .unwrap()
}

fn label(cx: &mut TestAppContext, s: &Started) -> Option<String> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        w.within("title-bar")
            .try_find("git-label")
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

pub fn open_picker(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| {
        w.within("title-bar").click("git-branch-chevron", cx)
    })
    .unwrap();
    wait_for(cx, "the branch list", |cx| {
        cx.update(|cx| branch_dialog::current(cx))
            .is_some_and(|p| p.read_with(cx, |p, _| !p.branches().is_empty()))
    });
    frame(cx, s.win);
}

fn click_row(cx: &mut TestAppContext, s: &Started, name: &str) {
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    let ix = picker.read_with(cx, |p, _| {
        // `remote/name` picks the remote-only row; a bare name picks the local branch first.
        let rows = p.branches();
        let remote = |b: &apinata_core::Branch| {
            b.local.is_none()
                && b.upstream
                    .as_ref()
                    .is_some_and(|u| format!("{}/{}", u.remote, u.name) == name)
        };
        rows.iter()
            .position(remote)
            .or_else(|| rows.iter().position(|b| b.local.as_deref() == Some(name)))
            .or_else(|| {
                rows.iter().position(|b| {
                    b.local.is_none() && b.upstream.as_ref().is_some_and(|u| u.name == name)
                })
            })
            .expect("listed")
    });
    cx.update_window(s.win, |_, w, cx| w.click(("branch-row", ix), cx))
        .unwrap();
    frame(cx, s.win);
}

fn dialog_open(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

fn toasts(cx: &mut TestAppContext, s: &Started) -> usize {
    cx.update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

#[gpui_kit::test]
fn the_chevron_sits_beside_the_label_in_a_repository(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    assert!(chevron(cx, &s));
    assert_eq!(label(cx, &s).as_deref(), Some("main"));
}

// Whether the Changes dialog is up on its no-changes text.
fn changes_say_nothing_changed(cx: &mut TestAppContext, s: &Started) -> bool {
    frame(cx, s.win);
    let text = cx
        .update_window(s.win, |_, w, _| {
            (w.try_find("changes-empty")).and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    cx.update(|cx| changes_dialog::current(cx)).is_some()
        && text.as_deref() == Some("No changes since the last commit")
}

// Clicks the chevron, then the branch dialog's Open changes button.
fn chevron_then_open_changes(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| {
        w.within("title-bar").click("git-branch-chevron", cx)
    })
    .unwrap();
    wait_for(cx, "the branch dialog", |cx| {
        present(cx, s.win, "branch-open-changes")
    });
    cx.update_window(s.win, |_, w, cx| w.click("branch-open-changes", cx))
        .unwrap();
    frame(cx, s.win);
}

// A clean repository draws no changed-file count, so Show changes goes through the chevron.
#[gpui_kit::test]
fn in_a_clean_repository_the_chevron_leads_to_the_changes(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    assert_eq!(label(cx, &s).as_deref(), Some("main"), "nothing changed");
    chevron_then_open_changes(cx, &s);
    assert!(cx.update(|cx| branch_dialog::current(cx)).is_none());
    assert!(changes_say_nothing_changed(cx, &s));
}

// A reftable repository's HEAD names no branch, so a clean one has no label text at all; the
// chevron is still drawn and still leads to both git dialogs.
#[gpui_kit::test]
fn a_clean_repository_with_no_head_label_keeps_the_chevron(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let sb = Sandbox::new();
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://127.0.0.1:9/a")),
    ]);
    sb.git(
        col.path(),
        &["init", "-q", "-b", "main", "--ref-format=reftable"],
    );
    sb.commit_all(col.path(), "init");
    let s = started(cx, &col);
    let options = sb.options();
    s.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    let root = s.root.clone();
    wait_for(cx, "the first git status", |cx| {
        s.ws.read_with(cx, |w, _| w.git_changes(&root).is_some())
    });
    assert_eq!(
        apinata_app::git_head::branch_label(&s.root),
        None,
        "the head names no branch"
    );
    assert_eq!(label(cx, &s), None, "no label text");
    assert!(chevron(cx, &s), "the chevron is drawn");
    chevron_then_open_changes(cx, &s);
    assert!(changes_say_nothing_changed(cx, &s));
    assert_eq!(toasts(cx, &s), 0);
}

#[gpui_kit::test]
fn a_collection_outside_a_repository_has_no_chevron(cx: &mut TestAppContext) {
    let plain = collection();
    let p = started(cx, &plain);
    assert!(!chevron(cx, &p));
}

#[gpui_kit::test]
fn switching_updates_the_label_without_a_notice(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    open_picker(cx, &s);
    click_row(cx, &s, "feature");
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &s));
    assert_eq!(label(cx, &s).as_deref(), Some("feature"));
    assert_eq!(toasts(cx, &s), 0);
}

#[gpui_kit::test]
fn a_branch_tracking_another_upstream_switches_with_one_notice(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (dir, s) = app(cx, &sb, |_| {});
    sb.git(dir.path(), &["branch", "--track", "feature", "origin/main"]);
    open_picker(cx, &s);
    click_row(cx, &s, "origin/feature");
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &s));
    assert_eq!(label(cx, &s).as_deref(), Some("feature"));
    assert_eq!(toasts(cx, &s), 1);
}

#[gpui_kit::test]
fn a_branch_without_the_collection_closes_it_with_one_notice(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |sb| {
        let seed = sb.path().join("seed");
        sb.git(&seed, &["switch", "-q", "-c", "nocol", "main"]);
        sb.git(&seed, &["rm", "-q", "opencollection.yml"]);
        sb.commit_all(&seed, "no collection");
        sb.git(&seed, &["push", "-q", "origin", "nocol"]);
    });
    open_picker(cx, &s);
    click_row(cx, &s, "nocol");
    wait_for(cx, "the collection to close", |cx| {
        s.ws.read_with(cx, |w, _| w.collections().is_empty())
    });
    assert!(!dialog_open(cx, &s));
    assert_eq!(toasts(cx, &s), 1);
}

#[gpui_kit::test]
fn the_palette_command_opens_the_picker(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.dispatch_action(Box::new(SwitchBranch), cx);
    })
    .unwrap();
    frame(cx, s.win);
    assert!(dialog_open(cx, &s));
}

#[gpui_kit::test]
fn the_palette_command_explains_when_there_is_no_repository(cx: &mut TestAppContext) {
    let plain = collection();
    let p = started(cx, &plain);
    let shell = p.shell.clone();
    cx.update_window(p.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.dispatch_action(Box::new(SwitchBranch), cx);
    })
    .unwrap();
    frame(cx, p.win);
    assert!(!dialog_open(cx, &p));
    assert_eq!(toasts(cx, &p), 1);
}

/// `app` under a git whose `switch` first blocks on a latch, then runs the real git and
/// exits with `exit_code`.
fn latched_app(
    cx: &mut TestAppContext,
    sb: &Sandbox,
    exit_code: u8,
) -> (tempfile::TempDir, Started, std::path::PathBuf) {
    let body = format!(
        "#!/bin/sh\ndir=${{0%/*}}\ncase \"$*\" in\n*\" switch \"*)\n  : > \"$dir/reached\"\n  \
         while [ ! -e \"$dir/release\" ]; do sleep 0.02; done\n  /usr/bin/git \"$@\"\n  \
         exit {exit_code} ;;\nesac\nexec /usr/bin/git \"$@\"\n"
    );
    let bin = sb.fake_git("latched-shell", &body);
    let (dir, s) = app(cx, sb, |_| {});
    let options = sb.options().env("PATH", path_with(&bin));
    s.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    (dir, s, bin)
}

fn start_held_switch(cx: &mut TestAppContext, s: &Started, bin: &std::path::Path) {
    open_picker(cx, s);
    click_row(cx, s, "feature");
    wait_for(cx, "git to reach the checkout", |_| {
        bin.join("reached").is_file()
    });
}

#[gpui_kit::test]
fn a_slow_switch_updates_the_label_when_it_ends(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s, bin) = latched_app(cx, &sb, 0);
    start_held_switch(cx, &s, &bin);
    assert_eq!(label(cx, &s).as_deref(), Some("main"));
    release_git(&bin);
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &s));
    assert_eq!(label(cx, &s).as_deref(), Some("feature"));
}

#[gpui_kit::test]
fn a_switch_whose_reload_times_out_still_updates_the_label(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s, bin) = latched_app(cx, &sb, 0);
    // Reopen the collection with an actor that can be stalled.
    let stall = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.close(&root, cx);
        w.set_open_faults(apinata_app::actor::Faults {
            stall: Some(stall.clone()),
            ..Default::default()
        });
        w.open(root.clone(), cx);
    });
    cx.run_until_parked();
    frame(cx, s.win);
    start_held_switch(cx, &s, &bin);
    stall.store(true, std::sync::atomic::Ordering::SeqCst);
    release_git(&bin);
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    wait_for(cx, "git to finish", |cx| {
        picker.read_with(cx, |p, _| p.current() == Some("feature"))
    });
    cx.executor()
        .advance_clock(apinata_app::branch_picker::RELOAD_BOUND * 2);
    wait_for(cx, "the picker to be idle", |cx| {
        picker.read_with(cx, |p, _| {
            p.activity() == apinata_app::branch_picker::Activity::Idle
        })
    });
    assert_eq!(label(cx, &s).as_deref(), Some("feature"));
    stall.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Git moved HEAD before it exited non-zero, so the switch landed and is not a failure.
#[gpui_kit::test]
fn a_switch_that_exits_non_zero_after_moving_head_counts_as_switched(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s, bin) = latched_app(cx, &sb, 1);
    start_held_switch(cx, &s, &bin);
    release_git(&bin);
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &s));
    assert_eq!(label(cx, &s).as_deref(), Some("feature"));
    assert_eq!(toasts(cx, &s), 0);
}

#[gpui_kit::test]
fn a_checkout_outside_the_app_moves_the_label_with_the_count(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (dir, s) = app(cx, &sb, |_| {});
    // The sandbox app has no watcher; turn the real one on and let its first reload settle.
    s.ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx)
    });
    let root = s.root.clone();
    wait_for(cx, "the watcher's first reload", |cx| {
        ws_snap(cx, &s.ws, &root).seq >= 2
    });
    assert_eq!(label(cx, &s).as_deref(), Some("main"));
    let runs = s.ws.read_with(cx, |w, _| w.git_runs(&root));
    // Only HEAD moves; the window is never re-activated.
    sb.git(dir.path(), &["switch", "-q", "feature"]);
    wait_for(cx, "the label to follow HEAD", |cx| {
        label(cx, &s).as_deref() == Some("feature")
    });
    // The count was re-read by a run that finished no later than the label update.
    assert!(s.ws.read_with(cx, |w, _| w.git_runs(&root)) > runs);
    assert!(s.ws.read_with(cx, |w, _| w.git_changes(&root).is_some()));
}

fn picker_open(cx: &mut TestAppContext, s: &Started) -> bool {
    frame(cx, s.win);
    dialog_open(cx, s) && cx.update(|cx| branch_dialog::current(cx)).is_some()
}

fn opens_by(cx: &mut TestAppContext, key: &str) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    tab_to(cx, s.win, "git-branch");
    cx.update_window(s.win, |_, w, cx| w.press(key, cx))
        .unwrap();
    assert!(picker_open(cx, &s), "{key} opens the branch dialog");
}

#[gpui_kit::test]
fn enter_on_the_clean_label_opens_the_branch_dialog(cx: &mut TestAppContext) {
    opens_by(cx, "enter");
}

#[gpui_kit::test]
fn space_on_the_clean_label_opens_the_branch_dialog(cx: &mut TestAppContext) {
    opens_by(cx, "space");
}

#[gpui_kit::test]
fn picking_a_local_only_branch_updates_the_label_without_a_notice(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (dir, s) = app(cx, &sb, |_| {});
    sb.git(dir.path(), &["branch", "topic", "main"]);
    open_picker(cx, &s);
    click_row(cx, &s, "topic");
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &s));
    assert_eq!(label(cx, &s).as_deref(), Some("topic"));
    assert_eq!(toasts(cx, &s), 0);
}

#[gpui_kit::test]
fn an_unsaved_edit_refuses_a_switch_from_the_title_bar_picker(cx: &mut TestAppContext) {
    use apinata_app::command::{Command, Edit, Target};
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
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
    open_picker(cx, &s);
    click_row(cx, &s, "feature");
    wait_for(cx, "the refusal", |cx| present(cx, s.win, "branch-notice"));
    assert!(dialog_open(cx, &s));
    assert_eq!(label(cx, &s).as_deref(), Some("main"));
    assert!(!s.ws.read_with(cx, |w, _| w.collections().is_empty()));
    assert_eq!(toasts(cx, &s), 0);
}

// Opens the command palette, types `query` and returns the labels of the rows it lists.
pub fn palette_rows(cx: &mut TestAppContext, s: &Started, query: &str) -> Vec<String> {
    cx.simulate_keystrokes(s.win, &key("shift-p"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input(query, cx))
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        gpui_kit::base::test_support::snapshots(w)
            .iter()
            .filter(|n| n.role() == Some(gpui_kit::Role::ListBoxOption))
            .filter_map(|n| n.label().map(str::to_owned))
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
fn searching_git_in_the_palette_lists_the_git_commands(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    let mut rows = palette_rows(cx, &s, "git");
    rows.sort();
    assert_eq!(
        rows,
        [
            "Clone repository…",
            "Pull from remote",
            "Push to remote",
            "Show changes…",
            "Switch branch…"
        ]
    );
}

#[gpui_kit::test]
fn outside_a_repository_the_palette_leaves_out_switch_branch(cx: &mut TestAppContext) {
    let plain = collection();
    let p = started(cx, &plain);
    assert_eq!(palette_rows(cx, &p, "git"), ["Clone repository…"]);
    // Leaving it out of a search for its own name too keeps the palette consistent.
    cx.simulate_keystrokes(p.win, "escape");
    frame(cx, p.win);
    assert!(palette_rows(cx, &p, "switch branch").is_empty());
    cx.simulate_keystrokes(p.win, "escape");
    frame(cx, p.win);
    assert!(palette_rows(cx, &p, "show changes").is_empty());
}

#[gpui_kit::test]
fn searching_commit_in_the_palette_finds_show_changes(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    assert_eq!(palette_rows(cx, &s, "commit"), ["Show changes…"]);
}

#[gpui_kit::test]
fn the_show_changes_command_opens_the_changes_dialog(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.dispatch_action(Box::new(ShowChanges), cx);
    })
    .unwrap();
    frame(cx, s.win);
    assert!(cx.update(|cx| changes_dialog::current(cx)).is_some());
}

#[gpui_kit::test]
fn the_show_changes_command_explains_when_there_is_no_repository(cx: &mut TestAppContext) {
    let plain = collection();
    let p = started(cx, &plain);
    let shell = p.shell.clone();
    cx.update_window(p.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.dispatch_action(Box::new(ShowChanges), cx);
    })
    .unwrap();
    frame(cx, p.win);
    assert!(!dialog_open(cx, &p));
    assert_eq!(toasts(cx, &p), 1);
}

// The repository entries left the app menu for the title bar's git label. Outside a
// repository that label is not drawn, so there is no control to press for nothing.
#[gpui_kit::test]
fn outside_a_repository_no_control_offers_the_repository_entries(cx: &mut TestAppContext) {
    let plain = collection();
    let p = started(cx, &plain);
    for action in [&SwitchBranch as &dyn gpui_kit::Action, &ShowChanges] {
        assert_eq!(app_menu_index(action), None, "{}", action.name());
    }
    frame(cx, p.win);
    cx.update_window(p.win, |_, w, _| {
        let bar = w.within("title-bar");
        for id in ["git-branch", "git-branch-chevron", "git-changes"] {
            assert!(bar.try_find(id).is_none(), "{id} is not drawn");
        }
    })
    .unwrap();
    assert_eq!(toasts(cx, &p), 0);
}

#[gpui_kit::test]
fn in_a_repository_the_chevron_switches_branch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    cx.update_window(s.win, |_, w, cx| {
        w.within("title-bar").click("git-branch-chevron", cx)
    })
    .unwrap();
    frame(cx, s.win);
    assert!(cx.update(|cx| branch_dialog::current(cx)).is_some());
}

#[gpui_kit::test]
fn the_branch_name_and_chevron_say_they_switch_branch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = app(cx, &sb, |_| {});
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        let bar = w.within("title-bar");
        // The name can be cut short, so its tip names the branch in full.
        let tips = [
            ("git-branch", "Switch branch (main)"),
            ("git-branch-chevron", "Switch branch…"),
        ];
        for (id, tip) in tips {
            assert_eq!(bar.find(id).description(), Some(tip), "{id}");
        }
    })
    .unwrap();
}

#[cfg(unix)]
#[gpui_kit::test]
fn the_notice_about_an_old_file_stays(cx: &mut TestAppContext) {
    use crate::git_support::write;
    let sb = Sandbox::new();
    let (dir, s) = app(cx, &sb, |sb| {
        let seed = sb.path().join("seed");
        sb.git(&seed, &["switch", "-q", "main"]);
        write(&seed, "ro/gone.txt", "g\n");
        sb.commit_all(&seed, "gone");
        sb.git(&seed, &["push", "-q", "origin", "main"]);
    });
    let _guard = ModeGuard::set(dir.path().join("ro"), 0o555);
    open_picker(cx, &s);
    click_row(cx, &s, "feature");
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &s));
    assert_eq!(toasts(cx, &s), 1);
    for _ in 0..3 {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(10));
        frame(cx, s.win);
    }
    assert_eq!(toasts(cx, &s), 1);
}

// The file core writes later comes in like any change on disk, beside the person's own edit.
#[cfg(unix)]
#[gpui_kit::test]
fn a_file_written_after_the_switch_reaches_its_open_tab(cx: &mut TestAppContext) {
    use crate::git_support::write;
    use apinata_app::command::{Command, Edit, Target};
    let sb = Sandbox::new();
    let (dir, s) = app(cx, &sb, |sb| {
        let seed = sb.path().join("seed");
        write(&seed, "ro/r.yml", &request("r", "http://feature/"));
        sb.commit_all(&seed, "r on feature");
        sb.git(&seed, &["push", "-q", "origin", "feature"]);
        sb.git(&seed, &["switch", "-q", "main"]);
        write(&seed, "ro/r.yml", &request("r", "http://main/"));
        sb.commit_all(&seed, "r on main");
        sb.git(&seed, &["push", "-q", "origin", "main"]);
    });
    let root = s.root.clone();
    let first = ws_snap(cx, &s.ws, &root).seq;
    s.ws.update(cx, |w, cx| {
        w.set_watch_factory(Some(apinata_app::watch::set::notify_factory()), cx);
        w.open_item(&root, ip("ro/r.yml"), false, cx);
    });
    wait_for(cx, "the watcher's first reload", |cx| {
        ws_snap(cx, &s.ws, &root).seq > first
    });
    let url = |cx: &mut TestAppContext| {
        s.ws.read_with(cx, |w, cx| {
            w.request(&root, &ip("ro/r.yml"), cx).map(|v| v.url.clone())
        })
    };
    let guard = ModeGuard::set(dir.path().join("ro"), 0o555);
    open_picker(cx, &s);
    click_row(cx, &s, "feature");
    wait_for(cx, "the dialog to close", |cx| !dialog_open(cx, &s));
    assert_eq!(url(cx).as_deref(), Some("http://main/"));
    let edit = Command::Edit {
        target: Target::Collection,
        edit: Edit::Docs("mine".into()),
    };
    s.ws.update(cx, |w, cx| w.send(&root, edit, cx));
    cx.run_until_parked();
    guard.restore();
    apinata_core::settle_move(&root, &sb.options()).unwrap();
    wait_for(cx, "the tab to show the file", |cx| {
        url(cx).as_deref() == Some("http://feature/")
    });
    let unsaved = s.ws.read_with(cx, |w, cx| w.unsaved(Some(&root), cx));
    assert_eq!(unsaved.len(), 1, "the edit stays");
}
