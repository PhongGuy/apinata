//! Replaced histories at their edges: a refusal nobody acted on for months, branches that move while
//! they are sent, a git that fails, and files of mine that a command would replace.
#![cfg(unix)]

use crate::git_support::{Sandbox, packs, path_with, real_git, write};
use crate::git_sync::{local_commit, rev, unborn, wrapped};
use crate::rewritten_history::{
    KINDS, SECRET, disagree, hand, kept, merge_zed, mirror, my_reused, publish, purge_zed, refused,
    rewrite, run_named, send, sent, shared, squash, team,
};
use crate::team_rebase::nested::{
    empty, file_for_api, own_git_in_api, remove_submodule, repository, submodule_for_api,
    with_submodule,
};
use crate::team_rebase::{edit, teammate};

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use apinata_core::{
    CancelFlag, GitOptions, SyncError, WayOut, fetch, pull, push, rebase_pull, squash_unpushed,
};

fn bare(sb: &Sandbox) -> PathBuf {
    sb.path().join("origin.git")
}

/// All commits and contents on the server, under any ref.
fn on_server(sb: &Sandbox) -> String {
    sb.git(&bare(sb), &["log", "--all", "-m", "-p"])
}

/// The refusal comes, nobody acts on it for `days`, then it comes again and I run its reset.
#[test]
fn a_reset_named_today_keeps_my_work_for_another_90_days() {
    for days in [1, 91] {
        let sb = Sandbox::new();
        let col = disagree(&sb);
        let head = rev(&sb, &col, "HEAD");
        refused(hand(&sb, &col));
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let made = now.as_secs() - days * 24 * 60 * 60;
        for name in kept(&sb, &col) {
            let id = rev(&sb, &col, &name);
            let (dir, part) = name.rsplit_once('/').unwrap();
            let (below, named) = dir.rsplit_once('/').unwrap();
            let (_, pair) = named.split_once('-').unwrap();
            let older = format!("{below}/{made}-{pair}/{part}");
            sb.git(&col, &["update-ref", &older, &id]);
            sb.git(&col, &["update-ref", "-d", &name]);
        }
        let (way, _) = refused(hand(&sb, &col));
        assert!(matches!(way, WayOut::Reset { .. }), "{way:?}");
        assert_eq!(kept(&sb, &col).len(), 4, "{days}");
        run_named(&sb, &col, &way);
        hand(&sb, &col).unwrap();
        sb.git(&col, &["reflog", "expire", "--expire=all", "--all"]);
        sb.git(&col, &["gc", "-q", "--prune=now"]);
        sb.git(&col, &["cat-file", "-e", &format!("{head}:mine.txt")]);
        assert_eq!(kept(&sb, &col).len(), 4, "{days}");
    }
}

/// Options whose git runs `git -C <col> <what>` right before it pushes.
fn moved_before_the_push(sb: &Sandbox, col: &Path, what: &str) -> GitOptions {
    let hop = format!("'{}' -C '{}' {what}", real_git().display(), col.display());
    wrapped(sb, "hop", "push", &hop, "").0
}

/// `topic` is on the server already, so publishing it carries a lease.
#[test]
fn a_branch_that_moves_while_it_is_published_overwrites_nothing() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &seed, "teammates.txt");
    sb.git(&seed, &["push", "-q", "origin", "topic"]);
    sb.git(&col, &["fetch", "-q"]);
    let args = ["switch", "-q", "-c", "topic", "--no-track", "origin/topic"];
    sb.git(&col, &args);
    local_commit(&sb, &col, "mine.txt");
    let looked_at = rev(&sb, &col, "HEAD");
    let opts = moved_before_the_push(&sb, &col, "reset -q --hard main");
    let done = push(&col, Some("origin"), &CancelFlag::new(), &opts).unwrap();
    assert!(done.to == looked_at && done.upstream_set, "{done:?}");
    assert_eq!(rev(&sb, &bare(&sb), "topic"), looked_at);
}

#[test]
fn a_branch_that_moves_while_it_is_first_published_sends_no_purged_commit() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let old = rev(&sb, &col, "HEAD");
    rewrite(&sb, "last");
    sb.git(&col, &["fetch", "-q"]);
    let args = ["switch", "-q", "-c", "topic", "--no-track", "origin/main"];
    sb.git(&col, &args);
    let opts = moved_before_the_push(&sb, &col, &format!("reset -q --hard {old}"));
    push(&col, Some("origin"), &CancelFlag::new(), &opts).unwrap();
    assert!(!on_server(&sb).contains(SECRET));
}

/// Another program takes the config while the server works on the push.
#[test]
fn a_push_whose_upstream_cannot_be_set_still_counts() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &col, "mine.txt");
    let lock = col.join(".git/config.lock");
    let hook = format!("#!/bin/sh\n: > '{}'\n", lock.display());
    sb.fake_tool("origin.git/hooks", "post-receive", &hook);
    let done = publish(&sb, &col).unwrap();
    assert!(!done.upstream_set);
    assert!(format!("{done:?}").contains("could not lock config file"));
    assert_eq!(rev(&sb, &bare(&sb), "topic"), done.to);
    fs::remove_file(&lock).unwrap();
    fs::remove_file(bare(&sb).join("hooks/post-receive")).unwrap();
    assert!(publish(&sb, &col).unwrap().upstream_set);
}

/// Also in a clone of one branch, whose remote leaves the new one out of its fetch setting.
#[test]
fn the_upstream_is_set_as_git_sets_it() {
    for narrow in [false, true] {
        for rebases in ["never", "local", "remote", "always"] {
            let sb = Sandbox::new();
            let col = shared(&sb);
            if narrow {
                let spec = "+refs/heads/main:refs/remotes/origin/main";
                sb.git(&col, &["config", "remote.origin.fetch", spec]);
            }
            sb.git(&col, &["config", "branch.autoSetupRebase", rebases]);
            sb.git(&col, &["switch", "-q", "-c", "git"]);
            sb.git(&col, &["push", "-q", "--set-upstream", "origin", "git"]);
            sb.git(&col, &["switch", "-q", "-c", "ours", "--no-track"]);
            let opts = moved_before_the_push(&sb, &col, "switch -q main");
            let done = push(&col, Some("origin"), &CancelFlag::new(), &opts);
            assert!(done.unwrap().upstream_set, "{narrow} {rebases}");
            let set = |branch: &str| {
                let of = format!("^branch\\.{branch}\\.");
                let text = sb.git(&col, &["config", "--get-regexp", &of]);
                text.replace(branch, "<it>")
            };
            assert_eq!(set("ours"), set("git"), "{narrow} {rebases}");
        }
    }
}

#[test]
fn a_git_that_fails_is_no_missing_upstream() {
    type Go = fn(&Sandbox, &Path, &GitOptions) -> Result<(), SyncError>;
    let all: [Go; 3] = [
        |_, col, opts| pull(col, &CancelFlag::new(), opts).map(|_| ()),
        |sb, col, opts| {
            let copies = sb.path().join("copies");
            rebase_pull(col, &copies, &CancelFlag::new(), opts).map(|_| ())
        },
        |sb, col, opts| {
            let copies = sb.path().join("copies");
            squash_unpushed(col, "Save", &copies, &CancelFlag::new(), opts).map(|_| ())
        },
    ];
    for go in all {
        let sb = Sandbox::new();
        let col = shared(&sb);
        local_commit(&sb, &col, "mine.txt");
        let fails = "case \"$*\" in *\" -q refs/remotes/\"*) exit 128 ;; esac";
        let (opts, _) = wrapped(&sb, "failing", "rev-parse", fails, "");
        let got = go(&sb, &col, &opts);
        assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    }
}

/// Options whose git does `how` at its call number `at`, and the folder with its notes.
fn failing(sb: &Sandbox, at: usize, how: &str) -> (GitOptions, PathBuf) {
    let body = format!(
        "#!/bin/sh\ndir=${{0%/*}}\nn=$(cat \"$dir/n\" 2>/dev/null || echo 0)\nn=$((n+1))\n\
         echo $n > \"$dir/n\"\necho \"$*\" >> \"$dir/log\"\nif [ $n = {at} ]; then echo \"$*\" > \"$dir/hit\"; {how}; fi\n\
         exec '{}' \"$@\"\n",
        real_git().display()
    );
    let bin = sb.fake_git("failing", &body);
    (sb.options().env("PATH", path_with(&bin)), bin)
}

/// `backup` still holds what `main` dropped, so a look that misses `main` would find nothing.
fn nothing_is_sent_when_one_call_fails(how: &str) {
    for at in 1.. {
        let sb = Sandbox::new();
        let col = shared(&sb);
        let seed = sb.path().join("seed");
        sb.git(&seed, &["push", "-q", "origin", "main:backup"]);
        rewrite(&sb, "last");
        sb.git(&col, &["fetch", "-q"]);
        local_commit(&sb, &col, "mine.txt");
        let refs = sb.git(&bare(&sb), &["for-each-ref"]);
        let (opts, dir) = failing(&sb, at, how);
        let got = push(&col, Some("origin"), &CancelFlag::new(), &opts);
        let hit = fs::read_to_string(dir.join("hit")).unwrap_or_default();
        assert!(got.is_err(), "call {at}, {hit}: {got:?}");
        assert_eq!(sb.git(&bare(&sb), &["for-each-ref"]), refs, "{at}, {hit}");
        if hit.is_empty() {
            refused(got);
            assert!(at > 10, "only {at} calls");
            break;
        }
    }
}

#[test]
fn nothing_is_sent_when_one_git_call_fails() {
    nothing_is_sent_when_one_call_fails("exit 128");
}

#[test]
fn nothing_is_sent_when_one_git_is_killed() {
    nothing_is_sent_when_one_call_fails("kill -9 $$");
}

/// Calls that a push can do without: a setting for ssh, and keeping the old tips.
const SPARED: [&str; 4] = [
    " config --global --get core.sshCommand",
    " rev-list --branches ",
    " for-each-ref --format=%(refname) %(objectname) refs/apinata/dropped/",
    " update-ref --stdin",
];

/// `main` holds what my branch dropped, so without a failure the push goes through.
fn nothing_goes_unasked_when_one_call_fails(how: &str) {
    for at in 1.. {
        let sb = Sandbox::new();
        let col = my_reused(&sb, "old base", false);
        let refs = sb.git(&bare(&sb), &["for-each-ref"]);
        let (opts, dir) = failing(&sb, at, how);
        let got = push(&col, None, &CancelFlag::new(), &opts);
        let hit = fs::read_to_string(dir.join("hit")).unwrap_or_default();
        let log = fs::read_to_string(dir.join("log")).unwrap();
        let place = |what: &str| log.lines().position(|call| call.contains(what));
        let pushed = place(" push ");
        if let Some(pushed) = pushed {
            assert!(place(" ls-remote ").is_some_and(|asked| asked < pushed));
        }
        if hit.is_empty() {
            got.unwrap();
            assert!(at > 10, "only {at} calls");
            break;
        }
        // Later calls fail when it is sent already.
        if pushed.is_some_and(|pushed| pushed + 1 < at) {
            continue;
        }
        let spared = SPARED.iter().any(|call| hit.contains(call));
        assert_eq!(got.is_ok(), spared, "call {at}, {hit}: {got:?}");
        if !spared {
            assert_eq!(sb.git(&bare(&sb), &["for-each-ref"]), refs, "{at}, {hit}");
        }
    }
}

#[test]
fn nothing_goes_unasked_when_one_git_call_fails() {
    nothing_goes_unasked_when_one_call_fails("exit 128");
}

#[test]
fn nothing_goes_unasked_when_one_git_is_killed() {
    nothing_goes_unasked_when_one_call_fails("kill -9 $$");
}

#[test]
fn a_cancel_while_the_server_is_asked_sends_nothing() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    let refs = sb.git(&bare(&sb), &["for-each-ref"]);
    let waits = "touch \"$dir/asked\"; sleep 30";
    let (opts, log) = wrapped(&sb, "slow", "ls-remote", waits, "");
    let asked = log.with_file_name("asked");
    let cancel = CancelFlag::new();
    let got = std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..1000 {
                if asked.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            cancel.cancel();
        });
        push(&col, None, &cancel, &opts)
    });
    assert!(matches!(got, Err(SyncError::Cancelled)), "{got:?}");
    assert!(asked.exists());
    assert_eq!(sb.git(&bare(&sb), &["for-each-ref"]), refs);
}

/// Other systems refuse a file name that is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn a_branch_name_in_latin1_stops_nobody_and_is_looked_at() {
    for encoding in ["", "latin1"] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        if !encoding.is_empty() {
            sb.git(&col, &["config", "i18n.logOutputEncoding", encoding]);
        }
        let at_server = |script: &str| {
            let mut sh = Command::new("sh");
            sh.args(["-c", script]).current_dir(bare(&sb));
            let out = sh.envs(sb.env()).output().unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        let seed = sb.path().join("seed");
        edit(&sb, &seed, &[("zed.yml", Some("token: zed-secret\n"))]);
        sb.git(&seed, &["push", "-q", "origin", "HEAD:refs/heads/tmp"]);
        at_server("git update-ref \"refs/heads/bl$(printf '\\346')\" tmp && git branch -D tmp");
        local_commit(&sb, &col, "mine.txt");
        hand(&sb, &col).unwrap();
        send(&sb, &col).unwrap();
        // I go on from the teammate's branch, and then its commit is taken out.
        let old = rev(&sb, &seed, "HEAD");
        sb.git(&col, &["switch", "-q", "-c", "topic", "--no-track", &old]);
        at_server("git update-ref \"refs/heads/bl$(printf '\\346')\" main");
        let got = publish(&sb, &col);
        let named =
            matches!(&got, Err(SyncError::Rewritten { branch, .. }) if branch.starts_with("bl"));
        assert!(named, "{encoding}: {got:?}");
        assert!(!on_server(&sb).contains("zed-secret"));
    }
}

fn fetches_pull_requests(sb: &Sandbox, col: &Path) {
    sb.git(&bare(sb), &["update-ref", "refs/pull/1/head", "main"]);
    let spec = "+refs/pull/*/head:refs/remotes/origin/pr/*";
    sb.git(col, &["config", "--add", "remote.origin.fetch", spec]);
}

/// The server keeps the commits of a pull request whatever happens to its branches.
#[test]
fn a_pull_request_does_not_hide_a_purge() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    fetches_pull_requests(&sb, &col);
    rewrite(&sb, "last");
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    refused(publish(&sb, &col));
    assert!(!sent(&sb).contains(SECRET));
}

#[test]
fn a_branch_made_from_a_pull_request_is_published() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let seed = sb.path().join("seed");
    fetches_pull_requests(&sb, &col);
    sb.git(&seed, &["switch", "-q", "-c", "theirs"]);
    local_commit(&sb, &seed, "theirs.txt");
    sb.git(&seed, &["push", "-q", "origin", "theirs:refs/pull/2/head"]);
    sb.git(&col, &["fetch", "-q"]);
    let args = ["switch", "-q", "-c", "topic", "--no-track", "origin/pr/2"];
    sb.git(&col, &args);
    local_commit(&sb, &col, "mine.txt");
    publish(&sb, &col).unwrap();
    assert!(sent(&sb).contains("theirs.txt"));
}

/// One server under two addresses that look different, here a link.
fn alias(sb: &Sandbox, col: &Path) {
    let alias = sb.path().join("alias.git");
    std::os::unix::fs::symlink(bare(sb), &alias).unwrap();
    let args = ["remote", "set-url", "--push", "origin"];
    sb.git(col, &[&args[..], &[alias.to_str().unwrap()]].concat());
}

#[test]
fn a_purge_behind_another_address_is_seen_after_a_pull() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    alias(&sb, &col);
    write(&col, "own.yml", "token: own-secret\n");
    sb.commit_all(&col, "own secret");
    send(&sb, &col).unwrap();
    hand(&sb, &col).unwrap();
    sb.git(&bare(&sb), &["update-ref", "refs/heads/main", "main~1"]);
    sb.git(&col, &["fetch", "-q"]);
    local_commit(&sb, &col, "later.txt");
    refused(send(&sb, &col));
    assert!(!on_server(&sb).contains("own-secret"));
}

/// Pushes go to another server than fetches; both histories were replaced, or only the fetched one.
#[test]
fn a_rewrite_on_the_server_i_fetch_from_stops_a_push_to_another() {
    for how in KINDS {
        for both in [false, true] {
            let sb = Sandbox::new();
            let col = shared(&sb);
            let args = ["clone", "-q", "--bare", "origin.git", "p.git"];
            sb.git(sb.path(), &args);
            let p = sb.path().join("p.git");
            let args = ["remote", "set-url", "--push", "origin"];
            sb.git(&col, &[&args[..], &[p.to_str().unwrap()]].concat());
            local_commit(&sb, &col, "mine.txt");
            rewrite(&sb, how);
            if both {
                let from = bare(&sb);
                sb.git(&p, &["fetch", "-q", from.to_str().unwrap(), "+main:main"]);
            }
            let before = rev(&sb, &p, "main");
            sb.git(&col, &["fetch", "-q"]);
            refused(send(&sb, &col));
            if how != "root" {
                sb.git(&col, &["merge", "-q", "-m", "both", "origin/main"]);
                refused(send(&sb, &col));
            }
            assert_eq!(rev(&sb, &p, "main"), before, "{how} {both}");
        }
    }
}

/// The tracking refs of `origin/x` lie among those of `origin`.
#[test]
fn a_remote_below_another_does_not_hide_a_purge() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let args = ["clone", "-q", "--bare", "origin.git", "other.git"];
    sb.git(sb.path(), &args);
    let other = sb.path().join("other.git");
    let url = other.to_str().unwrap();
    sb.git(&col, &["config", "remote.origin/x.url", url]);
    let spec = "+refs/heads/*:refs/remotes/origin/x/*";
    sb.git(&col, &["config", "remote.origin/x.fetch", spec]);
    sb.git(&col, &["fetch", "-q", "origin/x"]);
    rewrite(&sb, "last");
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    refused(publish(&sb, &col));
    assert!(!on_server(&sb).contains(SECRET));
}

/// The target of the named rebase is replaced as well before I run it.
#[test]
fn a_rebase_run_late_is_caught_by_the_next_look() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    local_commit(&sb, &col, "mine.txt");
    rewrite(&sb, "purged");
    let seed = sb.path().join("seed");
    edit(&sb, &seed, &[("n1.yml", Some("token: n1-secret\n"))]);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    let (stale, _) = refused(hand(&sb, &col));
    sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    sb.git(&col, &["fetch", "-q"]);
    run_named(&sb, &col, &stale);
    let (next, _) = refused(send(&sb, &col));
    run_named(&sb, &col, &next);
    send(&sb, &col).unwrap();
    let all = on_server(&sb);
    assert!(all.contains("mine.txt"));
    assert!(!all.contains(SECRET) && !all.contains("n1-secret"));
}

/// The reset is named because `zed` is still there; it is purged before I run it.
#[test]
fn a_reset_run_late_sends_nothing_removed() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    local_commit(&sb, &col, "mine.txt");
    merge_zed(&sb, &col);
    rewrite(&sb, "purged");
    let (named, _) = refused(hand(&sb, &col));
    assert!(matches!(named, WayOut::Reset { .. }), "{named:?}");
    purge_zed(&sb);
    sb.git(&col, &["fetch", "-q"]);
    run_named(&sb, &col, &named);
    local_commit(&sb, &col, "after.txt");
    send(&sb, &col).unwrap();
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    publish(&sb, &col).unwrap();
    let all = on_server(&sb);
    assert!(!all.contains(SECRET) && !all.contains("zed-secret"));
    let names = kept(&sb, &col);
    let mine = names.iter().find(|n| n.ends_with("/mine")).unwrap();
    sb.git(&col, &["cat-file", "-e", &format!("{mine}:mine.txt")]);
}

#[test]
fn a_branch_replaced_four_times_brings_nothing_back() {
    for empty in [false, true] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        let seed = sb.path().join("seed");
        for n in 0..4 {
            let secret = format!("token: secret-{n}\n");
            teammate(&sb, &[(&format!("s{n}.yml"), Some(&secret))]);
            hand(&sb, &col).unwrap();
            if empty {
                sb.git(&col, &["reflog", "expire", "--expire=all", "--all"]);
            }
            local_commit(&sb, &col, &format!("mine{n}.txt"));
            sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
            sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
            let (way, _) = refused(hand(&sb, &col));
            refused(send(&sb, &col));
            run_named(&sb, &col, &way);
            send(&sb, &col).unwrap();
        }
        let all = on_server(&sb);
        assert!(!all.contains("secret-"), "{empty}");
        for n in 0..4 {
            assert!(all.contains(&format!("mine{n}.txt")));
        }
    }
}

/// Only `feat/x` is replaced.
#[test]
fn names_that_begin_alike_are_told_apart() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let seed = sb.path().join("seed");
    let mut names = vec!["feat/x", "feat/x-y", "feat/x.y", "feat/xy"];
    names.extend(["origin/main", "@", "a@b"]);
    if cfg!(target_os = "linux") {
        // Elsewhere the disk takes it for the first one.
        names.push("Feat/x");
    }
    for name in &names {
        sb.git(&seed, &["switch", "-q", "-c", "work", "main"]);
        edit(&sb, &seed, &[("f.yml", Some(&format!("of <{name}>\n")))]);
        let to = format!("work:refs/heads/{name}");
        sb.git(&seed, &["push", "-q", "origin", &to]);
        sb.git(&seed, &["switch", "-q", "main"]);
        sb.git(&seed, &["branch", "-q", "-D", "work"]);
    }
    sb.git(&col, &["fetch", "-q"]);
    for (n, name) in names.iter().enumerate() {
        let from = format!("refs/remotes/origin/{name}");
        let mine = format!("t{n}");
        sb.git(&col, &["switch", "-q", "--no-track", "-c", &mine, &from]);
        local_commit(&sb, &col, &format!("t{n}.txt"));
    }
    sb.git(&bare(&sb), &["update-ref", "refs/heads/feat/x", "main"]);
    for n in 0..names.len() {
        sb.git(&col, &["switch", "-q", &format!("t{n}")]);
        match (n, publish(&sb, &col)) {
            (0, Err(SyncError::Rewritten { branch, bases, .. })) => {
                assert_eq!((branch.as_str(), bases.len()), ("feat/x", 1));
            }
            (0, other) => panic!("{other:?}"),
            (_, got) => {
                got.unwrap();
            }
        }
    }
    assert!(!on_server(&sb).contains("of <feat/x>"));
}

#[test]
fn a_shallow_clone_does_not_publish_the_purged_commit() {
    for how in KINDS {
        let sb = Sandbox::new();
        shared(&sb);
        let url = format!("file://{}", bare(&sb).display());
        sb.git(sb.path(), &["clone", "-q", "--depth", "1", &url, "cut"]);
        let cut = sb.path().join("cut");
        local_commit(&sb, &cut, "mine.txt");
        rewrite(&sb, how);
        let _ = hand(&sb, &cut);
        sb.git(&cut, &["switch", "-q", "-c", "topic"]);
        let (way, _) = refused(publish(&sb, &cut));
        assert!(!on_server(&sb).contains(SECRET), "{how}");
        run_named(&sb, &cut, &way);
        publish(&sb, &cut).unwrap();
        assert!(!on_server(&sb).contains(SECRET), "{how}");
    }
}

/// A merged branch is deleted, tags come along, and a branch the server lost is published again.
#[test]
fn ordinary_team_work_is_never_refused() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "-c", "zed"]);
    edit(&sb, &seed, &[("zed.yml", Some("z\n"))]);
    sb.git(&seed, &["push", "-q", "origin", "zed"]);
    sb.git(&seed, &["switch", "-q", "main"]);
    sb.git(&col, &["fetch", "-q"]);
    let args = ["merge", "-q", "--no-ff", "-m", "zed", "origin/zed"];
    sb.git(&col, &args);
    send(&sb, &col).unwrap();
    sb.git(&seed, &["push", "-q", "origin", ":zed"]);
    hand(&sb, &col).unwrap();
    sb.git(&col, &["tag", "-a", "v1", "-m", "v1"]);
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    publish(&sb, &col).unwrap();
    local_commit(&sb, &col, "t.txt");
    send(&sb, &col).unwrap();
    sb.git(&bare(&sb), &["update-ref", "-d", "refs/heads/topic"]);
    publish(&sb, &col).unwrap();
    sb.git(&col, &["switch", "-q", "main"]);
    sb.git(&seed, &["pull", "-q", "--ff-only", "origin", "main"]);
    teammate(&sb, &[("later.txt", Some("l\n"))]);
    hand(&sb, &col).unwrap();
    assert!(kept(&sb, &col).is_empty());
}

/// The line that asks me to move `files`, and nothing of it when there are none.
fn asks_to_move(text: &str, files: &str) {
    let line = match files {
        "" => return assert!(!text.contains("First move"), "{text}"),
        "notes/a.txt, notes/b.txt" => panic!("a folder is named by its first file"),
        _ if files.contains(", ") => format!(
            "First move {files} to another folder: git does not track them, and the command would \
             write there."
        ),
        _ => format!(
            "First move {files} to another folder: git does not track it, and the command would \
             write there."
        ),
    };
    let at = text.lines().position(|l| l == line);
    assert_eq!(at, Some(1), "{line}\nin\n{text}");
    let next = text.lines().nth(2).unwrap();
    assert!(
        next.starts_with("To ") && next.contains("folder: git "),
        "{next}"
    );
}

fn ignored(col: &Path, files: &[(&str, &str)]) {
    let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
    write(col, ".git/info/exclude", &format!("{}\n", names.join("\n")));
    for (name, text) in files {
        write(col, name, text);
    }
}

#[test]
fn a_named_command_first_asks_to_move_my_file() {
    for reset in [false, true] {
        for publishes in [false, true] {
            let sb = Sandbox::new();
            let col = if reset { disagree(&sb) } else { shared(&sb) };
            local_commit(&sb, &col, "more.txt");
            if !reset {
                rewrite(&sb, "last");
            }
            teammate(&sb, &[(".env", Some("TOKEN=team\n"))]);
            ignored(&col, &[(".env", "TOKEN=mine\n"), ("own.txt", "o\n")]);
            let go = || match publishes {
                true => {
                    let switch = ["switch", "-q", "-C", "topic", "--no-track"];
                    sb.git(&col, &switch);
                    publish(&sb, &col).map(|_| ())
                }
                false => hand(&sb, &col).map(|_| ()),
            };
            let error = go().unwrap_err();
            asks_to_move(&error.to_string(), ".env");
            let aside = sb.path().join("aside");
            fs::rename(col.join(".env"), &aside).unwrap();
            let error = go().unwrap_err();
            asks_to_move(&error.to_string(), "");
            let (way, _) = refused::<()>(Err(error));
            assert_eq!(matches!(way, WayOut::Reset { .. }), reset);
            run_named(&sb, &col, &way);
            go().unwrap();
            let env = fs::read_to_string(col.join(".env")).unwrap();
            assert_eq!(env, "TOKEN=team\n");
            assert_eq!(fs::read_to_string(&aside).unwrap(), "TOKEN=mine\n");
            assert!(col.join("own.txt").is_file());
        }
    }
}

#[test]
fn a_folder_of_mine_is_named_by_a_file_in_it() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    rewrite(&sb, "last");
    let team = [("notes", Some("team\n")), (".env", Some("TOKEN=team\n"))];
    teammate(&sb, &team);
    ignored(&col, &[(".env", "TOKEN=mine\n"), ("notes/a.txt", "a\n")]);
    let text = hand(&sb, &col).unwrap_err().to_string();
    asks_to_move(&text, ".env, notes/a.txt");
    fs::remove_file(col.join(".env")).unwrap();
    let text = hand(&sb, &col).unwrap_err().to_string();
    asks_to_move(&text, "notes/a.txt");
}

/// The paths and the repositories among them that a refusal names.
fn in_its_way(error: &SyncError) -> (&[String], &[String]) {
    let SyncError::Rewritten {
        paths,
        repositories,
        ..
    } = error
    else {
        panic!("expected Rewritten, got {error:?}");
    };
    (paths, repositories)
}

/// Each folder is named, since the command would mix what is left out, and what is further down in one goes
/// with it.
#[test]
fn a_named_command_asks_to_empty_the_submodules_the_team_replaced_by_folders() {
    let sb = Sandbox::new();
    let col = with_submodule(&sb);
    let seed = sb.path().join("seed");
    let allow = "protocol.file.allow=always";
    let lib = sb.path().join("lib");
    let add = [
        "-c",
        allow,
        "submodule",
        "add",
        "-q",
        lib.to_str().unwrap(),
        "two",
    ];
    sb.git(&seed, &add);
    edit(&sb, &seed, &[]);
    edit(&sb, &seed, &[("s.yml", Some("token: sk-live-7f3a\n"))]);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    hand(&sb, &col).unwrap();
    sb.git(&col, &["-c", allow, "submodule", "update", "-q", "--init"]);
    local_commit(&sb, &col, "mine.txt");
    ignored(&col, &[(".env", "TOKEN=mine\n")]);
    write(sb.path(), "rules", "*.log\n");
    let rules = sb.path().join("rules");
    let config = ["config", "core.excludesFile", rules.to_str().unwrap()];
    sb.git(&col.join("sub"), &config);
    write(&col, "sub/w.log", "mine\n");
    repository(&sb, &col, "sub/own.log");

    sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    sb.git(&seed, &["rm", "-q", "two"]);
    let theirs = [
        (".env", Some("TOKEN=team\n")),
        ("sub/own.log", Some("theirs\n")),
        ("sub/w.log", Some("theirs\n")),
        ("two/new.yml", Some("theirs\n")),
    ];
    remove_submodule(&sb, &theirs);

    let error = hand(&sb, &col).unwrap_err();
    let (paths, repositories) = in_its_way(&error);
    assert_eq!(paths, [".env", "sub", "two"]);
    assert_eq!(repositories, ["sub", "two"]);
    let text = error.to_string();
    let asks = "\nFirst move .env to another folder: git does not track it, and the command would \
                write there.\nThen move everything in each of these folders to a folder of its own \
                outside your collection's git repository, hidden files too and .git last, and leave the folders \
                themselves empty: sub, two. Each \
                is a git repository of its own, and the command would write there.\nTo take over";
    assert!(text.contains(asks), "{text}");

    fs::remove_file(col.join(".env")).unwrap();
    for folder in ["sub", "two"] {
        empty(&sb, &col.join(folder));
        fs::rename(sb.path().join("away"), sb.path().join(folder)).unwrap();
    }
    let error = hand(&sb, &col).unwrap_err();
    asks_to_move(&error.to_string(), "");
    let (way, _) = refused::<()>(Err(error));
    run_named(&sb, &col, &way);
    hand(&sb, &col).unwrap();
    for file in ["sub/w.log", "two/new.yml"] {
        assert_eq!(fs::read_to_string(col.join(file)).unwrap(), "theirs\n");
    }
    assert_eq!(
        fs::read_to_string(sb.path().join("sub/w.log")).unwrap(),
        "mine\n"
    );
    assert!(col.join("mine.txt").is_file() && sb.path().join("two/s.yml").is_file());
}

/// A pull leaves the copy alone, but a command in a terminal resets it when `submodule.recurse` is on.
#[test]
fn a_named_command_asks_to_empty_the_copy_of_a_submodule_that_comes_back() {
    let sb = Sandbox::new();
    let col = with_submodule(&sb);
    let seed = sb.path().join("seed");
    remove_submodule(&sb, &[]);
    teammate(&sb, &[("drop.yml", Some("d\n"))]);
    hand(&sb, &col).unwrap();
    sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
    let entry = format!("160000,{},sub", rev(&sb, &col, "HEAD"));
    sb.git(&seed, &["update-index", "--add", "--cacheinfo", &entry]);
    sb.git(&seed, &["commit", "-q", "-m", "sub again"]);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    let error = hand(&sb, &col).unwrap_err();
    assert_eq!(in_its_way(&error).1, ["sub"]);
    assert!(col.join("sub/s.yml").is_file());
}

#[test]
fn a_named_command_asks_to_empty_a_repository_that_a_file_would_replace() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    rewrite(&sb, "last");
    teammate(&sb, &[("own", Some("theirs\n"))]);
    write(&col, ".git/info/exclude", "own\n");
    repository(&sb, &col, "own");
    let error = hand(&sb, &col).unwrap_err();
    let (paths, repositories) = in_its_way(&error);
    assert_eq!(paths, ["own"]);
    assert_eq!(repositories, ["own"]);
    let text = error.to_string();
    let asks = "\nFirst move everything in own to a folder outside your collection's git \
                repository, hidden files too and .git last, and leave own itself empty: it is a \
                git repository of its own, and the command would write there.\nTo take over";
    assert!(text.contains(asks), "{text}");
    empty(&sb, &col.join("own"));
    let (way, _) = refused::<()>(Err(hand(&sb, &col).unwrap_err()));
    run_named(&sb, &col, &way);
    assert_eq!(fs::read_to_string(col.join("own")).unwrap(), "theirs\n");
}

/// To empty the folder would delete its tracked files for the team.
#[test]
fn a_named_command_asks_only_for_the_git_of_a_tracked_folder() {
    for submodule in [true, false] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        teammate(&sb, &[("api/r.yml", Some("r\n"))]);
        teammate(&sb, &[("drop.yml", Some("d\n"))]);
        hand(&sb, &col).unwrap();
        local_commit(&sb, &col, "mine.txt");
        own_git_in_api(&sb, &col);
        let seed = sb.path().join("seed");
        sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
        sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
        if submodule {
            submodule_for_api(&sb, &rev(&sb, &col, "HEAD"));
        } else {
            file_for_api(&sb);
            write(&col, ".git/info/exclude", "*.log\n");
            write(&col, "api/w.log", "mine\n");
        }
        let error = hand(&sb, &col).unwrap_err();
        let (paths, repositories) = in_its_way(&error);
        let (want, start): (&[&str], _) = match submodule {
            true => (&["api/.git"], "\nFirst"),
            // The folder has to go for a file, and git does not keep what it ignores in there.
            false => (&["api/.git", "api/w.log"], "write there.\nThen"),
        };
        assert_eq!(paths, want);
        assert!(repositories.is_empty(), "{repositories:?}");
        let text = error.to_string();
        let asks = format!(
            "{start} move api/.git to a folder outside your collection's git repository and leave \
             the other files in api where they are: api is a git repository of its own, and the command would write there.\nTo take"
        );
        assert!(text.contains(&asks), "{text}");

        for path in paths {
            let name = path.rsplit('/').next().unwrap();
            let away = sb.path().join(format!("away-{name}"));
            fs::rename(col.join(path), away).unwrap();
        }
        let head = rev(&sb, &col, "HEAD");
        assert!(crate::git_sync::clean(&sb, &col));
        let error = hand(&sb, &col).unwrap_err();
        asks_to_move(&error.to_string(), "");
        assert_eq!(rev(&sb, &col, "HEAD"), head);
        let (way, _) = refused::<()>(Err(error));
        run_named(&sb, &col, &way);
        hand(&sb, &col).unwrap();
        let index = sb.git(&col, &["ls-files", "-s", "api"]);
        assert_eq!(index.starts_with("160000 "), submodule, "{index}");
        assert!(crate::git_sync::clean(&sb, &col) && col.join("mine.txt").is_file());
    }
}

#[test]
fn a_named_command_asks_to_move_a_link_to_a_repository() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    rewrite(&sb, "last");
    teammate(&sb, &[("own", Some("theirs\n"))]);
    write(&col, ".git/info/exclude", "own\n");
    let outside = repository(&sb, sb.path(), "outside");
    std::os::unix::fs::symlink(&outside, col.join("own")).unwrap();
    let error = hand(&sb, &col).unwrap_err();
    asks_to_move(&error.to_string(), "own");
    let (paths, repositories) = in_its_way(&error);
    assert_eq!(paths, ["own"]);
    assert!(repositories.is_empty(), "{repositories:?}");
}

/// Commits of mine that add `.env` and stop tracking it again; the file stays, with `now` in it.
fn held_for_a_while(sb: &Sandbox, col: &Path, now: &str) {
    write(col, ".env", "TOKEN=first\n");
    sb.commit_all(col, "add");
    sb.git(col, &["rm", "-q", "--cached", ".env"]);
    sb.git(col, &["commit", "-q", "-m", "stop tracking"]);
    ignored(col, &[(".env", now)]);
    local_commit(sb, col, "mine.txt");
}

/// A rebase replays both commits, and the second one deletes the file.
#[test]
fn a_rebase_first_asks_to_move_a_file_that_my_commits_held() {
    for now in ["TOKEN=mine\n", "TOKEN=first\n"] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        held_for_a_while(&sb, &col, now);
        rewrite(&sb, "last");
        let error = hand(&sb, &col).unwrap_err();
        asks_to_move(&error.to_string(), ".env");
        let aside = sb.path().join("aside");
        fs::rename(col.join(".env"), &aside).unwrap();
        let (way, _) = refused::<()>(Err(error));
        run_named(&sb, &col, &way);
        hand(&sb, &col).unwrap();
        assert!(col.join("mine.txt").is_file() && !col.join(".env").exists());
        assert_eq!(fs::read_to_string(&aside).unwrap(), now);
    }
}

/// The team still tracks the file and has what I have, but my commit that stops tracking it is
/// replayed and deletes mine.
#[test]
fn a_rebase_first_asks_to_move_a_file_that_i_stopped_tracking() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    teammate(&sb, &[(".env", Some("TOKEN=team\n"))]);
    hand(&sb, &col).unwrap();
    sb.git(&col, &["rm", "-q", "--cached", ".env"]);
    sb.git(&col, &["commit", "-q", "-m", "stop tracking"]);
    ignored(&col, &[(".env", "TOKEN=team\n")]);
    rewrite(&sb, "purged");
    let error = hand(&sb, &col).unwrap_err();
    asks_to_move(&error.to_string(), ".env");
}

/// Their replay runs in a folder of its own.
#[test]
fn team_sync_leaves_a_file_that_my_commits_held_alone() {
    for go in [team, squash] {
        for replaced in [false, true] {
            for now in ["TOKEN=mine\n", "TOKEN=first\n"] {
                let sb = Sandbox::new();
                let col = shared(&sb);
                held_for_a_while(&sb, &col, now);
                if replaced {
                    rewrite(&sb, "last");
                }
                teammate(&sb, &[("later.txt", Some("l\n"))]);
                go(&sb, &col).unwrap();
                assert!(col.join("later.txt").is_file() && col.join("mine.txt").is_file());
                let env = fs::read_to_string(col.join(".env")).unwrap();
                assert_eq!(env, now, "{replaced}");
            }
        }
    }
}

/// Pushes go to the same server under another address, so only a fetch tells what the team has.
#[test]
fn a_purge_behind_another_address_is_seen_after_a_fetch() {
    for publishes in [false, true] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        alias(&sb, &col);
        write(&col, "own.yml", "token: own-secret\n");
        sb.commit_all(&col, "own secret");
        send(&sb, &col).unwrap();
        if publishes {
            sb.git(&col, &["switch", "-q", "-c", "topic", "main~1"]);
            publish(&sb, &col).unwrap();
            sb.git(&col, &["switch", "-q", "main"]);
        } else {
            fetch(&col, "origin", &CancelFlag::new(), &sb.options()).unwrap();
        }
        sb.git(&bare(&sb), &["update-ref", "refs/heads/main", "main~1"]);
        // A second fetch must not move the note past the purge.
        fetch(&col, "origin", &CancelFlag::new(), &sb.options()).unwrap();
        local_commit(&sb, &col, "later.txt");
        refused(send(&sb, &col));
        assert!(!on_server(&sb).contains("own-secret"), "{publishes}");
    }
}

fn forget_logs(sb: &Sandbox, col: &Path) {
    sb.git(col, &["reflog", "expire", "--expire=all", "--all"]);
}

fn old_tips(sb: &Sandbox, col: &Path) -> Vec<String> {
    let args = ["for-each-ref", "--format=%(objectname)"];
    let text = sb.git(col, &[&args[..], &["refs/apinata/dropped/"]].concat());
    text.lines().map(str::to_owned).collect()
}

/// A clone whose `main` is at the first secret and its branch `topic` at the second one. The team
/// takes both out, `main` follows, and git has forgotten what the server had. I am on `topic` with a
/// commit of my own.
fn a_branch_from_before(sb: &Sandbox) -> (PathBuf, String) {
    let col = shared(sb);
    hand(sb, &col).unwrap();
    let old = teammate(sb, &[("k2.yml", Some("token: second-secret\n"))]);
    sb.git(&col, &["fetch", "-q"]);
    sb.git(&col, &["branch", "--no-track", "topic", "origin/main"]);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["reset", "-q", "--hard", "HEAD~3"]);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    let (way, _) = refused(hand(sb, &col));
    run_named(sb, &col, &way);
    hand(sb, &col).unwrap();
    forget_logs(sb, &col);
    sb.git(&col, &["switch", "-q", "topic"]);
    local_commit(sb, &col, "mine.txt");
    (col, old)
}

fn only_mine_is_on_the_server(sb: &Sandbox) {
    let all = on_server(sb);
    assert!(all.contains("mine.txt"));
    assert!(!all.contains(SECRET) && !all.contains("second-secret"));
}

#[test]
fn a_second_branch_after_the_log_is_gone_is_not_laundered() {
    let sb = Sandbox::new();
    let (col, old) = a_branch_from_before(&sb);
    let (way, bases) = refused(publish(&sb, &col));
    assert_eq!(bases, [old.as_str()]);
    assert!(matches!(way, WayOut::Rebase { .. }), "{way:?}");
    run_named(&sb, &col, &way);
    publish(&sb, &col).unwrap();
    only_mine_is_on_the_server(&sb);
}

#[test]
fn a_team_pull_after_the_log_is_gone_replays_only_mine() {
    for go in [team, squash] {
        let sb = Sandbox::new();
        let (col, _) = a_branch_from_before(&sb);
        sb.git(&col, &["branch", "-q", "--set-upstream-to", "origin/main"]);
        go(&sb, &col).unwrap();
        assert!(col.join("mine.txt").is_file() && !col.join("k2.yml").exists());
        let got = push(&col, Some("origin"), &CancelFlag::new(), &sb.options());
        got.unwrap();
        only_mine_is_on_the_server(&sb);
    }
}

/// `main` stays below what the team removes, so nothing is refused while git still knows. A note
/// that cannot be written neither stops the pull nor hides the commits.
#[test]
fn a_branch_i_was_not_on_is_remembered() {
    for writes in [true, false] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        let old = teammate(&sb, &[("k2.yml", Some("token: second-secret\n"))]);
        sb.git(&col, &["fetch", "-q"]);
        sb.git(&col, &["branch", "--no-track", "topic", "origin/main"]);
        let seed = sb.path().join("seed");
        sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
        sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
        if !writes {
            let hook = "#!/bin/sh\n\
                        [ \"$1\" = prepared ] && grep -q refs/apinata/dropped/ && exit 1\nexit 0\n";
            sb.fake_tool("dest/col/.git/hooks", "reference-transaction", hook);
        }
        hand(&sb, &col).unwrap();
        if writes {
            assert_eq!(old_tips(&sb, &col), [old.as_str()]);
            forget_logs(&sb, &col);
        } else {
            assert!(old_tips(&sb, &col).is_empty());
        }
        sb.git(&col, &["switch", "-q", "topic"]);
        assert_eq!(refused(publish(&sb, &col)).1, [old.as_str()], "{writes}");
        assert!(!on_server(&sb).contains("second-secret"));
    }
}

/// Set the time of each entry in git's log of `origin/main`: `last` days ago for the newest one,
/// `rest` days ago for the others.
fn aged_log(col: &Path, rest: u64, last: u64) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let ago = |days: u64| now.as_secs() - days * 24 * 60 * 60;
    let log = col.join(".git/logs/refs/remotes/origin/main");
    let text = fs::read_to_string(&log).unwrap();
    let count = text.lines().count();
    assert!(count > 1, "{text}");
    let mut aged = String::new();
    for (n, line) in text.lines().enumerate() {
        let (who, rest_of) = line.split_once("> ").unwrap();
        let (_, zone) = rest_of.split_once(' ').unwrap();
        let time = ago(if n + 1 == count { last } else { rest });
        aged.push_str(&format!("{who}> {time} {zone}\n"));
    }
    fs::write(&log, aged).unwrap();
}

/// Git may tidy up during the very fetch that shows the purge, and forgets removed tips after 30
/// days. An older entry of the log then hides the gap.
#[test]
fn a_clean_up_during_the_fetch_forgets_nothing() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    teammate(&sb, &[("k2.yml", Some("token: second-secret\n"))]);
    sb.git(&col, &["fetch", "-q"]);
    sb.git(
        &col,
        &["switch", "-q", "-c", "topic", "--no-track", "origin/main"],
    );
    aged_log(&col, 40, 31);
    let loose = sb.path().join("loose");
    let names: Vec<String> = (0..3000).map(|n| n.to_string()).collect();
    for name in &names {
        write(&loose, name, name);
    }
    let git_dir = format!("--git-dir={}", col.join(".git").display());
    let mut args = vec![git_dir.as_str(), "hash-object", "-w"];
    args.extend(names.iter().map(String::as_str));
    sb.git(&loose, &args);
    for (name, value) in [
        ("gc.auto", "1"),
        ("gc.autoDetach", "false"),
        ("maintenance.autoDetach", "false"),
        ("maintenance.strategy", "gc"),
    ] {
        sb.git(&col, &["config", name, value]);
    }
    let seed = sb.path().join("seed");
    sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    let before = packs(&col);
    let got = publish(&sb, &col);
    assert!(packs(&col) > before, "git did not tidy up: {got:?}");
    refused(got);
    assert!(!on_server(&sb).contains("second-secret"));
}

#[test]
fn ordinary_work_keeps_no_old_tip() {
    let sb = Sandbox::new();
    let first = unborn(&sb);
    local_commit(&sb, &first, "first.txt");
    publish(&sb, &first).unwrap();
    local_commit(&sb, &first, "second.txt");
    send(&sb, &first).unwrap();
    hand(&sb, &first).unwrap();
    assert!(old_tips(&sb, &first).is_empty());

    let col = shared(&sb);
    let seed = sb.path().join("seed");
    // A revert, and a branch that is merged and deleted.
    sb.git(&seed, &["revert", "--no-edit", "HEAD~1"]);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    hand(&sb, &col).unwrap();
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &col, "topic.txt");
    publish(&sb, &col).unwrap();
    sb.git(&col, &["switch", "-q", "main"]);
    sb.git(&col, &["merge", "-q", "--no-ff", "-m", "topic", "topic"]);
    send(&sb, &col).unwrap();
    sb.git(&col, &["push", "-q", "origin", ":topic"]);
    hand(&sb, &col).unwrap();
    // My own amend, which no other branch has under it.
    sb.git(&col, &["switch", "-q", "-c", "amended"]);
    local_commit(&sb, &col, "a.txt");
    publish(&sb, &col).unwrap();
    sb.git(&col, &["commit", "-q", "--amend", "-m", "again"]);
    sb.git(&col, &["push", "-q", "--force", "origin", "amended"]);
    local_commit(&sb, &col, "b.txt");
    send(&sb, &col).unwrap();
    // A second remote, and pushes that go to a mirror.
    let args = ["clone", "-q", "--bare", "origin.git", "fork.git"];
    sb.git(sb.path(), &args);
    let fork = sb.path().join("fork.git");
    sb.git(&col, &["remote", "add", "fork", fork.to_str().unwrap()]);
    sb.git(&col, &["switch", "-q", "main"]);
    push(&col, Some("fork"), &CancelFlag::new(), &sb.options()).unwrap();
    sb.git(&col, &["branch", "-q", "--set-upstream-to", "origin/main"]);
    mirror(&sb, &col);
    local_commit(&sb, &col, "c.txt");
    send(&sb, &col).unwrap();
    sb.git(&col, &["fetch", "-q"]);
    hand(&sb, &col).unwrap();
    assert!(old_tips(&sb, &col).is_empty(), "{:?}", old_tips(&sb, &col));
}

/// Rename what Apinata keeps as if it had been kept `days` ago.
fn kept_days_ago(sb: &Sandbox, col: &Path, days: u64) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let made = now.as_secs() - days * 24 * 60 * 60;
    let args = ["for-each-ref", "--format=%(objectname) %(refname)"];
    let places = ["refs/apinata/rewritten/", "refs/apinata/dropped/"];
    for line in sb.git(col, &[&args[..], &places].concat()).lines() {
        let (id, name) = line.split_once(' ').unwrap();
        let mut parts: Vec<&str> = name.split('/').collect();
        let (_, rest) = parts[4].split_once('-').unwrap();
        let named = format!("{made}-{rest}");
        parts[4] = &named;
        sb.git(col, &["update-ref", "-d", name]);
        sb.git(col, &["update-ref", &parts.join("/"), id]);
    }
}

/// The team keeps the old state in `backup`. My `main` followed, and `topic`, which goes to the same
/// branch, is still at the old commits.
#[test]
fn a_backup_branch_does_not_end_the_protection_of_main() {
    for days in [1, 91] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        hand(&sb, &col).unwrap();
        let old = rev(&sb, &col, "HEAD");
        let seed = sb.path().join("seed");
        sb.git(&seed, &["push", "-q", "origin", "main:backup"]);
        sb.git(&col, &["branch", "topic", "--track", "origin/main"]);
        rewrite(&sb, "last");
        let (way, _) = refused(hand(&sb, &col));
        run_named(&sb, &col, &way);
        hand(&sb, &col).unwrap();
        assert_eq!(old_tips(&sb, &col), [old.as_str()]);
        kept_days_ago(&sb, &col, days);
        forget_logs(&sb, &col);
        hand(&sb, &col).unwrap();
        sb.git(&col, &["switch", "-q", "topic"]);
        local_commit(&sb, &col, "mine.txt");
        assert_eq!(refused(send(&sb, &col)).1, [old.as_str()], "{days}");
        let main = sb.git(&bare(&sb), &["log", "-p", "main"]);
        assert!(!main.contains(SECRET), "{days}");
    }
}

/// The command would delete the folder or write into it, and moved elsewhere it would lose its git
/// folder.
#[test]
fn a_named_command_asks_to_push_what_a_submodule_has() {
    for (file, emptied) in [("sub", false), ("sub/new.yml", true)] {
        let sb = Sandbox::new();
        let col = with_submodule(&sb);
        let seed = sb.path().join("seed");
        edit(&sb, &seed, &[("s.yml", Some("token: sk-live-7f3a\n"))]);
        sb.git(&seed, &["push", "-q", "origin", "main"]);
        hand(&sb, &col).unwrap();
        local_commit(&sb, &col, "mine.txt");
        write(&col, "sub/s.yml", "mine\n");
        sb.commit_all(&col.join("sub"), "mine");
        sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
        sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
        remove_submodule(&sb, &[(file, Some("theirs\n"))]);

        let error = hand(&sb, &col).unwrap_err();
        let in_it: &[String] = if emptied { &["sub".to_owned()] } else { &[] };
        assert_eq!(in_its_way(&error), (in_it, in_it));
        let text = error.to_string();
        let push = "\nFirst commit and push what you changed in the submodule sub or in a submodule \
                    inside it, copy the files there that git ignores to a folder outside your \
                    collection's git repository, and run git submodule update --init --recursive \
                    --checkout with its name in the top folder of your git repository: the command \
                    would put one or more files in its place, and there may be commits that your \
                    branch's version lacks.\n";
        // By then nothing of mine is in there that is nowhere else.
        let next = if emptied {
            "Then move everything in sub to"
        } else {
            "To take over"
        };
        assert!(text.contains(&format!("{push}{next}")), "{text}");

        let push = ["push", "-q", "origin", "HEAD:refs/heads/mine"];
        sb.git(&col.join("sub"), &push);
        let allow = "protocol.file.allow=always";
        let update = [
            "submodule",
            "update",
            "--init",
            "--recursive",
            "--checkout",
            "sub",
        ];
        sb.git(&col, &[&["-c", allow], &update[..]].concat());
        if emptied {
            empty(&sb, &col.join("sub"));
        }
        let error = hand(&sb, &col).unwrap_err();
        asks_to_move(&error.to_string(), "");
        let (way, _) = refused::<()>(Err(error));
        run_named(&sb, &col, &way);
        assert_eq!(fs::read_to_string(col.join(file)).unwrap(), "theirs\n");
        let lib = sb.path().join("lib");
        assert_eq!(sb.git(&lib, &["show", "mine:s.yml"]), "mine\n");
    }
}
