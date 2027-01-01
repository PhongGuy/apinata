//! The branch picker model over a clone of a local bare repository.

use crate::git_support::{Sandbox, path_with, wait_gone, write};
use crate::support::*;

use std::cell::RefCell;
use std::rc::Rc;

use apinata_app::branch_picker::{Activity, BranchPicker, Notice, PickerEvent};
use apinata_app::command::{Command, Edit, Target};
use apinata_app::session::Session;
use apinata_app::workspace::{Workspace, WorkspaceEvent};
use apinata_core::Branch;
use gpui_kit::{AppContext as _, Entity, TestAppContext};

struct Rig {
    sb: Sandbox,
    dir: tempfile::TempDir,
    ws: Entity<Workspace>,
    picker: Entity<BranchPicker>,
    events: Rc<RefCell<Vec<PickerEvent>>>,
}

/// A clone of the sandbox origin (on `main`) opened as a collection, with git on; `prep` runs
/// after the origin exists and before the clone.
fn rig(
    cx: &mut TestAppContext,
    sb: Sandbox,
    options: apinata_core::GitOptions,
    prep: impl FnOnce(&Sandbox),
) -> Rig {
    rig_with(cx, sb, options, apinata_app::actor::Faults::default(), prep)
}

/// `rig`, with actor faults on the collection it opens.
fn rig_with(
    cx: &mut TestAppContext,
    sb: Sandbox,
    options: apinata_core::GitOptions,
    faults: apinata_app::actor::Faults,
    prep: impl FnOnce(&Sandbox),
) -> Rig {
    init(cx);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let bare = sb.origin();
    prep(&sb); // origin() runs once; extra branches are pushed from its seed work tree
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
    ws.update(cx, |w, cx| {
        w.set_open_faults(faults);
        w.set_git(Some(options), cx)
    });
    let root = dir.path().to_path_buf();
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    let picker = {
        let ws = ws.clone();
        cx.new(|cx| BranchPicker::new(ws, root, cx))
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|cx| {
        cx.subscribe(&picker, move |_, e: &PickerEvent, _| {
            sink.borrow_mut().push(e.clone())
        })
        .detach()
    });
    let rig = Rig {
        sb,
        dir,
        ws,
        picker,
        events,
    };
    idle(cx, &rig);
    rig
}

fn idle(cx: &mut TestAppContext, r: &Rig) {
    wait_for(cx, "the picker to be idle", |cx| {
        r.picker
            .read_with(cx, |p, _| p.activity() == Activity::Idle)
    });
}

/// Each listed row as (local, upstream `remote/name`, head).
fn rows(cx: &mut TestAppContext, r: &Rig) -> Vec<(Option<String>, Option<String>, bool)> {
    r.picker.read_with(cx, |p, _| {
        p.branches()
            .iter()
            .map(|b| {
                let up = b
                    .upstream
                    .as_ref()
                    .map(|u| format!("{}/{}", u.remote, u.name));
                (b.local.clone(), up, b.head)
            })
            .collect()
    })
}

/// The branch names on offer: a local row's name or a remote-only row's branch name.
fn names(cx: &mut TestAppContext, r: &Rig) -> Vec<String> {
    rows(cx, r)
        .into_iter()
        .filter_map(|(local, up, _)| local.or_else(|| Some(up?.rsplit('/').next()?.to_owned())))
        .collect()
}

/// The remote-only row of `origin/<name>`.
fn find(cx: &mut TestAppContext, r: &Rig, name: &str) -> Branch {
    r.picker.read_with(cx, |p, _| {
        p.branches()
            .iter()
            .find(|b| b.local.is_none() && b.upstream.as_ref().is_some_and(|u| u.name == name))
            .cloned()
            .expect("listed")
    })
}

/// The row of local branch `name`.
fn find_local(cx: &mut TestAppContext, r: &Rig, name: &str) -> Branch {
    r.picker.read_with(cx, |p, _| {
        p.branches()
            .iter()
            .find(|b| b.local.as_deref() == Some(name))
            .cloned()
            .expect("listed")
    })
}

/// Pushes a new branch `name` from the seed work tree, optionally removing the collection file.
fn push_branch(sb: &Sandbox, name: &str, drop_collection: bool) {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "-c", name, "main"]);
    if drop_collection {
        sb.git(&seed, &["rm", "-q", "opencollection.yml"]);
    } else {
        write(&seed, &format!("{name}.txt"), "x\n");
    }
    sb.commit_all(&seed, name);
    sb.git(&seed, &["push", "-q", "origin", name]);
}

#[gpui_kit::test]
fn it_lists_local_branches_then_untracked_remote_ones(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let some = |s: &str| Some(s.to_owned());
    assert_eq!(
        rows(cx, &r),
        [
            (some("main"), some("origin/main"), true),
            (None, some("origin/feature"), false)
        ]
    );
    assert_eq!(
        r.picker
            .read_with(cx, |p, _| p.current().map(str::to_owned))
            .as_deref(),
        Some("main")
    );
}

#[gpui_kit::test]
fn fetch_finds_a_branch_pushed_after_the_clone(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    push_branch(&r.sb, "later", false);
    assert!(names(cx, &r).iter().all(|n| n != "later"));
    r.picker.update(cx, |p, cx| p.fetch(cx));
    idle(cx, &r);
    assert!(names(cx, &r).iter().any(|n| n == "later"));
    assert_eq!(r.picker.read_with(cx, |p, _| p.notice().cloned()), None);
}

#[gpui_kit::test]
fn switching_creates_a_tracking_branch_and_reports_it(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    assert_eq!(
        r.picker
            .read_with(cx, |p, _| p.current().map(str::to_owned))
            .as_deref(),
        Some("feature")
    );
    assert!(r.dir.path().join("b.txt").is_file());
    assert_eq!(
        *r.events.borrow(),
        [PickerEvent::Switched {
            branch: "feature".into(),
            left: None,
        }]
    );
    assert_eq!(
        r.sb.git(
            r.dir.path(),
            &["rev-parse", "--abbrev-ref", "feature@{upstream}"]
        )
        .trim(),
        "origin/feature"
    );
}

#[gpui_kit::test]
fn a_local_branch_tracking_another_branch_switches_and_says_so(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    r.sb.git(
        r.dir.path(),
        &["branch", "--track", "feature", "origin/main"],
    );
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    assert_eq!(
        r.picker
            .read_with(cx, |p, _| p.current().map(str::to_owned))
            .as_deref(),
        Some("feature")
    );
    assert_eq!(
        *r.events.borrow(),
        [PickerEvent::Switched {
            branch: "feature".into(),
            left: None,
        }]
    );
    let notice = r.picker.read_with(cx, |p, _| p.notice().cloned());
    assert_eq!(
        notice.as_ref().map(Notice::text),
        Some("feature tracks origin/main, not origin/feature; its upstream was left as is.")
    );
    assert_eq!(
        r.sb.git(
            r.dir.path(),
            &["rev-parse", "--abbrev-ref", "feature@{upstream}"]
        )
        .trim(),
        "origin/main"
    );
}

#[gpui_kit::test]
fn a_dirty_tree_refuses_the_switch_and_changes_nothing(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    write(r.dir.path(), "a.txt", "mine\n");
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    assert_eq!(
        r.picker.read_with(cx, |p, _| p.notice().cloned()),
        Some(Notice::Dirty)
    );
    assert_eq!(
        r.picker
            .read_with(cx, |p, _| p.current().map(str::to_owned))
            .as_deref(),
        Some("main")
    );
    assert!(r.events.borrow().is_empty());
    assert_eq!(
        std::fs::read_to_string(r.dir.path().join("a.txt")).unwrap(),
        "mine\n"
    );
}

#[gpui_kit::test]
fn a_branch_without_the_collection_file_closes_the_collection(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |sb| push_branch(sb, "nocol", true));
    let nocol = find(cx, &r, "nocol");
    r.picker.update(cx, |p, cx| p.switch(nocol, cx));
    idle(cx, &r);
    assert!(!r.dir.path().join("opencollection.yml").exists());
    assert!(r.ws.read_with(cx, |w, _| w.collections().is_empty()));
    let events = r.events.borrow();
    assert!(
        matches!(events.as_slice(), [PickerEvent::CollectionClosed { branch, message, .. }]
        if branch == "nocol" && message.contains("nocol")),
        "{events:?}"
    );
}

#[gpui_kit::test]
fn a_switch_over_a_held_head_lock_says_git_is_busy(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let held = r.dir.path().join(".git/HEAD.lock");
    std::fs::write(&held, "").unwrap();
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    let notice = r.picker.read_with(cx, |p, _| p.notice().cloned());
    assert!(
        matches!(&notice, Some(Notice::Failed(t))
            if t.starts_with("git is busy") && t.contains(".git/HEAD.lock")),
        "{notice:?}"
    );
    assert!(held.exists(), "HEAD.lock was deleted");
}

#[gpui_kit::test]
fn a_switch_while_another_tool_holds_the_repository_says_so_and_stays(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options.clone(), |_| {});
    let held = apinata_core::repo_lock(r.dir.path(), std::time::Duration::ZERO, &options);
    assert!(
        held.as_ref().is_ok_and(|l| l.is_held()),
        "the test holds the lock"
    );
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    let notice = r.picker.read_with(cx, |p, _| p.notice().cloned());
    assert_eq!(
        notice.as_ref().map(|n| n.text()),
        Some("Another tool is changing this collection; try again")
    );
    let head = r.sb.git(r.dir.path(), &["branch", "--show-current"]);
    assert_eq!(head.trim(), "main");
}

#[gpui_kit::test]
fn fetching_without_a_remote_says_so(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    init(cx);
    cx.executor().allow_parking();
    let solo = sb.repo("solo");
    write(&solo, "opencollection.yml", ROOT);
    sb.commit_all(&solo, "init");
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, Session::default());
    let ws = workspace(cx, &session);
    let options = sb.options();
    ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    let picker = {
        let (ws, root) = (ws.clone(), solo.clone());
        cx.new(|cx| BranchPicker::new(ws, root, cx))
    };
    wait_for(cx, "listing", |cx| {
        picker.read_with(cx, |p, _| p.activity() == Activity::Idle)
    });
    picker.update(cx, |p, cx| p.fetch(cx));
    wait_for(cx, "the fetch", |cx| {
        picker.read_with(cx, |p, _| p.activity() == Activity::Idle)
    });
    let notice = picker.read_with(cx, |p, _| p.notice().cloned());
    assert!(matches!(notice, Some(Notice::Failed(t)) if t.contains("no remote")));
}

#[gpui_kit::test]
fn a_cancelled_fetch_stops_git_and_shows_no_error(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let bin = stalling_git(&sb, "fetch");
    let options = sb.options().env("PATH", path_with(&bin));
    let r = rig(cx, sb, options, |_| {});
    r.picker.update(cx, |p, cx| p.fetch(cx));
    wait_for(cx, "git to stall", |_| bin.join("pid").is_file());
    r.picker.update(cx, |p, _| p.cancel_fetch());
    idle(cx, &r);
    assert_eq!(r.picker.read_with(cx, |p, _| p.notice().cloned()), None);
    assert!(wait_gone(sleeper_pid(&bin)));
}

#[gpui_kit::test]
fn a_collection_with_an_unsaved_edit_refuses_the_switch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let head = r.sb.git(r.dir.path(), &["rev-parse", "HEAD"]);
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
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    assert_eq!(
        r.picker.read_with(cx, |p, _| p.notice().cloned()),
        Some(Notice::Unsaved)
    );
    assert_eq!(r.sb.git(r.dir.path(), &["rev-parse", "HEAD"]), head);
    assert_eq!(
        r.picker
            .read_with(cx, |p, _| p.current().map(str::to_owned))
            .as_deref(),
        Some("main")
    );
    assert!(r.events.borrow().is_empty());
    assert!(!r.ws.read_with(cx, |w, _| w.collections().is_empty()));
}

fn edit_docs(r: &Rig, cx: &mut TestAppContext) -> Option<u64> {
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
    })
}

/// Starts the switch to `name` under a latched git and waits until git is held.
fn start_held_switch(cx: &mut TestAppContext, r: &Rig, bin: &std::path::Path, name: &str) {
    let branch = find(cx, r, name);
    r.picker.update(cx, |p, cx| p.switch(branch, cx));
    wait_for(cx, "git to reach the checkout", |_| {
        bin.join("reached").is_file()
    });
}

#[gpui_kit::test]
fn edits_are_refused_while_a_switch_runs(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let r = rig(cx, sb, options, |_| {});
    start_held_switch(cx, &r, &bin, "feature");
    let root = r.dir.path().to_path_buf();
    assert!(r.ws.read_with(cx, |w, _| w.is_switching(&root)));
    assert_eq!(edit_docs(&r, cx), None, "no edit lands mid-switch");
    assert!(
        r.ws.read_with(cx, |w, cx| w.unsaved(Some(&root), cx))
            .is_empty()
    );
    release_git(&bin);
    idle(cx, &r);
    assert!(!r.ws.read_with(cx, |w, _| w.is_switching(&root)));
    assert!(edit_docs(&r, cx).is_some(), "edits work after the switch");
}

#[gpui_kit::test]
fn the_open_tab_shows_the_new_branch_as_soon_as_the_switch_lands(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |sb| {
        let seed = sb.path().join("seed");
        write(&seed, "r.yml", &request("r", "http://feature/"));
        sb.commit_all(&seed, "r on feature");
        sb.git(&seed, &["push", "-q", "origin", "feature"]);
        sb.git(&seed, &["switch", "-q", "main"]);
        write(&seed, "r.yml", &request("r", "http://main/"));
        sb.commit_all(&seed, "r on main");
        sb.git(&seed, &["push", "-q", "origin", "main"]);
    });
    let root = r.dir.path().to_path_buf();
    r.ws.update(cx, |w, cx| w.open_item(&root, ip("r.yml"), false, cx));
    let url = |cx: &mut TestAppContext| {
        r.ws.read_with(cx, |w, cx| {
            w.request(&root, &ip("r.yml"), cx).map(|v| v.url.clone())
        })
    };
    assert_eq!(url(cx).as_deref(), Some("http://main/"));
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    // No further pumping: the tab must already hold the new branch's content.
    assert_eq!(url(cx).as_deref(), Some("http://feature/"));
}

#[gpui_kit::test]
fn unsaved_work_that_appears_mid_switch_keeps_the_collection_open(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let r = rig(cx, sb, options, |sb| push_branch(sb, "nocol", true));
    start_held_switch(cx, &r, &bin, "nocol");
    let root = r.dir.path().to_path_buf();
    // A draft restored as unsaved is not an edit of an open tab, so the lock lets it through.
    let snapshot = apinata_core::DraftSnapshot::from_json(
        r#"{"info":{"name":"Late","type":"http"},"http":{}}"#,
    )
    .unwrap();
    r.ws.update(cx, |w, cx| {
        w.send(
            &root,
            Command::Tree(apinata_app::command::TreeOp::CreateDraftFrom {
                parent: apinata_core::ItemPath::root(),
                snapshot,
                unsaved: true,
            }),
            cx,
        )
    });
    cx.run_until_parked();
    assert!(
        !r.ws
            .read_with(cx, |w, cx| w.unsaved(Some(&root), cx))
            .is_empty()
    );
    release_git(&bin);
    idle(cx, &r);
    assert_eq!(
        r.picker.read_with(cx, |p, _| p.notice().cloned()),
        Some(Notice::KeptOpen)
    );
    assert!(!r.ws.read_with(cx, |w, _| w.collections().is_empty()));
    assert!(r.events.borrow().is_empty());
    assert!(!r.ws.read_with(cx, |w, _| w.is_switching(&root)));
}

#[gpui_kit::test]
fn tree_changes_are_refused_while_a_switch_runs(cx: &mut TestAppContext) {
    use apinata_app::command::TreeOp;
    let sb = Sandbox::new();
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let r = rig(cx, sb, options, |_| {});
    start_held_switch(cx, &r, &bin, "feature");
    let root = r.dir.path().to_path_buf();
    let ops = [
        TreeOp::Rename {
            item: ip("r.yml"),
            name: "x".into(),
            rename_file: true,
        },
        TreeOp::Delete { item: ip("r.yml") },
        TreeOp::CreateFolder {
            parent: apinata_core::ItemPath::root(),
            name: "f".into(),
        },
        TreeOp::CreateDraft {
            parent: apinata_core::ItemPath::root(),
            kind: apinata_core::RequestKind::Http,
        },
    ];
    for op in ops {
        let sent =
            r.ws.update(cx, |w, cx| w.send(&root, Command::Tree(op), cx));
        assert_eq!(sent, None);
    }
    release_git(&bin);
    idle(cx, &r);
}

#[gpui_kit::test]
fn the_tab_is_reloaded_by_the_time_the_switch_is_announced(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |sb| {
        let seed = sb.path().join("seed");
        write(&seed, "r.yml", &request("r", "http://feature/"));
        sb.commit_all(&seed, "r on feature");
        sb.git(&seed, &["push", "-q", "origin", "feature"]);
        sb.git(&seed, &["switch", "-q", "main"]);
        write(&seed, "r.yml", &request("r", "http://main/"));
        sb.commit_all(&seed, "r on main");
        sb.git(&seed, &["push", "-q", "origin", "main"]);
    });
    let root = r.dir.path().to_path_buf();
    r.ws.update(cx, |w, cx| w.open_item(&root, ip("r.yml"), false, cx));
    let seen = Rc::new(RefCell::new(None));
    let (sink, ws, at) = (seen.clone(), r.ws.clone(), root.clone());
    cx.update(|cx| {
        cx.subscribe(&r.picker, move |_, _: &PickerEvent, cx| {
            *sink.borrow_mut() = ws
                .read(cx)
                .request(&at, &ip("r.yml"), cx)
                .map(|v| v.url.clone());
        })
        .detach()
    });
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    assert_eq!(seen.borrow().as_deref(), Some("http://feature/"));
}

#[gpui_kit::test]
fn a_reload_that_never_answers_releases_the_collection_with_a_notice(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let stall = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let faults = apinata_app::actor::Faults {
        stall: Some(stall.clone()),
        ..Default::default()
    };
    let r = rig_with(cx, sb, options, faults, |_| {});
    let root = r.dir.path().to_path_buf();
    start_held_switch(cx, &r, &bin, "feature");
    // The actor goes quiet while git is held, so the reload sent afterwards is never applied.
    stall.store(true, std::sync::atomic::Ordering::SeqCst);
    release_git(&bin);
    // The label moves once git is done, which is just before the reload is sent.
    wait_for(cx, "git to finish", |cx| {
        r.picker
            .read_with(cx, |p, _| p.current() == Some("feature"))
    });
    cx.executor()
        .advance_clock(apinata_app::branch_picker::RELOAD_BOUND * 2);
    idle(cx, &r);
    let notice = r.picker.read_with(cx, |p, _| p.notice().cloned());
    assert!(matches!(notice, Some(Notice::Failed(t)) if t.contains("not reloaded")));
    assert!(!r.ws.read_with(cx, |w, _| w.is_switching(&root)));
    assert!(r.events.borrow().is_empty());
    stall.store(false, std::sync::atomic::Ordering::SeqCst);
}

#[gpui_kit::test]
fn a_local_only_branch_is_listed_and_switches_without_touching_its_upstream(
    cx: &mut TestAppContext,
) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    r.sb.git(r.dir.path(), &["branch", "topic", "main"]);
    r.picker.update(cx, |p, cx| p.fetch(cx));
    idle(cx, &r);
    assert!(names(cx, &r).iter().any(|n| n == "topic"));
    let topic = find_local(cx, &r, "topic");
    r.picker.update(cx, |p, cx| p.switch(topic, cx));
    idle(cx, &r);
    assert_eq!(
        r.picker
            .read_with(cx, |p, _| p.current().map(str::to_owned))
            .as_deref(),
        Some("topic")
    );
    assert_eq!(r.picker.read_with(cx, |p, _| p.notice().cloned()), None);
    assert_eq!(
        *r.events.borrow(),
        [PickerEvent::Switched {
            branch: "topic".into(),
            left: None,
        }]
    );
    let config = r.sb.git(r.dir.path(), &["config", "--local", "--list"]);
    assert!(!config.contains("branch.topic."), "{config}");
}

// The dialog stays open after a kept-open switch, so its rows must show the branch HEAD is on.
#[gpui_kit::test]
fn a_kept_open_switch_relists_with_the_new_branch_checked_out(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let r = rig(cx, sb, options, |sb| push_branch(sb, "nocol", true));
    start_held_switch(cx, &r, &bin, "nocol");
    let root = r.dir.path().to_path_buf();
    let snapshot = apinata_core::DraftSnapshot::from_json(
        r#"{"info":{"name":"Late","type":"http"},"http":{}}"#,
    )
    .unwrap();
    r.ws.update(cx, |w, cx| {
        w.send(
            &root,
            Command::Tree(apinata_app::command::TreeOp::CreateDraftFrom {
                parent: apinata_core::ItemPath::root(),
                snapshot,
                unsaved: true,
            }),
            cx,
        )
    });
    cx.run_until_parked();
    release_git(&bin);
    idle(cx, &r);
    assert_eq!(
        r.picker.read_with(cx, |p, _| p.notice().cloned()),
        Some(Notice::KeptOpen)
    );
    let some = |s: &str| Some(s.to_owned());
    wait_for(cx, "the rows to show nocol checked out", |cx| {
        rows(cx, &r)
            == [
                (some("main"), some("origin/main"), false),
                (some("nocol"), some("origin/nocol"), true),
                (None, some("origin/feature"), false),
            ]
    });
}

/// A git that, while `hold` exists beside it, blocks the branch listing (marking `listing`)
/// until `list-go` appears and marks `listed` once that listing ran; `fetch` always blocks
/// (marking `fetching`) until `fetch-go`.
fn slow_listing_git(sb: &Sandbox) -> std::path::PathBuf {
    let body = format!(
        "#!/bin/sh\ndir=${{0%/*}}\ncase \"$*\" in\n\
         *'%(HEAD)'*) if [ -e \"$dir/hold\" ]; then : > \"$dir/listing\"; \
         while [ ! -e \"$dir/list-go\" ]; do sleep 0.02; done; \
         '{real}' \"$@\"; rc=$?; : > \"$dir/listed\"; exit $rc; fi ;;\n\
         *' fetch '*) : > \"$dir/fetching\"; \
         while [ ! -e \"$dir/fetch-go\" ]; do sleep 0.02; done ;;\n\
         esac\nexec '{real}' \"$@\"\n",
        real = crate::git_support::real_git().display()
    );
    sb.fake_git("slow-listing", &body)
}

// The listing a switch starts may end after a fetch began; it must not end that fetch.
#[gpui_kit::test]
fn a_late_listing_from_a_switch_never_ends_a_running_fetch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let bin = slow_listing_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let r = rig(cx, sb, options, |_| {});
    std::fs::write(bin.join("hold"), "").unwrap();
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    wait_for(cx, "the post-switch listing to start", |_| {
        bin.join("listing").is_file()
    });
    std::fs::remove_file(bin.join("hold")).unwrap();
    r.picker.update(cx, |p, cx| p.fetch(cx));
    wait_for(cx, "git to reach the fetch", |_| {
        bin.join("fetching").is_file()
    });
    std::fs::write(bin.join("list-go"), "").unwrap();
    wait_for(cx, "the stale listing to run", |_| {
        bin.join("listed").is_file()
    });
    // Its result crosses a thread and a channel before the picker sees it.
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.run_until_parked();
    }
    assert_eq!(
        r.picker.read_with(cx, |p, _| p.activity()),
        Activity::Fetching
    );
    std::fs::write(bin.join("fetch-go"), "").unwrap();
    idle(cx, &r);
    assert!(names(cx, &r).iter().any(|n| n == "feature"));
}

fn collection_name(cx: &mut TestAppContext, r: &Rig) -> String {
    let s = ws_snap(cx, &r.ws, r.dir.path());
    s.content
        .collection
        .name
        .clone()
        .expect("a named collection")
}

// Neither shows as an unsaved edit, so the refusal says what waits and how to answer it.
fn refused_with(cx: &mut TestAppContext, r: &Rig, text: &str) {
    let head = r.sb.git(r.dir.path(), &["rev-parse", "HEAD"]);
    let feature = find(cx, r, "feature");
    for pull in [false, true] {
        r.picker.update(cx, |p, cx| match pull {
            true => p.pull(cx),
            false => p.switch(feature.clone(), cx),
        });
        idle(cx, r);
        let notice = r.picker.read_with(cx, |p, _| p.notice().cloned());
        assert_eq!(
            notice,
            Some(Notice::Waiting(text.to_owned())),
            "pull: {pull}"
        );
        assert_eq!(notice.expect("a notice").text(), text);
    }
    assert_eq!(r.sb.git(r.dir.path(), &["rev-parse", "HEAD"]), head);
}

#[gpui_kit::test]
fn a_secret_not_stored_yet_refuses_the_switch_and_names_its_place(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let root = r.dir.path().to_path_buf();
    crate::unsaved_state::replace_secret(cx, &r.ws, &root, &Target::Collection);
    let name = collection_name(cx, &r);
    let text = format!(
        "\"{name}\" has a secret that is not stored yet; save it or discard its changes first"
    );
    refused_with(cx, &r, &text);
}

#[gpui_kit::test]
fn held_back_edits_refuse_the_switch_and_name_their_place(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let root = r.dir.path().to_path_buf();
    let file = root.join("opencollection.yml");
    let text = std::fs::read_to_string(&file).expect("reads");
    std::fs::write(&file, format!("{text}docs: outside\n")).expect("writes");
    r.ws.update(cx, |w, cx| {
        w.send(&root, Command::Reload(vec![file]), cx);
        let edit = Edit::Docs("mine".into());
        let target = Target::Collection;
        w.send(&root, Command::Edit { target, edit }, cx);
    });
    cx.run_until_parked();
    let held = ws_snap(cx, &r.ws, &root)
        .stale
        .contains_key(&Target::Collection);
    assert!(held);
    let name = collection_name(cx, &r);
    let text = format!(
        "\"{name}\" has edits held back because its file changed on disk; open it and choose \
         Apply mine or Discard first"
    );
    refused_with(cx, &r, &text);
}

#[gpui_kit::test]
fn a_draft_with_a_secret_refuses_the_switch_and_says_how_to_answer(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let root = r.dir.path().to_path_buf();
    let top = apinata_core::ItemPath::root();
    r.ws.update(cx, |w, cx| w.new_draft(&root, top, cx))
        .expect("opens");
    cx.run_until_parked();
    let draft = r.ws.read_with(cx, |w, _| {
        let tab = w.tabs().active().expect("the draft tab");
        tab.item().expect("a request").clone()
    });
    let target = Target::Request(draft.clone());
    let typed = crate::unsaved_state::typed_secret(target, "typed-s3cret");
    crate::unsaved_state::apply(cx, &r.ws, &root, typed);
    let name = ws_snap(cx, &r.ws, &root).content.requests[&draft]
        .name
        .clone();
    let text = format!(
        "\"{name}\" is a draft with a secret that is not stored yet; save it, or close its tab \
         and choose Don't save, first"
    );
    refused_with(cx, &r, &text);
}

#[gpui_kit::test]
fn a_changed_document_refuses_the_switch_as_before_though_edits_are_held(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let root = r.dir.path().to_path_buf();
    let file = root.join("held.yml");
    std::fs::write(&file, request("held", "http://x/0")).expect("writes");
    crate::unsaved_state::apply(cx, &r.ws, &root, Command::Reload(vec![file]));
    crate::unsaved_state::hold_back(cx, &r.ws, &root, "held.yml");
    edit_docs(&r, cx);
    cx.run_until_parked();
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    let notice = r.picker.read_with(cx, |p, _| p.notice().cloned());
    assert_eq!(notice, Some(Notice::Unsaved));
}

// Nothing asks about these before a switch, so the toast about the closed collection names them.
#[gpui_kit::test]
fn closing_for_a_branch_names_the_edits_it_drops(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |sb| push_branch(sb, "nocol", true));
    let root = r.dir.path().to_path_buf();
    write(&root, "late.yml", &request("late", "http://x/0"));
    crate::unsaved_state::apply(cx, &r.ws, &root, Command::ReloadAll);
    crate::unsaved_state::hold_back(cx, &r.ws, &root, "late.yml");
    std::fs::remove_file(root.join("late.yml")).expect("removes");
    crate::unsaved_state::apply(cx, &r.ws, &root, Command::ReloadAll);
    let nocol = find(cx, &r, "nocol");
    r.picker.update(cx, |p, cx| p.switch(nocol, cx));
    idle(cx, &r);
    let events = r.events.borrow();
    let [PickerEvent::CollectionClosed { message, .. }] = events.as_slice() else {
        panic!("{events:?}")
    };
    let dropped = "Edits held back for late.yml were dropped, because the file is gone or no \
                   longer loads.";
    assert!(message.ends_with(dropped), "{message}");
}

/// Adds `ro/gone.txt` to origin's `main`, so no branch made before has it.
#[cfg(unix)]
fn add_gone(sb: &Sandbox) {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "main"]);
    write(&seed, "ro/gone.txt", "g\n");
    sb.commit_all(&seed, "gone");
    sb.git(&seed, &["push", "-q", "origin", "main"]);
}

#[cfg(unix)]
const LEFT: &str = "ro/gone.txt is not in the version you have checked out";

#[cfg(unix)]
#[gpui_kit::test]
fn a_switch_names_the_old_file_it_could_not_remove(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, add_gone);
    let _guard = ModeGuard::set(r.dir.path().join("ro"), 0o555);
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    let events = r.events.borrow();
    assert!(
        matches!(events.as_slice(), [PickerEvent::Switched { branch, left: Some(left) }]
            if branch == "feature" && left.starts_with(LEFT)),
        "{events:?}"
    );
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_switch_that_closes_the_collection_still_names_the_old_file(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |sb| {
        push_branch(sb, "nocol", true);
        add_gone(sb);
    });
    let _guard = ModeGuard::set(r.dir.path().join("ro"), 0o555);
    let nocol = find(cx, &r, "nocol");
    r.picker.update(cx, |p, cx| p.switch(nocol, cx));
    idle(cx, &r);
    let events = r.events.borrow();
    assert!(
        matches!(events.as_slice(), [PickerEvent::CollectionClosed { message, stays: true, .. }]
            if message.contains(LEFT)),
        "{events:?}"
    );
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_kept_open_switch_still_names_the_old_file(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let r = rig(cx, sb, options, add_gone);
    let _guard = ModeGuard::set(r.dir.path().join("ro"), 0o555);
    start_held_switch(cx, &r, &bin, "feature");
    let root = r.dir.path().to_path_buf();
    // A restored draft is no edit of an open tab, so it lands during the switch.
    let snapshot = apinata_core::DraftSnapshot::from_json(
        r#"{"info":{"name":"Late","type":"http"},"http":{}}"#,
    )
    .unwrap();
    let draft = apinata_app::command::TreeOp::CreateDraftFrom {
        parent: apinata_core::ItemPath::root(),
        snapshot,
        unsaved: true,
    };
    r.ws.update(cx, |w, cx| w.send(&root, Command::Tree(draft), cx));
    cx.run_until_parked();
    release_git(&bin);
    idle(cx, &r);
    let notice = r.picker.read_with(cx, |p, _| p.notice().cloned());
    let text = notice.as_ref().map(Notice::text).unwrap_or_default();
    assert!(
        text.starts_with("The branch switched, but the open tabs were not reloaded"),
        "{text}"
    );
    assert!(text.contains(LEFT), "{text}");
    assert!(r.events.borrow().is_empty());
    let unsaved = r.ws.read_with(cx, |w, cx| w.unsaved(Some(&root), cx));
    assert!(!unsaved.is_empty(), "the draft stays");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_switch_whose_reload_never_answers_still_names_the_old_file(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let stall = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let faults = apinata_app::actor::Faults {
        stall: Some(stall.clone()),
        ..Default::default()
    };
    let r = rig_with(cx, sb, options, faults, add_gone);
    let _guard = ModeGuard::set(r.dir.path().join("ro"), 0o555);
    start_held_switch(cx, &r, &bin, "feature");
    stall.store(true, std::sync::atomic::Ordering::SeqCst);
    release_git(&bin);
    wait_for(cx, "git to finish", |cx| {
        r.picker
            .read_with(cx, |p, _| p.current() == Some("feature"))
    });
    cx.executor()
        .advance_clock(apinata_app::branch_picker::RELOAD_BOUND * 2);
    idle(cx, &r);
    let notice = r.picker.read_with(cx, |p, _| p.notice().cloned());
    let text = notice.as_ref().map(Notice::text).unwrap_or_default();
    assert!(text.contains("not reloaded"), "{text}");
    assert!(text.contains(LEFT), "{text}");
    stall.store(false, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_switch_that_could_not_write_a_file_is_done_and_names_it(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let feature = find(cx, &r, "feature");
    let _guard = ModeGuard::set(r.dir.path(), 0o555);
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    let start =
        "The switch to feature is done, but not every file could be written here yet: b.txt. ";
    let events = r.events.borrow();
    assert!(
        matches!(events.as_slice(), [PickerEvent::Switched { branch, left: Some(left) }]
            if branch == "feature" && left.starts_with(start)),
        "{events:?}"
    );
    let shown = r
        .picker
        .read_with(cx, |p, _| p.current().map(str::to_owned));
    assert_eq!(shown.as_deref(), Some("feature"));
    assert!(!r.ws.read_with(cx, |w, _| w.is_switching(r.dir.path())));
}

#[cfg(unix)]
const OTHER: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: other\n";

/// A switch to `feature` that lost `opencollection.yml` and could not write the new one, and the
/// guard of the closed folder. A hook does what a full disk does: the old file is gone and the new
/// one can't be made.
#[cfg(unix)]
fn lost_collection(cx: &mut TestAppContext) -> (Rig, ModeGuard) {
    use std::os::unix::fs::PermissionsExt as _;
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |sb| {
        let seed = sb.path().join("seed");
        write(&seed, "opencollection.yml", OTHER);
        sb.commit_all(&seed, "name");
        sb.git(&seed, &["push", "-q", "origin", "feature"]);
    });
    let guard = ModeGuard::set(r.dir.path(), 0o755);
    let hooks = r.dir.path().join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    std::fs::write(&hook, "#!/bin/sh\nrm opencollection.yml\nchmod 555 .\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    std::fs::remove_file(&hook).unwrap();
    assert!(!r.dir.path().join("opencollection.yml").exists());
    (r, guard)
}

/// Opens the folder of `r` as the person would and returns what the workspace says.
#[cfg(unix)]
fn open_again(cx: &mut TestAppContext, r: &Rig) -> WorkspaceEvent {
    open_at(cx, r, r.dir.path().to_path_buf())
}

#[cfg(unix)]
fn open_at(cx: &mut TestAppContext, r: &Rig, root: std::path::PathBuf) -> WorkspaceEvent {
    let seen = events(cx, &r.ws);
    r.ws.update(cx, |w, cx| w.open_revealed(root, cx));
    let answer = |e: &WorkspaceEvent| {
        matches!(
            e,
            WorkspaceEvent::Opened(_)
                | WorkspaceEvent::OpenFailed { .. }
                | WorkspaceEvent::LegacyFormat { .. }
                | WorkspaceEvent::EmptyFolder { .. }
        )
    };
    wait_for(cx, "the folder to open or fail", |_| {
        seen.borrow().iter().any(answer)
    });
    let seen = seen.borrow();
    seen.iter().find(|e| answer(e)).cloned().unwrap()
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_switch_does_not_say_that_the_branch_lacks_an_unwritten_collection(cx: &mut TestAppContext) {
    let (r, _guard) = lost_collection(cx);
    let events = r.events.borrow();
    let [
        PickerEvent::CollectionClosed {
            message,
            stays: true,
            ..
        },
    ] = events.as_slice()
    else {
        panic!("{events:?}")
    };
    let start = "Closed the collection: there is no opencollection.yml at its root now. If feature \
                 has one, open the collection again once the file can be written. The switch to \
                 feature is done, but not every file could be written here yet: \
                 opencollection.yml. ";
    assert!(message.starts_with(start), "{message}");
}

/// Opens the collection that a switch lost, first while its file still can't be written.
#[cfg(unix)]
fn opens_once_it_can_be_written(cx: &mut TestAppContext, r: &Rig, guard: &ModeGuard) {
    let root = r.dir.path().to_path_buf();
    let waits = "The last branch switch is done, but not every file could be written here yet: \
                 opencollection.yml. ";
    match open_again(cx, r) {
        WorkspaceEvent::OpenFailed { message, .. } => {
            assert!(message.starts_with(waits), "{message}")
        }
        other => panic!("{other:?}"),
    }
    assert!(r.ws.read_with(cx, |w, _| w.collections().is_empty()));
    guard.restore();
    assert_eq!(open_again(cx, r), WorkspaceEvent::Opened(root.clone()));
    let text = std::fs::read_to_string(root.join("opencollection.yml")).unwrap();
    assert_eq!(text, OTHER);
    let status = r.sb.git(&root, &["status", "--porcelain", "-uno"]);
    assert_eq!(status, "");
}

#[cfg(unix)]
#[gpui_kit::test]
fn opening_the_collection_again_finishes_the_switch(cx: &mut TestAppContext) {
    let (r, guard) = lost_collection(cx);
    opens_once_it_can_be_written(cx, &r, &guard);
}

// Converting the folder would write a second version of the file that waits.
#[cfg(unix)]
#[gpui_kit::test]
fn an_unwritten_collection_beside_an_old_format_is_not_offered_for_conversion(
    cx: &mut TestAppContext,
) {
    let (r, guard) = lost_collection(cx);
    guard.restore();
    let old = "{\"version\": \"1\", \"name\": \"old\", \"type\": \"collection\"}\n";
    write(r.dir.path(), "bruno.json", old);
    let _closed = ModeGuard::set(r.dir.path(), 0o555);
    opens_once_it_can_be_written(cx, &r, &guard);
}

// Somebody deleted the file themselves, so nothing brings it back.
#[cfg(unix)]
#[gpui_kit::test]
fn opening_a_folder_where_no_switch_waits_changes_nothing(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let root = r.dir.path().to_path_buf();
    r.ws.update(cx, |w, cx| w.close(&root, cx));
    std::fs::remove_file(root.join("opencollection.yml")).unwrap();
    match open_again(cx, &r) {
        WorkspaceEvent::OpenFailed { message, .. } => {
            assert!(
                message.ends_with("is not a collection: no opencollection.yml"),
                "{message}"
            )
        }
        other => panic!("{other:?}"),
    }
    let status = r.sb.git(&root, &["status", "--porcelain"]);
    assert_eq!(status, " D opencollection.yml\n");
}

#[cfg(unix)]
#[gpui_kit::test]
fn an_empty_folder_can_get_a_collection_while_the_switch_waits_for_another_file(
    cx: &mut TestAppContext,
) {
    let (r, guard) = lost_collection(cx);
    let fresh = r.dir.path().join("fresh");
    guard.restore();
    std::fs::create_dir(&fresh).unwrap();
    let _closed = ModeGuard::set(r.dir.path(), 0o555);
    let empty = WorkspaceEvent::EmptyFolder {
        root: fresh.clone(),
    };
    assert_eq!(open_at(cx, &r, fresh), empty);
}

// Here git keeps an old file of a finished switch on record, and another window holds the lock.
#[cfg(unix)]
#[gpui_kit::test]
fn an_empty_folder_can_get_a_collection_while_an_old_file_can_not_be_cleared(
    cx: &mut TestAppContext,
) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, add_gone);
    let _guard = ModeGuard::set(r.dir.path().join("ro"), 0o555);
    let feature = find(cx, &r, "feature");
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    idle(cx, &r);
    let lock = std::fs::File::create(r.dir.path().join(".git/apinata-move.lock")).unwrap();
    lock.try_lock().unwrap();
    let fresh = r.dir.path().join("fresh");
    std::fs::create_dir(&fresh).unwrap();
    let empty = WorkspaceEvent::EmptyFolder {
        root: fresh.clone(),
    };
    assert_eq!(open_at(cx, &r, fresh), empty);
}

// Git is switched on after the saved collections open, so the start names its own.
#[cfg(unix)]
#[gpui_kit::test]
fn a_collection_that_waits_at_the_start_stays_in_the_session(cx: &mut TestAppContext) {
    let (mut r, guard) = lost_collection(cx);
    let root = r.dir.path().to_path_buf();
    let git = r.sb.options();
    cx.update(|cx| cx.set_global(apinata_app::workspace::StartGit(git)));
    let state = tempfile::tempdir().unwrap();
    let saved = Session {
        open: vec![root.clone()],
        ..Default::default()
    };
    let session = session_at(cx, &state, saved);
    r.ws = workspace(cx, &session);
    let seen = events(cx, &r.ws);
    r.ws.update(cx, |w, cx| w.restore(cx));
    wait_for(cx, "the answer", |_| !seen.borrow().is_empty());
    let waits = "The last branch switch is done, but not every file could be written here yet: \
                 opencollection.yml. ";
    assert!(
        matches!(seen.borrow().as_slice(), [WorkspaceEvent::OpenFailed { message, .. }]
            if message.starts_with(waits)),
        "{:?}",
        seen.borrow()
    );
    let open = |cx: &mut TestAppContext| session.read_with(cx, |p, _| p.get().open.clone());
    assert_eq!(open(cx), std::slice::from_ref(&root));
    guard.restore();
    assert_eq!(open_again(cx, &r), WorkspaceEvent::Opened(root.clone()));
    assert_eq!(open(cx), [root]);
}

thread_local! {
    // The held git and the repository that the next published snapshot waits out.
    static GIT_ENDS_FIRST: RefCell<Option<(std::path::PathBuf, std::path::PathBuf)>> =
        const { RefCell::new(None) };
}

// A publish hook for a reload slower than git: it lets the held git finish while the reload is
// still unanswered. The actor runs on the test's own thread, so each test sees only its own.
fn git_ends_first(_: u64) {
    let Some((bin, root)) = GIT_ENDS_FIRST.take() else {
        return;
    };
    release_git(&bin);
    // The app holds this lock until git is done, and hands the result over right after.
    let lock = std::fs::File::open(root.join(".git/apinata.lock")).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while lock.try_lock().is_err() {
        assert!(std::time::Instant::now() < end, "git never finished");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    lock.unlock().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
}

/// A rig under `git`, with `r.yml` on both branches and [`git_ends_first`] on its actor.
fn slow_reload_rig(
    cx: &mut TestAppContext,
    git: impl FnOnce(&Sandbox) -> std::path::PathBuf,
) -> (Rig, std::path::PathBuf) {
    let sb = Sandbox::new();
    let bin = git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    let faults = apinata_app::actor::Faults {
        publish: Some(git_ends_first),
        ..Default::default()
    };
    let r = rig_with(cx, sb, options, faults, |sb| {
        let seed = sb.path().join("seed");
        write(&seed, "r.yml", &request("r", "http://feature/"));
        sb.commit_all(&seed, "r on feature");
        sb.git(&seed, &["push", "-q", "origin", "feature"]);
        sb.git(&seed, &["switch", "-q", "main"]);
        write(&seed, "r.yml", &request("r", "http://main/"));
        sb.commit_all(&seed, "r on main");
        sb.git(&seed, &["push", "-q", "origin", "main"]);
    });
    let root = r.dir.path().to_path_buf();
    r.ws.update(cx, |w, cx| w.open_item(&root, ip("r.yml"), false, cx));
    cx.run_until_parked();
    (r, bin)
}

// Asks for the reload a change of `r.yml` on disk brings, as the watcher does; nothing has
// applied it when this returns.
fn reload(cx: &mut TestAppContext, r: &Rig) {
    let root = r.dir.path().to_path_buf();
    let sent = r.ws.update(cx, |w, cx| {
        w.send(&root, Command::Reload(vec![root.join("r.yml")]), cx)
    });
    assert!(sent.is_some());
}

fn url(cx: &mut TestAppContext, r: &Rig) -> Option<String> {
    let root = r.dir.path();
    r.ws.read_with(cx, |w, cx| {
        w.request(root, &ip("r.yml"), cx).map(|v| v.url.clone())
    })
}

fn notice(cx: &mut TestAppContext, r: &Rig) -> Option<Notice> {
    r.picker.read_with(cx, |p, _| p.notice().cloned())
}

#[gpui_kit::test]
fn a_reload_still_running_when_git_ends_does_not_keep_the_old_tabs(cx: &mut TestAppContext) {
    let (r, bin) = slow_reload_rig(cx, latched_git);
    start_held_switch(cx, &r, &bin, "feature");
    GIT_ENDS_FIRST.set(Some((bin, r.dir.path().to_path_buf())));
    reload(cx, &r);
    idle(cx, &r);
    assert!(
        GIT_ENDS_FIRST.take().is_none(),
        "the reload was the slow one"
    );
    assert_eq!(notice(cx, &r), None);
    assert_eq!(url(cx, &r).as_deref(), Some("http://feature/"));
    assert_eq!(
        *r.events.borrow(),
        [PickerEvent::Switched {
            branch: "feature".into(),
            left: None,
        }]
    );
}

#[gpui_kit::test]
fn a_reload_still_running_does_not_refuse_a_switch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let feature = find(cx, &r, "feature");
    let root = r.dir.path().to_path_buf();
    r.ws.update(cx, |w, cx| w.send(&root, Command::ReloadAll, cx));
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    assert_eq!(notice(cx, &r), None);
    idle(cx, &r);
    assert_eq!(notice(cx, &r), None);
    assert_eq!(
        *r.events.borrow(),
        [PickerEvent::Switched {
            branch: "feature".into(),
            left: None,
        }]
    );
}

// An open tab asks for its variables after every reload, so such a question is often on its way.
#[gpui_kit::test]
fn a_question_not_answered_yet_does_not_refuse_a_switch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let feature = find(cx, &r, "feature");
    let root = r.dir.path().to_path_buf();
    let (reply, _answer) = async_channel::bounded(1);
    let item = ip("r.yml");
    r.ws.update(cx, |w, cx| {
        w.send(&root, Command::Variables { item, reply }, cx)
    });
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    assert_eq!(notice(cx, &r), None);
    idle(cx, &r);
    assert_eq!(
        *r.events.borrow(),
        [PickerEvent::Switched {
            branch: "feature".into(),
            left: None,
        }]
    );
}

// The edit is not in any snapshot yet, and a reload waits behind it.
#[gpui_kit::test]
fn an_edit_not_applied_yet_refuses_a_switch(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let options = sb.options();
    let r = rig(cx, sb, options, |_| {});
    let feature = find(cx, &r, "feature");
    let root = r.dir.path().to_path_buf();
    assert!(edit_docs(&r, cx).is_some());
    r.ws.update(cx, |w, cx| w.send(&root, Command::ReloadAll, cx));
    r.picker.update(cx, |p, cx| p.switch(feature, cx));
    assert_eq!(notice(cx, &r), Some(Notice::Unsaved));
    idle(cx, &r);
    assert!(r.events.borrow().is_empty());
}

// The held merge comes from the pull tests, which are built on Unix only.
#[cfg(unix)]
#[gpui_kit::test]
fn a_reload_still_running_neither_refuses_a_pull_nor_keeps_its_old_tabs(cx: &mut TestAppContext) {
    let (r, bin) = slow_reload_rig(cx, crate::git_sync::merge_latch);
    let pulled = request("r", "http://pulled/");
    crate::git_sync::advance(&r.sb, "r.yml", &pulled);
    reload(cx, &r);
    r.picker.update(cx, |p, cx| p.pull(cx));
    assert_eq!(notice(cx, &r), None);
    wait_for(cx, "git to reach the merge", |_| {
        bin.join("reached").is_file()
    });
    // Read as soon as the pull is announced, before anything else can reload.
    let seen = Rc::new(RefCell::new(None));
    let (sink, ws, root) = (seen.clone(), r.ws.clone(), r.dir.path().to_path_buf());
    cx.update(|cx| {
        cx.subscribe(&r.picker, move |_, e: &PickerEvent, cx| {
            if matches!(e, PickerEvent::Synced { .. }) {
                let view = ws.read(cx).request(&root, &ip("r.yml"), cx);
                *sink.borrow_mut() = view.map(|v| v.url.clone());
            }
        })
        .detach()
    });
    GIT_ENDS_FIRST.set(Some((bin, r.dir.path().to_path_buf())));
    reload(cx, &r);
    idle(cx, &r);
    assert!(
        GIT_ENDS_FIRST.take().is_none(),
        "the reload was the slow one"
    );
    assert_eq!(notice(cx, &r), None);
    assert_eq!(seen.borrow().as_deref(), Some("http://pulled/"));
}
