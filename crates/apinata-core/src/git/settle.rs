//! Undoing a team pull that was cut off while git wrote files. A ref names both ends of every
//! such move, so what git left half written is told apart from what the user saved since.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use super::rebase::clear_folders;
use super::repo_lock::{FileLock, Polled, REPO_LOCK_WAIT, git_dir, poll_lock};
use super::run::{self, Place};
use super::stream::{CancelFlag, StreamError, git_stream_at};
use super::sync::{current_branch, known_lock};
use super::write::write_timeout;
use super::{GitError, GitOptions, SyncError, redact_url};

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
    /// Only on disk: this parent of the path is a link, no folder, or another repository.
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
    if !stands(top, local, options)? {
        return drop_ref(top, id, options);
    }
    let modes = file_modes(top, options)?;
    let changes = changes(top, local, target, options).map_err(|e| cannot(&e))?;
    let side = |new: bool| -> Vec<&[u8]> {
        let on = |c: &&Change| {
            let side = if new { c.new } else { c.old };
            matches!(side, Side::File | Side::Link)
        };
        changes
            .iter()
            .filter(on)
            .map(|c| c.path.as_slice())
            .collect()
    };
    let old = write_end(top, lock, local, &side(false), options).map_err(|e| cannot(&e))?;
    // An end git cannot write must not block when the move never touched a file.
    let new = if all_at_local(top, &changes, &old, modes)? {
        None
    } else {
        let new = write_end(top, lock, target, &side(true), options).map_err(|e| cannot(&e))?;
        // Filters ran for as long as they liked, and HEAD may have moved meanwhile.
        if !stands(top, local, options)? {
            return drop_ref(top, id, options);
        }
        put_back(top, &changes, &old, &new, modes)?;
        Some(new)
    };
    if !stands(top, local, options)? {
        return match new {
            None => drop_ref(top, id, options),
            Some(_) => Err(unfinished(
                "another program switched or committed while its files were put back",
                "Compare the changed files with the last commit",
            )),
        };
    }
    read_tree_reset(top, local, options)?;
    // The ref goes before the folders, which drop here.
    drop_ref(top, id, options)?;
    drop((old, new));
    name_foreign(top, &changes);
    Ok(())
}

/// Whether HEAD is still at `local`. An error when another git holds a lock that a write here
/// needs, or when nobody can tell.
fn stands(top: &Path, local: &str, options: &GitOptions) -> Result<bool, GitError> {
    if head_id(top, options)? != local {
        return Ok(false);
    }
    let branch = match current_branch(top, options) {
        Ok(name) => Some(name),
        Err(SyncError::Detached) => None,
        Err(e) => return Err(cannot(&e.to_string())),
    };
    match known_lock(top, branch.as_deref(), options) {
        Ok(None) => Ok(true),
        Ok(Some(held)) => Err(locked(&held)),
        Err(why) => Err(cannot(&why)),
    }
}

/// Log the files of the target that were left alone because they lie in another repository.
fn name_foreign(top: &Path, changes: &[Change]) {
    for change in changes.iter().filter(|c| c.old == Side::Absent) {
        if let Ok(rel) = rel_path(&change.path)
            && let Ok(Some(_)) = repository_above(top, &rel)
            && top.join(&rel).symlink_metadata().is_ok()
        {
            tracing::warn!(
                path = %shown(&rel),
                "left alone while a team pull was undone: it lies in another repository"
            );
        }
    }
}

/// The id the move ref holds, `None` without one. A git that fails here has no repository or
/// refuses this one, which the caller's own git call reports.
fn read_ref(root: &Path, options: &GitOptions) -> Result<Option<String>, GitError> {
    // Not `rev-parse`, which would also take a tag or branch of this name that a fetch brought.
    printed_id(&["show-ref", "--verify", "--hash", MOVE_REF], root, options)
}

/// The full id `name` resolves to; `None` when git fails or prints anything but an id.
fn full_id(cwd: &Path, name: &str, options: &GitOptions) -> Result<Option<String>, GitError> {
    printed_id(&["rev-parse", "--verify", "-q", name], cwd, options)
}

fn printed_id(args: &[&str], cwd: &Path, options: &GitOptions) -> Result<Option<String>, GitError> {
    let out = run::git(args, cwd, options)?;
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
    // One line ending and no more: a folder's name may end in one too.
    let text = text.strip_suffix('\n').unwrap_or(&text);
    Ok(PathBuf::from(text))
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

/// What is on disk at `rel`, a path only the target has. In another repository's folder nothing
/// is the move's.
fn look_added(top: &Path, rel: &Path) -> Result<Found, GitError> {
    let above = repository_above(top, rel).map_err(|e| stuck(rel, &e))?;
    above.map_or_else(|| look(top, rel), |folder| Ok(Found::Behind(folder)))
}

/// The first folder above `rel`, below the top, that holds a `.git` of its own.
fn repository_above(top: &Path, rel: &Path) -> io::Result<Option<PathBuf>> {
    let parents = rel.ancestors().skip(1);
    for parent in parents.take_while(|p| !p.as_os_str().is_empty()) {
        match top.join(parent).join(".git").symlink_metadata() {
            Ok(_) => return Ok(Some(parent.to_path_buf())),
            Err(e) if not_there(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Whether nothing is at the path that was asked for; a file above it means the same.
fn not_there(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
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
        let there = match change.old {
            // A folder here holds files of my own end, or is no work of the move.
            Side::Absent => match look_added(top, &rel)? {
                Found::Absent | Found::Behind(_) | Found::Folder { empty: false } => true,
                Found::Folder { empty: true } => change.new != Side::Submodule,
                _ => false,
            },
            side => same(&look(top, &rel)?, &old.found(side, &rel)?, modes),
        };
        if !there {
            return Ok(false);
        }
    }
    Ok(true)
}

/// What to do with a path of the move.
enum Step {
    Undo,
    Leave,
    /// This path, the user's own, stands where my end must return.
    InTheWay(PathBuf),
}

/// What the undo does at `rel`, where the disk has `now` and the ends hold `mine` and `theirs`.
/// Anything that git cannot have left there is a save and stays.
fn judge(now: &Found, rel: &Path, mine: &Found, theirs: &Found, modes: bool) -> Step {
    if same(now, mine, modes) {
        return Step::Leave;
    }
    let written = |end: &Found| matches!(end, Found::File { .. } | Found::Link(_));
    let starts = |end: &Found, start: &[u8]| matches!(end, Found::File { bytes, .. } if bytes.starts_with(start));
    let undo = match now {
        Found::Behind(parent) => return Step::InTheWay(parent.clone()),
        Found::Absent => true,
        // Git empties a file before it writes it, so no end has to hold one.
        Found::File { bytes, .. } if bytes.is_empty() => written(mine) || written(theirs),
        Found::File { bytes, .. } => starts(mine, bytes) || starts(theirs, bytes),
        Found::Link(_) => now == theirs,
        Found::Folder { empty: true } => written(mine) || *theirs == Found::Submodule,
        Found::Folder { empty: false } if written(mine) => {
            return Step::InTheWay(rel.to_path_buf());
        }
        Found::Folder { empty: false } | Found::Special | Found::Submodule => false,
    };
    if undo { Step::Undo } else { Step::Leave }
}

/// Put every changed path back to what `local` holds there, except where the user saved since.
fn put_back(
    top: &Path,
    changes: &[Change],
    old: &End,
    new: &End,
    modes: bool,
) -> Result<(), GitError> {
    // The target's own paths go first, so the folder or name of a returning file is free.
    for change in changes
        .iter()
        .filter(|c| c.new != Side::Absent && c.old == Side::Absent)
    {
        let rel = rel_path(&change.path)?;
        let theirs = new.found(change.new, &rel)?;
        // Looked at again right here: a save since the first comparison must stay.
        let now = look_added(top, &rel)?;
        match judge(&now, &rel, &Found::Absent, &theirs, modes) {
            Step::Undo => remove(top, &rel)?,
            Step::Leave => {}
            // Behind a link, a file or another repository nothing is the move's, and no folder there is ours to remove.
            Step::InTheWay(_) => continue,
        }
        remove_empty_parents(top, &rel);
    }
    for change in changes.iter().filter(|c| c.old != Side::Absent) {
        let rel = rel_path(&change.path)?;
        let (mine, theirs) = (old.found(change.old, &rel)?, new.found(change.new, &rel)?);
        match judge(&look(top, &rel)?, &rel, &mine, &theirs, modes) {
            Step::Undo => restore(top, &rel, &mine)?,
            Step::Leave => {}
            Step::InTheWay(path) => return Err(in_the_way(&path)),
        }
    }
    Ok(())
}

/// Remove the file, link or empty folder at `rel`; a folder with files in it is refused.
fn remove(top: &Path, rel: &Path) -> Result<(), GitError> {
    let path = top.join(rel);
    let removed = match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::remove_dir(&path),
        // On Windows a link to a folder is removed as a folder.
        Ok(meta) if cfg!(windows) && meta.is_symlink() => {
            fs::remove_file(&path).or_else(|_| fs::remove_dir(&path))
        }
        Ok(_) => fs::remove_file(&path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(stuck(rel, &e)),
        _ => Ok(()),
    }
}

/// Remove the folders above `rel` that hold nothing any more, up to but never the top.
fn remove_empty_parents(top: &Path, rel: &Path) {
    let parents = rel.ancestors().skip(1);
    for parent in parents.take_while(|p| !p.as_os_str().is_empty()) {
        match fs::remove_dir(top.join(parent)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            // A folder with anything in it is not removed, which ends the walk.
            Err(_) => return,
        }
    }
}

/// Remove what is at `rel` and put `mine` there: a file, a link, or a submodule's empty folder.
fn restore(top: &Path, rel: &Path, mine: &Found) -> Result<(), GitError> {
    remove(top, rel)?;
    put(&top.join(rel), mine).map_err(|e| stuck(rel, &e))
}

/// Make `mine` at `path`, where nothing may be; what has appeared there since is not replaced.
fn put(path: &Path, mine: &Found) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match mine {
        Found::File { bytes, exec } => {
            let mut file = create(path, *exec)?;
            file.write_all(bytes)?;
            // On disk before the ref goes, or a power cut could leave it empty with no record.
            file.sync_all()
        }
        Found::Link(text) => link(text, path),
        Found::Submodule => fs::create_dir(path),
        // An end holds none of these.
        Found::Absent | Found::Folder { .. } | Found::Special | Found::Behind(_) => Ok(()),
    }
}

/// A new file at `path` with git's mode under the user's umask.
fn create(path: &Path, exec: bool) -> io::Result<File> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, if exec { 0o777 } else { 0o666 });
    #[cfg(not(unix))]
    let _ = exec;
    options.open(path)
}

#[cfg(unix)]
fn link(text: &Path, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(text, path)
}

/// Windows has two kinds of link, and like git this asks what the text leads to.
#[cfg(windows)]
fn link(text: &Path, path: &Path) -> io::Result<()> {
    let leads_to = path.parent().unwrap_or(path).join(text);
    if leads_to.is_dir() {
        std::os::windows::fs::symlink_dir(text, path)
    } else {
        std::os::windows::fs::symlink_file(text, path)
    }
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

/// Write the target's end once, so a commit git cannot check out fails before anything moves.
pub(super) fn prove(
    root: &Path,
    lock: &MoveLock,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<(), String> {
    let top = &top_folder(root, opts).map_err(|e| e.to_string())?;
    let changes = changes(top, local, target, opts)?;
    let paths: Vec<&[u8]> = changes
        .iter()
        .filter(|c| matches!(c.new, Side::File | Side::Link))
        .map(|c| c.path.as_slice())
        .collect();
    write_end(top, lock, target, &paths, opts).map(drop)
}

/// Record both ends; fails when a move is already recorded. Returns the ref's id.
pub(super) fn make_ref(
    root: &Path,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<String, GitError> {
    let tree = format!("{target}^{{tree}}");
    let args = [
        "commit-tree",
        "-p",
        local,
        "-p",
        target,
        "-m",
        "A team pull moves the files between these two commits",
        &tree,
    ];
    // An identity of its own: the user's may be missing, and nobody ever sees this commit.
    let identity = ["user.name=Apinata", "user.email=apinata@localhost"];
    let out = run::git_write(&args, &identity, root, opts)?;
    if !out.status.success() {
        return Err(out.failed(&args));
    }
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    // The empty old value makes git refuse when the ref exists.
    write(&["update-ref", "--no-deref", MOVE_REF, &id, ""], root, opts)?;
    Ok(id)
}

/// Delete the move ref while it still holds `id`.
pub(super) fn drop_ref(cwd: &Path, id: &str, options: &GitOptions) -> Result<(), GitError> {
    write(
        &["update-ref", "--no-deref", "-d", MOVE_REF, id],
        cwd,
        options,
    )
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

/// The user's own file, link or folder at `rel` is where a file of my end must return.
fn in_the_way(rel: &Path) -> GitError {
    unfinished(
        &format!("{} is in the way of a file that must come back", shown(rel)),
        "Move it away",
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

    // The filter saves over `x` while git writes the target's end, after the first comparison.
    #[cfg(unix)]
    #[test]
    fn a_path_changed_since_the_first_comparison_stays() {
        let bed = Bed::new();
        let base = [
            (".gitattributes", Some("k.trig filter=save\n")),
            ("k.trig", Some("mine\n")),
            ("x", Some("old text\n")),
        ];
        let local = bed.commit(&base);
        let target = bed.commit(&[("k.trig", Some("theirs\n")), ("x", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("x", "new te");
        let script = format!(
            "#!/bin/sh\ntext=$(cat)\necho \"$text\"\n[ \"$text\" = theirs ] && echo saved > '{}'\nexit 0\n",
            bed.root.join("x").display()
        );
        let filter = bed.dir().join("filter.sh");
        fs::write(&filter, script).unwrap();
        let smudge = format!("sh '{}'", filter.display());
        bed.git(&["config", "filter.save.smudge", &smudge]);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("x"), "saved\n");
        assert_eq!(bed.read("k.trig"), "mine\n");
        assert!(!marked(&bed));
    }

    /// Runs `sh` lines from a filter on `k.trig`, when git writes the target's end of it.
    #[cfg(unix)]
    fn while_the_target_is_written(bed: &Bed, lines: &str) {
        let script = format!(
            "text=$(cat)\necho \"$text\"\n[ \"$text\" = theirs ] || exit 0\n\
             [ -e '{0}' ] && exit 0\n: > '{0}'\n\
             unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX\ncd '{1}' || exit 1\n{lines}\n",
            bed.dir().join("done").display(),
            bed.root.display()
        );
        let filter = bed.dir().join("filter.sh");
        fs::write(&filter, script).unwrap();
        let smudge = format!("sh '{}'", filter.display());
        bed.git(&["config", "filter.save.smudge", &smudge]);
    }

    #[cfg(unix)]
    #[test]
    fn a_head_that_moves_before_a_file_is_touched_ends_the_undo() {
        let bed = Bed::new();
        let local = bed.commit(&[
            (".gitattributes", Some("k.trig filter=save\n")),
            ("k.trig", Some("mine\n")),
            ("x", Some("old text\n")),
        ]);
        let target = bed.commit(&[("k.trig", Some("theirs\n")), ("x", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("x", "new te");
        while_the_target_is_written(&bed, &format!("git reset -q --hard {target} >&2"));
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!((bed.head(), bed.status()), (target, String::new()));
        assert_eq!(bed.read("x"), "new text\n");
        assert!(!marked(&bed));
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_taken_before_a_file_is_touched_stops_the_undo() {
        let bed = Bed::new();
        let local = bed.commit(&[
            (".gitattributes", Some("k.trig filter=save\n")),
            ("k.trig", Some("mine\n")),
            ("x", Some("old text\n")),
        ]);
        let target = bed.commit(&[("k.trig", Some("theirs\n")), ("x", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("x", "new te");
        while_the_target_is_written(&bed, ": > .git/index.lock");
        let text = unfinished(settle_move(&bed.root, &bed.opts));
        assert!(text.contains("index.lock is still there"), "{text}");
        assert_eq!(bed.read("x"), "new te");
        assert!(marked(&bed));
    }

    // The third look at HEAD is the one right before the index is reset.
    #[cfg(unix)]
    #[test]
    fn a_head_that_moves_after_files_are_put_back_leaves_the_index() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old text\n"))]);
        let target = bed.commit(&[("a.txt", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("a.txt", "new text\n");
        bed.git(&["add", "a.txt"]);
        let staged = bed.git(&["ls-files", "-s"]);
        let count = bed.dir().join("count");
        let opts = bed.with_git(&format!(
            "case \"$*\" in *'--verify -q HEAD') echo >> '{0}'\n\
             [ $(wc -l < '{0}') = 3 ] && \"$real\" update-ref HEAD {target};; esac",
            count.display()
        ));
        let text = unfinished(settle_move(&bed.root, &opts));
        assert!(
            text.contains("another program switched or committed"),
            "{text}"
        );
        assert_eq!(bed.git(&["ls-files", "-s"]), staged);
        assert_eq!(bed.head(), target);
        assert!(marked(&bed));
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_that_cannot_be_looked_up_stops_the_undo() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old text\n"))]);
        let target = bed.commit(&[("a.txt", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("a.txt", "new te");
        let opts = bed.with_git("case \"$*\" in *--git-path*) exit 1;; esac");
        let text = unfinished(settle_move(&bed.root, &opts));
        assert!(
            text.contains("git did not say where its locks are"),
            "{text}"
        );
        assert_eq!(bed.read("a.txt"), "new te");
        assert!(marked(&bed));
    }

    #[test]
    fn a_fetched_tag_or_branch_of_that_name_is_no_move() {
        for kind in ["tags", "heads"] {
            for two_parents in [false, true] {
                let bed = Bed::new();
                let local = bed.commit(&[("a.txt", Some("old text\n"))]);
                let target = bed.commit(&[("a.txt", Some("new text\n")), ("n", Some("n\n"))]);
                let name = format!("refs/{kind}/{MOVE_REF}");
                started(&bed, &local, &target);
                let both = bed.git(&["rev-parse", MOVE_REF]);
                bed.git(&["update-ref", "-d", MOVE_REF]);
                let id = if two_parents { both.trim() } else { &target };
                let origin = bed.dir().join("origin");
                let origin = origin.to_str().unwrap();
                bed.git(&["clone", "-q", "--bare", ".", origin]);
                bed.git(&["-C", origin, "update-ref", &name, id]);
                bed.git(&["fetch", "-q", origin, &format!("{name}:{name}")]);
                // Both hold the target's text, as a half-done move would.
                bed.write("a.txt", "new text\n");
                bed.write("n", "n\n");
                settle_move(&bed.root, &bed.opts).unwrap();
                let what = format!("{kind}, two parents: {two_parents}");
                assert_eq!(bed.read("a.txt"), "new text\n", "{what}");
                assert_eq!(bed.status(), " M a.txt\n?? n\n", "{what}");
                assert_eq!(bed.git(&["rev-parse", &name]).trim(), id, "{what}");
            }
        }
    }

    #[test]
    fn a_ref_that_points_at_a_branch_goes_alone() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old\n"))]);
        let target = bed.commit(&[("a.txt", Some("new\n"))]);
        started(&bed, &local, &target);
        let id = bed.git(&["rev-parse", MOVE_REF]);
        bed.git(&["update-ref", "refs/heads/keep", id.trim()]);
        bed.git(&["update-ref", "-d", MOVE_REF]);
        bed.git(&["symbolic-ref", MOVE_REF, "refs/heads/keep"]);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!marked(&bed));
        assert_eq!(
            bed.git(&["for-each-ref", "refs/heads/keep"])
                .lines()
                .count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_whose_name_ends_in_a_line_break_is_settled() {
        let mut bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old text\n"))]);
        let target = bed.commit(&[("a.txt", Some("new text\n"))]);
        started(&bed, &local, &target);
        let root = bed.dir().join("repo\n");
        fs::rename(&bed.root, &root).unwrap();
        bed.root = root;
        bed.write("a.txt", "new te");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("a.txt"), "old text\n");
        assert!(!marked(&bed));
    }

    /// Every warning `f` logs on this thread, as text.
    fn warnings(f: impl FnOnce()) -> String {
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing::span::{Attributes, Id, Record};

        #[derive(Clone, Default)]
        struct Log(Arc<Mutex<String>>);
        impl Visit for Log {
            fn record_debug(&mut self, _: &Field, value: &dyn std::fmt::Debug) {
                self.0.lock().unwrap().push_str(&format!("{value:?}\n"));
            }
        }
        impl tracing::Subscriber for Log {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }
            fn record(&self, _: &Id, _: &Record<'_>) {}
            fn record_follows_from(&self, _: &Id, _: &Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                event.record(&mut self.clone());
            }
            fn enter(&self, _: &Id) {}
            fn exit(&self, _: &Id) {}
        }
        let log = Log::default();
        tracing::subscriber::with_default(log.clone(), f);
        log.0.lock().unwrap().clone()
    }

    // The target turns the submodule `sub` into ordinary files. They are the same as the ones
    // checked out in it, which belong to that repository.
    #[test]
    fn files_inside_another_repository_stay() {
        for cut in [false, true] {
            let bed = Bed::new();
            bed.git(&["init", "-q", "sub"]);
            bed.write("sub/a", "same\n");
            bed.git(&["-C", "sub", "add", "a"]);
            let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
            bed.git(&[&["-C", "sub"], &who[..], &["commit", "-q", "-m", "a"]].concat());
            let local = bed.commit(&[("x", Some("old text\n"))]);
            let blob = |text: &str| {
                bed.write("../blob", text);
                let id = bed.git(&["hash-object", "-w", "--no-filters", "../blob"]);
                id.trim().to_owned()
            };
            let (a, x) = (blob("same\n"), blob("new text\n"));
            bed.git(&["update-index", "--force-remove", "sub"]);
            for (id, path) in [(a, "sub/a"), (x, "x")] {
                let entry = format!("100644,{id},{path}");
                bed.git(&["update-index", "--add", "--cacheinfo", &entry]);
            }
            let tree = bed.git(&["write-tree"]);
            let target = bed.git(&["commit-tree", tree.trim(), "-p", &local, "-m", "files"]);
            // The index is at `local` first, or the reset would delete the files itself.
            bed.git(&["read-tree", &local]);
            started(&bed, &local, target.trim());
            if cut {
                bed.write("x", "new te");
            }
            let log = warnings(|| settle_move(&bed.root, &bed.opts).unwrap());
            assert_eq!(bed.read("sub/a"), "same\n", "cut: {cut}");
            assert_eq!(bed.git(&["-C", "sub", "status", "--porcelain"]), "");
            assert_eq!(
                (bed.read("x"), bed.status()),
                ("old text\n".into(), String::new())
            );
            assert!(!marked(&bed));
            assert!(
                log.contains("sub/a"),
                "the file left alone is named: {log:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_case_only_rename_is_undone() {
        let bed = Bed::new();
        let local = bed.commit(&[("Name.yml", Some("n\n"))]);
        // Built without the index, which on this disk may treat both names as one.
        let lines = bed
            .git(&["ls-tree", &local])
            .replace("Name.yml", "name.yml");
        let out = run::git_input(&["mktree"], lines.into_bytes(), &bed.root, &bed.opts).unwrap();
        let tree = String::from_utf8(out.stdout).unwrap();
        let target = bed.git(&["commit-tree", tree.trim(), "-p", &local, "-m", "x"]);
        started(&bed, &local, target.trim());
        fs::rename(bed.root.join("Name.yml"), bed.root.join("name.yml")).unwrap();
        settle_move(&bed.root, &bed.opts).unwrap();
        let names: Vec<_> = fs::read_dir(&bed.root)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(names.contains(&"Name.yml".to_owned()), "{names:?}");
        assert!(!marked(&bed));
    }

    #[cfg(windows)]
    #[test]
    fn a_held_file_is_unfinished_and_the_next_call_completes() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old text\n"))]);
        let target = bed.commit(&[("a.txt", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("a.txt", "new te");
        // 1 is FILE_SHARE_READ: others may read, not write or delete.
        let open = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(bed.root.join("a.txt"));
        let holder = open.unwrap();
        let text = unfinished(settle_move(&bed.root, &bed.opts));
        assert!(text.contains("a.txt could not be put back: "), "{text}");
        assert!(marked(&bed));
        drop(holder);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("a.txt"), "old text\n");
    }
}
