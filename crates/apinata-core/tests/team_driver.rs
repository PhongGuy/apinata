//! The driver against a local bare origin: debounced commits, pushes, pulls, conflicts,
//! the read role, a secret refusal, offline, a refusing hook and flush.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

#[cfg(unix)]
use crate::common;
use crate::git_branch::cloned;
use crate::git_support::{Sandbox, real_git, write};
#[cfg(unix)]
use crate::git_support::{rerun_on_a_full_disk, write_big};
use crate::git_sync::{local_commit, logged, rev, wrapped};
use crate::rewritten_history::{
    KINDS, SECRET as PURGED, disagree, kept, my_reused, push_to_topic, reused, rewrite, run_named,
    sent, shared, took_in_main,
};
use crate::secret_renames::{env, env_with_host, names, row};
use crate::team_auth::TOKEN;
use crate::team_rebase::half_done::{NEW, plain, text};
use crate::team_rebase::moved_away::renamed;
use crate::team_rebase::nested::{
    empty, remove_submodule, repository, tracked_for_a_submodule, with_submodule,
};
use crate::team_rebase::submodules::{shared_submodule, team_moves};
use crate::team_rebase::{base_with, teammate};

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use apinata_core::team::ConflictCopies;
use apinata_core::team::{Block, Identity, Role, TeamAuth, TeamConfig, TeamState, TeamSync};
use apinata_core::{
    CancelFlag, Collection, ConflictKind, MemoryStore, PullRange, SecretStore, SyncError, push,
};

fn config(sb: &Sandbox, col: &Path, role: Role) -> TeamConfig {
    let copies = sb.path().join("copies").join(col.file_name().unwrap());
    TeamConfig::new(
        col.to_path_buf(),
        copies,
        TeamAuth::new("http://127.0.0.1:9", TOKEN),
        Identity::new("Ada", "ada@example.com"),
        role,
    )
    .base_options(sb.options())
    .debounce_unclamped(Duration::from_millis(50))
}

fn start(config: TeamConfig) -> TeamSync {
    TeamSync::start(config, Box::new(|_| {}))
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !done() {
        assert!(
            begun.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Git in the bare origin; `None` when it fails.
fn origin(sb: &Sandbox, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("--git-dir")
        .arg(sb.path().join("origin.git"))
        .args(args)
        .envs(sb.env())
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn origin_has(sb: &Sandbox, rel: &str, text: &str) -> bool {
    origin(sb, &["show", &format!("main:{rel}")]).is_some_and(|t| t.contains(text))
}

/// A second clone of origin at `<sandbox>/<name>`.
fn clone(sb: &Sandbox, name: &str) -> PathBuf {
    sb.git(
        sb.path(),
        &[
            "clone",
            "-q",
            sb.path().join("origin.git").to_str().unwrap(),
            name,
        ],
    );
    sb.path().join(name)
}

fn settled(sync: &TeamSync) -> bool {
    let s = sync.status();
    s.state == TeamState::Idle && s.unpushed == 0
}

#[test]
fn the_debounce_is_clamped_to_three_to_five_seconds() {
    let sb = Sandbox::new();
    let base = || config(&sb, &sb.path().join("x"), Role::Write);
    assert_eq!(
        base().debounce(Duration::from_secs(1)).debounce_time(),
        Duration::from_secs(3)
    );
    assert_eq!(
        base().debounce(Duration::from_secs(9)).debounce_time(),
        Duration::from_secs(5)
    );
    let fresh = TeamConfig::new(
        sb.path().into(),
        sb.path().into(),
        TeamAuth::new("http://127.0.0.1:9", TOKEN),
        Identity::new("Ada", "a@x"),
        Role::Write,
    );
    assert_eq!(fresh.debounce_time(), Duration::from_secs(4));
}

#[test]
fn a_change_is_committed_after_the_debounce_and_pushed_as_the_user() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let sync = start(config(&sb, &a, Role::Write));
    write(&a, "c.txt", "mine\n");
    sync.changed();
    wait("the push", || origin_has(&sb, "c.txt", "mine"));
    assert_eq!(
        origin(&sb, &["log", "-1", "--format=%an <%ae>", "main"]).unwrap(),
        "Ada <ada@example.com>\n"
    );
    wait("idle", || settled(&sync));
}

#[test]
fn a_remote_move_pulls_a_teammates_change() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let b = clone(&sb, "b");
    let (sa, sb_sync) = (
        start(config(&sb, &a, Role::Write)),
        start(config(&sb, &b, Role::Write)),
    );
    write(&a, "x.txt", "from a\n");
    sa.changed();
    wait("a's push", || origin_has(&sb, "x.txt", "from a"));
    sb_sync.remote_moved(None);
    wait("b's pull", || b.join("x.txt").is_file());
}

#[test]
fn a_conflict_writes_the_copy_and_pushes_the_rest() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let b = clone(&sb, "b");
    let sync = start(config(&sb, &a, Role::Write));
    wait("the start pull", || settled(&sync));
    write(&b, "a.txt", "theirs\n");
    sb.commit_all(&b, "theirs");
    sb.git(&b, &["push", "-q"]);
    write(&a, "a.txt", "mine\n");
    write(&a, "c.txt", "c\n");
    sync.changed();
    wait("the fallback push", || origin_has(&sb, "c.txt", "c"));
    wait("idle", || settled(&sync));
    let conflicts = sync.status().conflicts;
    assert_eq!(
        conflicts
            .iter()
            .map(|c| (c.path.as_str(), c.kind))
            .collect::<Vec<_>>(),
        [("a.txt", ConflictKind::BothChanged)]
    );
    let copy = sb.path().join("copies/col/a.txt");
    assert_eq!(std::fs::read_to_string(copy).unwrap(), "mine\n");
    assert!(origin_has(&sb, "a.txt", "theirs"));
}

#[test]
fn under_the_read_role_a_pull_never_pushes() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let b = clone(&sb, "b");
    write(&a, "kept.txt", "k\n");
    sb.commit_all(&a, "local");
    write(&b, "x.txt", "x\n");
    sb.commit_all(&b, "teammate");
    sb.git(&b, &["push", "-q"]);
    let sync = start(config(&sb, &a, Role::Read));
    wait("the start pull", || a.join("x.txt").is_file());
    wait("the read-only rest", || {
        sync.status().state == TeamState::ReadOnly { paused: false }
    });
    // Settled, the driver gets a window in which a wrong push would land before the check.
    std::thread::sleep(Duration::from_millis(300));
    assert!(!origin_has(&sb, "kept.txt", "k"));
    let status = sync.status();
    assert_eq!(
        (status.state, status.unpushed),
        (TeamState::ReadOnly { paused: false }, 1)
    );
}

const REFUSES_SECRETS: &str = "#!/bin/sh\nwhile read old new ref; do\n  if git log -p \"$new\" --not --all | grep -q s3cr3t; then\n    echo \"potluck-reject secret_value $ref environments/dev.yml secret_value\" >&2\n    exit 1\n  fi\ndone\n";

#[cfg(unix)]
#[test]
fn a_secret_refusal_blocks_until_retry_squashes_it_away() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    sb.fake_tool("origin.git/hooks", "pre-receive", REFUSES_SECRETS);
    let sync = start(config(&sb, &a, Role::Write));
    write(&a, "environments/dev.yml", "value: s3cr3t\n");
    sync.changed();
    wait("the refusal", || {
        matches!(
            sync.status().state,
            TeamState::Blocked(Block::Refused { .. })
        )
    });
    let TeamState::Blocked(Block::Refused { findings, .. }) = sync.status().state else {
        unreachable!()
    };
    assert_eq!(findings[0].path, "environments/dev.yml");
    write(&a, "environments/dev.yml", "value: fixed\n");
    sync.changed();
    wait("the local fix commit", || sync.status().unpushed == 2);
    sync.retry();
    wait("the squashed push", || {
        origin_has(&sb, "environments/dev.yml", "fixed")
    });
    assert!(
        !origin(&sb, &["log", "-p", "main"])
            .unwrap()
            .contains("s3cr3t")
    );
}

#[test]
fn offline_commits_pile_up_and_push_once_a_poll_reaches_the_server() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let bare = sb.path().join("origin.git");
    sb.git(
        &a,
        &[
            "remote",
            "set-url",
            "origin",
            "http://127.0.0.1:1/git/t/w.git",
        ],
    );
    let sync = start(config(&sb, &a, Role::Write));
    wait("offline", || sync.status().state == TeamState::Offline);
    write(&a, "c.txt", "c\n");
    sync.changed();
    wait("one unpushed", || sync.status().unpushed == 1);
    assert_eq!(sync.status().state, TeamState::Offline);
    sb.git(&a, &["remote", "set-url", "origin", bare.to_str().unwrap()]);
    sync.poll();
    wait("the push", || origin_has(&sb, "c.txt", "c"));
}

#[cfg(unix)]
#[test]
fn a_refusing_commit_hook_blocks_until_it_is_fixed() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let hooks = sb.fake_tool(
        "dest/col/.git/hooks",
        "pre-commit",
        "#!/bin/sh\necho nope >&2\nexit 1\n",
    );
    let sync = start(config(&sb, &a, Role::Write));
    write(&a, "c.txt", "c\n");
    sync.changed();
    wait(
        "the hook block",
        || matches!(&sync.status().state, TeamState::Blocked(Block::Hook { output }) if output.contains("nope")),
    );
    std::fs::remove_file(hooks.join("pre-commit")).unwrap();
    sync.changed();
    wait("the push", || origin_has(&sb, "c.txt", "c"));
}

#[test]
fn a_notice_during_the_debounce_commits_before_it_pulls() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let b = clone(&sb, "b");
    let sync = start(config(&sb, &a, Role::Write).debounce_unclamped(Duration::from_secs(60)));
    wait("the start pull", || settled(&sync));
    write(&b, "x.txt", "x\n");
    sb.commit_all(&b, "teammate");
    sb.git(&b, &["push", "-q"]);
    write(&a, "c.txt", "c\n");
    sync.changed();
    sync.remote_moved(None);
    wait("the pull and the push", || {
        a.join("x.txt").is_file() && origin_has(&sb, "c.txt", "c")
    });
    wait("idle", || settled(&sync));
}

#[test]
fn flush_commits_and_pushes_without_waiting_for_the_debounce() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let sync = start(config(&sb, &a, Role::Write).debounce_unclamped(Duration::from_secs(60)));
    wait("the start pull", || settled(&sync));
    write(&a, "c.txt", "c\n");
    sync.changed();
    assert!(sync.flush(Duration::from_secs(20)));
    assert!(origin_has(&sb, "c.txt", "c"));
}

/// Inputs and saves fired from another thread while offline, where a pending flush commits as
/// the push fails and a save can land mid-pull, reach git one call at a time and still settle;
/// a wrapping git records any overlap.
#[cfg(unix)]
#[test]
fn git_calls_never_overlap_under_a_burst_of_inputs() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    sb.git(
        &a,
        &[
            "remote",
            "set-url",
            "origin",
            "http://127.0.0.1:1/git/t/w.git",
        ],
    );
    let real = crate::git_support::real_git();
    let body = format!(
        "#!/bin/sh\ndir=${{0%/*}}\nif [ -n \"$LOCKGIT_IN\" ]; then exec '{real}' \"$@\"; fi\nexport LOCKGIT_IN=1\nmkdir \"$dir/lock\" 2>/dev/null || echo \"$*\" >> \"$dir/overlaps\"\nsleep 0.02\n'{real}' \"$@\"\ncode=$?\nrmdir \"$dir/lock\" 2>/dev/null\nexit $code\n",
        real = real.display()
    );
    let bin = sb.fake_git("lockgit", &body);
    let base = sb
        .options()
        .env("PATH", crate::git_support::path_with(&bin));
    let sync = start(config(&sb, &a, Role::Write).base_options(base));
    for n in 0..15 {
        write(&a, &format!("c{n}.txt"), "c\n");
        sync.changed();
        sync.flush(Duration::from_millis(5));
        sync.retry();
        sync.poll();
        sync.remote_moved(None);
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(
        sync.flush(Duration::from_secs(60)),
        "settled: {:?}",
        sync.status()
    );
    assert!(
        sync.status().unpushed > 0,
        "the offline commits landed locally"
    );
    assert_eq!(
        std::fs::read_to_string(bin.join("overlaps")).unwrap_or_default(),
        ""
    );
}

#[test]
fn a_change_with_nothing_to_commit_does_not_push() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&seen);
    let sync = TeamSync::start(
        config(&sb, &a, Role::Write),
        Box::new(move |s| sink.lock().unwrap().push(s.state.clone())),
    );
    wait("the start pull", || settled(&sync));
    seen.lock().unwrap().clear();
    sync.changed();
    wait("the commit to settle", || {
        seen.lock().unwrap().contains(&TeamState::Committing) && settled(&sync)
    });
    let states = seen.lock().unwrap().clone();
    assert!(!states.contains(&TeamState::Pushing), "{states:?}");
}

#[test]
fn unanswered_pulls_accumulate_into_one_pending_range() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let sync = start(config(&sb, &a, Role::Write));
    wait("the start pull", || settled(&sync));
    assert_eq!(
        sync.pending_renames(),
        None,
        "a pull that moved nothing records no range"
    );
    let before = rev(&sb, &a, "HEAD");
    let first_tip = teammate(&sb, &[("x.txt", Some("x\n"))]);
    sync.remote_moved(None);
    wait("the first pull", || {
        rev(&sb, &a, "HEAD") == first_tip && settled(&sync)
    });
    let first = sync.pending_renames().expect("recorded");
    assert_eq!(first, PullRange::new(before.clone(), first_tip));
    let tip = teammate(&sb, &[("y.txt", Some("y\n"))]);
    sync.remote_moved(None);
    wait("the second pull", || {
        rev(&sb, &a, "HEAD") == tip && settled(&sync)
    });
    let both = PullRange::new(before, tip);
    assert_eq!(sync.pending_renames(), Some(both.clone()));
    assert!(
        !sync.renames_settled(&first),
        "a stale range clears nothing"
    );
    assert_eq!(sync.pending_renames(), Some(both.clone()));
    assert!(sync.renames_settled(&both));
    assert_eq!(sync.pending_renames(), None);
}

#[test]
fn a_rename_held_back_by_a_clash_survives_a_later_pull_and_is_offered_once_settled() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    let (dev, qa) = (env("dev", &["token"]), env("qa", &["key"]));
    teammate(
        &sb,
        &[
            ("environments/dev.yml", Some(dev.as_str())),
            ("environments/qa.yml", Some(qa.as_str())),
        ],
    );
    sb.git(&a, &["pull", "-q", "--ff-only"]);
    let cfg = config(&sb, &a, Role::Write);
    let copies = ConflictCopies::new(cfg.copies().to_path_buf());
    let sync = start(cfg);
    wait("the start pull", || settled(&sync));
    let c = Collection::open(&a).unwrap();
    let store = MemoryStore::new();
    store.set(&c.secret_key("dev", "token"), "t1").unwrap();
    store.set(&c.secret_key("qa", "key"), "k1").unwrap();

    // A local edit of dev clashes with the teammate's rename of it.
    let theirs = env_with_host("staging", &["token"], "theirs");
    teammate(
        &sb,
        &[
            ("environments/dev.yml", None),
            ("environments/staging.yml", Some(theirs.as_str())),
        ],
    );
    write(
        &a,
        "environments/dev.yml",
        &env_with_host("dev", &["token"], "mine"),
    );
    sync.changed();
    let dev_copy = "environments/dev.yml".to_owned();
    wait("the clash", || {
        copies.list().unwrap().contains(&dev_copy) && settled(&sync)
    });
    let held_range = sync.pending_renames().expect("the clash pull left a range");
    let c = Collection::open(&a).unwrap();
    let held = c
        .secret_renames(&held_range, Some(&copies), &store, &sb.options())
        .unwrap();
    assert_eq!((held.renames.len(), held.held_back), (0, 1));

    // A later pull renames qa's variable while the clash is still open.
    let renamed_qa = env("qa", &["qa_key"]);
    let tip = teammate(&sb, &[("environments/qa.yml", Some(renamed_qa.as_str()))]);
    sync.remote_moved(None);
    wait("the second pull", || {
        rev(&sb, &a, "HEAD") == tip && settled(&sync)
    });
    let merged = sync.pending_renames().expect("still pending");
    assert_eq!(merged, PullRange::new(held_range.from.clone(), tip));
    let c = Collection::open(&a).unwrap();
    let still = c
        .secret_renames(&merged, Some(&copies), &store, &sb.options())
        .unwrap();
    assert_eq!(names(&still), [row("qa/key", &["qa/qa_key"], false)]);
    assert_eq!(still.held_back, 1);

    copies.remove("environments/dev.yml").unwrap();
    let all = c
        .secret_renames(&merged, Some(&copies), &store, &sb.options())
        .unwrap();
    assert_eq!(all.held_back, 0);
    assert_eq!(
        names(&all)
            .into_iter()
            .map(|(f, t, _)| (f, t))
            .collect::<Vec<_>>(),
        [
            ("dev/token".to_owned(), vec!["staging/token".to_owned()]),
            ("qa/key".to_owned(), vec!["qa/qa_key".to_owned()]),
        ]
    );
}

#[test]
fn a_pull_that_cannot_be_undone_blocks_as_failed_and_never_as_a_hook() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    write(&h.col, "f/r.yml", "new te");
    let lock = std::fs::File::create(h.col.join(".git/apinata-move.lock")).unwrap();
    lock.try_lock().unwrap();
    let hooks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = std::sync::Arc::clone(&hooks);
    let sync = TeamSync::start(
        config(&sb, &h.col, Role::Write),
        Box::new(move |status| {
            if matches!(status.state, TeamState::Blocked(Block::Hook { .. })) {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }),
    );
    write(&h.col, "own.txt", "mine\n");
    sync.changed();
    let blocked = || {
        matches!(&sync.status().state, TeamState::Blocked(Block::Failed { message })
            if message.starts_with("Another Apinata window or command"))
    };
    wait("the block", blocked);
    assert_eq!(rev(&sb, &h.col, "HEAD"), h.local, "nothing was committed");
    lock.unlock().unwrap();
    sync.retry();
    wait("my save on the server", || {
        origin_has(&sb, "own.txt", "mine")
    });
    wait("idle", || settled(&sync));
    assert_eq!(text(&h.col, "f/r.yml"), NEW);
    assert_eq!(hooks.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[cfg(unix)]
#[test]
fn a_reader_goes_on_when_another_window_finishes_first() {
    let sb = Sandbox::new();
    let a = cloned(&sb);
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    let other = format!("'{}' merge -q --ff-only origin/main", real_git().display());
    let (opts, _) = wrapped(&sb, "other", "commit-tree", &other, "");
    let sync = start(config(&sb, &a, Role::Read).base_options(opts));
    let rest = || sync.status().state == TeamState::ReadOnly { paused: false };
    wait("the start pull", || a.join("x.txt").is_file() && rest());
    teammate(&sb, &[("y.txt", Some("y\n"))]);
    sync.remote_moved(None);
    wait("the next pull", || a.join("y.txt").is_file() && rest());
}

#[test]
fn a_reader_is_not_told_to_discard_an_edit_git_hides() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let sb = Sandbox::new();
        let a = base_with(&sb, &[("e.txt", Some("public\n"))]);
        teammate(&sb, &[("e.txt", Some("changed\n"))]);
        sb.git(&a, &["update-index", flag, "e.txt"]);
        write(&a, "e.txt", "PRIVATE\n");
        let sync = start(config(&sb, &a, Role::Read));
        wait("the block", || {
            matches!(&sync.status().state, TeamState::Blocked(Block::Failed { message })
                if message.contains("'e.txt'"))
        });
        assert_eq!(text(&a, "e.txt"), "PRIVATE\n", "{flag}");
    }
}

/// A clone whose `main`, which is pushed, and `side` changed the same line of `a.txt`.
fn split(sb: &Sandbox) -> PathBuf {
    let a = cloned(sb);
    sb.git(&a, &["switch", "-q", "-c", "side"]);
    write(&a, "a.txt", "side\n");
    sb.commit_all(&a, "side");
    sb.git(&a, &["switch", "-q", "main"]);
    write(&a, "a.txt", "main\n");
    sb.commit_all(&a, "main");
    sb.git(&a, &["push", "-q", "origin", "main"]);
    a
}

fn held(sync: &TeamSync) -> bool {
    matches!(&sync.status().state, TeamState::Blocked(Block::Held { message })
        if message.starts_with("a.txt has a conflict from git"))
}

// A cherry-pick, since its one commit is replayed whole when the push finds a newer remote.
#[test]
fn sync_waits_for_a_conflict_and_then_pushes() {
    let sb = Sandbox::new();
    let a = split(&sb);
    let sync = start(config(&sb, &a, Role::Write));
    wait("the start pull", || settled(&sync));
    sb.git_fails(&a, &["cherry-pick", "side"]);
    write(&a, "c.txt", "c\n");
    let head = rev(&sb, &a, "HEAD");
    sync.changed();
    wait("the hold", || held(&sync));
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    sync.remote_moved(None);
    assert!(sync.flush(Duration::from_secs(20)));
    assert!(held(&sync), "{:?}", sync.status());
    assert_eq!(rev(&sb, &a, "HEAD"), head);
    assert!(!a.join("x.txt").exists(), "a pull waits too");
    assert!(!origin_has(&sb, "c.txt", "c"));

    write(&a, "a.txt", "both\n");
    sb.git(&a, &["add", "a.txt"]);
    sync.changed();
    wait("the push", || {
        origin_has(&sb, "a.txt", "both") && origin_has(&sb, "c.txt", "c")
    });
    wait("idle", || settled(&sync));
    assert_eq!(text(&a, "x.txt"), "x\n");
    let sent = origin(&sb, &["log", "-p", "--all"]).unwrap();
    assert!(!sent.contains("<<<<<<<"), "{sent}");
}

#[test]
fn stopping_the_merge_lets_the_owed_pull_run() {
    let sb = Sandbox::new();
    let a = split(&sb);
    let sync = start(config(&sb, &a, Role::Write));
    wait("the start pull", || settled(&sync));
    sb.git_fails(&a, &["merge", "-q", "side"]);
    sync.changed();
    wait("the hold", || held(&sync));
    let tip = teammate(&sb, &[("x.txt", Some("x\n"))]);
    sync.remote_moved(None);
    assert!(sync.flush(Duration::from_secs(20)));
    sb.git(&a, &["merge", "--abort"]);
    sync.changed();
    wait("the pull", || rev(&sb, &a, "HEAD") == tip && settled(&sync));
    assert_eq!(text(&a, "a.txt"), "main\n");
}

const SECRET: &str = "TOKEN=s3cret-value\n";

fn read_only(sync: &TeamSync, paused: bool) -> bool {
    sync.status().state == TeamState::ReadOnly { paused }
}

/// A reader's clone in which an older version added the `.env` line to the team's `.gitignore`.
fn older_edit(sb: &Sandbox) -> PathBuf {
    let a = base_with(sb, &[(".gitignore", Some("target/\n"))]);
    write(&a, ".gitignore", "target/\n.env\n");
    write(&a, ".env", SECRET);
    a
}

#[test]
fn an_older_gitignore_edit_is_cleared_by_one_discard() {
    let sb = Sandbox::new();
    let a = older_edit(&sb);
    let sync = start(config(&sb, &a, Role::Read));
    wait("the pause", || read_only(&sync, true));
    sync.discard();
    wait("the rest", || read_only(&sync, false));
    assert_eq!(text(&a, ".env"), SECRET);
    assert_eq!(text(&a, ".gitignore"), "target/\n");
    // Another change is looked at and does not pause it again.
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    sync.changed();
    sync.remote_moved(None);
    wait("the next pull", || {
        a.join("x.txt").is_file() && read_only(&sync, false)
    });
    assert_eq!(text(&a, ".env"), SECRET);
}

#[cfg(unix)]
#[test]
fn a_discard_that_cannot_write_the_rule_is_shown_and_can_be_repeated() {
    let sb = Sandbox::new();
    let a = older_edit(&sb);
    let exclude = a.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&exclude);
    std::os::unix::fs::symlink(sb.path().join("outside"), &exclude).unwrap();
    let sync = start(config(&sb, &a, Role::Read));
    wait("the pause", || read_only(&sync, true));
    sync.discard();
    wait("the block", || {
        matches!(&sync.status().state, TeamState::Blocked(Block::Failed { message })
            if message.starts_with("Nothing was discarded: ")
                && message.ends_with("choose Retry, then Discard again."))
    });
    assert_eq!(text(&a, ".gitignore"), "target/\n.env\n");
    std::fs::remove_file(&exclude).unwrap();
    sync.retry();
    wait("the pause after Retry", || read_only(&sync, true));
    sync.discard();
    wait("the rest", || read_only(&sync, false));
    assert_eq!(text(&a, ".env"), SECRET);
    assert_eq!(text(&a, ".gitignore"), "target/\n");
}

/// A reader presses Discard, Retry and Discard. Both times the text names `link`, and the secret in
/// `my.local` stays.
#[cfg(unix)]
fn refused_twice(sb: &Sandbox, a: &Path, link: &str) {
    let start_of_text = format!("Nothing was discarded: {link} is a link to my.local,");
    let sync = start(config(sb, a, Role::Read));
    for _ in 0..2 {
        wait("the pause", || read_only(&sync, true));
        sync.discard();
        wait("the block", || {
            matches!(&sync.status().state, TeamState::Blocked(Block::Failed { message })
                if message.starts_with(&start_of_text))
        });
        assert_eq!(text(a, "my.local"), SECRET);
        assert!(a.join(link).is_symlink());
        sync.retry();
    }
}

#[cfg(unix)]
#[test]
fn a_refused_discard_is_refused_again_after_retry() {
    let sb = Sandbox::new();
    let team = [(".gitignore", Some("target/\n")), ("team", Some("team\n"))];
    let a = base_with(&sb, &team);
    write(&a, ".gitignore", "target/\n*.local\n");
    write(&a, "my.local", SECRET);
    std::fs::remove_file(a.join("team")).unwrap();
    std::fs::create_dir(a.join("team")).unwrap();
    std::os::unix::fs::symlink("../my.local", a.join("team/.env")).unwrap();
    refused_twice(&sb, &a, "team/.env");
}

// Without the refusal the first Discard would delete `current` and the ignore file, and pause again
// at once, so that a second click deletes the secret.
#[cfg(unix)]
#[test]
fn a_new_link_between_env_and_its_file_is_refused_again_after_retry() {
    let sb = Sandbox::new();
    let a = base_with(&sb, &[]);
    write(&a, ".gitignore", "*.local\n");
    write(&a, "my.local", SECRET);
    std::os::unix::fs::symlink("my.local", a.join("current")).unwrap();
    std::os::unix::fs::symlink("current", a.join(".env")).unwrap();
    refused_twice(&sb, &a, ".env");
}

#[test]
fn a_reader_saving_a_secret_is_not_paused() {
    let sb = Sandbox::new();
    let a = base_with(&sb, &[(".gitignore", Some("target/\n"))]);
    let sync = start(config(&sb, &a, Role::Read));
    wait("the start pull", || read_only(&sync, false));
    let mut c = Collection::open(&a).unwrap();
    assert!(!c.ensure_dotenv_ignored_with(&sb.options()).unwrap());
    c.set_dotenv("TOKEN", "s3cret-value").unwrap();
    sync.changed();
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    sync.remote_moved(None);
    wait("the next pull", || {
        a.join("x.txt").is_file() && read_only(&sync, false)
    });
    assert_eq!(text(&a, ".gitignore"), "target/\n");
    assert!(text(&a, ".env").contains("s3cret-value"));
}

fn write_env(sb: &Sandbox) -> PathBuf {
    let col = base_with(sb, &[]);
    write(&col, ".git/info/exclude", ".env\n");
    write(&col, ".env", "TOKEN=mine\n");
    teammate(sb, &[(".env", Some("TOKEN=team\n"))]);
    col
}

fn env_in_the_way(sync: &TeamSync) -> bool {
    match sync.status().state {
        TeamState::Blocked(Block::InTheWay { message }) => message.contains("your own .env,"),
        _ => false,
    }
}

fn at_rest(sync: &TeamSync) -> bool {
    let state = sync.status().state;
    state == TeamState::Idle || state == TeamState::ReadOnly { paused: false }
}

#[test]
fn sync_goes_on_after_the_file_moves() {
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let col = write_env(&sb);
        let sync = start(config(&sb, &col, role));
        wait("the refusal", || env_in_the_way(&sync));
        assert_eq!(text(&col, ".env"), "TOKEN=mine\n");
        std::fs::rename(col.join(".env"), sb.path().join("away")).unwrap();
        sync.changed();
        wait("the pull", || {
            col.join(".env").is_file() && text(&col, ".env") == "TOKEN=team\n"
        });
        wait("rest", || at_rest(&sync));
        assert_eq!(text(sb.path(), "away"), "TOKEN=mine\n");
    }
}

#[test]
fn sync_goes_on_after_the_team_removes_it() {
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let col = write_env(&sb);
        let sync = start(config(&sb, &col, role));
        wait("the refusal", || env_in_the_way(&sync));
        teammate(&sb, &[(".env", None)]);
        sync.remote_moved(None);
        wait("rest", || at_rest(&sync));
        assert_eq!(text(&col, ".env"), "TOKEN=mine\n");
        if role == Role::Write {
            write(&col, "c.txt", "c\n");
            sync.changed();
            wait("the push", || origin_has(&sb, "c.txt", "c"));
            assert!(!origin_has(&sb, ".env", ""), "my file was sent");
        }
    }
}

#[test]
fn a_refusal_does_not_wake_itself() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let col = write_env(&sb);
        let tip = rev(&sb, &sb.path().join("origin.git"), "main");
        let pulls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&pulls);
        let seen = move |status: &apinata_core::team::TeamStatus| {
            if status.state == TeamState::Pulling {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        };
        let sync = TeamSync::start(config(&sb, &col, role), Box::new(seen));
        wait("the refusal", || env_in_the_way(&sync));
        let before = pulls.load(Ordering::SeqCst);
        sync.remote_moved(Some(tip));
        sync.poll();
        // Longer than several debounces, so a loop would show.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(pulls.load(Ordering::SeqCst), before, "{role:?}");
        assert!(env_in_the_way(&sync));
    }
}

/// The team's `new.yml` would go into the repository `folder` of `col`: sync stops, sends nothing
/// and doesn't try again by itself until the folder is empty.
fn stops_once_and_goes_on(sb: &Sandbox, col: &Path, folder: &str, role: Role) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let tip = rev(sb, &sb.path().join("origin.git"), "main");
    let pulls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&pulls);
    let seen = move |status: &apinata_core::team::TeamStatus| {
        if status.state == TeamState::Pulling {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    };
    let sync = TeamSync::start(config(sb, col, role), Box::new(seen));
    let names_it =
        format!("but the folder {folder} on this computer is a git repository of its own");
    let stopped = || {
        matches!(sync.status().state, TeamState::Blocked(Block::InTheWay { message })
            if message.contains(&names_it))
    };
    wait("the refusal", stopped);
    let before = pulls.load(Ordering::SeqCst);
    sync.remote_moved(Some(tip));
    sync.poll();
    // Longer than several debounces, so a loop would show.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(pulls.load(Ordering::SeqCst), before, "{role:?}");
    let head = rev(sb, col, "HEAD");
    if role == Role::Write {
        write(col, "mine.txt", "mine\n");
        sync.changed();
        wait("my save, kept here", || {
            rev(sb, col, "HEAD") != head && stopped()
        });
        assert!(!origin_has(sb, "mine.txt", "mine"));
    }
    empty(sb, &col.join(folder));
    sync.changed();
    wait("the pull", || col.join(folder).join("new.yml").is_file());
    wait("rest", || at_rest(&sync));
    if role == Role::Write {
        wait("my save there", || origin_has(sb, "mine.txt", "mine"));
        let sent = origin(sb, &["ls-tree", "-r", "--name-only", "main", folder]).unwrap();
        assert_eq!(sent, format!("{folder}/new.yml\n"));
    }
}

#[test]
fn a_repository_in_the_way_stops_sync_once_and_goes_on() {
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let col = with_submodule(&sb);
        remove_submodule(&sb, &[("sub/new.yml", Some("theirs\n"))]);
        stops_once_and_goes_on(&sb, &col, "sub", role);

        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        repository(&sb, &col, "own");
        teammate(&sb, &[("own/new.yml", Some("theirs\n"))]);
        stops_once_and_goes_on(&sb, &col, "own", role);
    }
}

#[test]
fn a_repository_of_its_own_is_named_and_sync_goes_on() {
    let sb = Sandbox::new();
    let a = base_with(&sb, &[]);
    repository(&sb, &a, "own");
    let sync = start(config(&sb, &a, Role::Write));
    wait("rest", || settled(&sync));
    assert_eq!(sync.status().left_out, ["own"]);
    write(&a, "mine.txt", "mine\n");
    sync.changed();
    wait("my change there", || origin_has(&sb, "mine.txt", "mine"));
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    sync.remote_moved(None);
    wait("their change here", || {
        a.join("x.txt").is_file() && settled(&sync)
    });
    assert_eq!(sync.status().left_out, ["own"]);
    let sent = origin(&sb, &["ls-tree", "--name-only", "main"]).unwrap();
    assert!(!sent.lines().any(|path| path == "own"), "{sent}");
    std::fs::rename(a.join("own"), sb.path().join("away")).unwrap();
    sync.changed();
    wait("the end of it", || sync.status().left_out.is_empty());
}

/// The folder stays where it is, so git goes on showing it as changed. That starts no commit or pull.
#[test]
fn a_submodule_left_behind_is_named_and_sync_rests() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        team_moves(&sb, "sub", &ids[2]);
        let told = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&told);
        let config = config(&sb, &col, role).base_options(sb.options_ago(50));
        let seen = move |_: &apinata_core::team::TeamStatus| {
            counted.fetch_add(1, Ordering::SeqCst);
        };
        let sync = TeamSync::start(config, Box::new(seen));
        let at = |id: &String| rev(&sb, &col, "HEAD:sub") == *id && at_rest(&sync);
        wait("their update", || at(&ids[2]));
        if role == Role::Write {
            write(&col, "mine.txt", "mine\n");
            sync.changed();
            wait("my change there", || origin_has(&sb, "mine.txt", "mine"));
            wait("the name", || sync.status().submodules.left_out == ["sub"]);
        }
        team_moves(&sb, "sub", &ids[3]);
        sync.remote_moved(None);
        wait("their second update", || at(&ids[3]));
        let sent = origin(&sb, &["rev-parse", "main:sub"]).unwrap();
        assert_eq!(sent.trim(), ids[3]);
        let want: &[&str] = if role == Role::Write { &["sub"] } else { &[] };
        assert_eq!(sync.status().submodules.left_out, want, "{role:?}");
        // One more look finds nothing to do. Each pause is longer than several debounces, so a loop
        // would go on telling in the second one.
        let head = rev(&sb, &col, "HEAD");
        sync.changed();
        std::thread::sleep(Duration::from_millis(500));
        wait("rest", || at_rest(&sync));
        let before = told.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(told.load(Ordering::SeqCst), before, "{role:?}");
        assert_eq!(rev(&sb, &col, "HEAD"), head, "{role:?}");
    }
}

#[test]
fn a_renamed_submodule_left_behind_is_named() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    // The folder was cloned at this commit, so only the old name tells whose it is.
    team_moves(&sb, "sub", &ids[3]);
    sb.git_ago(6000, &col, &["pull", "-q", "--ff-only"]);
    sb.git(&col, &["mv", "sub", "renamed"]);
    let sync = start(config(&sb, &col, Role::Write).base_options(sb.options_ago(50)));
    wait("the name", || {
        sync.status().submodules.left_out == ["renamed"]
    });
    let top = std::fs::canonicalize(sync.status().submodules.top).unwrap();
    assert_eq!(top, std::fs::canonicalize(&col).unwrap());
}

/// I took the submodule back to an older commit. That stays told when a save during the fetch makes
/// the pull commit once more before anything is shown.
#[cfg(unix)]
#[test]
fn a_submodule_set_back_is_told_even_if_a_save_races_the_pull() {
    for (raced, name) in [(false, "sub"), (true, "sub"), (false, "renamed")] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        sb.git_ago(5000, &col.join("sub"), &["checkout", "-q", &ids[0]]);
        if name != "sub" {
            sb.git(&col, &["mv", "sub", name]);
        }
        let save = "[ -e \"$dir/once\" ] || { : > \"$dir/once\"; echo r > raced.yml; }";
        let (opts, _) = wrapped(&sb, "races", "fetch", if raced { save } else { ":" }, "");
        let opts = opts.env("GIT_AUTHOR_DATE", sb.date(50));
        let opts = opts.env("GIT_COMMITTER_DATE", sb.date(50));
        let sync = start(config(&sb, &col, Role::Write).base_options(opts));
        wait("the submodule there", || {
            origin(&sb, &["rev-parse", &format!("main:{name}")])
                .is_some_and(|at| at.trim() == ids[0])
                && settled(&sync)
        });
        assert_eq!(origin_has(&sb, "raced.yml", "r"), raced);
        let told = sync.status().submodules;
        assert_eq!(told.behind, [name], "raced: {raced}");
        assert!(told.left_out.is_empty() && told.top.is_dir(), "{told:?}");
    }
}

/// The refused commit has staged the submodule, so the next look sees no move of mine anymore.
#[cfg(unix)]
#[test]
fn a_submodule_set_back_is_told_once_a_refused_commit_works() {
    for then in ["nothing", "undone", "moved on"] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        let sub = col.join("sub");
        sb.git_ago(5000, &sub, &["checkout", "-q", &ids[0]]);
        let rel = col.strip_prefix(sb.path()).unwrap().join(".git/hooks");
        let refuses = "#!/bin/sh\necho nope >&2\nexit 1\n";
        let hooks = sb.fake_tool(rel.to_str().unwrap(), "pre-commit", refuses);
        let config = config(&sb, &col, Role::Write).base_options(sb.options_ago(50));
        let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&told);
        let sync = TeamSync::start(
            config,
            Box::new(move |status| {
                seen.lock()
                    .unwrap()
                    .extend(status.submodules.behind.clone());
            }),
        );
        wait("the hook block", || {
            matches!(sync.status().state, TeamState::Blocked(Block::Hook { .. }))
        });
        assert_eq!(rev(&sb, &col, ":sub"), ids[0], "{then}: staged");
        assert!(told.lock().unwrap().is_empty(), "{then}: not committed yet");
        let (at, named) = match then {
            "nothing" => (&ids[0], true),
            "undone" => {
                sb.git(&col, &["reset", "-q", "--", "sub"]);
                sb.git_ago(4000, &sub, &["checkout", "-q", &ids[1]]);
                (&ids[1], false)
            }
            _ => {
                sb.git_ago(4000, &sub, &["checkout", "-q", &ids[2]]);
                sb.git(&col, &["add", "sub"]);
                (&ids[2], false)
            }
        };
        write(&col, "mine.txt", "mine\n");
        std::fs::remove_file(hooks.join("pre-commit")).unwrap();
        sync.changed();
        wait("the push", || {
            origin_has(&sb, "mine.txt", "mine") && settled(&sync)
        });
        assert_eq!(rev(&sb, &col, "HEAD:sub"), *at, "{then}");
        // The pull after the commit may already have taken the line away again.
        let told = told.lock().unwrap();
        assert_eq!(told.contains(&"sub".to_owned()), named, "{then}: {told:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_folder_left_out_is_told_while_a_lock_holds_the_pull_up() {
    use std::sync::{Arc, Mutex};
    let sb = Sandbox::new();
    let a = base_with(&sb, &[]);
    repository(&sb, &a, "own");
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    // The commit comes before the fetch, which stands still until the lock is taken.
    let hold = ": > \"$dir/in\"; while [ ! -e \"$dir/go\" ]; do sleep 0.05; done";
    let (opts, log) = wrapped(&sb, "slow", "fetch", hold, "");
    let bin = log.parent().unwrap().to_path_buf();
    let told = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&told);
    // Sync names a lock that stays for 40 debounces and then stops trying. At this length a slow
    // machine doesn't get there before the unlock.
    let config = config(&sb, &a, Role::Write).base_options(opts);
    let sync = TeamSync::start(
        config.debounce_unclamped(Duration::from_secs(1)),
        Box::new(move |status| {
            let now = (status.state.clone(), status.left_out.clone());
            seen.lock().unwrap().push(now);
        }),
    );
    wait("the fetch", || bin.join("in").exists());
    let lock = std::fs::File::create(a.join(".git/apinata-move.lock")).unwrap();
    lock.try_lock().unwrap();
    std::fs::write(bin.join("go"), "").unwrap();
    let want = (TeamState::Pulling, vec!["own".to_owned()]);
    wait("the notice", || told.lock().unwrap().contains(&want));
    assert!(!a.join("x.txt").exists(), "the lock held the pull up");
    lock.unlock().unwrap();
    wait("the pull", || a.join("x.txt").is_file() && settled(&sync));
}

#[cfg(unix)]
#[test]
fn a_reader_is_not_dirty_for_a_repository_of_its_own() {
    let sb = Sandbox::new();
    let a = base_with(&sb, &[]);
    repository(&sb, &a, "own");
    let (sync, paused) = reader(config(&sb, &a, Role::Read), 50);
    sync.changed();
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    sync.remote_moved(None);
    wait("the pull", || {
        a.join("x.txt").is_file() && read_only(&sync, false)
    });
    assert!(!*paused.lock().unwrap());
    assert!(sync.status().left_out.is_empty());
}

/// Nothing of a reader's is sent, so no folder is named as left out, and none from before comes back.
#[test]
fn a_writer_made_a_reader_has_no_folders_left_out() {
    use std::sync::{Arc, Mutex};
    let sb = Sandbox::new();
    let a = base_with(&sb, &[]);
    repository(&sb, &a, "own");
    let told = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&told);
    let sync = TeamSync::start(
        config(&sb, &a, Role::Write),
        Box::new(move |status| seen.lock().unwrap().push(status.left_out.clone())),
    );
    wait("rest", || settled(&sync));
    assert_eq!(sync.status().left_out, ["own"]);
    sync.set_role(Role::Read);
    wait("the read role", || read_only(&sync, false));
    assert!(sync.status().left_out.is_empty());
    std::fs::rename(a.join("own"), sb.path().join("away")).unwrap();
    told.lock().unwrap().clear();
    sync.set_role(Role::Write);
    wait("the write role", || settled(&sync));
    let told = told.lock().unwrap().clone();
    assert!(
        !told.is_empty() && told.iter().all(Vec::is_empty),
        "{told:?}"
    );
    repository(&sb, &a, "own");
    sync.changed();
    wait("the name again", || sync.status().left_out == ["own"]);
}

#[cfg(unix)]
#[test]
fn a_writer_whose_push_is_forbidden_has_no_folders_left_out() {
    let sb = Sandbox::new();
    let a = base_with(&sb, &[]);
    repository(&sb, &a, "own");
    let refuses = "echo \"fatal: unable to access 'http://x/': The requested URL returned error: 403\" >&2; exit 128";
    let (opts, _) = wrapped(&sb, "refuses", "push", refuses, "");
    let sync = start(config(&sb, &a, Role::Write).base_options(opts));
    wait("rest", || settled(&sync));
    assert_eq!(sync.status().left_out, ["own"]);
    write(&a, "mine.txt", "mine\n");
    sync.changed();
    wait("the read role", || read_only(&sync, false));
    assert_eq!(sync.status().unpushed, 1);
    assert!(sync.status().left_out.is_empty());
}

/// A commit that is held up says nothing new about the folders, so the list stays.
#[test]
fn a_held_commit_keeps_the_folders_left_out() {
    let sb = Sandbox::new();
    let a = base_with(&sb, &[("api/r.yml", Some("r\n"))]);
    repository(&sb, &a, "own");
    let sync = start(config(&sb, &a, Role::Write));
    wait("rest", || settled(&sync));
    repository(&sb, &a, "second");
    std::fs::rename(a.join("api/r.yml"), a.join("own/r.yml")).unwrap();
    sync.changed();
    wait("the hold", || {
        matches!(sync.status().state, TeamState::Blocked(Block::Held { .. }))
    });
    assert_eq!(sync.status().left_out, ["own"]);
    std::fs::rename(a.join("own/r.yml"), a.join("api/r.yml")).unwrap();
    sync.changed();
    wait("both", || sync.status().left_out == ["own", "second"]);
}

/// The folder's new place is not sent, so sync would only delete the old one for the team.
#[test]
fn a_renamed_repository_stops_sync_once_and_goes_on() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    for back in [true, false] {
        let sb = Sandbox::new();
        let col = renamed(&sb, true);
        write(&col, "c.txt", "c\n");
        let commits = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&commits);
        let seen = move |status: &apinata_core::team::TeamStatus| {
            if status.state == TeamState::Committing {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        };
        let sync = TeamSync::start(config(&sb, &col, Role::Write), Box::new(seen));
        let held = || {
            matches!(sync.status().state, TeamState::Blocked(Block::Held { message })
                if message.starts_with("api/r.yml is missing from its place"))
        };
        wait("the hold", held);
        let before = commits.load(Ordering::SeqCst);
        // Longer than several debounces, so a loop would show.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(commits.load(Ordering::SeqCst), before);
        assert!(held() && !origin_has(&sb, "c.txt", "c"));
        assert!(origin_has(&sb, "api/r.yml", "r"));
        if back {
            std::fs::rename(col.join("renamed"), col.join("api")).unwrap();
        } else {
            let gone = [PathBuf::from("api/r.yml")];
            apinata_core::stage(&col, &gone, &sb.options()).unwrap();
        }
        sync.changed();
        wait("the push", || origin_has(&sb, "c.txt", "c"));
        wait("rest", || at_rest(&sync));
        assert_eq!(origin_has(&sb, "api/r.yml", "r"), back);
    }
}

/// Sync would send it as a deletion if the tracked files left the folder, so only `.git` goes.
#[test]
fn the_git_of_a_tracked_folder_leaves_and_nothing_is_sent() {
    for role in [Role::Write, Role::Read] {
        for at_mine in [false, true] {
            let sb = Sandbox::new();
            let (col, tip) = tracked_for_a_submodule(&sb, at_mine);
            let sync = start(config(&sb, &col, role));
            let asks =
                "Move api/.git to a folder outside your collection's git repository and leave";
            wait("the refusal", || {
                matches!(sync.status().state, TeamState::Blocked(Block::InTheWay { message })
                    if message.contains(asks))
            });
            assert!(col.join("api/r.yml").is_file());
            std::fs::rename(col.join("api/.git"), sb.path().join("api.git")).unwrap();
            sync.changed();
            wait("the pull", || rev(&sb, &col, "HEAD") == tip);
            wait("rest", || at_rest(&sync));
            assert_eq!(rev(&sb, &sb.path().join("origin.git"), "main"), tip);
            assert_eq!(rev(&sb, &col, "HEAD"), tip);
            assert!(crate::git_sync::clean(&sb, &col));
        }
    }
}

#[test]
fn a_replaced_history_is_followed_and_told_and_nothing_dropped_is_sent() {
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let a = shared(&sb);
        let sync = start(config(&sb, &a, role));
        wait("the start pull", || at_rest(&sync));
        assert_eq!(sync.status().replaced, None);
        rewrite(&sb, "purged");
        // A writer meets the rewrite with a push, a reader with a pull.
        if role == Role::Write {
            write(&a, "mine.txt", "m\n");
            sync.changed();
        } else {
            sync.remote_moved(None);
        }
        wait("rest", || {
            at_rest(&sync) && sync.status().replaced.is_some()
        });
        assert_eq!(sync.status().replaced.unwrap().files, 1);
        assert!(!a.join("s.yml").exists());
        if role == Role::Write {
            wait("my file", || origin_has(&sb, "mine.txt", "m"));
        }
        assert!(!sent(&sb).contains(PURGED));
    }
}

#[test]
fn a_rewrite_followed_while_closing_is_told_at_the_next_start() {
    let sb = Sandbox::new();
    let a = shared(&sb);
    let sync = start(config(&sb, &a, Role::Write));
    wait("the start pull", || at_rest(&sync));
    rewrite(&sb, "purged");
    write(&a, "mine.txt", "m\n");
    assert!(sync.flush(Duration::from_secs(20)));
    let told = sync.status().replaced.expect("the rewrite was followed");
    drop(sync);
    let sync = start(config(&sb, &a, Role::Write));
    assert_eq!(sync.status().replaced.as_ref(), Some(&told));
    wait("the next start", || at_rest(&sync));
    assert!(sync.replaced_told(&told));
    drop(sync);
    let sync = start(config(&sb, &a, Role::Write));
    assert_eq!(sync.status().replaced, None);
}

#[test]
fn old_tips_that_disagree_stop_sync_until_the_team_copy_is_taken() {
    let sb = Sandbox::new();
    let a = disagree(&sb);
    let head = rev(&sb, &a, "HEAD");
    let sync = start(config(&sb, &a, Role::Write));
    wait("the refusal", || match sync.status().state {
        TeamState::Blocked(Block::Failed { message }) => message.contains("only yours"),
        _ => false,
    });
    assert_eq!(rev(&sb, &a, "HEAD"), head);
    sb.git(&a, &["reset", "-q", "--keep", "@{u}"]);
    sync.retry();
    wait("idle", || settled(&sync));
    assert!(!sent(&sb).contains(PURGED));
}

/// Our own refs without the time in their names, which a refusal that comes again renews.
fn own_refs(sb: &Sandbox, col: &Path) -> Vec<String> {
    let args = [
        "for-each-ref",
        "--format=%(objectname) %(refname)",
        "refs/apinata/",
    ];
    let untimed = |line: &str| {
        let mut parts: Vec<&str> = line.split('/').collect();
        if let Some(pair) = parts.get_mut(4) {
            *pair = pair.split_once('-').unwrap().1;
        }
        parts.join("/")
    };
    sb.git(col, &args).lines().map(untimed).collect()
}

fn refused_for_a_replaced_history(sync: &TeamSync) -> bool {
    matches!(&sync.status().state, TeamState::Blocked(Block::Failed { message })
        if message.contains("only yours")
            && message.contains("\nFirst move .env to another folder: ")
            && message.contains("git reset --keep "))
}

/// Sync waits for the person, who then changes a file outside the app, presses Retry and Discard.
#[test]
fn a_discard_does_not_take_a_refusal_away() {
    let sb = Sandbox::new();
    let a = disagree(&sb);
    teammate(&sb, &[(".env", Some("TOKEN=team\n"))]);
    write(&a, ".env", SECRET);
    let head = rev(&sb, &a, "HEAD");
    let server = origin(&sb, &["for-each-ref"]);
    let sync = start(config(&sb, &a, Role::Read));
    wait("the refusal", || refused_for_a_replaced_history(&sync));
    let refs = own_refs(&sb, &a);
    assert!(refs.iter().filter(|r| r.contains("/rewritten/")).count() >= 4);
    for _ in 0..2 {
        write(&a, "z.txt", "edited\n");
        write(&a, "new.txt", "new\n");
        sync.retry();
        wait("the pause", || read_only(&sync, true));
        sync.discard();
        wait("the refusal again", || {
            refused_for_a_replaced_history(&sync)
        });
        assert!(text(&a, "z.txt") == "z\n" && !a.join("new.txt").exists());
        let now = own_refs(&sb, &a);
        for name in &refs {
            assert!(now.contains(name), "{name} is gone from {now:#?}");
        }
        assert_eq!(rev(&sb, &a, "HEAD"), head);
        assert!(a.join("mine.txt").is_file());
        assert_eq!(text(&a, ".env"), SECRET);
    }
    assert_eq!(origin(&sb, &["for-each-ref"]), server);
}

#[test]
fn a_reader_follows_a_replaced_history_after_a_discard() {
    let sb = Sandbox::new();
    let a = shared(&sb);
    write(&a, "mine.txt", "m\n");
    sb.commit_all(&a, "mine");
    let head = rev(&sb, &a, "HEAD");
    rewrite(&sb, "purged");
    let server = origin(&sb, &["for-each-ref"]);
    write(&a, "z.txt", "edited\n");
    let sync = start(config(&sb, &a, Role::Read));
    wait("the pause", || read_only(&sync, true));
    sync.discard();
    wait("the new history", || {
        read_only(&sync, false) && sync.status().replaced.is_some()
    });
    assert!(!a.join("s.yml").exists());
    assert!(text(&a, "z.txt") == "z\n" && text(&a, "mine.txt") == "m\n");
    let mine = |r: &String| r.starts_with(&head) && r.ends_with("/mine");
    assert!(own_refs(&sb, &a).iter().any(mine));
    assert_eq!(origin(&sb, &["for-each-ref"]), server);
}

/// Another program fetched the rewrite already, so my own look before the push refuses, not the
/// server.
#[test]
fn a_rewrite_that_was_fetched_already_is_followed_after_a_push() {
    for how in KINDS {
        let sb = Sandbox::new();
        let a = shared(&sb);
        let sync = start(config(&sb, &a, Role::Write));
        wait("the start pull", || at_rest(&sync));
        rewrite(&sb, how);
        sb.git(&a, &["fetch", "-q"]);
        write(&a, "mine.txt", "m\n");
        sync.changed();
        wait("my file", || {
            origin_has(&sb, "mine.txt", "m") && at_rest(&sync)
        });
        assert!(sync.status().replaced.is_some(), "{how}");
        assert!(!sent(&sb).contains(PURGED), "{how}");
    }
}

/// Only the message of the last commit changed.
#[test]
fn a_rewrite_without_a_changed_file_tells_nothing() {
    let sb = Sandbox::new();
    let a = shared(&sb);
    let sync = start(config(&sb, &a, Role::Write));
    wait("the start pull", || at_rest(&sync));
    let seed = sb.path().join("seed");
    sb.git(&seed, &["commit", "-q", "--amend", "-m", "other words"]);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    let tip = rev(&sb, &seed, "HEAD");
    sync.remote_moved(None);
    wait("the new history", || {
        at_rest(&sync) && rev(&sb, &a, "HEAD") == tip
    });
    assert_eq!(sync.status().replaced, None);
    assert!(!sb.path().join("copies/col.replaced").exists());
}

#[test]
fn team_sync_stops_when_another_branch_was_replaced() {
    let sb = Sandbox::new();
    let a = took_in_main(&sb, "purged", false);
    push_to_topic(&sb);
    let head = rev(&sb, &a, "HEAD");
    let sync = start(config(&sb, &a, Role::Write));
    let stopped = || match sync.status().state {
        TeamState::Blocked(Block::Failed { message }) => {
            message.starts_with("The history of main was replaced, and topic still holds")
        }
        _ => false,
    };
    wait("the refusal", stopped);
    // Retry before the command was run changes nothing.
    for _ in 0..3 {
        sync.retry();
        assert!(sync.flush(Duration::from_secs(20)));
        assert!(stopped() && rev(&sb, &a, "HEAD") == head);
    }
    let Err(SyncError::Rewritten { way, .. }) = push(&a, None, &CancelFlag::new(), &sb.options())
    else {
        panic!("the push went through");
    };
    run_named(&sb, &a, &way);
    let mine = kept(&sb, &a)[0].clone();
    assert!(mine.ends_with("/mine") && rev(&sb, &a, &mine) == head);
    sync.retry();
    wait("idle", || settled(&sync));
    assert!(a.join("theirs.txt").is_file());
    assert!(!sent(&sb).contains(PURGED));
}

/// In the second round the server's `main` goes on right before the first question about it.
#[cfg(unix)]
#[test]
fn team_sync_sends_a_reused_branch() {
    for moved in [false, true] {
        let sb = Sandbox::new();
        let a = my_reused(&sb, "old base", false);
        write(&a, "mine.txt", "m\n");
        sb.commit_all(&a, "mine");
        let head = rev(&sb, &a, "HEAD");
        let before = if moved {
            let seed = sb.path().join("seed");
            local_commit(&sb, &seed, "later.txt");
            sb.git(&seed, &["push", "-q", "origin", "main:refs/heads/next"]);
            let git = real_git();
            let bare = sb.path().join("origin.git");
            let to = "update-ref refs/heads/main next";
            format!("'{}' --git-dir='{}' {to}", git.display(), bare.display())
        } else {
            ":".to_owned()
        };
        let (opts, log) = wrapped(&sb, "race", "ls-remote", &before, "");
        let sync = start(config(&sb, &a, Role::Write).base_options(opts));
        wait("my branch on the server", || {
            let dev = origin(&sb, &["rev-parse", "dev"]);
            dev.is_some_and(|dev| dev.trim() == head) && settled(&sync)
        });
        assert_eq!(rev(&sb, &a, "HEAD"), head);
        let text = logged(&log);
        let asked = text.lines().filter(|l| l.contains(" ls-remote ")).count();
        assert_eq!(asked, 1 + usize::from(moved), "{text}");
    }
}

/// Retry would fold my commits into one after the server refused a secret among them.
#[cfg(unix)]
#[test]
fn a_stopped_squash_of_a_reused_branch_names_the_reset() {
    let sb = Sandbox::new();
    let a = my_reused(&sb, "old base", false);
    sb.fake_tool("origin.git/hooks", "pre-receive", REFUSES_SECRETS);
    write(&a, "environments/dev.yml", "value: s3cr3t\n");
    let sync = start(config(&sb, &a, Role::Write));
    wait("the server's refusal", || {
        let state = sync.status().state;
        matches!(state, TeamState::Blocked(Block::Refused { .. }))
    });
    let head = rev(&sb, &a, "HEAD");
    sync.retry();
    let command = || match sync.status().state {
        TeamState::Blocked(Block::Failed { message }) => {
            let (_, rest) = message.split_once("folder: git ")?;
            Some(rest.lines().next().unwrap().to_owned())
        }
        _ => None,
    };
    wait("the named command", || command().is_some());
    let command = command().unwrap();
    assert!(command.starts_with("reset --keep "), "{command}");
    assert_eq!(rev(&sb, &a, "HEAD"), head);
    sb.git(&a, &command.split(' ').collect::<Vec<_>>());
    sync.retry();
    wait("idle", || settled(&sync));
    assert_eq!(rev(&sb, &a, "HEAD"), rev(&sb, &a, "origin/dev"));
}

/// Sync commits what I save by itself, so the commits that are kept for me have to follow, also while
/// the server can't be reached.
#[test]
fn what_i_save_while_sync_is_stopped_is_kept_too() {
    for offline in [false, true] {
        let sb = Sandbox::new();
        let a = took_in_main(&sb, "purged", false);
        let url = sb.git(&a, &["remote", "get-url", "origin"]);
        let sync = start(config(&sb, &a, Role::Write));
        let command = || match sync.status().state {
            TeamState::Blocked(Block::Failed { message }) => {
                let (_, rest) = message.split_once("git reset --keep ")?;
                Some(rest.lines().next().unwrap().to_owned())
            }
            _ => None,
        };
        wait("the refusal", || command().is_some());
        let command = command().unwrap();
        if offline {
            let nowhere = "http://127.0.0.1:1/x.git";
            sb.git(&a, &["remote", "set-url", "origin", nowhere]);
            sync.retry();
            wait("offline", || sync.status().state == TeamState::Offline);
        }
        for name in ["one.txt", "two.txt"] {
            write(&a, name, "l\n");
            sync.changed();
            wait("my file among the kept commits", || {
                kept(&sb, &a).iter().any(|kept| {
                    let args = ["ls-tree", "--name-only", kept, name];
                    kept.ends_with("/mine") && !sb.git(&a, &args).is_empty()
                })
            });
        }
        let head = rev(&sb, &a, "HEAD");
        sb.git(&a, &["reset", "-q", "--keep", &command]);
        sb.git(&a, &["remote", "set-url", "origin", url.trim()]);
        sync.reachable();
        sync.retry();
        wait("idle", || settled(&sync));
        assert!(!a.join("one.txt").exists());
        let mine = kept(&sb, &a);
        let mine = mine.iter().find(|name| rev(&sb, &a, name) == head);
        for name in ["before.txt", "mine.txt", "one.txt", "two.txt"] {
            sb.git(&a, &["show", &format!("{}:{name}", mine.unwrap())]);
        }
        assert!(!sent(&sb).contains(PURGED));
    }
}

/// The reset that a stopped squash names would take the save out too.
#[cfg(unix)]
#[test]
fn a_save_after_a_stopped_squash_is_kept() {
    let sb = Sandbox::new();
    let a = reused(&sb, "old base", false, true);
    sb.fake_tool("fork.git/hooks", "pre-receive", REFUSES_SECRETS);
    write(&a, "environments/dev.yml", "value: s3cr3t\n");
    let sync = start(config(&sb, &a, Role::Write));
    sync.changed();
    let blocked = |what: fn(&Block) -> bool| match sync.status().state {
        TeamState::Blocked(block) => what(&block),
        _ => false,
    };
    wait("the server's refusal", || {
        blocked(|block| matches!(block, Block::Refused { .. }))
    });
    sync.retry();
    wait("the stopped squash", || {
        blocked(
            |block| matches!(block, Block::Failed { message } if message.contains("git reset --keep ")),
        )
    });
    write(&a, "later.txt", "l\n");
    sync.changed();
    wait("my file among the kept commits", || {
        kept(&sb, &a).iter().any(|kept| {
            let args = ["ls-tree", "--name-only", kept, "later.txt"];
            kept.ends_with("/mine") && !sb.git(&a, &args).is_empty()
        })
    });
}

/// Whether sync waits for `ro/gone.yml` to go, with a text that ends in `end`.
#[cfg(unix)]
fn stuck(sync: &TeamSync, end: &str) -> bool {
    // Only the text right after the pull names the team.
    let start = match end {
        DONE => "ro/gone.yml was deleted or renamed by your team",
        _ => "ro/gone.yml is not in the version you have checked out",
    };
    match sync.status().state {
        TeamState::Blocked(Block::NotRemoved { message }) => {
            message.starts_with(start) && message.ends_with(end)
        }
        _ => false,
    }
}

/// The end of the text right after the pull that left the file, when nothing is unsent, and of every
/// other one.
#[cfg(unix)]
const DONE: &str = " Everything else is up to date.";
#[cfg(unix)]
const WAITS: &str = " Commits, pulls and switches wait until it is gone.";

/// A clone whose teammate deletes `ro/gone.yml`, which the closed folder `ro` keeps here, and
/// changes `b.txt`.
#[cfg(unix)]
fn keeps_a_file(sb: &Sandbox) -> (PathBuf, common::ModeGuard) {
    let col = base_with(
        sb,
        &[("ro/gone.yml", Some("gone\n")), ("b.txt", Some("b\n"))],
    );
    let guard = common::ModeGuard::set(col.join("ro"), 0o555);
    (col, guard)
}

#[cfg(unix)]
const THEIRS: [(&str, Option<&str>); 2] = [("ro/gone.yml", None), ("b.txt", Some("theirs\n"))];

#[cfg(unix)]
#[test]
fn a_stuck_file_is_never_sent_and_sync_goes_on_once_it_is_gone() {
    let sb = Sandbox::new();
    let (col, guard) = keeps_a_file(&sb);
    let before = rev(&sb, &col, "HEAD");
    let sync = start(config(&sb, &col, Role::Write));
    wait("the start pull", || settled(&sync));
    let tip = teammate(&sb, &THEIRS);
    write(&col, "b.txt", "mine\n");
    write(&col, "c.txt", "c\n");
    sync.changed();
    // My commit is still to be sent, so not everything is up to date.
    wait("the wait", || stuck(&sync, WAITS));
    // The pull itself is done, so what it found is told now and not after the wait.
    let conflicts = sync.status().conflicts;
    let named: Vec<_> = conflicts.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(named, ["b.txt"]);
    let range = sync.pending_renames().expect("a range");
    assert_ne!(range.from, before);
    assert_eq!(range.to, rev(&sb, &col, "HEAD"));
    assert_eq!(text(&col, "b.txt"), "theirs\n");
    assert_eq!(rev(&sb, &sb.path().join("origin.git"), "main"), tip);
    write(&col, "late.txt", "late\n");
    sync.changed();
    wait("the next wait", || stuck(&sync, WAITS));
    guard.restore();
    sync.retry();
    wait("my files", || {
        origin_has(&sb, "c.txt", "c") && origin_has(&sb, "late.txt", "late")
    });
    wait("rest", || settled(&sync));
    assert!(!col.join("ro").exists());
    assert!(!origin_has(&sb, "ro/gone.yml", ""));
}

#[cfg(unix)]
#[test]
fn a_reader_waits_for_a_stuck_file_too_and_both_find_it_at_the_next_start() {
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let (col, guard) = keeps_a_file(&sb);
        teammate(&sb, &THEIRS);
        // The second start meets the file before it commits (a writer) or pulls (a reader).
        for end in [DONE, WAITS] {
            let sync = start(config(&sb, &col, role));
            wait("the wait", || stuck(&sync, end));
            assert_eq!(text(&col, "b.txt"), "theirs\n", "{role:?} {end}");
        }
        guard.restore();
        let sync = start(config(&sb, &col, role));
        wait("rest", || at_rest(&sync));
        assert!(!col.join("ro").exists(), "{role:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_stuck_file_does_not_wake_the_sync() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let (col, guard) = keeps_a_file(&sb);
        let tip = teammate(&sb, &THEIRS);
        let pulls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&pulls);
        let seen = move |status: &apinata_core::team::TeamStatus| {
            if status.state == TeamState::Pulling {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        };
        let sync = TeamSync::start(config(&sb, &col, role), Box::new(seen));
        wait("the wait", || stuck(&sync, DONE));
        let before = pulls.load(Ordering::SeqCst);
        sync.remote_moved(Some(tip));
        sync.poll();
        // Longer than several debounces, so a loop would show.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(pulls.load(Ordering::SeqCst), before, "{role:?}");
        assert!(stuck(&sync, DONE), "{role:?}");
        guard.restore();
    }
}

/// A reader at rest with this quiet period, and whether it was ever told of outside edits.
#[cfg(unix)]
fn reader(config: TeamConfig, quiet: u64) -> (TeamSync, std::sync::Arc<std::sync::Mutex<bool>>) {
    let paused = std::sync::Arc::new(std::sync::Mutex::new(false));
    let seen = std::sync::Arc::clone(&paused);
    let told = move |status: &apinata_core::team::TeamStatus| {
        if status.state == (TeamState::ReadOnly { paused: true }) {
            *seen.lock().unwrap() = true;
        }
    };
    let config = config.debounce_unclamped(Duration::from_millis(quiet));
    let sync = TeamSync::start(config, Box::new(told));
    wait("rest", || at_rest(&sync));
    (sync, paused)
}

/// A pull by hand in another window, which leaves `ro/gone.yml` here.
#[cfg(unix)]
fn pull_elsewhere(sb: &Sandbox, col: &Path) {
    teammate(sb, &THEIRS);
    let done = apinata_core::pull(col, &CancelFlag::new(), &sb.options()).unwrap();
    assert!(done.left.is_some());
}

#[cfg(unix)]
#[test]
fn a_file_another_windows_pull_left_is_no_outside_edit() {
    let sb = Sandbox::new();
    let (col, guard) = keeps_a_file(&sb);
    let (sync, paused) = reader(config(&sb, &col, Role::Read), 50);
    pull_elsewhere(&sb, &col);
    sync.changed();
    wait("the wait", || stuck(&sync, WAITS));
    guard.restore();
    sync.retry();
    wait("rest", || at_rest(&sync));
    assert!(!col.join("ro").exists());
    assert!(!*paused.lock().unwrap());
}

#[cfg(unix)]
#[test]
fn a_reader_asks_again_once_a_git_lock_is_gone() {
    let sb = Sandbox::new();
    let (col, guard) = keeps_a_file(&sb);
    let (sync, paused) = reader(config(&sb, &col, Role::Read), 1000);
    pull_elsewhere(&sb, &col);
    let lock = col.join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    sync.changed();
    assert!(sync.flush(Duration::from_secs(20)));
    assert!(at_rest(&sync), "{:?}", sync.status().state);
    std::fs::remove_file(&lock).unwrap();
    wait("the wait", || stuck(&sync, WAITS));
    assert!(!*paused.lock().unwrap());
    guard.restore();
}

#[cfg(unix)]
#[test]
fn a_git_lock_that_stays_is_named_to_a_reader() {
    let sb = Sandbox::new();
    let (col, guard) = keeps_a_file(&sb);
    let (sync, paused) = reader(config(&sb, &col, Role::Read), 50);
    pull_elsewhere(&sb, &col);
    let lock = col.join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    sync.changed();
    wait(
        "the lock's name",
        || matches!(sync.status().state, TeamState::Blocked(Block::Failed { message }) if message.contains("index.lock")),
    );
    std::fs::remove_file(&lock).unwrap();
    sync.retry();
    wait("the wait", || stuck(&sync, WAITS));
    assert!(!*paused.lock().unwrap());
    guard.restore();
}

#[cfg(unix)]
#[test]
fn a_lock_right_after_a_readers_own_pull_hides_no_stuck_file() {
    let sb = Sandbox::new();
    let (col, guard) = keeps_a_file(&sb);
    teammate(&sb, &THEIRS);
    let lock = col.join(".git/index.lock");
    // Another git takes the lock once, as soon as the pull has recorded what it left.
    let take = format!(
        "[ -e \"$dir/once\" ] || [ -z \"$('{}' -C '{}' for-each-ref refs/worktree/apinata-left)\" ] || {{ : > \"$dir/once\"; : > '{}'; }}",
        real_git().display(),
        col.display(),
        lock.display()
    );
    let (opts, _) = wrapped(&sb, "locks", "update-ref", "", &take);
    let config = config(&sb, &col, Role::Read).base_options(opts);
    let (sync, paused) = reader(config, 1000);
    assert!(lock.exists());
    assert_eq!(text(&col, "b.txt"), "theirs\n");
    std::fs::remove_file(&lock).unwrap();
    wait("the wait", || stuck(&sync, WAITS));
    assert!(!*paused.lock().unwrap());
    guard.restore();
}

/// A collection on `main` that switched to `side`, which changes `ro/x.yml` and adds `ro/n.yml`,
/// while the folder `ro` was closed, and the commit of `side`.
#[cfg(unix)]
fn waits_for_a_switch(sb: &Sandbox) -> (PathBuf, common::ModeGuard, String) {
    let col = base_with(sb, &[("ro/x.yml", Some("old text\n"))]);
    sb.git(&col, &["switch", "-q", "-c", "side"]);
    write(&col, "ro/x.yml", "new text\n");
    write(&col, "ro/n.yml", "new\n");
    sb.commit_all(&col, "side");
    sb.git(&col, &["push", "-q", "-u", "origin", "side"]);
    let tip = rev(sb, &col, "HEAD");
    sb.git(&col, &["switch", "-q", "main"]);
    let guard = common::ModeGuard::set(col.join("ro"), 0o555);
    let rows = apinata_core::branches(&col, &sb.options()).unwrap();
    let side = rows.iter().find(|b| b.local.as_deref() == Some("side"));
    let done = apinata_core::switch_branch(&col, side.unwrap(), &sb.options()).unwrap();
    assert!(done.left.is_some());
    (col, guard, tip)
}

#[cfg(unix)]
fn says_that_a_switch_waits(sync: &TeamSync) -> bool {
    matches!(sync.status().state, TeamState::Blocked(Block::NotWritten { message })
        if message.starts_with("The last branch switch is done, but not every file could be \
                                written here yet: ro/")
            && message.contains(" could not be written or removed: "))
}

#[cfg(unix)]
#[test]
fn a_file_a_switch_could_not_write_is_never_sent_as_it_is_here() {
    let sb = Sandbox::new();
    let (col, guard, tip) = waits_for_a_switch(&sb);
    let sync = start(config(&sb, &col, Role::Write));
    for name in ["own.txt", "late.txt"] {
        write(&col, name, "mine\n");
        sync.changed();
        std::thread::sleep(Duration::from_millis(300));
        wait("the wait", || says_that_a_switch_waits(&sync));
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "nothing was committed");
    }
    guard.restore();
    // Any change on disk will do, so nobody has to press Retry.
    sync.changed();
    wait("my files", || {
        origin(&sb, &["show", "side:late.txt"]).as_deref() == Some("mine\n")
    });
    wait("rest", || settled(&sync));
    let sent = origin(&sb, &["diff", "--name-only", &tip, "side"]);
    assert_eq!(sent.as_deref(), Some("late.txt\nown.txt\n"));
    assert_eq!(text(&col, "ro/x.yml"), "new text\n");
    assert_eq!(text(&col, "ro/n.yml"), "new\n");
}

#[cfg(unix)]
#[test]
fn a_reader_goes_on_after_a_switch_that_waited() {
    let sb = Sandbox::new();
    let (col, guard, _) = waits_for_a_switch(&sb);
    let sync = start(config(&sb, &col, Role::Read));
    wait("the wait", || says_that_a_switch_waits(&sync));
    guard.restore();
    sync.changed();
    wait("rest", || at_rest(&sync));
    assert_eq!(text(&col, "ro/x.yml"), "new text\n");
    assert_eq!(text(&col, "ro/n.yml"), "new\n");
}

#[cfg(unix)]
#[test]
fn a_try_on_a_full_disk_does_not_wake_the_sync() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    if rerun_on_a_full_disk() {
        return;
    }
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("ro/x.yml", Some("old text\n"))]);
        sb.git(&col, &["switch", "-q", "-c", "side"]);
        write_big(&col, "ro/x.yml", &"a line of the new text\n".repeat(9000));
        sb.commit_all(&col, "side");
        sb.git(&col, &["push", "-q", "-u", "origin", "side"]);
        sb.git(&col, &["switch", "-q", "main"]);
        let guard = common::ModeGuard::set(col.join("ro"), 0o555);
        let rows = apinata_core::branches(&col, &sb.options()).unwrap();
        let side = rows.iter().find(|b| b.local.as_deref() == Some("side"));
        apinata_core::switch_branch(&col, side.unwrap(), &sb.options()).unwrap();
        guard.restore();

        let pulls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&pulls);
        let seen = move |status: &apinata_core::team::TeamStatus| {
            if status.state == TeamState::Pulling {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        };
        let sync = TeamSync::start(config(&sb, &col, role), Box::new(seen));
        wait("the wait", || says_that_a_switch_waits(&sync));
        let file = col.join("ro/x.yml");
        let size = std::fs::metadata(&file).unwrap().len();
        assert!((1..200_000).contains(&size), "the try wrote {size} bytes");
        let before = pulls.load(Ordering::SeqCst);
        // What a watcher reports once the try is over.
        sync.changed_at(vec![file.clone()]);
        // Longer than several debounces, so a loop would show.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(pulls.load(Ordering::SeqCst), before, "{role:?}");
        assert!(says_that_a_switch_waits(&sync), "{role:?}");

        // Some systems also name the folder of a file that changed.
        sync.changed_at(vec![col.join("ro"), file.clone()]);
        sync.changed_at(vec![col.join("ro")]);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(pulls.load(Ordering::SeqCst), before, "{role:?}: the folder");

        // Another file with it, or the person's own change to this one, is no write of the try.
        write(&col, "own.txt", "mine\n");
        sync.changed_at(vec![file.clone(), col.join("own.txt")]);
        wait("the next try", || pulls.load(Ordering::SeqCst) > before);
        wait("the wait", || says_that_a_switch_waits(&sync));
        let before = pulls.load(Ordering::SeqCst);
        std::fs::remove_file(&file).unwrap();
        sync.changed_at(vec![file]);
        wait("another try", || pulls.load(Ordering::SeqCst) > before);
        wait("the wait", || says_that_a_switch_waits(&sync));
    }
}

#[cfg(unix)]
#[test]
fn a_switch_during_the_fetch_of_a_pull_is_told_as_one_that_waits() {
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("ro/x.yml", Some("old text\n"))]);
        sb.git(&col, &["switch", "-q", "-c", "side"]);
        write(&col, "ro/x.yml", "new text\n");
        sb.commit_all(&col, "side");
        sb.git(&col, &["push", "-q", "-u", "origin", "side"]);
        sb.git(&col, &["switch", "-q", "main"]);
        // The fetch stands still until the switch is done.
        let hold = ": > \"$dir/in\"; while [ ! -e \"$dir/go\" ]; do sleep 0.05; done";
        let (opts, log) = wrapped(&sb, "slow", "fetch", hold, "");
        let bin = log.parent().unwrap().to_path_buf();
        let sync = start(config(&sb, &col, role).base_options(opts));
        wait("the fetch", || bin.join("in").exists());
        let guard = common::ModeGuard::set(col.join("ro"), 0o555);
        let rows = apinata_core::branches(&col, &sb.options()).unwrap();
        let side = rows.iter().find(|b| b.local.as_deref() == Some("side"));
        let done = apinata_core::switch_branch(&col, side.unwrap(), &sb.options()).unwrap();
        assert!(done.left.is_some());
        std::fs::write(bin.join("go"), "").unwrap();
        let stopped = || matches!(sync.status().state, TeamState::Blocked(_));
        wait("the stop", stopped);
        let state = sync.status().state;
        assert!(says_that_a_switch_waits(&sync), "{role:?}: {state:?}");
        guard.restore();
        sync.changed();
        wait("rest", || at_rest(&sync));
        assert_eq!(text(&col, "ro/x.yml"), "new text\n");
    }
}

// The switch may explain why files wait, but not why the server can't be reached.
#[cfg(unix)]
#[test]
fn a_fetch_that_fails_while_a_switch_waits_keeps_its_own_error() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("ro/x.yml", Some("old text\n"))]);
    sb.git(&col, &["switch", "-q", "-c", "side"]);
    write(&col, "ro/x.yml", "new text\n");
    sb.commit_all(&col, "side");
    sb.git(&col, &["push", "-q", "-u", "origin", "side"]);
    sb.git(&col, &["switch", "-q", "main"]);
    let fails = ": > \"$dir/in\"; while [ ! -e \"$dir/go\" ]; do sleep 0.05; done; \
                 [ -e \"$dir/up\" ] || { echo 'fatal: Could not resolve host: x' >&2; exit 128; }";
    let (opts, log) = wrapped(&sb, "down", "fetch", fails, "");
    let bin = log.parent().unwrap().to_path_buf();
    let sync = start(config(&sb, &col, Role::Write).base_options(opts));
    wait("the fetch", || bin.join("in").exists());
    let guard = common::ModeGuard::set(col.join("ro"), 0o555);
    let rows = apinata_core::branches(&col, &sb.options()).unwrap();
    let side = rows.iter().find(|b| b.local.as_deref() == Some("side"));
    let done = apinata_core::switch_branch(&col, side.unwrap(), &sb.options()).unwrap();
    assert!(done.left.is_some());
    std::fs::write(bin.join("go"), "").unwrap();
    wait("the end of the pull", || {
        !matches!(sync.status().state, TeamState::Pulling)
    });
    assert_eq!(sync.status().state, TeamState::Offline);
    std::fs::write(bin.join("up"), "").unwrap();
    sync.reachable();
    wait("the wait", || says_that_a_switch_waits(&sync));
    guard.restore();
    sync.changed();
    wait("rest", || settled(&sync));
}

/// A clone on `main` whose switch to `side`, run by the returned thread, hangs in a slow hook until
/// the file `go` is there. The server has a newer `side` with `theirs.txt`.
#[cfg(unix)]
fn slow_hook(
    sb: &Sandbox,
) -> (
    PathBuf,
    PathBuf,
    impl FnOnce() -> std::thread::JoinHandle<()>,
) {
    use std::os::unix::fs::PermissionsExt as _;
    let col = base_with(sb, &[("x.yml", Some("old text\n"))]);
    sb.git(&col, &["switch", "-q", "-c", "side"]);
    write(&col, "x.yml", "new text\n");
    sb.commit_all(&col, "side");
    sb.git(&col, &["push", "-q", "-u", "origin", "side"]);
    sb.git(&col, &["switch", "-q", "main"]);
    let mate = clone(sb, "mate");
    sb.git(&mate, &["switch", "-q", "side"]);
    write(&mate, "theirs.txt", "theirs\n");
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    let marks = sb.path().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let hooks = col.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    let text = format!(
        "#!/bin/sh\n: > '{0}/in'\nwhile [ ! -e '{0}/go' ]; do sleep 0.05; done\n",
        marks.display()
    );
    std::fs::write(&hook, text).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (at, opts, seen) = (col.clone(), sb.options(), marks.join("in"));
    let switch = move || {
        let thread = std::thread::spawn(move || {
            let rows = apinata_core::branches(&at, &opts).unwrap();
            let side = rows.iter().find(|b| b.local.as_deref() == Some("side"));
            let done = apinata_core::switch_branch(&at, side.unwrap(), &opts).unwrap();
            assert!(done.left.is_none(), "{:?}", done.left);
        });
        wait("the hook", || seen.exists());
        thread
    };
    (col, marks.join("go"), switch)
}

#[cfg(unix)]
type Blocks = std::sync::Arc<std::sync::Mutex<Vec<Block>>>;

/// Sync with a debounce of `quiet` milliseconds, and every block it told.
#[cfg(unix)]
fn told(config: TeamConfig, quiet: u64) -> (TeamSync, Blocks) {
    let blocks = Blocks::default();
    let seen = Blocks::clone(&blocks);
    let sync = TeamSync::start(
        config.debounce_unclamped(Duration::from_millis(quiet)),
        Box::new(move |status| {
            if let TeamState::Blocked(block) = &status.state {
                seen.lock().unwrap().push(block.clone());
            }
        }),
    );
    (sync, blocks)
}

#[cfg(unix)]
#[test]
fn a_save_during_a_slow_hook_is_sent_once_the_switch_is_done() {
    let sb = Sandbox::new();
    let (col, go, switch) = slow_hook(&sb);
    let (sync, blocks) = told(config(&sb, &col, Role::Write), 400);
    wait("the start pull", || settled(&sync));
    let hook = switch();
    let tip = rev(&sb, &col, "HEAD");
    write(&col, "own.txt", "mine\n");
    sync.changed();
    // Two tries at least: each waits 2 s for the lock.
    std::thread::sleep(Duration::from_millis(5500));
    assert_eq!(*blocks.lock().unwrap(), [], "nothing to tell yet");
    assert_eq!(rev(&sb, &col, "HEAD"), tip, "nothing was committed");
    std::fs::write(go, "").unwrap();
    hook.join().unwrap();
    wait("my file", || {
        origin(&sb, &["show", "side:own.txt"]).as_deref() == Some("mine\n")
    });
    wait("rest", || settled(&sync));
    assert_eq!(*blocks.lock().unwrap(), []);
    assert_eq!(text(&col, "theirs.txt"), "theirs\n");
}

#[cfg(unix)]
#[test]
fn a_pull_during_a_slow_hook_runs_once_the_switch_is_done() {
    for role in [Role::Write, Role::Read] {
        let sb = Sandbox::new();
        let (col, go, switch) = slow_hook(&sb);
        let (sync, blocks) = told(config(&sb, &col, role), 400);
        wait("the start pull", || at_rest(&sync));
        let hook = switch();
        sync.remote_moved(None);
        std::thread::sleep(Duration::from_millis(5500));
        assert_eq!(*blocks.lock().unwrap(), [], "{role:?}: nothing to tell yet");
        std::fs::write(go, "").unwrap();
        hook.join().unwrap();
        wait("their file", || col.join("theirs.txt").exists());
        wait("rest", || at_rest(&sync));
        assert_eq!(*blocks.lock().unwrap(), [], "{role:?}");
    }
}

#[cfg(unix)]
#[test]
fn signing_out_during_a_slow_hook_ends_the_tries() {
    let sb = Sandbox::new();
    let (col, go, switch) = slow_hook(&sb);
    let (sync, _) = told(config(&sb, &col, Role::Write), 2000);
    wait("the start pull", || settled(&sync));
    let hook = switch();
    sync.remote_moved(None);
    // Past the 2 s that the first try waits for the lock, and before the next one.
    std::thread::sleep(Duration::from_secs(3));
    sync.signed_out();
    std::fs::write(go, "").unwrap();
    hook.join().unwrap();
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(sync.status().state, TeamState::Blocked(Block::SignedOut));
    assert!(!col.join("theirs.txt").exists(), "nothing was pulled");
}
