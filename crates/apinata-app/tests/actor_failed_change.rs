//! A change that fails or stops half way reads the collection again. What another program changed
//! meanwhile is treated as any reload treats it: edits typed before it are held, drafts marked.

use crate::support;

use apinata_app::actor::Faults;
use apinata_app::command::{Command, Edit, NoticeKind, Target, TreeOp};
use apinata_app::model::CollectionModel;
use apinata_app::snapshot::DiskState;
use apinata_core::{MemoryStore, ReplaceScope};
use gpui_kit::{Entity, TestAppContext};
use std::sync::Arc;
use support::fake_trash::FakeTrash;
use support::*;

const U: &str = "users/u.yml";

fn tree() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        (U, &request("u", "http://x/0")),
        ("users/v.yml", &request("v", "http://x/0")),
    ])
}

/// Opened with a trash that takes nothing, so every delete fails and reloads.
fn open_without_trash(cx: &mut TestAppContext, dir: &tempfile::TempDir) -> Entity<CollectionModel> {
    let faults = Faults {
        trash: Some(Arc::new(FakeTrash::broken())),
        ..Faults::default()
    };
    let (root, store) = (dir.path().to_path_buf(), Arc::new(MemoryStore::new()));
    let model = cx.update(|cx| CollectionModel::open_with_faults(root, store, faults, cx));
    cx.run_until_parked();
    model
}

fn change_outside(dir: &tempfile::TempDir, rel: &str) {
    std::fs::write(dir.path().join(rel), request("u", "http://x/disk")).unwrap();
}

fn delete_a() -> Command {
    Command::Tree(TreeOp::Trash { item: ip("a.yml") })
}

fn target(rel: &str) -> Target {
    Target::Request(ip(rel))
}

#[gpui_kit::test]
fn an_edit_queued_behind_a_failed_delete_is_held_when_its_file_changed(cx: &mut TestAppContext) {
    let dir = tree();
    let model = open_without_trash(cx, &dir);
    change_outside(&dir, U);
    send(cx, &model, delete_a());
    send(cx, &model, edit_url(U, "http://x/mine"));
    send(cx, &model, edit_url("users/v.yml", "http://x/mine"));
    cx.run_until_parked();
    let s = snap(cx, &model);
    assert_eq!(url(&s, U), "http://x/disk");
    let held = s.stale.get(&target(U)).map(Vec::as_slice);
    assert!(matches!(held, Some([Edit::Url(u)]) if u == "http://x/mine"));
    // Nobody touched this one, so its edit applies.
    assert_eq!(url(&s, "users/v.yml"), "http://x/mine");
    let got = notices(cx, &model);
    assert!(
        matches!(got.as_slice(), [NoticeKind::Failed { .. }, NoticeKind::Stale(t)] if *t == target(U)),
        "{got:?}"
    );
}

#[gpui_kit::test]
fn unsaved_edits_stay_marked_after_a_failed_delete_saw_the_change_first(cx: &mut TestAppContext) {
    let dir = tree();
    let model = open_without_trash(cx, &dir);
    send(cx, &model, edit_url(U, "http://x/draft"));
    cx.run_until_parked();
    change_outside(&dir, U);
    send(cx, &model, delete_a());
    cx.run_until_parked();
    let disk = |cx: &mut TestAppContext| snap(cx, &model).content.requests[&ip(U)].disk;
    assert_eq!(disk(cx), DiskState::Changed);
    // The watcher's own reload finds nothing new and must not take the mark away.
    send(cx, &model, Command::Reload(vec![dir.path().join(U)]));
    cx.run_until_parked();
    assert_eq!(disk(cx), DiskState::Changed);
    assert_eq!(url(&snap(cx, &model), U), "http://x/draft");
}

#[cfg(unix)]
#[gpui_kit::test]
fn an_edit_behind_a_move_that_could_not_renumber_is_held(cx: &mut TestAppContext) {
    use apinata_core::DropTarget;
    // Moving `a` out has to give RO the number 1, which its rights do not allow.
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("RO/folder.yml", &folder("RO").replace("seq: 1", "seq: 2")),
        (
            "users/folder.yml",
            &folder("Users").replace("seq: 1", "seq: 3"),
        ),
        (U, &request("u", "http://x/0")),
    ]);
    let model = open(cx, &dir);
    let ro = dir.path().join("RO");
    let _g = crate::support::ModeGuard::set(&ro, 0o555);
    if std::fs::write(ro.join("probe"), "").is_ok() {
        return; // running as root: permissions do not block writes
    }
    change_outside(&dir, U);
    let (item, to) = (ip("a.yml"), DropTarget::Inside(ip("users")));
    send(cx, &model, Command::Tree(TreeOp::Move { item, to }));
    send(cx, &model, edit_url(U, "http://x/mine"));
    send(cx, &model, edit_url("a.yml", "http://x/moved"));
    cx.run_until_parked();
    let s = snap(cx, &model);
    let got = notices(cx, &model);
    let [
        NoticeKind::Warnings(_),
        NoticeKind::Moved { .. },
        NoticeKind::Stale(held),
    ] = got.as_slice()
    else {
        panic!("{got:?}")
    };
    assert_eq!(*held, target(U));
    assert_eq!(url(&s, U), "http://x/disk");
    assert_eq!(url(&s, "users/a.yml"), "http://x/moved");
}

/// A replace drops its own edit when the save is refused, and the disk's text comes in with that.
#[gpui_kit::test]
fn an_edit_behind_a_replace_that_could_not_save_is_held(cx: &mut TestAppContext) {
    let dir = tree();
    let model = open(cx, &dir);
    change_outside(&dir, U);
    let (reply, answer) = async_channel::bounded(1);
    let replace = Command::Replace {
        query: "x/0".into(),
        replacement: "x/1".into(),
        options: Default::default(),
        scope: ReplaceScope::All,
        reply,
    };
    send(cx, &model, replace);
    send(cx, &model, edit_url(U, "http://x/mine"));
    send(cx, &model, edit_url("a.yml", "http://x/mine"));
    cx.run_until_parked();
    let report = answer.try_recv().expect("replied").expect("replaced");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    let s = snap(cx, &model);
    assert_eq!(url(&s, U), "http://x/disk");
    assert!(s.stale.contains_key(&target(U)));
    // The replace wrote this file itself, so nothing is held for it.
    assert_eq!(url(&s, "a.yml"), "http://x/mine");
    assert_eq!(s.stale.len(), 1);
}
