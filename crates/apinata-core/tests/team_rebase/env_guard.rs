//! Automatic sync never commits a `.env` that the team does not track, whatever a pull did to the
//! rules that kept it out.

#[cfg(unix)]
use super::half_done::snapshot;
use super::half_done::{Half, half, marked, text};
use super::*;
use crate::git_sync::wrapped;

use apinata_core::{
    Collection, CommitError, CommitOutcome, DotenvGit, GitError, GitOptions, commit_all,
    discard_changes, exclude_dotenv, ignore_dotenv, settle_move,
};

const SECRET: &str = "TOKEN=s3cret-value\n";

/// No commit on any ref and no index holds the secret, and the file still has it.
fn safe(sb: &Sandbox, col: &Path, file: &str) {
    let log = sb.git(col, &["log", "--all", "HEAD", "-p", "-m", "--format="]);
    assert!(!log.contains("s3cret-value"), "{log}");
    // Against the empty tree this is the whole index.
    let empty = sb.git(col, &["hash-object", "-t", "tree", "--stdin", "-w"]);
    let index = sb.git(col, &["diff", "--cached", empty.trim()]);
    assert!(!index.contains("s3cret-value"), "{index}");
    assert_eq!(text(col, file), SECRET);
}

/// How often git's own ignore file has the rule.
fn rules(col: &Path) -> usize {
    let exclude = fs::read_to_string(col.join(".git/info/exclude")).unwrap_or_default();
    exclude.lines().filter(|line| *line == ".env").count()
}

fn refusal(got: Result<Option<CommitOutcome>, CommitError>) -> String {
    match got {
        Err(CommitError::Git(GitError::Unfinished(text))) => text,
        other => panic!("expected Unfinished, got {other:?}"),
    }
}

/// A pull that adds the `.env` rule, cut off before git wrote anything.
fn rule_on_its_way(sb: &Sandbox) -> Half {
    half(
        sb,
        |c| {
            write(c, ".gitignore", "target/\n");
            let name = "opencollection: 1.0.0\ninfo:\n  name: t\n";
            write(c, "opencollection.yml", name);
        },
        |c| write(c, ".gitignore", "target/\n.env\n"),
    )
}

#[test]
fn a_rule_that_an_undo_takes_back_still_holds() {
    let sb = Sandbox::new();
    let h = rule_on_its_way(&sb);
    write(&h.col, ".gitignore", "target/\n.env\n");
    ignore_dotenv(&h.col, &sb.options()).unwrap();
    write(&h.col, ".env", SECRET);
    commit_all(&h.col, "m", &sb.options()).unwrap();
    safe(&sb, &h.col, ".env");
    assert_eq!(text(&h.col, ".gitignore"), "target/\n");
    assert_eq!(rev(&sb, &h.col, "HEAD"), h.local);
    assert!(!marked(&sb, &h.col));
    assert_eq!(rules(&h.col), 1);
}

#[test]
fn a_rule_of_mine_that_looks_like_the_pulls_still_holds() {
    let sb = Sandbox::new();
    let h = rule_on_its_way(&sb);
    write(&h.col, ".git/index.lock", "");
    let col = Collection::open(&h.col).unwrap();
    assert!(col.ensure_dotenv_ignored_with(&sb.options()).unwrap());
    write(&h.col, ".env", SECRET);
    fs::remove_file(h.col.join(".git/index.lock")).unwrap();
    commit_all(&h.col, "m", &sb.options()).unwrap();
    safe(&sb, &h.col, ".env");
}

#[test]
fn a_pull_that_takes_the_rule_away_commits_no_env() {
    for theirs in [None, Some("dist/\n")] {
        for (rule, file) in [(".gitignore", ".env"), ("api/.gitignore", "api/v1/.env")] {
            let sb = Sandbox::new();
            let col = base_with(&sb, &[(rule, Some(".env\n")), ("api/v1/x", Some("x\n"))]);
            write(&col, file, SECRET);
            let tip = teammate(&sb, &[(rule, theirs)]);
            pull(&sb, &col, &sb.path().join("copies")).unwrap();
            commit_all(&col, "m", &sb.options()).unwrap();
            safe(&sb, &col, file);
            assert_eq!(rev(&sb, &col, "HEAD"), tip);
            // The rule is written once, and only the next save is committed.
            write(&col, "own.txt", "mine\n");
            commit_all(&col, "m", &sb.options()).unwrap().unwrap();
            let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
            assert_eq!(names, "own.txt\n");
            assert_eq!(rules(&col), 1);
            safe(&sb, &col, file);
        }
    }
}

#[test]
fn a_conflict_that_takes_the_rule_away_commits_no_env() {
    let sb = Sandbox::new();
    let base = [("b.txt", Some("base\n")), (".gitignore", Some(".env\n"))];
    let col = base_with(&sb, &base);
    write(&col, ".env", SECRET);
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    teammate(&sb, &[("b.txt", Some("theirs\n")), (".gitignore", None)]);
    let got = pull(&sb, &col, &sb.path().join("copies")).unwrap();
    assert!(matches!(got, RebasePulled::Conflicted { .. }), "{got:?}");
    commit_all(&col, "m", &sb.options()).unwrap();
    safe(&sb, &col, ".env");
}

#[test]
fn a_rule_that_brings_env_back_stops_the_commit() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/.gitignore", Some("!.env\n"))]);
    write(&col, "api/.env", SECRET);
    write(&col, "own.txt", "mine\n");
    let head = rev(&sb, &col, "HEAD");
    for _ in 0..2 {
        assert_eq!(
            refusal(commit_all(&col, "m", &sb.options())),
            "Nothing was committed: git would still take in api/.env, which may hold secrets, \
             because a rule that starts with ! brings it back. Remove that rule from the \
             .gitignore, or commit the file by hand, then try again."
        );
        assert_eq!(rev(&sb, &col, "HEAD"), head);
        assert_eq!(rules(&col), 1);
        safe(&sb, &col, "api/.env");
    }
}

#[test]
fn the_rule_joins_what_the_ignore_file_holds() {
    for (before, after) in [
        (None, ".env\n"),
        (Some("a/\nb/"), "a/\nb/\n.env\n"),
        (Some("a/\r\nb/"), "a/\r\nb/\r\n.env\r\n"),
        (Some(".env\n!.env\n"), ".env\n!.env\n.env\n"),
    ] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        let head = rev(&sb, &col, "HEAD");
        let _ = fs::remove_dir_all(col.join(".git/info"));
        if let Some(before) = before {
            write(&col, ".git/info/exclude", before);
        }
        write(&col, ".env", SECRET);
        commit_all(&col, "m", &sb.options()).unwrap();
        safe(&sb, &col, ".env");
        assert_eq!(rev(&sb, &col, "HEAD"), head);
        assert_eq!(text(&col, ".git/info/exclude"), after);
    }
}

#[cfg(unix)]
#[test]
fn an_ignore_file_that_is_a_link_is_never_written() {
    let sb = Sandbox::new();
    let h = rule_on_its_way(&sb);
    let exclude = h.col.join(".git/info/exclude");
    let outside = sb.path().join("outside");
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    let _ = fs::remove_file(&exclude);
    fs::write(&outside, "mine\n").unwrap();
    std::os::unix::fs::symlink(&outside, &exclude).unwrap();
    write(&h.col, ".gitignore", "target/\n.env\n");
    write(&h.col, ".env", SECRET);

    let undo = refusal(commit_all(&h.col, "m", &sb.options()));
    let start = "A pull or a branch switch was interrupted, and .env may hold secrets, git does not ignore it";
    assert!(undo.starts_with(start), "{undo}");
    let end = " Nothing is lost. Move that file out of the collection, then try again.";
    assert!(undo.ends_with(end), "{undo}");
    // A line of mine is no way out here: it is what the pull was writing, and it is undone.
    write(&h.col, ".gitignore", "target/\n.env\n");
    assert_eq!(refusal(commit_all(&h.col, "m", &sb.options())), undo);
    assert_eq!(text(&h.col, ".gitignore"), "target/\n");
    assert!(marked(&sb, &h.col));
    moving_env_away_ends_the_undo(&sb, &h);
    let plain = refusal(commit_all(&h.col, "m", &sb.options()));
    let start = "Nothing was committed: .env may hold secrets, git does not ignore it";
    assert!(plain.starts_with(start), "{plain}");
    assert_eq!(rev(&sb, &h.col, "HEAD"), h.local);
    assert_eq!(fs::read_to_string(&outside).unwrap(), "mine\n");
    safe(&sb, &h.col, ".env");
    // The way out that the text names.
    write(&h.col, ".gitignore", "target/\n.env\n");
    commit_all(&h.col, "m", &sb.options()).unwrap().unwrap();
    safe(&sb, &h.col, ".env");
}

#[test]
fn a_linked_worktree_uses_the_repositorys_ignore_file() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let side = sb.path().join("side");
    let args = [
        "worktree",
        "add",
        "-q",
        "-b",
        "side",
        side.to_str().unwrap(),
    ];
    sb.git(&col, &args);
    write(&side, "api/.env", SECRET);
    commit_all(&side, "m", &sb.options()).unwrap();
    safe(&sb, &side, "api/.env");
    assert_eq!(rules(&col), 1);
}

#[test]
fn an_env_of_a_repository_inside_mine_is_not_looked_at() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    sb.git(&col, &["init", "-q", "-b", "main", "inner"]);
    write(&col, "inner/a", "a\n");
    sb.commit_all(&col.join("inner"), "a");
    write(&col, "inner/.env", SECRET);
    commit_all(&col, "m", &sb.options()).unwrap();
    assert_eq!(rules(&col), 0);
    safe(&sb, &col, "inner/.env");
}

#[cfg(unix)]
#[test]
fn an_env_saved_while_git_adds_is_taken_out_again() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let head = rev(&sb, &col, "HEAD");
    write(&col, "own.txt", "mine\n");
    let env = col.join(".env");
    let save = format!("echo TOKEN=s3cret-value > '{}'", env.display());
    let (opts, _) = wrapped(&sb, "late", "add", &save, "");
    assert_eq!(
        refusal(commit_all(&col, "m", &opts)),
        "Nothing was committed: .env, which may hold secrets, was about to be committed for the \
         first time, so it was unstaged; the file itself is still there. If your team should have \
         it, commit it by hand with git add -f, then try again."
    );
    assert_eq!(rev(&sb, &col, "HEAD"), head);
    safe(&sb, &col, ".env");
    commit_all(&col, "m", &sb.options()).unwrap().unwrap();
    let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(names, "own.txt\n");
    safe(&sb, &col, ".env");
}

#[test]
fn a_tracked_env_still_commits_its_changes() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(".env", Some("HOST=a\n"))]);
    write(&col, ".env", "HOST=b\n");
    commit_all(&col, "m", &sb.options()).unwrap().unwrap();
    assert_eq!(sb.git(&col, &["show", "HEAD:.env"]), "HOST=b\n");
    assert_eq!(rules(&col), 0);
}

#[test]
fn a_reader_who_discards_after_an_undo_keeps_env() {
    let sb = Sandbox::new();
    let h = rule_on_its_way(&sb);
    write(&h.col, ".gitignore", "target/\n.env\n");
    write(&h.col, ".env", SECRET);
    settle_move(&h.col, &sb.options()).unwrap();
    assert!(clean(&sb, &h.col), "an ignored file pauses no reader");
    discard_changes(&h.col, &sb.options()).unwrap();
    safe(&sb, &h.col, ".env");
}

const TEAMS: &str = "HOST=team\n";

/// `main` with an edit of its own, and a branch `theirs` whose last commit adds `.env` and, with
/// `conflict`, edits the same file as mine.
fn theirs_adds_env(sb: &Sandbox, conflict: bool) -> PathBuf {
    let col = base_with(sb, &[("b.txt", Some("base\n"))]);
    sb.git(&col, &["branch", "other"]);
    sb.git(&col, &["switch", "-q", "-c", "theirs"]);
    let b = if conflict { "theirs\n" } else { "base\n" };
    edit(sb, &col, &[(".env", Some(TEAMS)), ("b.txt", Some(b))]);
    sb.git(&col, &["switch", "-q", "other"]);
    edit(sb, &col, &[("o.txt", Some("o\n"))]);
    sb.git(&col, &["switch", "-q", "main"]);
    edit(sb, &col, &[("b.txt", Some("mine\n"))]);
    col
}

/// The next automatic commit holds the team's `.env`, and a new one of mine stays out of it.
fn commits_only_theirs(sb: &Sandbox, col: &Path) {
    write(col, "own/.env", SECRET);
    commit_all(col, "m", &sb.options()).unwrap().unwrap();
    let names = sb.git(col, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(names.lines().any(|name| name == ".env"), "{names}");
    assert!(!names.contains("own/.env"), "{names}");
    assert_eq!(sb.git(col, &["show", "HEAD:.env"]), TEAMS);
    safe(sb, col, "own/.env");
}

#[test]
fn a_merge_keeps_the_env_of_the_team() {
    let clean: &[&[&str]] = &[&["theirs"], &["other", "theirs"]];
    for heads in clean {
        let sb = Sandbox::new();
        let col = theirs_adds_env(&sb, false);
        sb.git(&col, &[&["merge", "-q", "--no-commit"], *heads].concat());
        commits_only_theirs(&sb, &col);
        let parents = sb.git(&col, &["log", "-1", "--format=%P"]);
        assert_eq!(parents.split_whitespace().count(), heads.len() + 1);
        assert!(clean_against(&sb, &col, "theirs"), "{heads:?}");
    }
    let sb = Sandbox::new();
    let col = theirs_adds_env(&sb, true);
    sb.git_fails(&col, &["merge", "-q", "theirs"]);
    write(&col, "b.txt", "both\n");
    sb.git(&col, &["add", "b.txt"]);
    commits_only_theirs(&sb, &col);
    assert_eq!(rev(&sb, &col, "HEAD^2"), rev(&sb, &col, "theirs"));
}

/// Whether HEAD deletes nothing that `other` has.
fn clean_against(sb: &Sandbox, col: &Path, other: &str) -> bool {
    let args = ["diff", "--name-only", "--diff-filter=D", other, "HEAD"];
    sb.git(col, &args).is_empty()
}

#[test]
fn a_cherry_pick_and_a_revert_keep_the_env_of_the_team() {
    let sb = Sandbox::new();
    let col = theirs_adds_env(&sb, true);
    sb.git_fails(&col, &["cherry-pick", "theirs"]);
    write(&col, "b.txt", "both\n");
    sb.git(&col, &["add", "b.txt"]);
    commits_only_theirs(&sb, &col);

    let sb = Sandbox::new();
    let start = [(".env", Some(TEAMS)), ("b.txt", Some("base\n"))];
    let col = base_with(&sb, &start);
    edit(&sb, &col, &[(".env", None), ("b.txt", Some("one\n"))]);
    edit(&sb, &col, &[("b.txt", Some("two\n"))]);
    sb.git_fails(&col, &["revert", "--no-edit", "HEAD~1"]);
    write(&col, "b.txt", "both\n");
    sb.git(&col, &["add", "b.txt"]);
    commits_only_theirs(&sb, &col);
}

#[test]
fn my_env_staged_in_a_merge_is_taken_out_and_theirs_stays() {
    let sb = Sandbox::new();
    let col = theirs_adds_env(&sb, false);
    sb.git(&col, &["merge", "-q", "--no-commit", "theirs"]);
    write(&col, "own/.env", SECRET);
    sb.git(&col, &["add", "-f", "own/.env"]);
    let told = refusal(commit_all(&col, "m", &sb.options()));
    let start = "Nothing was committed: own/.env, which may hold secrets, was about to be";
    assert!(told.starts_with(start), "{told}");
    assert_eq!(sb.git(&col, &["ls-files", "--", ".env", "own"]), ".env\n");
    commits_only_theirs(&sb, &col);
}

#[test]
fn a_merge_that_cannot_be_read_stops_the_commit_and_unstages_nothing() {
    let sb = Sandbox::new();
    let col = theirs_adds_env(&sb, false);
    let head = rev(&sb, &col, "HEAD");
    sb.git(&col, &["merge", "-q", "--no-commit", "theirs"]);
    let merge = col.join(".git/MERGE_HEAD");
    let ids = fs::read_to_string(&merge).unwrap();
    for broken in [Some("no commit\n"), None] {
        fs::remove_file(&merge).unwrap();
        match broken {
            Some(text) => fs::write(&merge, text).unwrap(),
            None => fs::create_dir(&merge).unwrap(),
        }
        let told = refusal(commit_all(&col, "m", &sb.options()));
        let start = "Nothing was committed: .env, which may hold secrets, is new here, and it is \
                     unclear whether your team shares it: ";
        assert!(told.starts_with(start), "{told}");
        assert_eq!(rev(&sb, &col, "HEAD"), head);
        assert_eq!(sb.git(&col, &["ls-files", "--", ".env"]), ".env\n");
    }
    fs::remove_dir(&merge).unwrap();
    fs::write(&merge, ids).unwrap();
    commits_only_theirs(&sb, &col);
}

// Only Linux keeps such a name on every disk.
#[cfg(target_os = "linux")]
#[test]
fn an_env_below_a_name_that_is_not_utf8_is_unstaged() {
    use std::os::unix::ffi::OsStrExt as _;
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let folder = col.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(".env"), SECRET).unwrap();
    sb.git(&col, &["add", "-f", "-A"]);
    let told = refusal(commit_all(&col, "m", &sb.options()));
    assert!(told.contains("so it was unstaged"), "{told}");
    assert_eq!(sb.git(&col, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(fs::read_to_string(folder.join(".env")).unwrap(), SECRET);
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn an_ignore_file_below_a_linked_folder_is_never_written() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let head = rev(&sb, &col, "HEAD");
    let (info, outside) = (col.join(".git/info"), sb.path().join("outside"));
    let _ = fs::remove_dir_all(&info);
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, &info).unwrap();
    write(&col, ".env", SECRET);
    // With a file in the folder and without one.
    for text in [None, Some("mine\n")] {
        if let Some(text) = text {
            fs::write(outside.join("exclude"), text).unwrap();
        }
        let told = refusal(commit_all(&col, "m", &sb.options()));
        assert!(told.contains("is a link or no folder"), "{told}");
        let now = fs::read_to_string(outside.join("exclude")).ok();
        assert_eq!(now.as_deref(), text);
        assert_eq!(rev(&sb, &col, "HEAD"), head);
        safe(&sb, &col, ".env");
    }
}

/// Follows the undo's advice for a `.env` it can't hide: away with the file, and later back.
fn moving_env_away_ends_the_undo(sb: &Sandbox, h: &Half) {
    let away = sb.path().join("away.env");
    fs::rename(h.col.join(".env"), &away).unwrap();
    assert!(commit_all(&h.col, "m", &sb.options()).unwrap().is_none());
    assert!(!marked(sb, &h.col));
    fs::rename(&away, h.col.join(".env")).unwrap();
}

#[test]
fn an_undo_that_cannot_hide_env_ends_once_the_file_is_away() {
    let sb = Sandbox::new();
    let mine = "a/\n!.env\n";
    let h = half(
        &sb,
        |c| write(c, ".gitignore", "a/\n!.env\n"),
        |c| write(c, ".gitignore", "a/\n!.env\n.env\n"),
    );
    write(&h.col, ".gitignore", "a/\n!.env\n.env\n");
    write(&h.col, ".env", SECRET);
    let told = "A pull or a branch switch was interrupted, and git would still take in .env, which may hold \
                secrets, because a rule that starts with ! brings it back. Nothing is lost. Move \
                that file out of the collection, then try again.";
    assert_eq!(refusal(commit_all(&h.col, "m", &sb.options())), told);
    // An edit of the rules is no way out: what is left of the file looks cut off, and the rule
    // comes back.
    write(&h.col, ".gitignore", "a/\n");
    assert_eq!(refusal(commit_all(&h.col, "m", &sb.options())), told);
    assert_eq!(text(&h.col, ".gitignore"), mine);
    assert!(marked(&sb, &h.col));

    moving_env_away_ends_the_undo(&sb, &h);
    let plain = refusal(commit_all(&h.col, "m", &sb.options()));
    assert!(plain.starts_with("Nothing was committed: "), "{plain}");
    safe(&sb, &h.col, ".env");
    // Without a cut-off pull the rule can go.
    write(&h.col, ".gitignore", "a/\n");
    commit_all(&h.col, "m", &sb.options()).unwrap().unwrap();
    safe(&sb, &h.col, ".env");
}

/// What `commit_all` says about a `.env` that is not the one of the open `operation`.
fn differs(operation: &str) -> String {
    format!(
        "Nothing was committed: .env, which may hold secrets, differs from the one that the open \
         {operation} has. Check what is staged and finish the {operation} by hand, then try again."
    )
}

/// `main` has dropped the team's `.env`, and the branch `old` still tracks it. Both edited
/// `b.txt`, so whatever takes from `old` stops there.
fn old_branch_tracks_env(sb: &Sandbox) -> PathBuf {
    let col = base_with(sb, &[("b.txt", Some("base\n")), (".env", Some(TEAMS))]);
    sb.git(&col, &["switch", "-q", "-c", "old"]);
    edit(sb, &col, &[("b.txt", Some("old\n"))]);
    sb.git(&col, &["switch", "-q", "main"]);
    edit(sb, &col, &[("b.txt", Some("mine\n")), (".env", None)]);
    col
}

/// Two calls refuse and leave the index alone, and no commit has the secret.
fn refused_twice(sb: &Sandbox, col: &Path, opts: &GitOptions, operation: &str) {
    let head = rev(sb, col, "HEAD");
    for _ in 0..2 {
        assert_eq!(refusal(commit_all(col, "m", opts)), differs(operation));
        assert_eq!(rev(sb, col, "HEAD"), head);
        assert_eq!(sb.git(col, &["show", ":.env"]), SECRET);
        assert_eq!(text(col, ".env"), SECRET);
        assert_eq!(rules(col), 0);
    }
}

#[test]
fn my_env_does_not_pass_for_one_an_old_branch_tracks() {
    for (command, operation) in [("merge", "merge"), ("cherry-pick", "cherry-pick")] {
        let sb = Sandbox::new();
        let col = old_branch_tracks_env(&sb);
        sb.git_fails(&col, &[command, "old"]);
        write(&col, "b.txt", "both\n");
        sb.git(&col, &["add", "b.txt"]);
        write(&col, ".env", SECRET);
        sb.git(&col, &["add", "-f", ".env"]);
        refused_twice(&sb, &col, &sb.options(), operation);
        // By hand: mine out of the index, the rest committed. Sync then goes on.
        sb.git(&col, &["rm", "-q", "--cached", ".env"]);
        sb.git(&col, &["commit", "-q", "-m", "by hand"]);
        write(&col, "own.txt", "mine\n");
        commit_all(&col, "m", &sb.options()).unwrap().unwrap();
        let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(names, "own.txt\n");
        assert_eq!(rules(&col), 1);
        safe(&sb, &col, ".env");
    }
}

#[cfg(unix)]
#[test]
fn my_env_saved_while_git_adds_does_not_pass_either() {
    for (command, operation) in [("merge", "merge"), ("cherry-pick", "cherry-pick")] {
        let sb = Sandbox::new();
        let col = old_branch_tracks_env(&sb);
        sb.git_fails(&col, &[command, "old"]);
        write(&col, "b.txt", "both\n");
        sb.git(&col, &["add", "b.txt"]);
        let env = col.join(".env");
        let save = format!("echo TOKEN=s3cret-value > '{}'", env.display());
        let (opts, _) = wrapped(&sb, "late", "add", &save, "");
        refused_twice(&sb, &col, &opts, operation);
    }
}

#[test]
fn an_edit_of_the_env_a_merge_brings_is_neither_committed_nor_dropped() {
    let sb = Sandbox::new();
    let col = theirs_adds_env(&sb, false);
    sb.git(&col, &["merge", "-q", "--no-commit", "theirs"]);
    write(&col, ".env", SECRET);
    refused_twice(&sb, &col, &sb.options(), "merge");
    // With their text back the merge goes through by itself.
    write(&col, ".env", TEAMS);
    commits_only_theirs(&sb, &col);
}

#[test]
fn a_merge_with_an_edited_env_can_be_finished_by_hand() {
    let sb = Sandbox::new();
    let col = theirs_adds_env(&sb, false);
    sb.git(&col, &["merge", "-q", "--no-commit", "theirs"]);
    write(&col, ".env", "HOST=both\n");
    assert_eq!(
        refusal(commit_all(&col, "m", &sb.options())),
        differs("merge")
    );
    sb.git(&col, &["commit", "-q", "-m", "by hand"]);
    write(&col, "own.txt", "mine\n");
    commit_all(&col, "m", &sb.options()).unwrap().unwrap();
    assert_eq!(sb.git(&col, &["show", "HEAD:.env"]), "HOST=both\n");
    assert_eq!(rev(&sb, &col, "HEAD^^2"), rev(&sb, &col, "theirs"));
    assert_eq!(rules(&col), 0);
}

fn stopped(got: Result<(), GitError>) -> String {
    match got {
        Err(GitError::Unfinished(text)) => text,
        other => panic!("expected Unfinished, got {other:?}"),
    }
}

#[test]
fn discard_keeps_env_when_gitignore_was_edited() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(".gitignore", Some("target/\n"))]);
    let got = ignore_dotenv(&col, &sb.options()).unwrap();
    assert_eq!(got, DotenvGit::Added);
    write(&col, ".env", SECRET);
    write(&col, "a.txt", "mine\n");
    write(&col, "new.txt", "n\n");
    discard_changes(&col, &sb.options()).unwrap();
    safe(&sb, &col, ".env");
    assert_eq!(text(&col, ".gitignore"), "target/\n");
    assert_eq!(text(&col, "a.txt"), "a\n");
    assert!(!col.join("new.txt").exists());
    assert_eq!(rules(&col), 1);
    assert!(clean(&sb, &col), "nothing pauses the reader again");
}

#[test]
fn a_second_discard_keeps_env_when_the_app_made_gitignore() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let got = ignore_dotenv(&col, &sb.options()).unwrap();
    assert_eq!(got, DotenvGit::Added);
    write(&col, ".env", SECRET);
    for _ in 0..2 {
        discard_changes(&col, &sb.options()).unwrap();
        safe(&sb, &col, ".env");
        assert!(!col.join(".gitignore").exists());
    }
    assert!(clean(&sb, &col));
    assert_eq!(rules(&col), 1);
}

#[test]
fn discard_keeps_every_env_below_the_root() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let files = [".env", "api/.env", "api/v1/.env"];
    for file in files {
        write(&col, file, SECRET);
    }
    write(&col, "api/v1/new.txt", "n\n");
    discard_changes(&col, &sb.options()).unwrap();
    for file in files {
        safe(&sb, &col, file);
    }
    assert!(!col.join("api/v1/new.txt").exists());
    assert!(clean(&sb, &col));
}

#[test]
fn discard_puts_an_env_the_team_shares_back() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(".env", Some(TEAMS))]);
    write(&col, ".env", "HOST=mine\n");
    discard_changes(&col, &sb.options()).unwrap();
    assert_eq!(text(&col, ".env"), TEAMS);
}

#[test]
fn discard_in_a_linked_worktree_keeps_its_env() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let side = sb.path().join("side");
    let args = [
        "worktree",
        "add",
        "-q",
        "-b",
        "side",
        side.to_str().unwrap(),
    ];
    sb.git(&col, &args);
    write(&side, ".env", SECRET);
    write(&side, "new.txt", "n\n");
    discard_changes(&side, &sb.options()).unwrap();
    safe(&sb, &side, ".env");
    assert!(!side.join("new.txt").exists());
    assert_eq!(rules(&col), 1);
}

#[test]
fn discard_leaves_a_repository_inside_mine_alone() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    sb.git(&col, &["init", "-q", "-b", "main", "inner"]);
    write(&col, "inner/.env", SECRET);
    discard_changes(&col, &sb.options()).unwrap();
    assert_eq!(text(&col, "inner/.env"), SECRET);
}

#[test]
fn discard_stops_before_the_clean_when_a_rule_brings_env_back() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/.gitignore", Some("!.env\n"))]);
    write(&col, "api/.env", SECRET);
    write(&col, "a.txt", "mine\n");
    write(&col, "new.txt", "n\n");
    assert_eq!(
        stopped(discard_changes(&col, &sb.options())),
        "Your edits were undone, but new files were left, because git does not ignore api/.env, \
         which may hold secrets. Move that file out of the collection, choose Retry, then Discard \
         again."
    );
    safe(&sb, &col, "api/.env");
    assert_eq!(text(&col, "a.txt"), "a\n");
    assert_eq!(text(&col, "new.txt"), "n\n");
    // The way out that the text names.
    fs::rename(col.join("api/.env"), sb.path().join("away.env")).unwrap();
    discard_changes(&col, &sb.options()).unwrap();
    assert!(!col.join("new.txt").exists());
    assert!(clean(&sb, &col));
}

#[cfg(unix)]
#[test]
fn discard_keeps_an_env_that_is_a_link() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let outside = sb.path().join("outside.env");
    fs::write(&outside, SECRET).unwrap();
    std::os::unix::fs::symlink(&outside, col.join(".env")).unwrap();
    discard_changes(&col, &sb.options()).unwrap();
    assert_eq!(fs::read_link(col.join(".env")).unwrap(), outside);
    assert_eq!(fs::read_to_string(&outside).unwrap(), SECRET);
}

#[cfg(unix)]
#[test]
fn discard_changes_nothing_when_the_rule_cannot_be_written() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(".gitignore", Some("target/\n"))]);
    let exclude = col.join(".git/info/exclude");
    let outside = sb.path().join("outside");
    fs::write(&outside, "mine\n").unwrap();
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    let _ = fs::remove_file(&exclude);
    std::os::unix::fs::symlink(&outside, &exclude).unwrap();
    let mine = [
        (".gitignore", "target/\n.env\n"),
        (".env", SECRET),
        ("a.txt", "mine\n"),
        ("new.txt", "n\n"),
    ];
    for (file, now) in mine {
        write(&col, file, now);
    }
    let told = stopped(discard_changes(&col, &sb.options()));
    assert!(told.starts_with("Nothing was discarded: "), "{told}");
    let end = "exclude is a link or no file. Replace the link with a copy of what it leads to, \
               choose Retry, then Discard again.";
    assert!(told.ends_with(end), "{told}");
    for (file, now) in mine {
        assert_eq!(text(&col, file), now, "{file}");
    }
    assert_eq!(fs::read_to_string(&outside).unwrap(), "mine\n");
    // The way out that the text names.
    fs::remove_file(&exclude).unwrap();
    fs::copy(&outside, &exclude).unwrap();
    discard_changes(&col, &sb.options()).unwrap();
    safe(&sb, &col, ".env");
    assert_eq!(text(&col, ".git/info/exclude"), "mine\n.env\n");
    assert!(clean(&sb, &col));
}

#[cfg(unix)]
#[test]
fn a_linked_ignore_file_that_leads_nowhere_is_to_be_removed() {
    for (at, to) in [
        (".git/info/exclude", "nowhere"),
        (".git/info/exclude", "exclude"),
        (".git/info", "nowhere"),
    ] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        let _ = fs::remove_dir_all(col.join(".git/info"));
        if at != ".git/info" {
            fs::create_dir(col.join(".git/info")).unwrap();
        }
        std::os::unix::fs::symlink(to, col.join(at)).unwrap();
        write(&col, ".env", SECRET);
        write(&col, "a.txt", "mine\n");
        let told = stopped(discard_changes(&col, &sb.options()));
        assert!(told.starts_with("Nothing was discarded: "), "{told}");
        let end = ". Remove the link, choose Retry, then Discard again.";
        assert!(told.ends_with(end), "{told}");
        assert_eq!(text(&col, "a.txt"), "mine\n");
        // The way out that the text names.
        fs::remove_file(col.join(at)).unwrap();
        discard_changes(&col, &sb.options()).unwrap();
        safe(&sb, &col, ".env");
        assert_eq!(rules(&col), 1);
        assert!(clean(&sb, &col));
    }
}

#[cfg(unix)]
#[test]
fn discard_names_the_ignore_file_it_may_not_write() {
    use std::os::unix::fs::PermissionsExt as _;
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let exclude = col.join(".git/info/exclude");
    write(&col, ".git/info/exclude", "x\n");
    fs::set_permissions(&exclude, fs::Permissions::from_mode(0o444)).unwrap();
    // Root may write it anyway.
    if fs::OpenOptions::new().append(true).open(&exclude).is_ok() {
        return;
    }
    write(&col, ".env", SECRET);
    write(&col, "a.txt", "mine\n");
    let told = stopped(discard_changes(&col, &sb.options()));
    let start = format!(
        "Nothing was discarded: {} could not be updated: ",
        exclude.display()
    );
    assert!(told.starts_with(&start), "{told}");
    assert_eq!(text(&col, "a.txt"), "mine\n");
    assert_eq!(text(&col, ".env"), SECRET);
    fs::set_permissions(&exclude, fs::Permissions::from_mode(0o644)).unwrap();
    discard_changes(&col, &sb.options()).unwrap();
    safe(&sb, &col, ".env");
}

#[test]
fn an_ignore_file_that_is_not_utf8_gets_the_rule() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    fs::create_dir_all(col.join(".git/info")).unwrap();
    let exclude = col.join(".git/info/exclude");
    fs::write(&exclude, b"# caf\xe9\r\nx/").unwrap();
    write(&col, ".env", SECRET);
    write(&col, "a.txt", "mine\n");
    for _ in 0..2 {
        discard_changes(&col, &sb.options()).unwrap();
        safe(&sb, &col, ".env");
        let now = fs::read(&exclude).unwrap();
        assert_eq!(now, b"# caf\xe9\r\nx/\r\n.env\r\n");
    }
    assert_eq!(text(&col, "a.txt"), "a\n");
    assert!(clean(&sb, &col));
}

#[cfg(unix)]
#[test]
fn an_env_saved_right_before_the_clean_is_kept() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/.gitignore", Some("!.env\n"))]);
    write(&col, "new.txt", "n\n");
    let env = col.join("api/.env");
    let save = format!("echo TOKEN=s3cret-value > '{}'", env.display());
    let (opts, _) = wrapped(&sb, "late", "clean", &save, "");
    discard_changes(&col, &opts).unwrap();
    safe(&sb, &col, "api/.env");
    assert!(!col.join("new.txt").exists());
}

#[test]
fn discard_keeps_a_staged_new_env() {
    let adds: [&[&str]; 2] = [&["add", "-f"], &["add", "-f", "-N"]];
    for add in adds {
        for file in [".env", "api/v1/.env"] {
            let sb = Sandbox::new();
            let col = base_with(&sb, &[]);
            write(&col, file, SECRET);
            sb.git(&col, &[add, &[file]].concat());
            discard_changes(&col, &sb.options()).unwrap();
            safe(&sb, &col, file);
            assert_eq!(sb.git(&col, &["ls-files", "--", file]), "", "{add:?}");
            assert!(clean(&sb, &col));
        }
    }
}

#[test]
fn discard_keeps_an_env_in_an_open_conflict() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(".env", Some(TEAMS))]);
    sb.git(&col, &["switch", "-q", "-c", "old"]);
    edit(&sb, &col, &[(".env", Some("HOST=old\n"))]);
    sb.git(&col, &["switch", "-q", "main"]);
    edit(&sb, &col, &[(".env", None)]);
    sb.git_fails(&col, &["merge", "-q", "old"]);
    write(&col, ".env", SECRET);
    discard_changes(&col, &sb.options()).unwrap();
    safe(&sb, &col, ".env");
    assert!(!col.join(".git/MERGE_HEAD").exists());
    assert!(clean(&sb, &col));
}

#[cfg(unix)]
#[test]
fn discard_keeps_a_staged_env_that_is_a_link() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let outside = sb.path().join("outside.env");
    fs::write(&outside, SECRET).unwrap();
    std::os::unix::fs::symlink(&outside, col.join(".env")).unwrap();
    sb.git(&col, &["add", "-f", ".env"]);
    discard_changes(&col, &sb.options()).unwrap();
    assert_eq!(fs::read_link(col.join(".env")).unwrap(), outside);
}

#[test]
fn discard_changes_nothing_while_the_index_is_locked() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    write(&col, ".env", SECRET);
    sb.git(&col, &["add", "-f", ".env"]);
    write(&col, "a.txt", "mine\n");
    write(&col, ".git/index.lock", "");
    let told = stopped(discard_changes(&col, &sb.options()));
    assert!(told.starts_with("Nothing was discarded: "), "{told}");
    assert!(told.contains("index.lock"), "{told}");
    assert_eq!(text(&col, "a.txt"), "mine\n");
    assert_eq!(text(&col, ".env"), SECRET);
    fs::remove_file(col.join(".git/index.lock")).unwrap();
    discard_changes(&col, &sb.options()).unwrap();
    safe(&sb, &col, ".env");
    assert_eq!(text(&col, "a.txt"), "a\n");
}

#[test]
fn a_discard_that_was_cut_off_is_finished_by_the_next_one() {
    // How many of the steps that change something ran before the end: rule, index, reset.
    for done in 0..=3 {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[(".gitignore", Some("target/\n"))]);
        write(&col, ".gitignore", "target/\n.env\n");
        write(&col, ".env", SECRET);
        write(&col, "new.txt", "n\n");
        sb.git(&col, &["add", "-f", ".env"]);
        if done >= 1 {
            write(&col, ".git/info/exclude", ".env\n");
        }
        if done >= 2 {
            sb.git(&col, &["rm", "-q", "--cached", ".env"]);
        }
        if done >= 3 {
            sb.git(&col, &["reset", "-q", "--hard", "HEAD"]);
        }
        discard_changes(&col, &sb.options()).unwrap();
        safe(&sb, &col, ".env");
        assert_eq!(text(&col, ".gitignore"), "target/\n", "{done}");
        assert!(!col.join("new.txt").exists(), "{done}");
        assert_eq!(rules(&col), 1);
        assert!(clean(&sb, &col), "{done}");
    }
}

#[test]
fn discard_stops_where_a_folder_with_env_took_a_files_place() {
    for repository in [false, true] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("api", Some("team\n"))]);
        fs::remove_file(col.join("api")).unwrap();
        if repository {
            sb.git(&col, &["init", "-q", "-b", "main", "api"]);
        }
        write(&col, "api/v1/.env", SECRET);
        write(&col, "a.txt", "mine\n");
        assert_eq!(
            stopped(discard_changes(&col, &sb.options())),
            "Nothing was discarded: api is a file in your team's collection, and putting it back \
             would delete api/v1/.env, which may hold secrets. Move that file out of the \
             collection, choose Retry, then Discard again."
        );
        assert_eq!(text(&col, "api/v1/.env"), SECRET);
        assert_eq!(text(&col, "a.txt"), "mine\n");
        fs::rename(col.join("api/v1/.env"), sb.path().join("away.env")).unwrap();
        discard_changes(&col, &sb.options()).unwrap();
        assert_eq!(text(&col, "api"), "team\n");
        assert_eq!(text(&col, "a.txt"), "a\n");
    }
}

#[cfg(unix)]
fn link(col: &Path, at: &str, to: &str) {
    std::os::unix::fs::symlink(to, col.join(at)).unwrap();
}

#[cfg(unix)]
const BEFORE: &str = "Nothing was discarded: ";
#[cfg(unix)]
const AFTER: &str = "Your edits were undone, but new files were left, because ";

/// A Discard refuses because of `link`. Then the person does what the text says, and the next one
/// works while the secret is where they put it.
#[cfg(unix)]
fn refused_until_moved(sb: &Sandbox, col: &Path, start: &str, link: &str, target: &str) {
    assert_eq!(
        stopped(discard_changes(col, &sb.options())),
        format!(
            "{start}{link} is a link to {target}, which would be deleted and may hold secrets. \
             Move {target} out of the collection, choose Retry, then Discard again."
        )
    );
    let away = sb.path().join("away");
    fs::rename(col.join(target), &away).unwrap();
    discard_changes(col, &sb.options()).unwrap();
    let file = if away.is_dir() {
        away.join("key")
    } else {
        away
    };
    assert_eq!(
        fs::read_to_string(file).unwrap(),
        SECRET,
        "{link} to {target}"
    );
    assert!(clean(sb, col), "{link} to {target}");
}

#[cfg(unix)]
#[test]
fn discard_stops_when_env_links_to_a_file_it_would_delete() {
    type Setup = fn(&Sandbox, &Path);
    let cases: [(&str, &str, Setup); 12] = [
        (".env", ".env.local", |_, col| {
            write(col, ".env.local", SECRET);
            link(col, ".env", ".env.local");
        }),
        (".env", "staged", |sb, col| {
            write(col, "staged", SECRET);
            link(col, ".env", "staged");
            sb.git(col, &["add", "staged"]);
        }),
        // The link is the team's, the file is mine.
        (".env", "mine", |sb, col| {
            link(col, ".env", "mine");
            sb.git(col, &["add", "-f", ".env"]);
            sb.git(col, &["commit", "-q", "-m", "link"]);
            write(col, "mine", SECRET);
        }),
        (".env", "c", |_, col| {
            write(col, "c", SECRET);
            link(col, "b", "c");
            link(col, ".env", "b");
        }),
        (".env", "real/e", |_, col| {
            write(col, "real/e", SECRET);
            link(col, "by-link", "real");
            link(col, ".env", "by-link/e");
        }),
        (".env", "conf", |_, col| {
            write(col, "conf/key", SECRET);
            link(col, ".env", "conf");
        }),
        ("api/.env", "mine", |_, col| {
            write(col, "mine", SECRET);
            fs::create_dir(col.join("api")).unwrap();
            link(col, "api/.env", "../mine");
        }),
        (".env", "c", |sb, col| {
            write(col, "c", SECRET);
            let outside = sb.path().join("outside");
            std::os::unix::fs::symlink(col.join("c"), &outside).unwrap();
            link(col, ".env", outside.to_str().unwrap());
        }),
        // Git lists none of the next three files, and the reset deletes them.
        (".env", "team/key", |sb, col| {
            fs::remove_file(col.join("team")).unwrap();
            sb.git(col, &["init", "-q", "-b", "main", "team"]);
            write(col, "team/key", SECRET);
            link(col, ".env", "team/key");
        }),
        (".env", "team/target/e", |_, col| {
            fs::remove_file(col.join("team")).unwrap();
            write(col, "team/target/e", SECRET);
            link(col, ".env", "team/target/e");
        }),
        (".env", "q", |_, col| {
            fs::remove_dir_all(col.join("q")).unwrap();
            write(col, ".git/info/exclude", "/q\n");
            write(col, "q", SECRET);
            link(col, ".env", "q");
        }),
        // A link holds no secret, so the look at folders that give way passes over it.
        ("team/.env", "mine", |_, col| {
            write(col, "mine", SECRET);
            fs::remove_file(col.join("team")).unwrap();
            fs::create_dir(col.join("team")).unwrap();
            link(col, "team/.env", "../mine");
        }),
    ];
    for (from, target, setup) in cases {
        let sb = Sandbox::new();
        let team = [
            (".gitignore", Some("target/\n")),
            ("team", Some("team\n")),
            ("q/t", Some("t\n")),
        ];
        let col = base_with(&sb, &team);
        setup(&sb, &col);
        refused_until_moved(&sb, &col, BEFORE, from, target);
        assert_eq!(text(&col, "team"), "team\n");
        assert_eq!(text(&col, "q/t"), "t\n");
    }
}

/// Discard, Retry and Discard again without moving anything: nothing changes, and once `target` is
/// moved Discard works.
#[cfg(unix)]
fn refused_every_time(sb: &Sandbox, col: &Path, link: &str, target: &str) {
    let before = snapshot(col);
    for _ in 0..2 {
        let told = stopped(discard_changes(col, &sb.options()));
        assert!(told.starts_with(BEFORE), "{told}");
        assert_eq!(text(col, target), SECRET);
        assert_eq!(text(col, link), SECRET);
        assert_eq!(snapshot(col), before);
    }
    refused_until_moved(sb, col, BEFORE, link, target);
}

/// A folder with the link `.env` to `to`, where HEAD has the file `team`.
#[cfg(unix)]
fn link_in_place_of_team(col: &Path, to: &str) {
    fs::remove_file(col.join("team")).unwrap();
    fs::create_dir(col.join("team")).unwrap();
    link(col, "team/.env", to);
}

#[cfg(unix)]
#[test]
fn a_linked_file_that_only_my_edit_ignored_stops_the_discard() {
    // In the second case the reset would delete the link too, so nothing may change before that.
    for goes in [false, true] {
        let sb = Sandbox::new();
        let team = [(".gitignore", Some("target/\n")), ("team", Some("team\n"))];
        let col = base_with(&sb, &team);
        write(&col, ".gitignore", "target/\n*.local\n");
        write(&col, "my.local", SECRET);
        write(&col, "new.txt", "n\n");
        if goes {
            link_in_place_of_team(&col, "../my.local");
            refused_every_time(&sb, &col, "team/.env", "my.local");
        } else {
            link(&col, ".env", "my.local");
            // The reset takes the edit back, and with it the rule that hid the file.
            let told = stopped(discard_changes(&col, &sb.options()));
            assert!(told.starts_with(AFTER), "{told}");
            assert_eq!(text(&col, ".gitignore"), "target/\n");
            refused_every_time(&sb, &col, ".env", "my.local");
        }
        assert!(!col.join("new.txt").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_link_that_the_reset_takes_away_stops_the_discard_whatever_hides_its_file() {
    type Setup = fn(&Sandbox, &Path);
    let cases: [(&str, &str, Setup); 8] = [
        // Neither the rules on disk nor those in HEAD show the file, but a mix of them does.
        ("team/.env", "sub/my.local", |_, col| {
            write(col, ".gitignore", "*.local\nsub/\n");
            write(col, "sub/.gitignore", "!my.local\n");
            write(col, "sub/my.local", SECRET);
            link_in_place_of_team(col, "../sub/my.local");
        }),
        (".env", "sub/my.local", |_, col| {
            write(col, ".gitignore", "*.local\nsub/\n");
            write(col, "sub/.gitignore", "!my.local\n");
            write(col, "sub/my.local", SECRET);
            fs::remove_file(col.join(".env")).unwrap();
            link(col, ".env", "sub/my.local");
        }),
        // The person's own ignore file is one that the team has too.
        ("team/.env", "my.key", |sb, col| {
            let rules = col.join("rules");
            let rules = rules.to_str().unwrap();
            sb.git(col, &["config", "core.excludesFile", rules]);
            write(col, "rules", "x\n*.key\n");
            write(col, "my.key", SECRET);
            link_in_place_of_team(col, "../my.key");
        }),
        // Git shows only the folder until the reset puts `inner/a` back.
        ("team/.env", "inner/key", |sb, col| {
            sb.git(col, &["rm", "-q", "--cached", "inner/a", "inner/.env"]);
            fs::remove_file(col.join("inner/.env")).unwrap();
            sb.git(col, &["init", "-q", "-b", "main", "inner"]);
            write(col, "inner/key", SECRET);
            link_in_place_of_team(col, "../inner/key");
        }),
        // Such a folder hides the link itself from git.
        ("inner/.env", "my.key", |sb, col| {
            sb.git(col, &["rm", "-q", "--cached", "inner/a", "inner/.env"]);
            fs::remove_file(col.join("inner/.env")).unwrap();
            sb.git(col, &["init", "-q", "-b", "main", "inner"]);
            write(col, "my.key", SECRET);
            link(col, "inner/.env", "../my.key");
        }),
        // The team's file is ignored in HEAD and stays that way.
        (".env", "my.local", |_, col| {
            write(col, "my.local", SECRET);
            fs::remove_file(col.join(".env")).unwrap();
            link(col, ".env", "my.local");
        }),
        // The link stays, but the reset gives the one it leads to another end.
        ("p/.env", "my.local", |_, col| {
            write(col, "my.local", SECRET);
            fs::remove_file(col.join("current")).unwrap();
            link(col, "current", "my.local");
            fs::create_dir(col.join("p")).unwrap();
            link(col, "p/.env", "../current");
        }),
        // As above with a link that only the index has.
        ("p/.env", "my.local", |sb, col| {
            write(col, "my.local", SECRET);
            link(col, "staged", "my.local");
            sb.git(col, &["add", "staged"]);
            fs::create_dir(col.join("p")).unwrap();
            link(col, "p/.env", "../staged");
        }),
    ];
    for (from, target, setup) in cases {
        let sb = Sandbox::new();
        let team = [
            (".gitignore", Some("*.local\n")),
            (".env", Some(TEAMS)),
            ("team", Some("team\n")),
            ("rules", Some("x\n")),
            ("inner/a", Some("a\n")),
            ("inner/.env", Some(TEAMS)),
            ("shared", Some(TEAMS)),
        ];
        let col = base_with(&sb, &team);
        link(&col, "current", "shared");
        sb.git(&col, &["add", "current"]);
        sb.git(&col, &["commit", "-q", "-m", "link"]);
        setup(&sb, &col);
        refused_every_time(&sb, &col, from, target);
        assert_eq!(text(&col, "team"), "team\n");
        for file in [".env", "inner/.env", "current"] {
            assert_eq!(text(&col, file), TEAMS, "{from} to {target}");
        }
    }
}

// The clean deletes such a link, and `.env` would then lead nowhere while its file is still there.
#[cfg(unix)]
#[test]
fn a_new_link_between_env_and_its_file_stops_the_discard() {
    for (at, says, target) in [
        ("mid", "my.local", "my.local"),
        ("by", "real", "real/my.local"),
        ("new/mid", "../my.local", "my.local"),
    ] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        write(&col, ".gitignore", "*.local\n");
        write(&col, target, SECRET);
        fs::create_dir_all(col.join("new")).unwrap();
        link(&col, at, says);
        let to = if at == "by" { "by/my.local" } else { at };
        link(&col, ".env", to);
        refused_every_time(&sb, &col, ".env", target);
    }
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_teams_env_goes_when_its_file_is_the_teams() {
    let sb = Sandbox::new();
    let team = [(".env", Some(TEAMS)), ("shared", Some("SHARED=1\n"))];
    let col = base_with(&sb, &team);
    fs::remove_file(col.join(".env")).unwrap();
    link(&col, ".env", "shared");
    discard_changes(&col, &sb.options()).unwrap();
    assert_eq!(text(&col, ".env"), TEAMS);
    assert_eq!(text(&col, "shared"), "SHARED=1\n");
    assert!(clean(&sb, &col));
}

// Only a disk that minds case keeps these names apart from `.env` and `.git`.
#[cfg(target_os = "linux")]
#[test]
fn a_linked_file_with_a_name_in_capitals_stops_the_discard() {
    for (target, staged) in [(".ENV", true), (".ENV", false), ("x/.GIT/key", false)] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        write(&col, target, SECRET);
        link(&col, ".env", target);
        if staged {
            sb.git(&col, &["add", target]);
        }
        refused_every_time(&sb, &col, ".env", target);
    }
}

/// A clone with a submodule `sub`; git is set to have a reset change submodules as well.
#[cfg(unix)]
fn with_submodule(sb: &Sandbox) -> PathBuf {
    let col = base_with(sb, &[]);
    let other = sb.repo("other");
    write(&other, "o", "o\n");
    sb.commit_all(&other, "o");
    let allowed = ["-c", "protocol.file.allow=always"];
    let add = [
        "submodule",
        "--quiet",
        "add",
        other.to_str().unwrap(),
        "sub",
    ];
    sb.git(&col, &[&allowed[..], &add[..]].concat());
    sb.commit_all(&col, "sub");
    sb.git(&col, &["config", "submodule.recurse", "true"]);
    col
}

#[cfg(unix)]
#[test]
fn discard_leaves_what_is_staged_in_a_submodule() {
    let sb = Sandbox::new();
    let col = with_submodule(&sb);
    for file in ["sub/.env", "sub/key"] {
        write(&col, file, SECRET);
    }
    sb.git(&col.join("sub"), &["add", "-f", ".env", "key"]);
    link(&col, ".env", "sub/key");
    write(&col, "new.txt", "n\n");
    discard_changes(&col, &sb.options()).unwrap();
    for file in ["sub/.env", "sub/key", ".env"] {
        assert_eq!(text(&col, file), SECRET, "{file}");
    }
    let staged = sb.git(&col.join("sub"), &["diff", "--cached", "--name-only"]);
    assert_eq!(staged, ".env\nkey\n");
    assert!(!col.join("new.txt").exists());
}

#[cfg(unix)]
#[test]
fn a_linked_file_in_the_place_of_a_submodule_stops_the_discard() {
    let sb = Sandbox::new();
    let col = with_submodule(&sb);
    edit(&sb, &col, &[(".gitignore", Some("/sub\n"))]);
    fs::remove_dir_all(col.join("sub")).unwrap();
    sb.git(&col, &["rm", "-q", "--cached", "sub"]);
    write(&col, "sub", SECRET);
    link(&col, ".env", "sub");
    refused_every_time(&sb, &col, ".env", "sub");
}

#[cfg(unix)]
#[test]
fn a_link_that_git_shows_names_its_file_first() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(".gitignore", Some("!.env\n"))]);
    write(&col, ".gitignore", "!.env\n*.local\n");
    write(&col, "my.local", SECRET);
    link(&col, ".env", "my.local");
    let told = stopped(discard_changes(&col, &sb.options()));
    assert!(
        told.contains(" Move my.local out of the collection,"),
        "{told}"
    );
    let away = sb.path().join("away");
    fs::rename(col.join("my.local"), &away).unwrap();
    // Now only the link is left, and the next text is about that.
    let told = stopped(discard_changes(&col, &sb.options()));
    assert!(told.contains("git does not ignore .env,"), "{told}");
    fs::rename(col.join(".env"), sb.path().join("away.env")).unwrap();
    discard_changes(&col, &sb.options()).unwrap();
    assert_eq!(fs::read_to_string(&away).unwrap(), SECRET);
    assert!(clean(&sb, &col));
}

#[cfg(unix)]
#[test]
fn discard_goes_on_when_the_linked_file_stays() {
    // The file, the text it has in HEAD, and what it holds afterwards.
    for (target, team, after) in [
        (".env.local", None, SECRET),
        ("target/e", None, SECRET),
        ("p/.env", None, SECRET),
        ("shared", Some(TEAMS), TEAMS),
    ] {
        let sb = Sandbox::new();
        let rule = (".gitignore", Some("target/\n*.local\n"));
        let col = match team {
            Some(team) => base_with(&sb, &[rule, (target, Some(team))]),
            None => base_with(&sb, &[rule]),
        };
        // An edit of the same ignore file changes nothing about the team's rule.
        write(&col, ".gitignore", "target/\n*.local\n.env\n");
        write(&col, target, SECRET);
        link(&col, ".env", target);
        write(&col, "new.txt", "n\n");
        discard_changes(&col, &sb.options()).unwrap();
        assert_eq!(text(&col, ".env"), after, "{target}");
        assert!(fs::symlink_metadata(col.join(".env")).unwrap().is_symlink());
        assert!(!col.join("new.txt").exists());
        assert!(clean(&sb, &col));
    }
}

#[cfg(unix)]
#[test]
fn discard_goes_on_when_a_link_leads_to_nothing() {
    for to in ["nowhere", ".env", "a.txt/x"] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        link(&col, ".env", to);
        write(&col, "new.txt", "n\n");
        discard_changes(&col, &sb.options()).unwrap();
        assert!(!col.join("new.txt").exists(), "{to}");
        assert!(clean(&sb, &col), "{to}");
    }
}

#[cfg(unix)]
#[test]
fn a_linked_file_that_only_a_new_ignore_file_hides_stops_the_discard() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(".env", Some(TEAMS))]);
    fs::remove_file(col.join(".env")).unwrap();
    link(&col, ".env", "my.local");
    write(&col, ".gitignore", "*.local\n");
    write(&col, "my.local", SECRET);
    refused_every_time(&sb, &col, ".env", "my.local");
    assert_eq!(text(&col, ".env"), TEAMS);
}

/// A clone whose HEAD holds the link `.env` to `to`, which is gone from the disk.
#[cfg(unix)]
fn without_the_teams_link(sb: &Sandbox, to: &str) -> PathBuf {
    let col = base_with(sb, &[(".gitignore", Some("target/\n"))]);
    link(&col, ".env", to);
    sb.git(&col, &["add", "-f", ".env"]);
    sb.git(&col, &["commit", "-q", "-m", "link"]);
    fs::remove_file(col.join(".env")).unwrap();
    write(&col, "new.txt", "n\n");
    col
}

#[cfg(unix)]
#[test]
fn a_link_that_the_reset_brings_back_stops_the_clean() {
    let sb = Sandbox::new();
    let col = without_the_teams_link(&sb, "my.local");
    write(&col, ".gitignore", "target/\n*.local\n");
    write(&col, "my.local", SECRET);
    refused_until_moved(&sb, &col, AFTER, ".env", "my.local");
    assert!(!col.join("new.txt").exists());
}

// Git then writes the team's link as a plain file that holds the link's text.
#[cfg(unix)]
#[test]
fn a_team_link_that_git_writes_as_a_file_stops_the_discard() {
    let sb = Sandbox::new();
    let col = without_the_teams_link(&sb, "my.local");
    sb.git(&col, &["config", "core.symlinks", "false"]);
    link(&col, ".env", "my.local");
    write(&col, ".git/info/exclude", "*.local\n");
    write(&col, "my.local", SECRET);
    refused_every_time(&sb, &col, ".env", "my.local");
    assert_eq!(text(&col, ".env"), "my.local");
}

#[cfg(unix)]
#[test]
fn a_link_that_cannot_be_followed_is_named() {
    use std::os::unix::fs::PermissionsExt as _;
    // Whether the link is there before the reset or comes back with it.
    for start in [BEFORE, AFTER] {
        let sb = Sandbox::new();
        let col = without_the_teams_link(&sb, "locked/key");
        if start == BEFORE {
            link(&col, ".env", "locked/key");
        }
        let locked = col.join("locked");
        write(&col, "locked/key", SECRET);
        let mode = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
        mode(0o000);
        // Root may read it anyway.
        if fs::read_dir(&locked).is_ok() {
            return;
        }
        let told = stopped(discard_changes(&col, &sb.options()));
        mode(0o755);
        let start = format!("{start}.env is a link that can't be followed: ");
        assert!(told.starts_with(&start), "{told}");
        let end = ". Fix this, choose Retry, then Discard again.";
        assert!(told.ends_with(end), "{told}");
        assert_eq!(text(&col, "new.txt"), "n\n");
        // The way out that the text names leads to the text about the file.
        refused_until_moved(&sb, &col, BEFORE, ".env", "locked/key");
    }
}

#[test]
fn saving_a_secret_in_a_team_clone_leaves_gitignore_alone() {
    for ignore in [None, Some("target/\n")] {
        let sb = Sandbox::new();
        let files: &[_] = &[(".gitignore", ignore)];
        let col = base_with(&sb, if ignore.is_some() { files } else { &[] });
        for _ in 0..2 {
            exclude_dotenv(&col, &sb.options()).unwrap();
        }
        assert_eq!(rules(&col), 1);
        let mut c = Collection::open(&col).unwrap();
        assert!(!c.ensure_dotenv_ignored_with(&sb.options()).unwrap());
        c.set_dotenv("TOKEN", "s3cret-value").unwrap();
        assert!(clean(&sb, &col), "{ignore:?}");
        assert_eq!(col.join(".gitignore").exists(), ignore.is_some());
    }
}

#[test]
fn a_line_added_before_the_rule_goes_with_one_discard() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    write(&col, ".env", SECRET);
    // The check of an opened collection wins the race, then the sync loop starts.
    let first = ignore_dotenv(&col, &sb.options()).unwrap();
    assert_eq!(first, DotenvGit::Added);
    exclude_dotenv(&col, &sb.options()).unwrap();
    discard_changes(&col, &sb.options()).unwrap();
    safe(&sb, &col, ".env");
    let next = ignore_dotenv(&col, &sb.options()).unwrap();
    assert_eq!(next, DotenvGit::Ignored);
    assert!(!col.join(".gitignore").exists());
    assert!(clean(&sb, &col));
}

#[test]
fn a_renamed_env_is_a_new_file_and_one_moved_to_another_folder_is_not() {
    for discards in [true, false] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        exclude_dotenv(&col, &sb.options()).unwrap();
        write(&col, "api/.env", SECRET);
        assert!(clean(&sb, &col), "one that only moved pauses nobody");
        write(&col, ".env.old", "HOST=mine\n");
        assert!(!clean(&sb, &col));
        if discards {
            discard_changes(&col, &sb.options()).unwrap();
            assert!(!col.join(".env.old").exists());
        } else {
            commit_all(&col, "m", &sb.options()).unwrap().unwrap();
            let sent = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
            assert_eq!(sent, ".env.old\n");
        }
        safe(&sb, &col, "api/.env");
        assert!(clean(&sb, &col));
    }
}
