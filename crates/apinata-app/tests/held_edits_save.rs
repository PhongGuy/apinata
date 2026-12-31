//! Save, Overwrite and autosave leave the edits held back after a reload to the person.

use crate::support;

use std::fs;

use apinata_app::autosave::{AUTOSAVE_DELAY, Autosave};
use apinata_app::command::{Command, Edit, NoticeKind, Target};
use apinata_app::model::CollectionModel;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use support::*;
use tempfile::TempDir;

const MINE: &str = "http://127.0.0.1:9/held";
const STILL_WAITING: &str = "\"Get post\" was saved, but edits held back when its file changed on \
     disk are still waiting. Choose Apply mine or Discard.";
const NOTHING_SAVED: &str = "Edits to \"Get post\" held back when its file changed on disk are \
     still waiting. Choose Apply mine or Discard.";

fn target() -> Target {
    Target::Request(ip("a.yml"))
}

fn run(cx: &mut TestAppContext, model: &Entity<CollectionModel>, command: Command) {
    send(cx, model, command);
    cx.run_until_parked();
}

fn docs(text: &str) -> Command {
    Command::Edit {
        target: target(),
        edit: Edit::Docs(text.into()),
    }
}

fn disk(dir: &TempDir) -> String {
    fs::read_to_string(dir.path().join("a.yml")).expect("reads")
}

fn holds_mine(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> bool {
    let s = snap(cx, model);
    matches!(s.stale.get(&target()).map(Vec::as_slice), Some([Edit::Url(u)]) if u == MINE)
}

/// `a.yml`, changed on disk while a new URL was typed, so that the URL is held back.
fn held(cx: &mut TestAppContext) -> (TempDir, Entity<CollectionModel>) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("Get post", "http://x/0")),
    ]);
    let model = open(cx, &dir);
    let file = dir.path().join("a.yml");
    fs::write(&file, request("Get post", "http://x/disk")).expect("writes");
    send(cx, &model, Command::Reload(vec![file]));
    send(cx, &model, edit_url("a.yml", MINE));
    cx.run_until_parked();
    assert!(holds_mine(cx, &model));
    notices(cx, &model);
    (dir, model)
}

fn warned(text: &str) -> [NoticeKind; 1] {
    [NoticeKind::Warnings(vec![text.into()])]
}

#[gpui_kit::test]
fn a_save_writes_the_newer_edits_and_keeps_the_held_ones(cx: &mut TestAppContext) {
    let (dir, model) = held(cx);
    run(cx, &model, docs("newer"));
    run(cx, &model, Command::Save(target()));
    let saved = disk(&dir);
    assert!(
        saved.contains("newer") && saved.contains("http://x/disk"),
        "{saved}"
    );
    assert!(!saved.contains(MINE));
    assert!(holds_mine(cx, &model));
    assert_eq!(notices(cx, &model), warned(STILL_WAITING));
}

#[gpui_kit::test]
fn a_save_with_nothing_to_write_does_not_say_it_saved(cx: &mut TestAppContext) {
    let (dir, model) = held(cx);
    let before = disk(&dir);
    run(cx, &model, Command::Save(target()));
    assert_eq!(disk(&dir), before);
    assert!(holds_mine(cx, &model));
    assert_eq!(notices(cx, &model), warned(NOTHING_SAVED));
}

#[gpui_kit::test]
fn an_overwrite_keeps_the_held_edits(cx: &mut TestAppContext) {
    let (dir, model) = held(cx);
    run(cx, &model, docs("newer"));
    fs::write(
        dir.path().join("a.yml"),
        request("Get post", "http://x/again"),
    )
    .expect("writes");
    run(cx, &model, Command::Overwrite(target()));
    let saved = disk(&dir);
    assert!(
        saved.contains("newer") && !saved.contains("http://x/again"),
        "{saved}"
    );
    assert!(holds_mine(cx, &model));
    assert_eq!(notices(cx, &model), warned(STILL_WAITING));
}

// A folder at the temporary file's name makes the write fail.
#[gpui_kit::test]
fn a_failed_save_keeps_the_held_edits_and_only_tells_of_the_failure(cx: &mut TestAppContext) {
    for command in [Command::Overwrite(target()), Command::Save(target())] {
        let (dir, model) = held(cx);
        fs::create_dir(dir.path().join(".a.yml.apinata-tmp")).expect("creates");
        run(cx, &model, docs("newer"));
        run(cx, &model, command);
        let told = notices(cx, &model);
        assert!(
            matches!(told.as_slice(), [NoticeKind::Failed { .. }]),
            "{told:?}"
        );
        assert!(holds_mine(cx, &model));
        assert!(snap(cx, &model).content.requests[&ip("a.yml")].dirty);
    }
}

#[gpui_kit::test]
fn a_save_that_conflicts_keeps_the_held_edits_and_does_not_say_it_saved(cx: &mut TestAppContext) {
    let (dir, model) = held(cx);
    run(cx, &model, docs("newer"));
    fs::write(
        dir.path().join("a.yml"),
        request("Get post", "http://x/again"),
    )
    .expect("writes");
    run(cx, &model, Command::Save(target()));
    assert!(disk(&dir).contains("http://x/again"));
    assert!(holds_mine(cx, &model));
    let told = notices(cx, &model);
    assert!(told.is_empty(), "{told:?}");
}

#[gpui_kit::test]
fn a_revert_drops_the_held_edits_with_the_rest(cx: &mut TestAppContext) {
    let (_dir, model) = held(cx);
    run(cx, &model, docs("newer"));
    run(cx, &model, Command::Revert(target()));
    let s = snap(cx, &model);
    assert!(s.stale.is_empty() && !s.content.requests[&ip("a.yml")].dirty);
    assert_eq!(url(&s, "a.yml"), "http://x/disk");
}

#[gpui_kit::test]
fn a_revert_that_finds_no_file_keeps_the_held_edits(cx: &mut TestAppContext) {
    let (dir, model) = held(cx);
    fs::remove_file(dir.path().join("a.yml")).expect("removes");
    run(cx, &model, Command::ReloadAll);
    notices(cx, &model);
    run(cx, &model, Command::Revert(target()));
    assert_eq!(notices(cx, &model), [NoticeKind::NotFound(target())]);
    assert!(holds_mine(cx, &model));
}

#[gpui_kit::test]
fn autosave_waits_for_the_answer_to_held_edits(cx: &mut TestAppContext) {
    let dir = two_requests();
    let w = watching(cx, &dir, None);
    let ws = w.ws.clone();
    let saver = cx.new(|cx| Autosave::new(ws, None, cx));
    saver.update(cx, |a, cx| a.set_enabled(true, cx));
    let file = dir.path().join("a.yml");
    fs::write(&file, request("a", "http://x/disk")).expect("writes");
    w.ws.update(cx, |ws, cx| {
        ws.send(&w.root, Command::Reload(vec![file]), cx);
        ws.send(&w.root, edit_url("a.yml", MINE), cx);
    });
    cx.run_until_parked();
    w.ws.update(cx, |ws, cx| {
        ws.send(&w.root, docs("newer"), cx);
        ws.send(&w.root, edit_url("b.yml", "http://x/other"), cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(AUTOSAVE_DELAY * 2);
    cx.run_until_parked();
    assert!(!disk(&dir).contains("newer"), "the answer comes first");
    let other = fs::read_to_string(dir.path().join("b.yml")).expect("reads");
    assert!(other.contains("http://x/other"), "other files are saved");
    w.ws.update(cx, |ws, cx| {
        ws.send(&w.root, Command::DiscardStale(target()), cx)
    });
    cx.run_until_parked();
    cx.executor().advance_clock(AUTOSAVE_DELAY * 2);
    cx.run_until_parked();
    assert!(disk(&dir).contains("newer"), "saved once answered");
}

#[gpui_kit::test]
fn a_save_that_makes_the_file_of_a_folder_anew_says_it_saved(cx: &mut TestAppContext) {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("f/folder.yml", &folder("f"))]);
    let model = open(cx, &dir);
    let file = dir.path().join("f/folder.yml");
    let target = Target::Folder(ip("f"));
    fs::remove_file(&file).expect("rm");
    send(cx, &model, Command::Reload(vec![file.clone()]));
    let command = Command::Edit {
        target: target.clone(),
        edit: Edit::Docs("mine".into()),
    };
    run(cx, &model, command);
    assert!(snap(cx, &model).stale.contains_key(&target));
    notices(cx, &model);
    run(cx, &model, Command::Save(target));
    assert!(file.exists());
    let text = "\"f\" was saved, but edits held back when its file changed on disk are still \
                waiting. Choose Apply mine or Discard.";
    assert_eq!(notices(cx, &model), warned(text));
}
