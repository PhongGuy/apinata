//! The workspace's team state: the read-only gate, clashes the editor cannot open, and problem events.

use crate::git_support::{Sandbox, write};
#[cfg(unix)]
use crate::git_support::{rerun_on_a_full_disk, write_big};
use crate::support::fake_trash::FakeTrash;
use crate::support::team::*;
use crate::support::*;
use apinata_app::command::{Command, Target, TreeOp};
use apinata_app::workspace::{Clash, ClashAnswer, ClashKind, WorkspaceEvent};
use apinata_core::team::{Block, ConflictCopies, Role, TeamState};
use gpui_kit::TestAppContext;
use std::sync::Arc;
use std::time::Duration;

const FAST: Duration = Duration::from_millis(50);

fn app(cx: &mut TestAppContext, sb: &Sandbox, col: &tempfile::TempDir) -> Started {
    http_ready(cx);
    team_started(cx, sb, col, |_, _| {}).0
}

fn clashes(cx: &mut TestAppContext, s: &Started) -> Vec<Clash> {
    s.ws.read_with(cx, |w, _| w.team_clashes(&s.root))
}

fn copy_clash(rel: &str) -> Clash {
    Clash {
        rel: rel.into(),
        kind: ClashKind::Copy,
    }
}

fn with_notes() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("notes.txt", "theirs\n"),
    ])
}

fn put_copy(s: &Started, rel: &str, text: &str) {
    std::fs::create_dir_all(copies_of(s)).unwrap();
    std::fs::write(copies_of(s).join(rel), text).unwrap();
}

/// Settles the clash at `rel` with `answer` and waits for what came of it.
fn answered(
    cx: &mut TestAppContext,
    s: &Started,
    rel: &str,
    answer: ClashAnswer,
) -> Result<(), String> {
    let task =
        s.ws.update(cx, |w, cx| w.settle_clash(&s.root, rel, answer, cx));
    cx.foreground_executor().block_test(task)
}

fn with_bin(cx: &mut TestAppContext, s: &Started, bin: FakeTrash) -> Arc<FakeTrash> {
    let bin = Arc::new(bin);
    s.ws.update(cx, |w, _| w.set_trash(bin.clone()));
    bin
}

/// Marks `rel` as deleted here, as a pull does when a teammate changed it.
fn put_mark(s: &Started, rel: &str) {
    let marks = ConflictCopies::new(copies_of(s)).marks_dir();
    std::fs::create_dir_all(&marks).unwrap();
    std::fs::write(marks.join(rel), "").unwrap();
}

fn delete_clash(rel: &str) -> Clash {
    Clash {
        rel: rel.into(),
        kind: ClashKind::DeletedLocally,
    }
}

#[gpui_kit::test]
fn the_read_role_refuses_edits_and_saves_and_says_so_once(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Read, FAST);
    let seen = events(cx, &s.ws);
    let root = s.root.clone();
    let sent = s.ws.update(cx, |w, cx| {
        [
            w.send(&root, edit_url("a.yml", "http://x/no"), cx),
            w.send(&root, edit_url("a.yml", "http://x/no2"), cx),
            w.send(&root, Command::Save(Target::Request(ip("a.yml"))), cx),
        ]
    });
    assert_eq!(sent, [None, None, None]);
    assert!(s.ws.read_with(cx, |w, _| w.is_team_read_only(&root)));
    let told = (seen.borrow().iter())
        .filter(|e| matches!(e, WorkspaceEvent::TeamReadOnly { .. }))
        .count();
    assert_eq!(told, 1);
    assert!(
        std::fs::read_to_string(col.path().join("a.yml"))
            .unwrap()
            .contains("x/0")
    );
}

#[gpui_kit::test]
fn a_role_the_server_lowered_turns_read_only(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let root = s.root.clone();
    assert!(
        s.ws.update(cx, |w, cx| w.send(
            &root,
            edit_url("a.yml", "http://x/1"),
            cx
        ))
        .is_some()
    );
    s.ws.update(cx, |w, cx| w.set_team_role(&root, Role::Read, cx));
    assert!(s.ws.read_with(cx, |w, _| w.is_team_read_only(&root)));
    assert!(
        s.ws.update(cx, |w, cx| w.send(
            &root,
            edit_url("a.yml", "http://x/2"),
            cx
        ))
        .is_none()
    );
}

#[gpui_kit::test]
fn a_copy_the_editor_cannot_open_is_a_clash_and_use_mine_pushes_it(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    let bare = shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_copy(&s, "notes.txt", "mine\n");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    wait_for(cx, "the clash", |cx| {
        clashes(cx, &s) == [copy_clash("notes.txt")]
    });
    answered(cx, &s, "notes.txt", ClashAnswer::UseMine).unwrap();
    assert_eq!(
        std::fs::read_to_string(col.path().join("notes.txt")).unwrap(),
        "mine\n"
    );
    assert!(!copies_of(&s).join("notes.txt").exists());
    assert_eq!(clashes(cx, &s), []);
    wait_for(cx, "mine pushed", |_| {
        origin_has(&sb, &bare, "notes.txt", "mine")
    });
}

#[gpui_kit::test]
fn keep_theirs_drops_the_copy_and_leaves_the_file(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_copy(&s, "notes.txt", "mine\n");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    wait_for(cx, "the clash", |cx| clashes(cx, &s).len() == 1);
    answered(cx, &s, "notes.txt", ClashAnswer::KeepTheirs).unwrap();
    assert_eq!(
        std::fs::read_to_string(col.path().join("notes.txt")).unwrap(),
        "theirs\n"
    );
    assert!(!copies_of(&s).join("notes.txt").exists());
    assert_eq!(clashes(cx, &s), []);
}

#[gpui_kit::test]
fn the_clash_list_is_read_from_memory_and_refreshed_by_the_loop(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_copy(&s, "notes.txt", "mine\n");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    wait_for(cx, "the clash", |cx| {
        clashes(cx, &s) == [copy_clash("notes.txt")]
    });
    // The copy goes behind the loop's back, so only a disk check on read would notice now.
    std::fs::remove_file(copies_of(&s).join("notes.txt")).unwrap();
    assert_eq!(clashes(cx, &s), [copy_clash("notes.txt")]);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.send(&root, edit_url("a.yml", "http://x/1"), cx);
        w.send(&root, Command::Save(Target::Request(ip("a.yml"))), cx);
    });
    wait_for(cx, "the next status drops it", |cx| {
        clashes(cx, &s).is_empty()
    });
}

#[gpui_kit::test]
fn an_adopted_copy_is_not_a_clash(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_copy(&s, "a.yml", &request("a", "http://x/mine"));
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    settle(cx);
    assert_eq!(clashes(cx, &s), []);
    assert!(
        copies_of(&s).join("a.yml").exists(),
        "the banner still owns it"
    );
}

#[gpui_kit::test]
fn a_file_deleted_here_and_changed_there_offers_delete_again(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let bare = shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let mate = sb.path().join("mate");
    write(&mate, "a.yml", &request("a", "http://x/theirs"));
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    std::fs::remove_file(col.path().join("a.yml")).unwrap();
    let deleted = Clash {
        rel: "a.yml".into(),
        kind: ClashKind::DeletedLocally,
    };
    wait_for(cx, "the clash", |cx| clashes(cx, &s) == [deleted.clone()]);
    assert!(col.path().join("a.yml").exists(), "their file came back");
    let bin = with_bin(cx, &s, FakeTrash::new());
    answered(cx, &s, "a.yml", ClashAnswer::DeleteAgain).unwrap();
    assert_eq!(bin.len(), 1);
    assert!(!col.path().join("a.yml").exists());
    assert_eq!(clashes(cx, &s), []);
    wait_for(cx, "the delete pushed", |_| {
        !origin_has(&sb, &bare, "a.yml", "http")
    });
}

fn rename_a_to_b() -> Command {
    Command::Tree(TreeOp::Rename {
        item: ip("a.yml"),
        name: "b".into(),
        rename_file: true,
    })
}

#[gpui_kit::test]
fn an_adopted_copy_follows_its_request_through_a_rename(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_copy(&s, "a.yml", &request("a", "http://x/mine"));
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    settle(cx);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.send(&root, rename_a_to_b(), cx));
    settle(cx);
    assert!(col.path().join("b.yml").exists());
    assert!(!copies_of(&s).join("a.yml").exists());
    let kept = std::fs::read_to_string(copies_of(&s).join("b.yml")).unwrap();
    assert!(kept.contains("x/mine"), "{kept}");
    // A fresh loop opens the moved copy as the renamed request's edits, not as a clash.
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    settle(cx);
    assert_eq!(clashes(cx, &s), []);
    assert!(copies_of(&s).join("b.yml").exists());
}

// A slow hook keeps the rename's commit running past the settle, so the restart meets the
// old loop mid-commit.
#[cfg(unix)]
#[gpui_kit::test]
fn a_restart_lets_the_old_loop_finish_its_commit(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let bare = shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let runs = sb.path().join("runs");
    hook(
        &col.path().join(".git/hooks"),
        "pre-commit",
        &runs,
        "sleep 2\n",
    );
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.send(&root, rename_a_to_b(), cx));
    settle(cx);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    assert!(origin_has(&sb, &bare, "b.yml", "http"));
}

#[gpui_kit::test]
fn a_delete_again_clash_follows_its_file_through_a_rename(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let mate = sb.path().join("mate");
    write(&mate, "a.yml", &request("a", "http://x/theirs"));
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    std::fs::remove_file(col.path().join("a.yml")).unwrap();
    let deleted = |rel: &str| Clash {
        rel: rel.into(),
        kind: ClashKind::DeletedLocally,
    };
    wait_for(cx, "the clash", |cx| clashes(cx, &s) == [deleted("a.yml")]);
    // The watcher reloads the returned file before the editor can rename it.
    settle(cx);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.send(&root, rename_a_to_b(), cx));
    wait_for(cx, "the renamed file", |_| {
        col.path().join("b.yml").exists()
    });
    settle(cx);
    assert_eq!(clashes(cx, &s), [deleted("b.yml")]);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    settle(cx);
    assert_eq!(clashes(cx, &s), [deleted("b.yml")]);
}

// Installs `body` as the executable hook `name` in `dir`, after a line that counts its runs
// in `runs`, so the hook can number its output by the run.
#[cfg(unix)]
fn hook(dir: &std::path::Path, name: &str, runs: &std::path::Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(dir).unwrap();
    let script = format!(
        "#!/bin/sh\necho run >> '{}'\nn=$(wc -l < '{}')\n{body}",
        runs.display(),
        runs.display()
    );
    std::fs::write(dir.join(name), script).unwrap();
    std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn runs_of(runs: &std::path::Path) -> usize {
    std::fs::read_to_string(runs).map_or(0, |t| t.lines().count())
}

fn problems(seen: &std::cell::RefCell<Vec<WorkspaceEvent>>) -> usize {
    (seen.borrow().iter())
        .filter(|e| matches!(e, WorkspaceEvent::TeamProblem { .. }))
        .count()
}

fn blocked(cx: &mut TestAppContext, s: &Started, is: fn(&Block) -> bool) -> bool {
    s.ws.read_with(cx, |w, _| {
        matches!(w.team_status(&s.root).map(|t| t.state), Some(TeamState::Blocked(b)) if is(&b))
    })
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_hook_refusal_is_one_problem_event(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let runs = sb.path().join("runs");
    hook(
        &col.path().join(".git/hooks"),
        "pre-commit",
        &runs,
        "echo nope >&2\nexit 1\n",
    );
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let seen = events(cx, &s.ws);
    std::fs::write(col.path().join("b.yml"), request("b", "http://x/b")).unwrap();
    wait_for(cx, "the hook block", |cx| {
        blocked(cx, &s, |b| matches!(b, Block::Hook { .. }))
    });
    settle(cx);
    assert_eq!(problems(&seen), 1);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_hook_whose_output_changes_on_each_save_is_one_problem_event(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let runs = sb.path().join("runs");
    hook(
        &col.path().join(".git/hooks"),
        "pre-commit",
        &runs,
        "echo \"refused, run $n\" >&2\nexit 1\n",
    );
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let seen = events(cx, &s.ws);
    for (i, rel) in ["b.yml", "c.yml", "d.yml"].into_iter().enumerate() {
        std::fs::write(col.path().join(rel), request(rel, "http://x/b")).unwrap();
        wait_for(cx, "the hook to run again", |_| runs_of(&runs) > i);
        wait_for(cx, "the hook block", |cx| {
            blocked(cx, &s, |b| matches!(b, Block::Hook { .. }))
        });
    }
    settle(cx);
    assert_eq!(problems(&seen), 1);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_server_refusal_whose_text_changes_on_retry_is_one_problem_event(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let bare = shared_origin(&sb, col.path());
    let runs = sb.path().join("runs");
    hook(
        &bare.join("hooks"),
        "pre-receive",
        &runs,
        "echo \"refused, run $n\" >&2\nexit 1\n",
    );
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let seen = events(cx, &s.ws);
    std::fs::write(col.path().join("b.yml"), request("b", "http://x/b")).unwrap();
    for i in 0..3 {
        wait_for(cx, "the server hook to run", |_| runs_of(&runs) > i);
        wait_for(cx, "the failed block", |cx| {
            blocked(cx, &s, |b| matches!(b, Block::Failed { .. }))
        });
        s.ws.read_with(cx, |w, _| w.team_sync(&s.root))
            .unwrap()
            .retry();
    }
    wait_for(cx, "the last retry", |_| runs_of(&runs) > 3);
    settle(cx);
    assert_eq!(problems(&seen), 1);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_secret_refusal_with_new_findings_is_a_new_problem_event(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let bare = shared_origin(&sb, col.path());
    let runs = sb.path().join("runs");
    // Every run lists a finding under a new rule, beside a line that changes too.
    hook(
        &bare.join("hooks"),
        "pre-receive",
        &runs,
        "echo \"checked, run $n\" >&2\n\
         echo \"potluck-reject secret_env_file refs%2Fheads%2Fmain b.yml rule$n\" >&2\nexit 1\n",
    );
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let seen = events(cx, &s.ws);
    std::fs::write(col.path().join("b.yml"), request("b", "http://x/b")).unwrap();
    wait_for(cx, "the secret block", |cx| {
        blocked(cx, &s, |b| matches!(b, Block::Refused { .. }))
    });
    s.ws.read_with(cx, |w, _| w.team_sync(&s.root))
        .unwrap()
        .retry();
    wait_for(cx, "the second refusal", |_| runs_of(&runs) > 1);
    wait_for(cx, "the secret block", |cx| {
        blocked(cx, &s, |b| matches!(b, Block::Refused { .. }))
    });
    settle(cx);
    assert_eq!(problems(&seen), 2);
}

#[gpui_kit::test]
fn the_read_role_refuses_a_replace_and_its_reply_closes(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Read, FAST);
    let root = s.root.clone();
    let (reply, answer) = async_channel::bounded(1);
    let command = Command::Replace {
        query: "x/0".into(),
        replacement: "x/no".into(),
        options: Default::default(),
        scope: apinata_core::ReplaceScope::All,
        reply,
    };
    assert!(
        s.ws.update(cx, |w, cx| w.send(&root, command, cx))
            .is_none()
    );
    assert!(answer.try_recv().is_err_and(|e| e.is_closed()));
}

#[gpui_kit::test]
fn each_refused_replace_import_and_conversion_says_read_only(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Read, FAST);
    let seen = events(cx, &s.ws);
    let root = s.root.clone();
    let expected = apinata_core::Collection::open(col.path())
        .unwrap()
        .conversion_preview(&ip("a.yml"), apinata_core::RequestKind::Graphql)
        .unwrap();
    let env = apinata_core::import::parse_environment(
        None,
        br#"{"name":"dev","values":[],"_postman_variable_scope":"environment"}"#,
    )
    .unwrap();
    let sent = s.ws.update(cx, |w, cx| {
        // A refused save first spends the once-per-loop notice an autosave would raise.
        let save = w.send(&root, Command::Save(Target::Request(ip("a.yml"))), cx);
        let replace = Command::Replace {
            query: "x/0".into(),
            replacement: "x/no".into(),
            options: Default::default(),
            scope: apinata_core::ReplaceScope::All,
            reply: async_channel::bounded(1).0,
        };
        let convert = Command::ConvertKind {
            item: ip("a.yml"),
            kind: apinata_core::RequestKind::Graphql,
            expected,
            reply: async_channel::bounded(1).0,
        };
        let import = Command::ImportEnvironment {
            env,
            reply: async_channel::bounded(1).0,
        };
        [
            save,
            w.send(&root, replace, cx),
            w.send(&root, convert, cx),
            w.send(&root, import, cx),
        ]
    });
    assert_eq!(sent, [None, None, None, None]);
    let told = (seen.borrow().iter())
        .filter(|e| matches!(e, WorkspaceEvent::TeamReadOnly { .. }))
        .count();
    assert_eq!(told, 4);
}

#[gpui_kit::test]
fn the_read_role_still_drops_drafts(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Read, FAST);
    let seen = events(cx, &s.ws);
    let root = s.root.clone();
    let sent = s.ws.update(cx, |w, cx| {
        [
            w.send(&root, Command::Revert(Target::Request(ip("a.yml"))), cx),
            w.send(
                &root,
                Command::DiscardStale(Target::Request(ip("a.yml"))),
                cx,
            ),
            w.send(
                &root,
                Command::Tree(TreeOp::DiscardDraft { draft: ip("a.yml") }),
                cx,
            ),
        ]
    });
    assert!(sent.iter().all(Option::is_some), "{sent:?}");
    assert!(!(seen.borrow().iter()).any(|e| matches!(e, WorkspaceEvent::TeamReadOnly { .. })));
}

#[gpui_kit::test]
fn a_read_only_folder_only_keeps_theirs(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_copy(&s, "notes.txt", "mine\n");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    wait_for(cx, "the clash", |cx| clashes(cx, &s).len() == 1);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_team_role(&root, Role::Read, cx));
    for answer in [ClashAnswer::UseMine, ClashAnswer::DeleteAgain] {
        assert_eq!(
            answered(cx, &s, "notes.txt", answer),
            Err("you can only read this collection".to_owned())
        );
    }
    assert_eq!(
        std::fs::read_to_string(col.path().join("notes.txt")).unwrap(),
        "theirs\n"
    );
    answered(cx, &s, "notes.txt", ClashAnswer::KeepTheirs).unwrap();
    assert_eq!(clashes(cx, &s), []);
}

#[gpui_kit::test]
fn an_open_delete_again_clash_survives_a_restart(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let mate = sb.path().join("mate");
    write(&mate, "a.yml", &request("a", "http://x/theirs"));
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    std::fs::remove_file(col.path().join("a.yml")).unwrap();
    let deleted = Clash {
        rel: "a.yml".into(),
        kind: ClashKind::DeletedLocally,
    };
    wait_for(cx, "the clash", |cx| clashes(cx, &s) == [deleted.clone()]);
    // A fresh loop holds nothing in memory from the last one, as after an app restart.
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    settle(cx);
    assert_eq!(clashes(cx, &s), [deleted]);
    let bin = with_bin(cx, &s, FakeTrash::new());
    answered(cx, &s, "a.yml", ClashAnswer::DeleteAgain).unwrap();
    assert_eq!(bin.len(), 1);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    settle(cx);
    assert_eq!(clashes(cx, &s), []);
}

// Deletes `a.yml` here while a teammate changes it to `url` there, so the next pull clashes.
fn delete_here_change_there(sb: &Sandbox, col: &tempfile::TempDir, url: &str) {
    let mate = sb.path().join("mate");
    sb.git(&mate, &["pull", "-q"]);
    write(&mate, "a.yml", &request("a", url));
    sb.commit_all(&mate, url);
    sb.git(&mate, &["push", "-q"]);
    std::fs::remove_file(col.path().join("a.yml")).unwrap();
}

#[gpui_kit::test]
fn the_same_delete_clash_shows_again_after_it_was_dismissed(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let deleted = Clash {
        rel: "a.yml".into(),
        kind: ClashKind::DeletedLocally,
    };
    delete_here_change_there(&sb, &col, "http://x/theirs1");
    wait_for(cx, "the first clash", |cx| {
        clashes(cx, &s) == [deleted.clone()]
    });
    answered(cx, &s, "a.yml", ClashAnswer::KeepTheirs).unwrap();
    assert_eq!(clashes(cx, &s), []);
    settle(cx);
    // The second pull conflicts on the very same path, so its conflict list is unchanged.
    delete_here_change_there(&sb, &col, "http://x/theirs2");
    wait_for(cx, "the second clash", |cx| {
        clashes(cx, &s) == [deleted.clone()]
    });
}

#[cfg(unix)]
#[gpui_kit::test]
fn use_mine_never_writes_through_a_symlink(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_copy(&s, "notes.txt", "mine\n");
    std::fs::create_dir_all(copies_of(&s).join("sub")).unwrap();
    std::fs::write(copies_of(&s).join("sub/n.txt"), "mine\n").unwrap();
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    wait_for(cx, "the clashes", |cx| clashes(cx, &s).len() == 2);
    let outside = sb.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("target.txt"), "outside\n").unwrap();
    std::fs::remove_file(col.path().join("notes.txt")).unwrap();
    std::os::unix::fs::symlink(outside.join("target.txt"), col.path().join("notes.txt")).unwrap();
    std::os::unix::fs::symlink(&outside, col.path().join("sub")).unwrap();
    for rel in ["notes.txt", "sub/n.txt"] {
        let done = answered(cx, &s, rel, ClashAnswer::UseMine);
        assert!(done.is_err(), "{rel}");
    }
    assert_eq!(
        std::fs::read_to_string(outside.join("target.txt")).unwrap(),
        "outside\n"
    );
    assert!(!outside.join("n.txt").exists());
}

#[gpui_kit::test]
fn a_clash_is_settled_later_and_only_by_its_first_answer(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    let bin = with_bin(cx, &s, FakeTrash::new());
    put_mark(&s, "notes.txt");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    assert_eq!(clashes(cx, &s), [delete_clash("notes.txt")]);
    let copies = ConflictCopies::new(copies_of(&s));
    let mut settle = |answer| {
        s.ws.update(cx, |w, cx| w.settle_clash(&s.root, "notes.txt", answer, cx))
    };
    let first = settle(ClashAnswer::KeepTheirs);
    let second = settle(ClashAnswer::DeleteAgain);
    assert_eq!(
        copies.deleted().unwrap(),
        ["notes.txt"],
        "the call itself does not touch the disk"
    );
    // The mark goes, and a pull makes a new one before the app hears of the first answer.
    while !copies.deleted().unwrap().is_empty() {
        assert!(cx.executor().tick(), "the answer is still to run");
    }
    put_mark(&s, "notes.txt");
    assert_eq!(cx.foreground_executor().block_test(first), Ok(()));
    assert_eq!(cx.foreground_executor().block_test(second), Ok(()));
    assert!(col.path().join("notes.txt").exists());
    assert_eq!(bin.len(), 0);
    assert_eq!(clashes(cx, &s), [delete_clash("notes.txt")]);
    answered(cx, &s, "notes.txt", ClashAnswer::KeepTheirs).unwrap();
    assert_eq!(clashes(cx, &s), []);
}

#[gpui_kit::test]
fn a_trash_that_refuses_keeps_the_file_and_the_row(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_mark(&s, "notes.txt");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let file = col.path().join("notes.txt");
    for (bin, why) in [
        (FakeTrash::refusing("the bin is full"), "the bin is full"),
        (
            FakeTrash::broken(),
            "the trash is not available: no trash here",
        ),
    ] {
        with_bin(cx, &s, bin);
        let want = format!(
            "{why}, so nothing was deleted. Delete it in your file manager, or choose Keep theirs."
        );
        let done = answered(cx, &s, "notes.txt", ClashAnswer::DeleteAgain);
        assert_eq!(done, Err(want));
        assert!(file.exists());
        assert_eq!(clashes(cx, &s), [delete_clash("notes.txt")]);
    }
    let bin = with_bin(cx, &s, FakeTrash::new());
    answered(cx, &s, "notes.txt", ClashAnswer::DeleteAgain).unwrap();
    assert!(!file.exists());
    assert_eq!(bin.len(), 1);
}

#[gpui_kit::test]
fn only_a_confirmed_answer_deletes_for_good(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    let bin = with_bin(cx, &s, FakeTrash::broken());
    put_mark(&s, "notes.txt");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    answered(cx, &s, "notes.txt", ClashAnswer::DeleteWithoutTrash).unwrap();
    assert!(!col.path().join("notes.txt").exists());
    assert_eq!(bin.len(), 0);
    assert_eq!(clashes(cx, &s), []);
}

#[gpui_kit::test]
fn a_saved_side_cannot_be_answered_with_a_delete(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    let bin = with_bin(cx, &s, FakeTrash::new());
    put_copy(&s, "notes.txt", "mine\n");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    wait_for(cx, "the clash", |cx| clashes(cx, &s).len() == 1);
    for answer in [ClashAnswer::DeleteAgain, ClashAnswer::DeleteWithoutTrash] {
        let why = "a saved side can't be deleted again, only used or dropped";
        assert_eq!(answered(cx, &s, "notes.txt", answer), Err(why.to_owned()));
    }
    assert!(col.path().join("notes.txt").exists());
    assert_eq!(bin.len(), 0);
    assert_eq!(clashes(cx, &s), [copy_clash("notes.txt")]);
}

// Each round runs the tasks in another order; the push must never come before the write.
#[gpui_kit::test(iterations = 6)]
fn a_collection_closed_meanwhile_still_commits_the_answer(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    let bare = shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    put_copy(&s, "notes.txt", "mine\n");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    wait_for(cx, "the clash", |cx| clashes(cx, &s).len() == 1);
    let task = s.ws.update(cx, |w, cx| {
        let task = w.settle_clash(&s.root, "notes.txt", ClashAnswer::UseMine, cx);
        w.close(&s.root, cx);
        task
    });
    assert_eq!(cx.foreground_executor().block_test(task), Ok(()));
    wait_for(cx, "mine pushed", |_| {
        origin_has(&sb, &bare, "notes.txt", "mine")
    });
}

/// Only where names ignore case: elsewhere the old name is simply gone.
#[gpui_kit::test]
fn a_file_spelled_differently_now_is_refused_and_its_row_stays(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("notes.txt", "theirs\n"),
        ("plan.txt", "theirs\n"),
    ]);
    if !col.path().join("OPENCOLLECTION.YML").exists() {
        return;
    }
    let sb = Sandbox::new();
    shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    let bin = with_bin(cx, &s, FakeTrash::new());
    put_mark(&s, "notes.txt");
    put_copy(&s, "plan.txt", "mine\n");
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let rows = [copy_clash("plan.txt"), delete_clash("notes.txt")];
    wait_for(cx, "the clashes", |cx| clashes(cx, &s) == rows);
    for (from, to) in [("notes.txt", "Notes.txt"), ("plan.txt", "Plan.txt")] {
        // Through a third name, as Linux leaves the entry as it is otherwise.
        std::fs::rename(col.path().join(from), col.path().join("aside")).unwrap();
        std::fs::rename(col.path().join("aside"), col.path().join(to)).unwrap();
    }
    let differs = "its name or a folder's name is spelled differently on disk now, so nothing was";
    for (rel, answer, rest) in [
        (
            "notes.txt",
            ClashAnswer::DeleteAgain,
            "deleted. Rename it back and try again, or choose Keep theirs.",
        ),
        (
            "plan.txt",
            ClashAnswer::UseMine,
            "written and your side is still kept. Rename it back and try again.",
        ),
    ] {
        let done = answered(cx, &s, rel, answer);
        assert_eq!(done, Err(format!("{differs} {rest}")));
    }
    assert_eq!(bin.len(), 0);
    for name in ["Notes.txt", "Plan.txt"] {
        let text = std::fs::read_to_string(col.path().join(name)).unwrap();
        assert_eq!(text, "theirs\n", "{name}");
    }
    assert_eq!(clashes(cx, &s), rows);
    for rel in ["notes.txt", "plan.txt"] {
        answered(cx, &s, rel, ClashAnswer::KeepTheirs).unwrap();
    }
    assert_eq!(clashes(cx, &s), []);
}

fn held_text(cx: &mut TestAppContext, s: &Started) -> Option<String> {
    s.ws.read_with(cx, |w, _| match w.team_status(&s.root)?.state {
        TeamState::Blocked(Block::Held { message }) => Some(message),
        _ => None,
    })
}

// Going back to the branch changes no file of the collection, only git's own.
#[gpui_kit::test]
fn a_git_change_wakes_a_held_sync(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let bare = shared_origin(&sb, col.path());
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    sb.git(col.path(), &["switch", "-q", "--detach"]);
    std::fs::write(col.path().join("b.yml"), request("b", "http://x/b")).unwrap();
    wait_for(cx, "the hold", |cx| held_text(cx, &s).is_some());
    settle(cx);
    assert!(!origin_has(&sb, &bare, "b.yml", "x/b"));
    sb.git(col.path(), &["switch", "-q", "main"]);
    wait_for(cx, "the push", |_| origin_has(&sb, &bare, "b.yml", "x/b"));
}

#[gpui_kit::test]
fn conflicts_resolved_one_by_one_are_one_problem_event(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let both = |side: &str| {
        write(
            col.path(),
            "a.yml",
            &request("a", &format!("http://x/{side}")),
        );
        write(col.path(), "notes.txt", &format!("{side}\n"));
        sb.commit_all(col.path(), side);
    };
    sb.git(col.path(), &["switch", "-q", "-c", "side"]);
    both("side");
    sb.git(col.path(), &["switch", "-q", "main"]);
    both("main");
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let seen = events(cx, &s.ws);
    sb.git_fails(col.path(), &["cherry-pick", "side"]);
    wait_for(cx, "both files", |cx| {
        held_text(cx, &s).is_some_and(|t| t.starts_with("a.yml and 1 more file have"))
    });
    settle(cx);
    sb.git(col.path(), &["add", "a.yml"]);
    wait_for(cx, "the other file", |cx| {
        held_text(cx, &s).is_some_and(|t| t.starts_with("notes.txt has a conflict"))
    });
    settle(cx);
    assert_eq!(problems(&seen), 1);
}

// A refused commit leaves its files in the index, which is a git change too: waking up for it
// would commit again and again.
#[cfg(unix)]
#[gpui_kit::test]
fn a_git_change_wakes_no_other_state(cx: &mut TestAppContext) {
    use apinata_app::git_status::GitChange;
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    let runs = sb.path().join("runs");
    hook(
        &col.path().join(".git/hooks"),
        "pre-commit",
        &runs,
        "echo nope >&2\nexit 1\n",
    );
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    std::fs::write(col.path().join("b.yml"), request("b", "http://x/b")).unwrap();
    wait_for(cx, "the hook block", |cx| {
        blocked(cx, &s, |b| matches!(b, Block::Hook { .. }))
    });
    let shown_as = |cx: &mut TestAppContext, change: GitChange| {
        s.ws.read_with(cx, |w, _| {
            (w.git_changes(&s.root)).is_some_and(|c| c.get("b.yml") == Some(&change))
        })
    };
    wait_for(cx, "b.yml staged", |cx| shown_as(cx, GitChange::Added));
    settle(cx);
    let before = runs_of(&runs);
    sb.git(col.path(), &["reset", "-q"]);
    wait_for(cx, "b.yml unstaged", |cx| {
        shown_as(cx, GitChange::Untracked)
    });
    settle(cx);
    assert_eq!(runs_of(&runs), before);
}

#[gpui_kit::test]
fn files_moved_away_one_by_one_are_one_problem_event(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    write(col.path(), ".git/info/exclude", ".env\nkeys.own\n");
    let mate = sb.path().join("mate");
    for rel in [".env", "keys.own"] {
        write(col.path(), rel, "mine\n");
        write(&mate, rel, "theirs\n");
    }
    sb.commit_all(&mate, "both");
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let seen = events(cx, &s.ws);
    sb.git(&mate, &["push", "-q"]);
    s.ws.read_with(cx, |w, _| w.team_sync(&s.root))
        .unwrap()
        .remote_moved(None);
    let named = |cx: &mut TestAppContext, files: &str| {
        s.ws.read_with(cx, |w, _| match w.team_status(&s.root).map(|t| t.state) {
            Some(TeamState::Blocked(Block::InTheWay { message })) => {
                message.contains(&format!("your own {files}, which"))
            }
            _ => false,
        })
    };
    wait_for(cx, "both files", |cx| named(cx, ".env, keys.own"));
    settle(cx);
    std::fs::rename(col.path().join(".env"), sb.path().join("away")).unwrap();
    wait_for(cx, "the other file", |cx| named(cx, "keys.own"));
    settle(cx);
    assert_eq!(problems(&seen), 1);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_git_change_does_not_wake_a_sync_with_a_file_in_the_way(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared_origin(&sb, col.path());
    write(col.path(), ".git/info/exclude", ".env\n");
    write(col.path(), ".env", "HOST=mine\n");
    // Every fetch and every look at the remote starts this once.
    let log = sb.path().join("fetches");
    let body = format!(
        "#!/bin/sh\necho x >> '{}'\nexec git upload-pack \"$@\"\n",
        log.display()
    );
    let tool = sb.fake_tool("tools", "upload", &body).join("upload");
    let args = ["config", "remote.origin.uploadpack", tool.to_str().unwrap()];
    sb.git(col.path(), &args);
    let fetches = || std::fs::read_to_string(&log).unwrap().lines().count();
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let mate = sb.path().join("mate");
    write(&mate, ".env", "HOST=team\n");
    sb.commit_all(&mate, "env");
    sb.git(&mate, &["push", "-q"]);
    s.ws.read_with(cx, |w, _| w.team_sync(&s.root))
        .unwrap()
        .remote_moved(None);
    let stopped =
        |cx: &mut TestAppContext| blocked(cx, &s, |b| matches!(b, Block::InTheWay { .. }));
    wait_for(cx, "the refusal", stopped);
    settle(cx);
    let before = fetches();

    // Only git's index changes, no file of the collection.
    sb.git(col.path(), &["rm", "-q", "--cached", "a.yml"]);
    wait_for(cx, "the app to see the index", |cx| {
        s.ws.read_with(cx, |w, _| {
            (w.git_changes(&s.root)).is_some_and(|c| c.get("a.yml").is_some())
        })
    });
    settle(cx);
    assert_eq!(fetches(), before, "a change in git started a pull");
    assert!(stopped(cx));
}

#[cfg(unix)]
#[gpui_kit::test]
fn files_that_go_one_by_one_are_one_problem_event(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    for rel in ["one/a.yml", "two/b.yml"] {
        write(col.path(), rel, &request("gone", "http://x/g"));
    }
    shared_origin(&sb, col.path());
    let one = ModeGuard::set(col.path().join("one"), 0o555);
    let two = ModeGuard::set(col.path().join("two"), 0o555);
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let seen = events(cx, &s.ws);
    let mate = sb.path().join("mate");
    for rel in ["one/a.yml", "two/b.yml"] {
        std::fs::remove_file(mate.join(rel)).unwrap();
    }
    sb.commit_all(&mate, "gone");
    sb.git(&mate, &["push", "-q"]);
    let sync = s.ws.read_with(cx, |w, _| w.team_sync(&s.root)).unwrap();
    sync.remote_moved(None);
    let named = |cx: &mut TestAppContext, file: &str| {
        s.ws.read_with(cx, |w, _| match w.team_status(&s.root).map(|t| t.state) {
            Some(TeamState::Blocked(Block::NotRemoved { message })) => message.starts_with(file),
            _ => false,
        })
    };
    wait_for(cx, "the first file", |cx| named(cx, "one/a.yml "));
    settle(cx);
    one.restore();
    sync.retry();
    wait_for(cx, "the other file", |cx| named(cx, "two/b.yml "));
    settle(cx);
    assert_eq!(problems(&seen), 1);
    two.restore();
}

// Both files wait for one switch, so one notice tells of it however often sync tries.
#[cfg(unix)]
#[gpui_kit::test]
fn a_switch_that_waits_is_one_problem_event_and_sync_goes_on(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    for rel in ["one/a.yml", "two/b.yml"] {
        write(col.path(), rel, &request("old", "http://x/old"));
    }
    let bare = shared_origin(&sb, col.path());
    sb.git(col.path(), &["switch", "-q", "-c", "side"]);
    for rel in ["one/a.yml", "two/b.yml"] {
        write(col.path(), rel, &request("new", "http://x/new"));
    }
    sb.commit_all(col.path(), "new");
    sb.git(col.path(), &["push", "-q", "-u", "origin", "side"]);
    let tip = sb.git(col.path(), &["rev-parse", "HEAD"]);
    sb.git(col.path(), &["switch", "-q", "main"]);
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let seen = events(cx, &s.ws);
    let one = ModeGuard::set(col.path().join("one"), 0o555);
    let two = ModeGuard::set(col.path().join("two"), 0o555);
    let rows = apinata_core::branches(&s.root, &sb.options()).unwrap();
    let side = rows.iter().find(|b| b.local.as_deref() == Some("side"));
    apinata_core::switch_branch(&s.root, side.unwrap(), &sb.options()).unwrap();
    let named = |cx: &mut TestAppContext, files: &str| {
        s.ws.read_with(cx, |w, _| match w.team_status(&s.root).map(|t| t.state) {
            Some(TeamState::Blocked(Block::NotWritten { message })) => {
                message.contains(&format!("yet: {files}. "))
            }
            _ => false,
        })
    };
    write(col.path(), "own.yml", &request("own", "http://x/own"));
    wait_for(cx, "both files", |cx| named(cx, "one/a.yml, two/b.yml"));
    write(col.path(), "late.yml", &request("late", "http://x/late"));
    settle(cx);
    // On a busy machine the try that the last file woke can still run.
    wait_for(cx, "both files again", |cx| {
        named(cx, "one/a.yml, two/b.yml")
    });
    one.restore();
    write(col.path(), "third.yml", &request("third", "http://x/third"));
    wait_for(cx, "the other file", |cx| named(cx, "two/b.yml"));
    settle(cx);
    assert_eq!(problems(&seen), 1);
    assert_eq!(sb.git(col.path(), &["rev-parse", "HEAD"]), tip);
    two.restore();
    // Another window or the command line finishes it, and nobody presses Retry.
    apinata_core::settle_move(&s.root, &sb.options()).unwrap();
    wait_for(cx, "rest", |cx| {
        s.ws.read_with(cx, |w, _| {
            (w.team_status(&s.root)).is_some_and(|t| t.state == TeamState::Idle && t.unpushed == 0)
        })
    });
    settle(cx);
    let range = format!("{}..side", tip.trim());
    let sent = sb.git(&bare, &["diff", "--name-only", &range]);
    assert_eq!(sent, "late.yml\nown.yml\nthird.yml\n");
    assert_eq!(problems(&seen), 1);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_try_on_a_full_disk_leaves_the_sync_at_rest(cx: &mut TestAppContext) {
    if rerun_on_a_full_disk() {
        return;
    }
    let (sb, col) = (Sandbox::new(), collection());
    write(col.path(), "ro/x.yml", &request("old", "http://x/old"));
    shared_origin(&sb, col.path());
    sb.git(col.path(), &["switch", "-q", "-c", "side"]);
    let long = "# a comment that makes this file long\n".repeat(5000);
    let new = request("new", "http://x/new") + &long;
    write_big(col.path(), "ro/x.yml", &new);
    sb.commit_all(col.path(), "new");
    sb.git(col.path(), &["push", "-q", "-u", "origin", "side"]);
    sb.git(col.path(), &["switch", "-q", "main"]);
    let s = app(cx, &sb, &col);
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let guard = ModeGuard::set(col.path().join("ro"), 0o555);
    let rows = apinata_core::branches(&s.root, &sb.options()).unwrap();
    let side = rows.iter().find(|b| b.local.as_deref() == Some("side"));
    apinata_core::switch_branch(&s.root, side.unwrap(), &sb.options()).unwrap();
    guard.restore();
    let sync = s.ws.read_with(cx, |w, _| w.team_sync(&s.root)).unwrap();
    sync.retry();
    write(col.path(), "own.yml", &request("own", "http://x/own"));
    let waits =
        |cx: &mut TestAppContext| blocked(cx, &s, |b| matches!(b, Block::NotWritten { .. }));
    wait_for(cx, "the wait", waits);
    settle(cx);
    // Each try makes the file anew, so a file that stays as it is means that nothing tries.
    let file = col.path().join("ro/x.yml");
    let written = || std::fs::metadata(&file).unwrap().modified().unwrap();
    assert!(std::fs::metadata(&file).unwrap().len() < new.len() as u64);
    // The change of `own.yml` can wake one more try.
    wait_for(cx, "rest", |cx| {
        let before = written();
        settle(cx);
        waits(cx) && written() == before
    });
    let before = written();
    settle(cx);
    settle(cx);
    assert_eq!(written(), before, "the sync woke itself");
    assert!(waits(cx));
}
