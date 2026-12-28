//! Undoing a team pull that was cut off while git wrote files. A ref names both ends of every
//! such move, so what git left half written is told apart from what the user saved since.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use super::rebase::clear_folders;
use super::repo_lock::{FileLock, Polled, REPO_LOCK_WAIT, git_dir, poll_lock};
use super::run::{self, Place};
use super::stream::{CancelFlag, StreamError, git_stream_at};
use super::sync::{current_branch, held_lock};
use super::write::write_timeout;
use super::{GitError, GitOptions, redact_url};

/// The ref that a move holds from before it touches a file until it is done. Git keeps one per
/// worktree, and its two parents keep both ends from being collected.
const MOVE_REF: &str = "refs/worktree/apinata-move";
const LOCK: &str = "apinata-move.lock";
/// How the names of the folders in the git dir start that an end is written to.
const FOLDER: &str = "apinata-move-";
const BUSY: &str =
    "Another Apinata window or command is finishing a team pull here. Try again in a moment.";

/// The lock a move and its undo hold; `dir` is the absolute git dir it lies in.
pub(super) struct MoveLock {
    dir: PathBuf,
    _held: Option<FileLock>,
}

/// One end of a move as git writes it: an index and, in `files`, the paths asked for.
pub(super) struct End {
    folder: TempDir,
}

/// What an end's tree holds at a path. A folder there is `Absent`: its files are paths of their own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Absent,
    File,
    Link,
    Submodule,
}

/// A path the ends of a move differ in, relative to the repository's top.
struct Change {
    path: Vec<u8>,
    old: Side,
    new: Side,
}

/// What is at a path, on an end or on disk. Never read through a link.
#[derive(PartialEq, Eq)]
enum Found {
    Absent,
    File {
        bytes: Vec<u8>,
        exec: bool,
    },
    Link(PathBuf),
    /// Only on an end.
    Submodule,
    /// Only on disk.
    Folder {
        empty: bool,
    },
    /// Only on disk: a pipe, socket or device, which is never opened.
    Special,
    /// Only on disk: this parent of the path is a link, or no folder.
    Behind(PathBuf),
}

/// Take the lock of the git dir `dir` and clear what a dead holder left there. The error is the
/// text for the user when another holder keeps it.
pub(super) fn take_lock(dir: PathBuf) -> Result<MoveLock, String> {
    let open = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK));
    let held = match open {
        Ok(file) => hold(
            poll_lock(&file, REPO_LOCK_WAIT, Duration::from_millis(50)),
            file,
        )?,
        Err(_) => None,
    };
    // Only a holder may clear: without a lock, a folder here may be another window's.
    if held.is_some() {
        clear_folders(&dir, FOLDER);
    }
    Ok(MoveLock { dir, _held: held })
}

/// A disk that cannot lock goes ahead unlocked, or team sync would end there.
fn hold(polled: Polled, file: File) -> Result<Option<FileLock>, String> {
    match polled {
        Polled::Held => Ok(Some(FileLock(file))),
        Polled::Unsupported(_) => Ok(None),
        Polled::Busy => Err(BUSY.to_owned()),
    }
}

/// Undo a team pull that was cut off in the repository holding `root`, so that no mix of two
/// versions is committed. `Ok` means nothing is half done. Once a cut-off pull is known, every
/// error is `Unfinished`, nothing is lost and the next call tries again; before that git's own
/// failures count as nothing to undo, and only `Io` and `Timeout` are returned.
pub fn settle_move(root: &Path, options: &GitOptions) -> Result<(), GitError> {
    // Until a ref is known the user may never have used a team, so errors keep their kind.
    if read_ref(root, options)?.is_none() {
        return Ok(());
    }
    // The one place that maps: whatever fails from here on is a pull that is not undone yet.
    settle(root, options).map_err(|e| match e {
        GitError::Unfinished(_) => e,
        GitError::Busy { lock } => locked(&lock),
        other => cannot(&other.to_string()),
    })
}

fn settle(root: &Path, options: &GitOptions) -> Result<(), GitError> {
    let options = &options.clone().timeout(write_timeout(options.timeout));
    let dir = git_dir(root, options).ok_or_else(|| cannot("git did not name its folder"))?;
    let lock = take_lock(dir).map_err(GitError::Unfinished)?;
    // Whoever held the lock may have finished the move meanwhile.
    let Some(id) = read_ref(root, options)? else {
        return Ok(());
    };
    let (local, target) = ends(root, &id, options)?;
    finish(root, &lock, &id, &local, &target, options)
}

/// Undo the move `id` records, or only drop the ref when HEAD left `local`.
pub(super) fn finish(
    root: &Path,
    lock: &MoveLock,
    id: &str,
    local: &str,
    target: &str,
    options: &GitOptions,
) -> Result<(), GitError> {
    let top = &top_folder(root, options)?;
    // HEAD elsewhere: the move finished, or the user went on. Either way nothing is ours to undo.
    if head_id(top, options)? != local {
        return drop_ref(top, id, options);
    }
    let branch = current_branch(top, options).ok();
    if let Some(held) = held_lock(top, branch.as_deref(), options) {
        return Err(locked(&held));
    }
    let modes = file_modes(top, options)?;
    let changes = changes(top, local, target, options).map_err(|e| cannot(&e))?;
    let paths: Vec<&[u8]> = changes
        .iter()
        .filter(|c| matches!(c.old, Side::File | Side::Link))
        .map(|c| c.path.as_slice())
        .collect();
    let old = write_end(top, lock, local, &paths, options).map_err(|e| cannot(&e))?;
    if !all_at_local(top, &changes, &old, modes)? {
        return Err(cannot("its files cannot be put back yet"));
    }
    read_tree_reset(top, local, options)?;
    // The ref goes before the folders, which drop here.
    drop_ref(top, id, options)?;
    drop(old);
    Ok(())
}

/// The id the move ref holds, `None` without one. A git that fails here has no repository or
/// refuses this one, which the caller's own git call reports.
fn read_ref(root: &Path, options: &GitOptions) -> Result<Option<String>, GitError> {
    full_id(root, MOVE_REF, options)
}

/// The full id `name` resolves to; `None` when git fails or prints anything but an id.
fn full_id(cwd: &Path, name: &str, options: &GitOptions) -> Result<Option<String>, GitError> {
    let out = run::git(&["rev-parse", "--verify", "-q", name], cwd, options)?;
    let text = String::from_utf8_lossy(&out.stdout);
    let id = text.trim();
    let whole = matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit());
    Ok((out.status.success() && whole).then(|| id.to_owned()))
}

/// Where the move `id` started and where it was going.
fn ends(root: &Path, id: &str, options: &GitOptions) -> Result<(String, String), GitError> {
    let parent = |n: u8| full_id(root, &format!("{id}^{n}"), options);
    match (parent(1)?, parent(2)?) {
        (Some(local), Some(target)) => Ok((local, target)),
        _ => Err(cannot(&format!("{MOVE_REF} does not name both versions"))),
    }
}

/// HEAD's commit. One that cannot be read is an error: it does not prove that HEAD went elsewhere.
fn head_id(top: &Path, options: &GitOptions) -> Result<String, GitError> {
    full_id(top, "HEAD", options)?.ok_or_else(|| cannot("git finds no commit at HEAD"))
}

/// The top folder of the user's files. Git runs there, since the undo may remove the folder of
/// a collection further down.
fn top_folder(root: &Path, options: &GitOptions) -> Result<PathBuf, GitError> {
    let args = ["rev-parse", "--show-toplevel"];
    let out = run::git(&args, root, options)?;
    if !out.status.success() {
        return Err(out.failed(&args));
    }
    let text = String::from_utf8(out.stdout)
        .map_err(|_| GitError::Malformed("the repository's path is not UTF-8".to_owned()))?;
    Ok(PathBuf::from(text.trim_end_matches(['\n', '\r'])))
}

/// Whether git trusts this disk to keep the executable bit.
fn file_modes(top: &Path, options: &GitOptions) -> Result<bool, GitError> {
    let args = ["config", "--type=bool", "--get", "core.fileMode"];
    let out = run::git(&args, top, options)?;
    match out.status.code() {
        Some(0) => Ok(out.stdout.trim_ascii() != b"false"),
        Some(1) => Ok(true),
        _ => Err(out.failed(&args)),
    }
}

/// Every path a move from `local` to `target` may have touched: without submodules that only
/// point elsewhere, whose folders a move leaves alone, and without paths outside the sparse
/// checkout.
fn changes(
    top: &Path,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<Vec<Change>, String> {
    let printed = |args: &[&str]| -> Result<Vec<u8>, String> {
        let out = run::git(args, top, opts).map_err(|e| e.to_string())?;
        match out.status.success() {
            true => Ok(out.stdout),
            false => Err(out.failed(args).to_string()),
        }
    };
    let marks = printed(&["ls-files", "-t", "-z"])?;
    let sparse: HashSet<&[u8]> = marks
        .split(|&b| b == 0)
        .filter_map(|entry| entry.strip_prefix(b"S "))
        .collect();
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-renames",
        "--ignore-submodules=none",
        local,
        target,
    ];
    let raw = printed(&args)?;
    let mut fields = raw.split(|&b| b == 0).filter(|field| !field.is_empty());
    let mut changes = Vec::new();
    while let Some(meta) = fields.next() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let modes = meta
            .strip_prefix(b":")
            .map(|rest| rest.splitn(3, |&b| b == b' ').collect::<Vec<_>>());
        let (Some([old, new, _]), Some(path)) = (modes.as_deref(), fields.next()) else {
            return Err("git listed the changed files in an unknown way".to_owned());
        };
        let (old, new) = (side_of(old)?, side_of(new)?);
        let pointer_only = old == Side::Submodule && new == Side::Submodule;
        if !pointer_only && !sparse.contains(path) {
            changes.push(Change {
                path: path.to_vec(),
                old,
                new,
            });
        }
    }
    Ok(changes)
}

/// The kind of entry git's file `mode` stands for.
fn side_of(mode: &[u8]) -> Result<Side, String> {
    match mode {
        b"000000" => Ok(Side::Absent),
        b"120000" => Ok(Side::Link),
        b"160000" => Ok(Side::Submodule),
        mode if mode.starts_with(b"100") => Ok(Side::File),
        mode => Err(format!(
            "git listed a file with the unknown mode {}",
            String::from_utf8_lossy(mode)
        )),
    }
}

/// Have git write `paths` of `tree` into a new folder in the git dir, with its filters and line
/// endings, so the disk can be compared byte by byte.
fn write_end(
    top: &Path,
    lock: &MoveLock,
    tree: &str,
    paths: &[&[u8]],
    opts: &GitOptions,
) -> Result<End, String> {
    let folder = tempfile::Builder::new()
        .prefix(FOLDER)
        .tempdir_in(&lock.dir)
        .map_err(|e| e.to_string())?;
    let (index, files) = (folder.path().join("index"), folder.path().join("files"));
    fs::create_dir(&files).map_err(|e| e.to_string())?;
    let place = Place {
        index: Some(&index),
        work_tree: Some(&files),
    };
    // The folder makes every path longer, which could pass the old limit on Windows.
    let flags = ["-c", "submodule.recurse=false", "-c", "core.longpaths=true"];
    let git = |args: &[&str], input: Option<Vec<u8>>| -> Result<(), String> {
        let args = [&flags[..], args].concat();
        // Filters can be slow, so nothing limits the time.
        let flag = CancelFlag::new();
        match git_stream_at(&args, &place, input, top, opts, &flag, &mut |_| {}) {
            Ok(done) if done.success => Ok(()),
            Ok(done) => Err(done.text()),
            Err(StreamError::Io(e)) => Err(e.to_string()),
            Err(StreamError::Cancelled { .. }) => Err("git was cancelled".to_owned()),
        }
    };
    git(&["read-tree", tree], None)?;
    if !paths.is_empty() {
        let mut input = paths.join(&0);
        input.push(0);
        git(
            &["checkout-index", "-q", "-f", "-z", "--stdin"],
            Some(input),
        )?;
    }
    Ok(End { folder })
}

impl End {
    /// What `side` is at `rel`. `Absent` and `Submodule` are answered without looking; a file or
    /// link that git did not write is an error, never `Absent`.
    fn found(&self, side: Side, rel: &Path) -> Result<Found, GitError> {
        match side {
            Side::Absent => return Ok(Found::Absent),
            Side::Submodule => return Ok(Found::Submodule),
            Side::File | Side::Link => {}
        }
        // Without symbolic links git writes a link as a file, so either kind will do.
        match look_in(&self.folder.path().join("files"), rel) {
            Ok(found @ (Found::File { .. } | Found::Link(_))) => Ok(found),
            Ok(_) => Err(cannot(&format!("git did not write {}", shown(rel)))),
            Err(e) => Err(cannot(&format!("{} cannot be read: {e}", shown(rel)))),
        }
    }
}

/// What is on disk at `rel`.
fn look(top: &Path, rel: &Path) -> Result<Found, GitError> {
    look_in(top, rel).map_err(|e| stuck(rel, &e))
}

/// What is at `rel` in the folder `base`, following no link on the way or at the end.
fn look_in(base: &Path, rel: &Path) -> io::Result<Found> {
    let mut parents: Vec<&Path> = rel.ancestors().skip(1).collect();
    // The last ancestor is the empty path, `base` itself.
    parents.pop();
    for parent in parents.into_iter().rev() {
        match base.join(parent).symlink_metadata() {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(Found::Behind(parent.to_path_buf())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Found::Absent),
            Err(e) => return Err(e),
        }
    }
    let path = base.join(rel);
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Found::Absent),
        Err(e) => return Err(e),
    };
    if meta.is_symlink() {
        Ok(Found::Link(fs::read_link(&path)?))
    } else if meta.is_dir() {
        let empty = match fs::read_dir(&path)?.next() {
            None => true,
            Some(entry) => entry.map(|_| false)?,
        };
        Ok(Found::Folder { empty })
    } else if meta.is_file() {
        Ok(Found::File {
            bytes: fs::read(&path)?,
            exec: executable(&meta),
        })
    } else {
        Ok(Found::Special)
    }
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}

/// Whether the disk already has what an end holds. Any folder will do for a submodule, and the
/// executable bit counts only with `modes`.
fn same(now: &Found, end: &Found, modes: bool) -> bool {
    match (now, end) {
        (Found::Folder { .. }, Found::Submodule) => true,
        (Found::File { bytes, exec }, Found::File { bytes: b, exec: e }) => {
            bytes == b && (!modes || exec == e)
        }
        _ => now == end,
    }
}

/// Whether every changed path already is what `local` holds there. Needs only `local`'s end.
fn all_at_local(top: &Path, changes: &[Change], old: &End, modes: bool) -> Result<bool, GitError> {
    for change in changes {
        let rel = rel_path(&change.path)?;
        let now = look(top, &rel)?;
        let there = match change.old {
            // A folder here holds files of my own end, or is no work of the move.
            Side::Absent => match now {
                Found::Absent | Found::Behind(_) | Found::Folder { empty: false } => true,
                Found::Folder { empty: true } => change.new != Side::Submodule,
                _ => false,
            },
            side => same(&now, &old.found(side, &rel)?, modes),
        };
        if !there {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Git's `path` as one of this system's, refused unless it stays inside the user's files.
fn rel_path(path: &[u8]) -> Result<PathBuf, GitError> {
    let refused = || {
        let name = String::from_utf8_lossy(path);
        cannot(&format!("{name} is no file name on this computer"))
    };
    #[cfg(unix)]
    let rel = PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path));
    #[cfg(not(unix))]
    let rel = PathBuf::from(std::str::from_utf8(path).map_err(|_| refused())?);
    let inside = rel.components().next().is_some()
        && rel.components().all(|part| match part {
            Component::Normal(name) => !name.eq_ignore_ascii_case(".git"),
            _ => false,
        });
    if inside { Ok(rel) } else { Err(refused()) }
}

/// Point the index at `local` again; no file is written, and sparse marks stay.
fn read_tree_reset(top: &Path, local: &str, options: &GitOptions) -> Result<(), GitError> {
    let args = [
        "-c",
        "submodule.recurse=false",
        "read-tree",
        "--reset",
        local,
    ];
    write(&args, top, options)
}

/// Delete the move ref while it still holds `id`.
fn drop_ref(cwd: &Path, id: &str, options: &GitOptions) -> Result<(), GitError> {
    write(&["update-ref", "-d", MOVE_REF, id], cwd, options)
}

/// One call that changes the repository; a refusal naming a lock is `Busy`.
fn write(args: &[&str], cwd: &Path, options: &GitOptions) -> Result<(), GitError> {
    let out = run::git_write(args, &[], cwd, options)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(out.failed(args)),
    }
}

/// `rel` as the user reads it, with `/` on every platform.
fn shown(rel: &Path) -> String {
    let text = rel.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

/// The text of every failed undo.
fn unfinished(what: &str, advice: &str) -> GitError {
    let what = what.trim().trim_end_matches('.');
    GitError::Unfinished(format!(
        "A team pull was interrupted, and {what}. Nothing is lost. {advice}, then try again."
    ))
}

/// Git, or the repository, does not allow the undo; `why` is git's text.
fn cannot(why: &str) -> GitError {
    unfinished(
        &format!("it could not be undone: {}", redact_url(why.trim())),
        "Fix this",
    )
}

/// Another git holds `lock`, or a killed one left it.
fn locked(lock: &Path) -> GitError {
    unfinished(
        &format!("git's lock {} is still there", lock.display()),
        "Delete it if no git process is running",
    )
}

/// The file at `rel` cannot be read, removed or written.
fn stuck(rel: &Path, why: &io::Error) -> GitError {
    unfinished(
        &format!("{} could not be put back: {why}", shown(rel)),
        "Close programs that use it and check the free space",
    )
}

#[cfg(test)]
mod tests {
    use super::super::testbed::Bed;
    use super::*;
    use std::fs;
    use std::io;

    /// `main` at the first commit, and the ref a started move to `target` leaves.
    fn started(bed: &Bed, local: &str, target: &str) {
        bed.git(&["reset", "-q", "--hard", local]);
        let tree = format!("{target}^{{tree}}");
        let id = bed.git(&["commit-tree", &tree, "-p", local, "-p", target, "-m", "x"]);
        bed.git(&["update-ref", MOVE_REF, id.trim()]);
    }

    fn marked(bed: &Bed) -> bool {
        !bed.git(&["for-each-ref", MOVE_REF]).is_empty()
    }

    fn unfinished(got: Result<(), GitError>) -> String {
        match got {
            Err(GitError::Unfinished(text)) => text,
            other => panic!("expected Unfinished, got {other:?}"),
        }
    }

    #[test]
    fn a_disk_without_locks_goes_ahead_and_a_busy_lock_does_not() {
        let file = || tempfile::tempfile().unwrap();
        let none = Polled::Unsupported(io::Error::from(io::ErrorKind::Unsupported));
        assert!(matches!(hold(none, file()), Ok(None)));
        assert!(matches!(hold(Polled::Busy, file()), Err(text) if text == BUSY));
        assert!(matches!(hold(Polled::Held, file()), Ok(Some(_))));
    }

    #[test]
    fn a_finished_move_only_drops_the_ref() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old\n"))]);
        let target = bed.commit(&[("a.txt", Some("new\n"))]);
        started(&bed, &local, &target);
        bed.git(&["reset", "-q", "--hard", &target]);
        bed.write("a.txt", "ne");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!marked(&bed));
        assert_eq!((bed.head(), bed.read("a.txt")), (target, "ne".to_owned()));
    }

    #[test]
    fn a_move_that_touched_nothing_settles_without_the_targets_end() {
        let bed = Bed::new();
        let local = bed.commit(&[
            (".gitattributes", Some("*.bad filter=need\n")),
            ("a.txt", Some("old\n")),
        ]);
        let target = bed.commit(&[("a.txt", Some("new\n")), ("x.bad", Some("x\n"))]);
        started(&bed, &local, &target);
        // Only the target holds a file this filter fails on.
        bed.git(&["config", "filter.need.required", "true"]);
        bed.git(&["config", "filter.need.smudge", "exit 1"]);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!marked(&bed));
        assert_eq!(
            (bed.status(), bed.read("a.txt")),
            (String::new(), "old\n".into())
        );
    }

    #[test]
    fn outside_a_repository_there_is_nothing_to_settle() {
        let bed = Bed::new();
        settle_move(bed.dir(), &bed.opts).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_git_keeps_its_own_error() {
        let bed = Bed::new();
        let opts = bed.opts.clone().env("PATH", bed.dir().join("home"));
        let got = settle_move(&bed.root, &opts);
        assert!(
            matches!(&got, Err(GitError::Io(e)) if e.kind() == io::ErrorKind::NotFound),
            "{got:?}"
        );
    }

    #[test]
    fn a_git_lock_is_named_and_nothing_is_touched() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old text\n"))]);
        let target = bed.commit(&[("a.txt", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("a.txt", "new te");
        bed.write(".git/index.lock", "");
        let text = unfinished(settle_move(&bed.root, &bed.opts));
        assert!(
            text.starts_with("A team pull was interrupted, and git's lock "),
            "{text}"
        );
        let end = "index.lock is still there. Nothing is lost. \
                   Delete it if no git process is running, then try again.";
        assert!(text.ends_with(end), "{text}");
        assert_eq!(bed.read("a.txt"), "new te");
        assert!(marked(&bed));
    }

    // Nothing checks this lock beforehand, so the refusal comes from the very last git call.
    #[test]
    fn a_ref_that_cannot_be_dropped_is_unfinished_too() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old\n"))]);
        let target = bed.commit(&[("a.txt", Some("new\n"))]);
        let lock = format!(".git/{MOVE_REF}.lock");
        for finished in [false, true] {
            started(&bed, &local, &target);
            if finished {
                bed.git(&["reset", "-q", "--hard", &target]);
            }
            bed.write(&lock, "");
            let text = unfinished(settle_move(&bed.root, &bed.opts));
            assert!(text.contains("apinata-move.lock is still there"), "{text}");
            assert!(marked(&bed));
            fs::remove_file(bed.root.join(&lock)).unwrap();
            settle_move(&bed.root, &bed.opts).unwrap();
            assert!(!marked(&bed));
        }
    }
}
