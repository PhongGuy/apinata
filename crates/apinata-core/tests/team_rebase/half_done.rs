//! A move cut off halfway, made by hand, is undone before anything can commit it.

use super::*;
use crate::common;

use std::collections::BTreeMap;
use std::fs::File;

use apinata_core::{
    CommitError, DotenvGit, GitError, GitOptions, branches, commit, commit_all, discard,
    ignore_dotenv, pull as plain_pull, remote_branches, settle_move, squash_unpushed, stage,
    switch_branch, switch_to_remote,
};

pub const MOVE: &str = "refs/worktree/apinata-move";
pub const LEFT: &str = "refs/worktree/apinata-left";
pub const OLD: &str = "old text one\n";
pub const NEW: &str = "new text two\n";

/// A clone at `local`, with origin's `main` at `target` and the ref a started move leaves.
pub struct Half {
    pub col: PathBuf,
    pub local: String,
    pub target: String,
}

pub fn half(sb: &Sandbox, base: fn(&Path), target: fn(&Path)) -> Half {
    let col = cloned(sb);
    base(&col);
    sb.commit_all(&col, "base");
    let local = rev(sb, &col, "HEAD");
    target(&col);
    sb.commit_all(&col, "target");
    started(sb, col, local)
}

/// `col` is at the target: publish it, go back to `local` and leave the ref of a started move.
fn started(sb: &Sandbox, col: PathBuf, local: String) -> Half {
    let target = rev(sb, &col, "HEAD");
    sb.git(&col, &["push", "-q", "origin", "main"]);
    sb.git(&col, &["reset", "-q", "--hard", &local]);
    let tree = format!("{target}^{{tree}}");
    let args = ["commit-tree", &tree, "-p", &local, "-p", &target, "-m", "x"];
    let id = sb.git(&col, &args);
    sb.git(&col, &["update-ref", MOVE, id.trim()]);
    Half { col, local, target }
}

/// `f/r.yml` changes, `gone.yml` is deleted and `new/deep.yml` is added.
pub fn plain(sb: &Sandbox) -> Half {
    half(sb, plain_base, plain_target)
}

fn plain_base(c: &Path) {
    write(c, "f/r.yml", OLD);
    write(c, "gone.yml", "gone\n");
}

fn plain_target(c: &Path) {
    write(c, "f/r.yml", NEW);
    write(c, "new/deep.yml", "added file\n");
    fs::remove_file(c.join("gone.yml")).unwrap();
}

/// Whether a move is open here or still waits for files.
pub fn marked(sb: &Sandbox, col: &Path) -> bool {
    !sb.git(col, &["for-each-ref", MOVE, LEFT]).is_empty()
}

pub fn text(col: &Path, rel: &str) -> String {
    fs::read_to_string(col.join(rel)).unwrap()
}

/// Every file, link and empty folder outside `.git`, as text that also names an executable.
pub fn snapshot(dir: &Path) -> BTreeMap<PathBuf, String> {
    let (mut all, mut open) = (BTreeMap::new(), vec![dir.to_path_buf()]);
    while let Some(folder) = open.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            if path.ends_with(".git") {
                continue;
            }
            let what = if meta.is_symlink() {
                format!("link {}", fs::read_link(&path).unwrap().display())
            } else if meta.is_dir() {
                open.push(path.clone());
                "folder".to_owned()
            } else {
                format!("{} {:?}", executable(&meta), fs::read(&path).unwrap())
            };
            all.insert(path, what);
        }
    }
    all
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn link(col: &Path, rel: &str, to: &str) {
    let _ = fs::remove_file(col.join(rel));
    std::os::unix::fs::symlink(to, col.join(rel)).unwrap();
}

#[cfg(unix)]
fn make_executable(path: PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Row {
    name: &'static str,
    base: fn(&Path),
    target: fn(&Path),
    damage: fn(&Sandbox, &Half),
}

fn plain_row(name: &'static str, damage: fn(&Sandbox, &Half)) -> Row {
    Row {
        name,
        base: plain_base,
        target: plain_target,
        damage,
    }
}

fn rows() -> Vec<Row> {
    vec![
        plain_row("missing", |_, h| {
            fs::remove_file(h.col.join("f/r.yml")).unwrap();
        }),
        plain_row("empty", |_, h| write(&h.col, "f/r.yml", "")),
        plain_row("old text cut", |_, h| write(&h.col, "f/r.yml", "old te")),
        plain_row("new text cut", |_, h| write(&h.col, "f/r.yml", "new te")),
        plain_row("new text whole", |_, h| write(&h.col, "f/r.yml", NEW)),
        plain_row("added whole", |_, h| {
            write(&h.col, "new/deep.yml", "added file\n");
        }),
        plain_row("added cut", |_, h| write(&h.col, "new/deep.yml", "add")),
        plain_row("only the added folder", |_, h| {
            fs::create_dir(h.col.join("new")).unwrap();
            fs::remove_file(h.col.join("f/r.yml")).unwrap();
            write(&h.col, "new/deep.yml", "");
        }),
        plain_row("deleted", |_, h| {
            fs::remove_file(h.col.join("gone.yml")).unwrap();
        }),
        plain_row("files and index at the target", |sb, h| {
            sb.git(&h.col, &["read-tree", "-m", "-u", &h.target]);
        }),
        Row {
            name: "a file became a folder",
            base: |c| write(c, "x", "file\n"),
            target: |c| {
                fs::remove_file(c.join("x")).unwrap();
                write(c, "x/a", "a\n");
            },
            damage: |_, h| {
                fs::remove_file(h.col.join("x")).unwrap();
                write(&h.col, "x/a", "a\n");
            },
        },
        Row {
            name: "a folder became a file",
            base: |c| write(c, "x/a", "a\n"),
            target: |c| {
                fs::remove_dir_all(c.join("x")).unwrap();
                write(c, "x", "file\n");
            },
            damage: |_, h| {
                fs::remove_dir_all(h.col.join("x")).unwrap();
                write(&h.col, "x", "fi");
            },
        },
        Row {
            name: "line endings",
            base: |c| {
                write(c, ".gitattributes", "*.txt text eol=crlf\n");
                write(c, "e.txt", "one\r\ntwo\r\n");
            },
            target: |c| write(c, "e.txt", "one\r\nthree\r\n"),
            damage: |_, h| write(&h.col, "e.txt", "one\r\nth"),
        },
    ]
}

#[cfg(unix)]
fn unix_rows() -> Vec<Row> {
    vec![
        Row {
            name: "mode",
            base: |c| write(c, "run.sh", "echo\n"),
            target: |c| make_executable(c.join("run.sh")),
            damage: |_, h| make_executable(h.col.join("run.sh")),
        },
        Row {
            name: "link",
            base: |c| link(c, "l", "a.txt"),
            target: |c| link(c, "l", "opencollection.yml"),
            damage: |_, h| link(&h.col, "l", "opencollection.yml"),
        },
        Row {
            name: "a link became a file",
            base: |c| link(c, "l", "a.txt"),
            target: |c| {
                fs::remove_file(c.join("l")).unwrap();
                write(c, "l", "a file now\n");
            },
            damage: |_, h| {
                fs::remove_file(h.col.join("l")).unwrap();
                write(&h.col, "l", "a fi");
            },
        },
    ]
}

#[cfg(not(unix))]
fn unix_rows() -> Vec<Row> {
    Vec::new()
}

#[test]
fn a_half_done_move_is_undone() {
    for row in rows().into_iter().chain(unix_rows()) {
        let sb = Sandbox::new();
        let h = half(&sb, row.base, row.target);
        let before = snapshot(&h.col);
        (row.damage)(&sb, &h);
        settle_move(&h.col, &sb.options()).unwrap_or_else(|e| panic!("{}: {e}", row.name));
        assert_eq!(snapshot(&h.col), before, "{}", row.name);
        assert!(clean(&sb, &h.col), "{}", row.name);
        assert!(!marked(&sb, &h.col), "{}", row.name);
        assert_eq!(rev(&sb, &h.col, "HEAD"), h.local, "{}", row.name);
    }
}

#[test]
fn a_save_beside_a_half_done_move_stays() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    write(&h.col, "f/r.yml", "new te");
    write(&h.col, "gone.yml", "my own words\n");
    write(&h.col, "notes.txt", "a note\n");
    settle_move(&h.col, &sb.options()).unwrap();
    assert_eq!(text(&h.col, "f/r.yml"), OLD);
    assert_eq!(text(&h.col, "gone.yml"), "my own words\n");
    assert_eq!(text(&h.col, "notes.txt"), "a note\n");
    assert!(!marked(&sb, &h.col));
}

#[cfg(unix)]
#[test]
fn a_users_link_is_not_written_through() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    let outside = sb.path().join("outside");
    write(&outside, "r.yml", "new te");
    fs::remove_dir_all(h.col.join("f")).unwrap();
    std::os::unix::fs::symlink(&outside, h.col.join("f")).unwrap();
    let Err(GitError::Unfinished(told)) = settle_move(&h.col, &sb.options()) else {
        panic!("the link is in the way");
    };
    assert_eq!(
        told,
        "A pull or a branch switch was interrupted, and f is in the way of a file that belongs \
         there. Nothing is lost. Move it away, then try again."
    );
    assert_eq!(text(&outside, "r.yml"), "new te");
    assert!(marked(&sb, &h.col));
    fs::remove_file(h.col.join("f")).unwrap();
    settle_move(&h.col, &sb.options()).unwrap();
    assert_eq!(text(&h.col, "f/r.yml"), OLD);
}

#[cfg(unix)]
#[test]
fn a_cut_short_undo_is_repeated() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    write(&h.col, "f/r.yml", "old te");
    let guard = common::ModeGuard::set(h.col.join("f"), 0o555);
    let Err(GitError::Unfinished(told)) = settle_move(&h.col, &sb.options()) else {
        panic!("the folder is read-only");
    };
    assert!(
        told.contains("f/r.yml could not be written or removed: "),
        "{told}"
    );
    guard.restore();
    settle_move(&h.col, &sb.options()).unwrap();
    assert_eq!(text(&h.col, "f/r.yml"), OLD);
    assert!(clean(&sb, &h.col) && !marked(&sb, &h.col));
}

#[test]
fn a_live_move_is_not_undone() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    write(&h.col, "f/r.yml", "new te");
    let lock = File::create(h.col.join(".git/apinata-move.lock")).unwrap();
    lock.try_lock().unwrap();
    let Err(GitError::Unfinished(told)) = settle_move(&h.col, &sb.options()) else {
        panic!("the lock is held");
    };
    assert_eq!(
        told,
        "Another Apinata window or command is finishing a pull or a branch switch here. \
         Try again in a moment."
    );
    assert_eq!(text(&h.col, "f/r.yml"), "new te");
    assert!(marked(&sb, &h.col));
    lock.unlock().unwrap();
    settle_move(&h.col, &sb.options()).unwrap();
    assert_eq!(text(&h.col, "f/r.yml"), OLD);
}

#[test]
fn another_worktree_ignores_the_move() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    let side = sb.path().join("side");
    let add = ["worktree", "add", "-q", "--detach", side.to_str().unwrap()];
    sb.git(&h.col, &add);
    write(&side, "f/r.yml", "new te");
    settle_move(&side, &sb.options()).unwrap();
    assert_eq!(text(&side, "f/r.yml"), "new te");
    assert!(marked(&sb, &h.col));
}

#[test]
fn sparse_paths_stay_sparse() {
    let sb = Sandbox::new();
    let h = half(
        &sb,
        |c| {
            write(c, "in/a.yml", OLD);
            write(c, "out/b.yml", OLD);
        },
        |c| {
            write(c, "in/a.yml", NEW);
            write(c, "out/b.yml", NEW);
        },
    );
    sb.git(&h.col, &["sparse-checkout", "set", "--no-cone", "/in/*"]);
    write(&h.col, "in/a.yml", "new te");
    settle_move(&h.col, &sb.options()).unwrap();
    assert_eq!(text(&h.col, "in/a.yml"), OLD);
    assert!(!h.col.join("out/b.yml").exists());
    let marks = sb.git(&h.col, &["ls-files", "-t", "out/b.yml"]);
    assert_eq!(marks, "S out/b.yml\n");
    assert!(clean(&sb, &h.col));
}

#[test]
fn a_collection_in_a_subfolder_is_settled_from_there() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    write(&h.col, "f/r.yml", "new te");
    write(&h.col, "new/deep.yml", "add");
    settle_move(&h.col.join("f"), &sb.options()).unwrap();
    assert_eq!(text(&h.col, "f/r.yml"), OLD);
    assert!(!h.col.join("new").exists());
    assert!(clean(&sb, &h.col));
}

/// Commit the files on disk, and at each of `links` a submodule at the commit `id`.
fn commit_with_submodules(sb: &Sandbox, col: &Path, links: &[&str], id: &str) -> String {
    sb.git(col, &["read-tree", "--empty"]);
    sb.git(col, &["add", "-A"]);
    for path in links {
        let entry = format!("160000,{id},{path}");
        sb.git(col, &["update-index", "--add", "--cacheinfo", &entry]);
    }
    sb.git(col, &["commit", "-q", "-m", "s"]);
    rev(sb, col, "HEAD")
}

#[test]
fn a_moved_submodule_does_not_stop_the_undo() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    write(&col, "r.yml", OLD);
    fs::create_dir(col.join("m")).unwrap();
    let local = commit_with_submodules(&sb, &col, &["m"], &"1".repeat(40));
    write(&col, "r.yml", NEW);
    commit_with_submodules(&sb, &col, &["m"], &"2".repeat(40));
    let h = started(&sb, col, local);
    write(&h.col, "r.yml", "new te");
    write(&h.col, "m/inside", "theirs to keep\n");
    settle_move(&h.col, &sb.options()).unwrap();
    assert_eq!(text(&h.col, "r.yml"), OLD);
    assert_eq!(text(&h.col, "m/inside"), "theirs to keep\n");
    assert!(!marked(&sb, &h.col));
}

/// What a path is: on an end, or on disk. A `Folder` holds one file, `Empty` is what a
/// submodule leaves on disk.
#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Absent,
    File,
    Link,
    Folder,
    Empty,
}

/// Per pair of ends, what the undo makes of a path that is absent, a file, a link, a folder or
/// an empty folder on disk: `m` my end, `k` kept as it is, `e` an error naming the path.
#[cfg(unix)]
const CELLS: [(Kind, Kind, &str); 24] = {
    use Kind::*;
    [
        (File, Absent, "mmkem"),
        (File, File, "mmkem"),
        (File, Link, "mmmem"),
        (File, Folder, "mmkmm"),
        (File, Empty, "mmkem"),
        (Link, Absent, "mkmem"),
        (Link, File, "mmmem"),
        (Link, Link, "mkmem"),
        (Link, Folder, "mkmmm"),
        (Link, Empty, "mkmem"),
        (Folder, Absent, "meemm"),
        (Folder, File, "mmemm"),
        (Folder, Link, "memmm"),
        (Folder, Folder, "meemm"),
        (Folder, Empty, "meemm"),
        (Empty, Absent, "mkkkm"),
        (Empty, File, "mmkkm"),
        (Empty, Link, "mkmkm"),
        (Empty, Folder, "mkkmm"),
        (Empty, Empty, "kkkkk"),
        (Absent, File, "mmkkk"),
        (Absent, Link, "mkmkk"),
        (Absent, Folder, "mkkmm"),
        (Absent, Empty, "mkkkm"),
    ]
};

/// Make `path` a `kind` whose content names `who`.
#[cfg(unix)]
fn put(path: &Path, kind: Kind, who: &str) {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path).unwrap(),
        Ok(_) => fs::remove_file(path).unwrap(),
        Err(_) => {}
    }
    match kind {
        Kind::Absent => {}
        Kind::File => fs::write(path, format!("{who} text\n")).unwrap(),
        Kind::Link => std::os::unix::fs::symlink(format!("{who}-to"), path).unwrap(),
        Kind::Folder => write(path, "a", &format!("{who} inside\n")),
        Kind::Empty => fs::create_dir(path).unwrap(),
    }
}

/// What is at `path`: a line for the path itself, and one per file in it.
#[cfg(unix)]
fn seen(path: &Path) -> Vec<String> {
    let Ok(meta) = path.symlink_metadata() else {
        return vec![];
    };
    if meta.is_symlink() {
        return vec![format!("link {}", fs::read_link(path).unwrap().display())];
    }
    if meta.is_file() {
        return vec![format!("file {}", fs::read_to_string(path).unwrap())];
    }
    let mut all = vec!["folder".to_owned()];
    for entry in fs::read_dir(path).unwrap() {
        all.push(fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    all
}

#[cfg(unix)]
#[test]
fn every_pair_of_ends_is_undone_whatever_is_on_disk() {
    let sb = Sandbox::new();
    let name = |mine: Kind, theirs: Kind| format!("{mine:?}-{theirs:?}");
    let col = cloned(&sb);
    let make = |theirs_side: bool| {
        let mut links = vec![];
        for (mine, theirs, _) in CELLS {
            let (kind, who) = if theirs_side {
                (theirs, "new")
            } else {
                (mine, "old")
            };
            put(&col.join(name(mine, theirs)), kind, who);
            if kind == Kind::Empty {
                links.push(name(mine, theirs));
            }
        }
        let links: Vec<&str> = links.iter().map(String::as_str).collect();
        let id = if theirs_side { "2" } else { "1" }.repeat(40);
        commit_with_submodules(&sb, &col, &links, &id)
    };
    let local = make(false);
    make(true);
    let h = started(&sb, col.clone(), local);
    let id = rev(&sb, &h.col, MOVE);
    let disk = [
        Kind::Absent,
        Kind::File,
        Kind::Link,
        Kind::Folder,
        Kind::Empty,
    ];
    // Everything at my end, except `cells`, which hold what the move or else a user left.
    let place = |cells: &[(Kind, Kind)], now: Kind| {
        sb.git(&h.col, &["update-ref", MOVE, &id]);
        for (mine, theirs, _) in CELLS {
            put(&h.col.join(name(mine, theirs)), mine, "old");
        }
        for &(mine, theirs) in cells {
            let who = match now {
                _ if now == theirs => "new",
                _ if now == mine => "old",
                _ => "own",
            };
            put(&h.col.join(name(mine, theirs)), now, who);
        }
    };
    let proof = sb.path().join("proof");
    for (column, now) in disk.into_iter().enumerate() {
        let is_error = |cell: &str| cell.as_bytes()[column] == b'e';
        let calm: Vec<(Kind, Kind)> = CELLS
            .iter()
            .filter(|(_, _, cell)| !is_error(cell))
            .map(|&(mine, theirs, _)| (mine, theirs))
            .collect();
        place(&calm, now);
        let before = calm.iter().map(|&(m, t)| seen(&h.col.join(name(m, t))));
        let before: Vec<_> = before.collect();
        settle_move(&h.col, &sb.options()).unwrap_or_else(|e| panic!("{now:?} on disk: {e}"));
        let kept = CELLS.iter().filter(|(_, _, cell)| !is_error(cell));
        for (&(mine, theirs, cell), before) in kept.zip(before) {
            let at = name(mine, theirs);
            put(&proof, mine, "old");
            let want = if cell.as_bytes()[column] == b'm' {
                seen(&proof)
            } else {
                before
            };
            assert_eq!(seen(&h.col.join(&at)), want, "{at}, {now:?} on disk");
        }
        // An error stops the undo, so each of these is tried alone.
        for (mine, theirs, _) in CELLS.into_iter().filter(|(_, _, cell)| is_error(cell)) {
            place(&[(mine, theirs)], now);
            let at = name(mine, theirs);
            let before = seen(&h.col.join(&at));
            let got = settle_move(&h.col, &sb.options());
            let Err(GitError::Unfinished(told)) = got else {
                panic!("{at}, {now:?} on disk: {got:?}");
            };
            assert!(told.contains(&format!("and {at} is in the way ")), "{told}");
            assert_eq!(seen(&h.col.join(&at)), before, "{at}, {now:?} on disk");
        }
    }
}

// Opening a pipe waits for a writer that never comes, so the undo runs beside a time limit.
#[cfg(unix)]
#[test]
fn a_pipe_in_a_files_place_is_kept_and_never_opened() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    for rel in ["f/r.yml", "new"] {
        let _ = fs::remove_file(h.col.join(rel));
        let made = std::process::Command::new("mkfifo")
            .arg(h.col.join(rel))
            .status();
        assert!(made.unwrap().success());
    }
    let (tell, told) = std::sync::mpsc::channel();
    let (col, opts) = (h.col.clone(), sb.options());
    std::thread::spawn(move || tell.send(settle_move(&col, &opts)));
    let limit = std::time::Duration::from_secs(60);
    told.recv_timeout(limit).expect("the undo hangs").unwrap();
    for rel in ["f/r.yml", "new"] {
        use std::os::unix::fs::FileTypeExt as _;
        let kind = h.col.join(rel).symlink_metadata().unwrap().file_type();
        assert!(kind.is_fifo(), "{rel}");
    }
    assert!(!marked(&sb, &h.col));
}

type Call = fn(&Path, &GitOptions, &Path);

#[test]
fn every_writer_settles_first() {
    let calls: [(&str, Call); 10] = [
        ("commit_all", |c, o, _| drop(commit_all(c, "m", o))),
        ("commit", |c, o, _| drop(commit(c, "m", o))),
        ("stage", |c, o, _| drop(stage(c, &["own.txt"], o))),
        ("discard", |c, o, _| {
            drop(discard(c, &["own.txt"], &common::NoBinHere, o));
        }),
        ("pull", |c, o, _| drop(plain_pull(c, &CancelFlag::new(), o))),
        ("rebase_pull", |c, o, copies| {
            drop(rebase_pull(c, copies, &CancelFlag::new(), o));
        }),
        ("squash_unpushed", |c, o, copies| {
            drop(squash_unpushed(c, "m", copies, &CancelFlag::new(), o));
        }),
        ("switch_branch", |c, o, _| {
            let rows = branches(c, o).unwrap();
            let row = rows.iter().find(|b| b.local.as_deref() == Some("other"));
            drop(switch_branch(c, row.unwrap(), o));
        }),
        ("switch_to_remote", |c, o, _| {
            let rows = remote_branches(c, o).unwrap();
            let row = rows.iter().find(|b| b.name == "feature");
            drop(switch_to_remote(c, row.unwrap(), o));
        }),
        ("settle_move", |c, o, _| drop(settle_move(c, o))),
    ];
    for (name, call) in calls {
        let sb = Sandbox::new();
        let h = plain(&sb);
        sb.git(&h.col, &["branch", "other"]);
        write(&h.col, "f/r.yml", "new te");
        write(&h.col, "own.txt", "mine\n");
        call(&h.col, &sb.options(), &sb.path().join("copies"));
        assert!(!marked(&sb, &h.col), "{name}: the move is settled");
        // A switch may take the file away and a pull may bring the new text; a mix is neither.
        let now = fs::read_to_string(h.col.join("f/r.yml")).ok();
        assert!(
            matches!(now.as_deref(), None | Some(OLD | NEW)),
            "{name}: {now:?}"
        );
        let log = sb.git(&h.col, &["log", "--all", "-p", "--format="]);
        assert!(!log.contains("+new te\n"), "{name}: the mix was committed");
    }
}

#[test]
fn only_my_save_is_committed_after_a_half_done_move() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    write(&h.col, "f/r.yml", "new te");
    write(&h.col, "own.txt", "mine\n");
    commit_all(&h.col, "m", &sb.options()).unwrap().unwrap();
    let names = sb.git(&h.col, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(names, "own.txt\n");
}

#[test]
fn a_failed_undo_commits_nothing() {
    let sb = Sandbox::new();
    let h = half(
        &sb,
        |c| {
            write(c, ".gitattributes", "x.bad filter=need\n");
            write(c, "x.bad", OLD);
        },
        |c| write(c, "x.bad", NEW),
    );
    write(&h.col, "x.bad", "new te");
    sb.git(&h.col, &["config", "filter.need.required", "true"]);
    sb.git(&h.col, &["config", "filter.need.smudge", "exit 1"]);
    let got = commit_all(&h.col, "m", &sb.options());
    let Err(CommitError::Git(GitError::Unfinished(told))) = got else {
        panic!("git cannot write the file: {got:?}");
    };
    let start =
        "A pull or a branch switch was interrupted, and it could not be finished or undone: ";
    assert!(told.starts_with(start), "{told}");
    assert!(
        told.ends_with(" Nothing is lost. Fix this, then try again."),
        "{told}"
    );
    assert_eq!(rev(&sb, &h.col, "HEAD"), h.local);
    assert_eq!(text(&h.col, "x.bad"), "new te");
    assert!(marked(&sb, &h.col));
    sb.git(&h.col, &["config", "--remove-section", "filter.need"]);
    assert!(commit_all(&h.col, "m", &sb.options()).unwrap().is_none());
    assert_eq!(text(&h.col, "x.bad"), OLD);
}

fn ignore_rules(sb: &Sandbox) -> Half {
    let h = half(
        sb,
        |c| write(c, ".gitignore", "target/\nnode_modules/\n"),
        |c| write(c, ".gitignore", "target/\nnode_modules/\ndist/\n"),
    );
    write(&h.col, ".gitignore", "target/\nno");
    h
}

#[test]
fn the_env_rule_joins_the_whole_ignore_file() {
    let sb = Sandbox::new();
    let h = ignore_rules(&sb);
    assert_eq!(
        ignore_dotenv(&h.col, &sb.options()).unwrap(),
        DotenvGit::Added
    );
    assert_eq!(text(&h.col, ".gitignore"), "target/\nnode_modules/\n.env\n");
    assert!(!marked(&sb, &h.col));
}

#[test]
fn an_undo_with_env_on_disk_leaves_no_rule_to_add() {
    let sb = Sandbox::new();
    let h = ignore_rules(&sb);
    write(&h.col, ".env", "KEY=s3cret-value\n");
    assert_eq!(
        ignore_dotenv(&h.col, &sb.options()).unwrap(),
        DotenvGit::Ignored
    );
    assert_eq!(text(&h.col, ".gitignore"), "target/\nnode_modules/\n");
    assert_eq!(sb.git(&h.col, &["check-ignore", ".env"]), ".env\n");
    assert!(!marked(&sb, &h.col));
    write(&h.col, "own.txt", "mine\n");
    commit_all(&h.col, "m", &sb.options()).unwrap().unwrap();
    assert_eq!(sb.git(&h.col, &["ls-files", "--", ".env"]), "");
    let log = sb.git(&h.col, &["log", "--all", "-p", "--format="]);
    assert!(!log.contains("s3cret-value"), "{log}");
}

#[test]
fn an_undo_that_fails_adds_no_env_rule() {
    let sb = Sandbox::new();
    let h = ignore_rules(&sb);
    write(&h.col, ".env", "KEY=1\n");
    write(&h.col, ".git/index.lock", "");
    let got = ignore_dotenv(&h.col, &sb.options());
    assert!(matches!(got, Err(GitError::Unfinished(_))), "{got:?}");
    assert_eq!(text(&h.col, ".gitignore"), "target/\nno");
}

/// [`plain`] with a cut-off file, and a branch `side` that holds two edits of `gone.yml` and a
/// file of its own.
fn with_a_side_branch(sb: &Sandbox) -> Half {
    let h = plain(sb);
    sb.git(&h.col, &["switch", "-q", "-c", "side"]);
    let edits = [("s.txt", Some("s\n")), ("gone.yml", Some("one\n"))];
    edit(sb, &h.col, &edits);
    edit(sb, &h.col, &[("gone.yml", Some("two\n"))]);
    sb.git(&h.col, &["switch", "-q", "main"]);
    write(&h.col, "f/r.yml", "new te");
    h
}

fn told(got: Result<(), GitError>) -> String {
    match got {
        Err(GitError::Unfinished(text)) => text,
        other => panic!("expected Unfinished, got {other:?}"),
    }
}

#[test]
fn an_undo_waits_until_my_merge_is_aborted() {
    let sb = Sandbox::new();
    let h = with_a_side_branch(&sb);
    sb.git(&h.col, &["merge", "-q", "--no-commit", "--no-ff", "side"]);
    assert_eq!(
        told(settle_move(&h.col, &sb.options())),
        "A pull or a branch switch was interrupted, and a merge is still open here. Nothing \
         is lost. Abort the merge instead of committing it, then try again."
    );
    assert!(commit_all(&h.col, "m", &sb.options()).is_err());
    assert!(h.col.join(".git/MERGE_HEAD").exists() && marked(&sb, &h.col));
    assert_eq!(
        (text(&h.col, "f/r.yml"), text(&h.col, "s.txt")),
        ("new te".into(), "s\n".into())
    );
    sb.git(&h.col, &["merge", "--abort"]);
    assert!(commit_all(&h.col, "m", &sb.options()).unwrap().is_none());
    assert_eq!(rev(&sb, &h.col, "HEAD"), h.local);
    assert_eq!(text(&h.col, "f/r.yml"), OLD);
    assert!(!h.col.join("s.txt").exists() && !marked(&sb, &h.col));
}

#[test]
fn an_undo_waits_until_my_conflicts_are_resolved() {
    let sb = Sandbox::new();
    let h = with_a_side_branch(&sb);
    sb.git(
        &h.col,
        &[
            "read-tree",
            "-i",
            "-m",
            "--aggressive",
            "side~1",
            "HEAD",
            "side",
        ],
    );
    write(&h.col, "gone.yml", "mine\n");
    assert_eq!(
        told(settle_move(&h.col, &sb.options())),
        "A pull or a branch switch was interrupted, and some files still have conflicts from \
         git. Nothing is lost. Resolve them, then try again."
    );
    assert!(!sb.git(&h.col, &["ls-files", "-u"]).is_empty());
    sb.git(&h.col, &["add", "gone.yml"]);
    settle_move(&h.col, &sb.options()).unwrap();
    assert_eq!(
        (text(&h.col, "f/r.yml"), text(&h.col, "gone.yml")),
        (OLD.into(), "mine\n".into())
    );
    assert!(!marked(&sb, &h.col));
}

#[test]
fn a_merge_without_a_cut_off_pull_blocks_nothing() {
    let sb = Sandbox::new();
    let h = with_a_side_branch(&sb);
    write(&h.col, "f/r.yml", OLD);
    sb.git(&h.col, &["update-ref", "-d", MOVE]);
    sb.git(&h.col, &["merge", "-q", "--no-commit", "--no-ff", "side"]);
    settle_move(&h.col, &sb.options()).unwrap();
    write(&h.col, "own.txt", "mine\n");
    commit_all(&h.col, "m", &sb.options()).unwrap().unwrap();
    assert_eq!(rev(&sb, &h.col, "HEAD^2"), rev(&sb, &h.col, "side"));
}
