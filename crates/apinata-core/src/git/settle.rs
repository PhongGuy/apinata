//! Undoing a pull or a branch switch that was cut off while git wrote files, and finishing a switch
//! that could not write one. A ref names both ends of every such move, so what git left half written
//! is told apart from what the user saved since.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::Duration;

use tempfile::TempDir;

use super::dotenv::{hide_dotenv, in_git};
use super::filters::{self, Filters};
use super::own_files::path_list;
use super::rebase::clear_folders;
use super::repo_lock::{FileLock, Polled, REPO_LOCK_WAIT, git_dir, poll_lock};
use super::run::{self, Place};
use super::stream::{CancelFlag, StreamError, git_stream_at};
use super::sync::{current_branch, known_lock};
use super::twins;
use super::write::write_timeout;
use super::{Advice, GitError, GitOptions, SyncError, redact_url};

/// The ref that a move holds from before it touches a file until it is done. Git keeps one per
/// worktree, and its two parents keep both ends from being collected.
pub(super) const MOVE_REF: &str = "refs/worktree/apinata-move";
/// The record of a finished move that still waits for files: first the commit the move ref held,
/// then one whose ends differ only at those files. A ref of its own, so nothing takes it for a move
/// to undo.
const LEFT_REF: &str = "refs/worktree/apinata-left";
const LOCK: &str = "apinata-move.lock";
/// What the commit in the move ref says of itself: a move as git makes it, or one that
/// [`turn_round`] made.
const MOVE: &str = "The files move between these two commits";
const TURNED: &str = "These files have yet to be written";
/// How the names of the folders in the git dir start that an end is written to.
pub(super) const FOLDER: &str = "apinata-move-";
pub(super) const BUSY: &str = "Another Apinata window or command is finishing a pull or a branch switch here. \
     Try again in a moment.";

/// The call that lists where two commits differ, with modes and ids.
const RAW_DIFF: [&str; 6] = [
    "diff-tree",
    "-r",
    "-z",
    "--raw",
    "--no-renames",
    "--ignore-submodules=none",
];

/// The lock a move and its undo hold; `dir` is the absolute git dir it lies in.
pub(super) struct MoveLock {
    pub(super) dir: PathBuf,
    _held: Option<FileLock>,
}

/// One end of a move as git writes it: an index and, in numbered folders, the paths asked for.
/// Names that this disk may take for one lie in different folders.
pub(super) struct End {
    folder: TempDir,
    layers: HashMap<Vec<u8>, usize>,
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
    /// Git's id of what `old` holds; empty when `kept`.
    old_id: String,
    new: Side,
    /// Both ends hold the same here, but a path only the target has may take its place on disk.
    kept: bool,
}

/// Work of the user's in the index that no commit holds yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Open {
    Merge,
    Conflicts,
}

/// Paths of `local` by the entry of the disk each leads to.
type Entries<'a> = HashMap<twins::Entry, Vec<&'a Path>>;

/// Both ends of a move: the undo puts back what `local` has where the move left what `target` has.
#[derive(Clone, Copy)]
struct Ends<'a> {
    local: &'a str,
    target: &'a str,
    /// Only for a move that was turned round: the commit that the switch came from. Its rules and
    /// filters wrote the old files, while `target` only names them.
    from: Option<&'a str>,
}

impl<'a> Ends<'a> {
    /// The commit whose files the move may have left on disk.
    fn source(&self) -> &'a str {
        self.from.unwrap_or(self.target)
    }
}

/// What an undo goes through.
struct Work {
    changes: Vec<Change>,
    /// By lower case: the paths only the target has, as places in `changes`.
    added: HashMap<String, Vec<usize>>,
    /// The paths of `local` that are submodules, whose folders stay also when empty.
    submodules: Vec<PathBuf>,
    /// The paths of `local` by lower case.
    tracked: HashMap<String, Vec<PathBuf>>,
    /// Whether the disk ignores case.
    folds: bool,
    /// Whether a path only the target has is not plain ASCII.
    accented: bool,
    /// The move was turned round: it only writes, and takes no file that `local` lacks.
    turned: bool,
}

/// What is at a path, on an end or on disk. Never read through a link.
#[derive(Clone, PartialEq, Eq)]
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

/// Whether `text` is the error of a call that met the lock of another window's or command's move.
pub(crate) fn is_locked_out(text: &str) -> bool {
    text == BUSY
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

/// A move ref or the record of a finished move: its commit, with that commit's parents.
struct Record {
    name: &'static str,
    id: String,
    parents: Vec<String>,
    /// Whether [`turn_round`] made it.
    turned: bool,
}

impl Record {
    /// Where the move started and where it was going.
    fn ends(&self) -> Result<(&str, &str), GitError> {
        match self.parents.as_slice() {
            [local, target] => Ok((local, target)),
            _ => Err(GitError::Malformed(format!(
                "{} does not name both versions",
                self.name
            ))),
        }
    }
}

/// What the refs of a repository say about its moves.
struct Records {
    /// The finished move that still waits for files.
    left: Option<Record>,
    /// The move that was cut off, or that finished but was never closed.
    moving: Option<Record>,
}

/// What a settling call could not do, each with the reason.
pub(super) struct Waits {
    /// The move that is still half done.
    pub(super) moving: Option<Waiting>,
    /// The old files of a finished move, or only its record.
    pub(super) old: Option<GitError>,
}

/// Why a move goes no further.
pub(super) struct Waiting {
    /// Whether it is a switch that git finished and [`turn_round`] put on record.
    turned: bool,
    /// The files of such a switch that are not written, as git's paths; `None` when not known.
    pub(super) files: Option<Vec<Vec<u8>>>,
    error: GitError,
}

impl Waiting {
    /// `error` came before anyone could look at the switch, which had not written `files`.
    pub(super) fn unseen(error: GitError, files: Option<Vec<Vec<u8>>>) -> Self {
        Self {
            turned: true,
            files,
            error,
        }
    }

    /// What is wrong and what to do, for a text that says by itself what waits and which files.
    pub(super) fn reason(&self) -> String {
        let text = redact_url(&self.error.to_string());
        let Some(what) = text.strip_prefix(INTERRUPTED) else {
            return text;
        };
        let way_out = what.rfind(SAFE).filter(|_| what.contains(STUCK));
        match (way_out, &self.files) {
            (Some(_), None) => format!("{SAFE}Try again."),
            // The files are named already.
            (Some(at), Some(_)) => what[at..].to_owned(),
            (None, _) => format!("What stopped it: {what}"),
        }
    }

    /// The error of a call that has to wait for this move.
    fn into_error(self) -> GitError {
        let GitError::Unfinished(text) = &self.error else {
            return self.error;
        };
        let Some(what) = text.strip_prefix(INTERRUPTED).filter(|_| self.turned) else {
            return self.error;
        };
        let state = match self.files.as_deref() {
            Some([]) => "Apinata still has to finish it here".to_owned(),
            Some(files) => format!("{NOT_WRITTEN}: {}", shown_list(files)),
            None => "git could not say whether every file was written here".to_owned(),
        };
        GitError::Unfinished(format!(
            "The last branch switch is done, but {state}. What stopped it: {what} Apinata then \
             finishes the switch."
        ))
    }
}

/// Git's `paths` as the user reads them, in one line.
pub(super) fn shown_list(paths: &[Vec<u8>]) -> String {
    let shown = |path: &Vec<u8>| match rel_path(path) {
        Ok(rel) => shown(&rel),
        Err(_) => String::from_utf8_lossy(path).into_owned(),
    };
    path_list(&paths.iter().map(shown).collect::<Vec<_>>())
}

/// Undo a pull or a branch switch that was cut off in the repository holding `root`, so that no mix
/// of two versions is committed, write the files that a finished switch could not, and remove those
/// that a finished move could not. `Ok` means nothing is half done or left over. A file that would
/// not go is `NotRemoved`. Once a move is known, every other error is `Unfinished`, nothing is lost
/// and the next call tries again; before that git's own failures count as nothing to settle, and
/// only `Io` and `Timeout` are returned.
pub fn settle_move(root: &Path, options: &GitOptions) -> Result<(), GitError> {
    let Waits { moving, old } = settle_each(root, options)?;
    let moving = moving.map(Waiting::into_error);
    moving.or(old).map_or(Ok(()), Err)
}

/// [`settle_move`] with an answer for each of the two records. An error came before either.
pub(super) fn settle_each(root: &Path, options: &GitOptions) -> Result<Waits, GitError> {
    let mut waits = Waits {
        moving: None,
        old: None,
    };
    // Until a ref is known the user may never have pulled or switched here, so errors keep their
    // kind.
    let explain = match records(root, options)? {
        Records { left: Some(_), .. } => not_closed,
        Records {
            moving: Some(_), ..
        } => not_undone,
        _ => return Ok(waits),
    };
    let options = &options.clone().timeout(write_timeout(options.timeout));
    let dir = git_dir(root, options).ok_or_else(|| {
        explain(GitError::Malformed(
            "git did not name its folder".to_owned(),
        ))
    })?;
    let lock = take_lock(dir).map_err(GitError::Unfinished)?;
    // Whoever held the lock may have finished the move meanwhile.
    let Records { left, moving } = records(root, options).map_err(explain)?;
    if left.is_none() && moving.is_none() {
        return Ok(waits);
    }
    // From the top, since the removal may take the folder of a collection with it.
    let top = &top_folder(root, options).map_err(explain)?;
    // The swap makes the record first, so both with one id are a finished move too.
    let closed = matches!((&left, &moving), (Some(left), Some(moving)) if left.id == moving.id);
    let moving = moving.filter(|_| !closed);
    let clear = |left: &Record, rules: &[PathBuf]| {
        let ends = left.ends().map_err(not_closed);
        let cleared =
            ends.and_then(|ends| clear_record(top, &lock, &left.id, ends, rules, options));
        cleared.err()
    };
    if let Some(left) = &left {
        if closed {
            drop_ref(top, MOVE_REF, &left.id, options).map_err(not_closed)?;
        }
        let turned = moving.as_ref().filter(|moving| moving.turned);
        let rules = turned.map_or_else(Vec::new, |turned| old_rules(top, turned, options));
        waits.old = clear(left, &rules);
    }
    if let Some(moving) = moving {
        // An old file that is stuck must not keep the files of a switch from being written.
        if waits.old.is_some() && !moving.turned {
            return Ok(waits);
        }
        if let Err(e) = go_on(top, &lock, &moving, options) {
            waits.moving = Some(Waiting {
                turned: moving.turned,
                files: still_unwritten(top, &lock, &moving, options),
                error: not_undone(e),
            });
        } else if waits.old.is_some() {
            // The rules are the new ones by now, and they may show git an old file.
            let left = records(top, options).map_err(not_closed)?.left;
            waits.old = left.and_then(|left| clear(&left, &[]));
        }
    }
    Ok(waits)
}

/// The folders whose ignore rules the unfinished switch `turned` may still change.
fn old_rules(top: &Path, turned: &Record, options: &GitOptions) -> Vec<PathBuf> {
    let changes = turned
        .ends()
        .map(|(from, to)| changes(top, from, to, options));
    let Ok(Ok(changes)) = changes else {
        // Nobody knows, so any rule may be an old one.
        return vec![PathBuf::new()];
    };
    let rules = changes.iter().filter(|c| holds_rules(&c.path));
    let rels = rules.filter_map(|c| rel_path(&c.path).ok());
    rels.filter_map(|rel| rel.parent().map(Path::to_path_buf))
        .collect()
}

/// Those files of the unfinished switch `moving` that are not written now, as git's paths. `None`
/// for any other move, or when git can't say.
fn still_unwritten(
    top: &Path,
    lock: &MoveLock,
    moving: &Record,
    options: &GitOptions,
) -> Option<Vec<Vec<u8>>> {
    let (local, target) = moving.ends().ok().filter(|_| moving.turned)?;
    let from = full_id(top, &format!("{target}^"), options).ok()??;
    let mut files = unwritten(top, lock, &from, local, options).ok()?;
    let ours = changes(top, local, target, options).ok()?;
    files.retain(|file| ours.iter().any(|change| change.path == *file));
    Some(files)
}

/// Undo or finish the move `moving`, whichever its record asks for.
fn go_on(
    top: &Path,
    lock: &MoveLock,
    moving: &Record,
    options: &GitOptions,
) -> Result<(), GitError> {
    let (local, target) = moving.ends()?;
    let from = match moving.turned {
        true => {
            let from = full_id(top, &format!("{target}^"), options)?;
            Some(from.ok_or_else(|| cannot("git does not find the version before the switch"))?)
        }
        false => None,
    };
    let ends = Ends {
        local,
        target,
        from: from.as_deref(),
    };
    finish_ends(top, lock, &moving.id, ends, options)
}

/// Whether a finished branch switch still waits for files that could not be written.
pub(crate) fn switch_waits(root: &Path, options: &GitOptions) -> bool {
    records(root, options).is_ok_and(|r| r.moving.is_some_and(|moving| moving.turned))
}

/// The files below `root`, each joined to it, that a finished branch switch still has to write
/// here. One that is written by now can be among them. `None` when no switch waits, or when git
/// can't say.
pub fn switch_files(root: &Path, options: &GitOptions) -> Option<Vec<PathBuf>> {
    let moving = records(root, options).ok()?.moving?;
    let (local, target) = moving.ends().ok().filter(|_| moving.turned)?;
    let top = top_folder(root, options).ok()?;
    let prefix = super::show_prefix(root, options).ok()?;
    let changes = changes(&top, local, target, options).ok()?;
    let below = changes
        .iter()
        .filter_map(|c| c.path.strip_prefix(prefix.as_bytes()));
    Some(
        below
            .filter_map(|path| Some(root.join(rel_path(path).ok()?)))
            .collect(),
    )
}

/// Whether a finished move still waits for files.
pub(super) fn waiting(root: &Path, options: &GitOptions) -> Result<bool, GitError> {
    Ok(records(root, options)?.left.is_some())
}

/// Close the move `id`, which git has finished: drop its ref when nothing is left at `gone`, else
/// swap it for the record and clear. Never undoes.
pub(super) fn moved(
    top: &Path,
    lock: &MoveLock,
    id: &str,
    ends: (&str, &str),
    gone: &[PathBuf],
    options: &GitOptions,
) -> Result<(), GitError> {
    if !any_left(gone) {
        return drop_ref(top, MOVE_REF, id, options).map_err(not_closed);
    }
    swap(top, id, options).map_err(not_closed)?;
    clear_record(top, lock, id, ends, &[], options)
}

/// [`moved`] for the move `id` from `local` that ended at `head`, another commit than its record
/// names. The record is made anew first, so that it names the files this move deletes.
pub(super) fn moved_elsewhere(
    top: &Path,
    lock: &MoveLock,
    id: &str,
    local: &str,
    head: &str,
    options: &GitOptions,
) -> Result<(), GitError> {
    let new = move_commit(top, local, head, MOVE, options)?;
    let args = ["update-ref", "--no-deref", MOVE_REF, &new, id];
    write(&args, top, options)?;
    let changes = changes(top, local, head, options).map_err(|e| unlisted(&e))?;
    let gone = gone_paths(top, &changes);
    moved(top, lock, &new, (local, head), &gone, options)
}

/// Remove what the recorded move `id` left behind, then the record. An error keeps the record, cut
/// down to the files that still have to be watched. `rules` is what [`old_rules`] says.
fn clear_record(
    top: &Path,
    lock: &MoveLock,
    id: &str,
    (local, target): (&str, &str),
    rules: &[PathBuf],
    options: &GitOptions,
) -> Result<(), GitError> {
    let Err(stopped) = clear_left(top, lock, local, target, rules, options) else {
        return drop_ref(top, LEFT_REF, id, options).map_err(not_closed);
    };
    // Whatever goes wrong here, the whole record stays, and the next call tries again.
    if let Some(watch) = &stopped.watch
        && let Err(e) = narrow(top, lock, id, (local, target), watch, options)
    {
        tracing::warn!(error = %e, "the record of a finished move could not be cut down");
    }
    Err(not_closed(stopped.error))
}

/// Swap the record `id` of a finished move between `ends` for one that names only `watch`, so a
/// file that went and is put back later is nobody's but the user's.
fn narrow(
    top: &Path,
    lock: &MoveLock,
    id: &str,
    (local, target): (&str, &str),
    watch: &[Vec<u8>],
    options: &GitOptions,
) -> Result<(), GitError> {
    let end = only_at(top, lock, local, target, watch, None, options)?;
    let new = move_commit(top, local, &end, MOVE, options)?;
    write(
        &["update-ref", "--no-deref", LEFT_REF, &new, id],
        top,
        options,
    )
}

/// Record that the switch away from `local`, which the move `id` records, is not done. [`MOVE_REF`]
/// gets HEAD's commit as its start and an end that differs from it only at the files `unwritten`,
/// or at every changed and new one when that is not known, so [`settle_move`] writes HEAD's text
/// there. Old files still here that `landed`, the commit the switch went to, does not have get the
/// record of a finished move; without that commit nobody knows them. An error changed nothing.
pub(super) fn turn_round(
    top: &Path,
    lock: &MoveLock,
    id: &str,
    (local, landed): (&str, Option<&str>),
    unwritten: Option<&[Vec<u8>]>,
    options: &GitOptions,
) -> Result<(), GitError> {
    // Not `landed`: a hook may have gone on since, and a commit would change what is there now.
    let head = head_id(top, options)?;
    let listed = |to: &str| changes(top, local, to, options).map_err(|e| unlisted(&e));
    let to_head = listed(&head)?;
    let mut write: Vec<Vec<u8>> = match unwritten {
        Some(files) => files.to_vec(),
        None => {
            let there = to_head.iter().filter(|c| c.new != Side::Absent);
            there.map(|c| c.path.clone()).collect()
        }
    };
    let mut here = HashSet::new();
    for path in &write {
        if let Ok(rel) = rel_path(path) {
            here.extend(on_disk(top, &rel)?);
        }
    }
    // An old name that is the same file on this disk belongs to the file that has to be written.
    for change in deleted(&to_head) {
        if let Ok(rel) = rel_path(&change.path)
            && on_disk(top, &rel)?.is_some_and(|entry| here.contains(&entry))
        {
            write.push(change.path.clone());
        }
    }
    let written: HashSet<&Vec<u8>> = write.iter().collect();
    let mut old = Vec::new();
    let to_landed = landed.map(listed).transpose()?.unwrap_or_default();
    for change in deleted(&to_landed) {
        if let Ok(rel) = rel_path(&change.path)
            && still_there(&top.join(rel))
            && !written.contains(&change.path)
        {
            old.push(change.path.clone());
        }
    }
    let end = only_at(top, lock, &head, local, &write, Some(local), options)?;
    let turned = move_commit(top, &head, &end, TURNED, options)?;
    let mut input = String::new();
    if let Some(landed) = landed.filter(|_| !old.is_empty()) {
        let end = only_at(top, lock, local, landed, &old, None, options)?;
        let left = move_commit(top, local, &end, MOVE, options)?;
        input = format!("create {LEFT_REF} {left}\n");
    }
    input += &format!("update {MOVE_REF} {turned} {id}\n");
    update_refs(top, input, options)
}

/// A commit that is `from`, changed only at git's `paths`, where it is as in `other`: a path that
/// `other` lacks goes. So `from` and it differ at `paths` alone. It gets `parent`, if any. An error
/// when they do not differ at each of `paths`.
fn only_at(
    top: &Path,
    lock: &MoveLock,
    from: &str,
    other: &str,
    paths: &[Vec<u8>],
    parent: Option<&str>,
    options: &GitOptions,
) -> Result<String, GitError> {
    let folder = tempfile::Builder::new()
        .prefix(FOLDER)
        .tempdir_in(&lock.dir)?;
    let index = folder.path().join("index");
    let place = Place {
        index: Some(&index),
        work_tree: None,
    };
    let git = |args: &[&str], input: Option<Vec<u8>>| -> Result<Vec<u8>, GitError> {
        let out = run::git_at(args, &place, input, top, options)?;
        match out.status.success() {
            true => Ok(out.stdout),
            false => Err(out.failed(args)),
        }
    };
    let raw = git(&[&RAW_DIFF[..], &[from, other]].concat(), None)?;
    let mut wanted: HashSet<&[u8]> = paths.iter().map(Vec::as_slice).collect();
    let mut entries = Vec::new();
    let mut fields = raw.split(|&b| b == 0).filter(|field| !field.is_empty());
    while let Some(meta) = fields.next() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let words: Vec<&[u8]> = meta.split(|&b| b == b' ').collect();
        let ([_, mode, _, id, _], Some(path)) = (words.as_slice(), fields.next()) else {
            return Err(GitError::Malformed(
                "git listed the changed files in an unknown way".to_owned(),
            ));
        };
        // Where `other` has nothing both are zeros, which take the path out.
        if wanted.remove(path) {
            entries.extend([*mode, b" ", *id, b"\t", path, b"\0"].concat());
        }
    }
    if !wanted.is_empty() {
        return Err(GitError::Malformed(
            "git did not list every file that the record needs".to_owned(),
        ));
    }
    git(&["read-tree", from], None)?;
    git(&["update-index", "-z", "--index-info"], Some(entries))?;
    // A clone can leave texts at the remote; the tree only names them.
    let tree = git(&["write-tree", "--missing-ok"], None)?;
    let tree = String::from_utf8_lossy(&tree);
    let mut args = vec!["commit-tree", "-m", "One end of a move", tree.trim()];
    args.extend(parent.into_iter().flat_map(|parent| ["-p", parent]));
    own_commit(&args, top, options)
}

/// Undo the move `id` records, or close it as [`moved`] does when HEAD left `local`.
pub(super) fn finish(
    top: &Path,
    lock: &MoveLock,
    id: &str,
    local: &str,
    target: &str,
    options: &GitOptions,
) -> Result<(), GitError> {
    let from = None;
    let ends = Ends {
        local,
        target,
        from,
    };
    finish_ends(top, lock, id, ends, options)
}

/// [`finish`] also for a move that was turned round. That one only writes: when HEAD left `local`
/// its record goes and every file stays.
fn finish_ends(
    top: &Path,
    lock: &MoveLock,
    id: &str,
    ends: Ends,
    options: &GitOptions,
) -> Result<(), GitError> {
    let Ends {
        local,
        target,
        from,
    } = ends;
    let source = ends.source();
    // HEAD elsewhere: the move finished, or the user went on. Either way nothing is ours to undo.
    if !stands(top, local, options)? {
        // Its new files are the ones that `moved` would take for old.
        if from.is_some() {
            return drop_ref(top, MOVE_REF, id, options).map_err(not_closed);
        }
        let changes = changes(top, local, target, options).map_err(|e| unlisted(&e))?;
        let gone = gone_paths(top, &changes);
        return moved(top, lock, id, (local, target), &gone, options);
    }
    let modes = config_bool(top, "core.fileMode", true, options)?;
    let changes = changes(top, local, target, options).map_err(|e| cannot(&e))?;
    let mut work = work(top, local, changes, options)?;
    if from.is_some() {
        // No file made room for another here, so one that is gone was taken away on purpose.
        work.changes.retain(|c| !c.kept);
        work.turned = true;
    }
    let work = work;
    let side = |new: bool| -> Vec<&[u8]> {
        let on = |c: &&Change| {
            let side = if new { c.new } else { c.old };
            matches!(side, Side::File | Side::Link) && !(new && c.kept)
        };
        work.changes
            .iter()
            .filter(on)
            .map(|c| c.path.as_slice())
            .collect()
    };
    let gone_on = |touched: bool| match touched {
        false => drop_ref(top, MOVE_REF, id, options),
        true => Err(unfinished(
            "another program switched or committed while its files were written",
            "Compare the changed files with the last commit",
        )),
    };
    let mut news = Vec::new();
    let mut written = HashSet::new();
    // A filter's script comes back first: git has to run the one of `local` for `local`'s files.
    // What the target's script made of the target's files is only known before that.
    let mut early = None;
    let mut open = BTreeMap::new();
    let scripts = moved_scripts(top, lock, local, &work.changes, options)?;
    if !scripts.is_empty() {
        // Where the target has no script for its filter, only the one of `local` can write its files.
        let mut new = target_end(top, lock, source, &side(true), &|_, _| true, options)
            .or_else(|_| written_now(top, lock, source, &side(true), options))
            .map_err(|e| cannot(&e))?;
        let any = from.is_some();
        early = Some(doubts(top, lock, source, &side(true), any, options));
        open.extend(other_forms(top, lock, ends, &work, &mut new, options)?);
        let held: Vec<&[u8]> = side(false)
            .into_iter()
            .filter(|path| scripts.contains(path))
            .collect();
        let old = write_end(top, lock, local, &held, options).map_err(|e| cannot(&e))?;
        if !stands(top, local, options)? {
            return gone_on(false);
        }
        news.push(new);
        written.extend(put_back(top, &work, &old, &news, modes, Some(&scripts))?.written);
    }
    let old = write_end(top, lock, local, &side(false), options).map_err(|e| cannot(&e))?;
    let mut touched = !news.is_empty();
    // An end git cannot write must not block when the move never touched a file.
    if !all_at_local(top, &work, &old, modes)? {
        let mut new = target_end(top, lock, source, &side(true), &|_, _| true, options)
            .map_err(|e| cannot(&e))?;
        open.extend(other_forms(top, lock, ends, &work, &mut new, options)?);
        news.push(new);
        // Filters ran for as long as they liked, and HEAD may have moved meanwhile.
        if !stands(top, local, options)? {
            return gone_on(touched);
        }
        touched = true;
        let done = put_back(top, &work, &old, &news, modes, None)?;
        written.extend(done.written);
        let kept = changed_kept(top, lock, ends, done.kept, options)?;
        if let Some((rel, why)) = doubtful(top, lock, ends, &kept, early, open, options)? {
            let add = add_settles(top, &rel, (local, target), options);
            return Err(open_file(&rel, &why, add));
        }
    }
    let recorded = differing(top, &["diff-tree", "-r"], &[local, target], options)?;
    // Without an index git calls every file staged for deletion, which nobody asked for.
    let staged = match has_index(top, options)? {
        true => differing(top, &["diff-index", "--cached"], &[local], options)?,
        false => HashSet::new(),
    };
    if !stands(top, local, options)? {
        return gone_on(touched);
    }
    reset_index(top, local, &recorded, &staged, options)?;
    let own: HashSet<&Vec<u8>> = staged.difference(&recorded).collect();
    forget_sizes(top, &work.changes, &own, options)?;
    // Slow, so only now: until the index is reset another program can still get in between.
    keep(top, &work, &written)?;
    // The rule that kept a `.env` out may have been the target's, and it is gone again now.
    if recorded.iter().any(|path| holds_rules(path)) {
        hide_dotenv(top, options).map_err(|e| {
            let advice = match e.file.is_some() {
                true => "Move that file out of the collection",
                false => e.advice,
            };
            unfinished(&e.what, advice)
        })?;
    }
    if head_id(top, options)? != local {
        return gone_on(touched);
    }
    // The ref goes before the folders, which drop here.
    drop_ref(top, MOVE_REF, id, options)?;
    drop((old, news));
    name_foreign(top, &work.changes);
    Ok(())
}

/// Those of `changes` that a filter runs when git writes a file, when the disk does not have all of
/// them as `local` does. Empty when it does.
fn moved_scripts<'c>(
    top: &Path,
    lock: &MoveLock,
    local: &str,
    changes: &'c [Change],
    options: &GitOptions,
) -> Result<HashSet<&'c [u8]>, GitError> {
    let moved = changes.iter().filter(|c| !c.kept);
    let paths: Vec<&[u8]> = moved.map(|c| c.path.as_slice()).collect();
    let filters = Filters::read(top, options).map_err(|e| cannot(&e))?;
    let scripts = filters.all_scripts(&paths);
    let mut old = Vec::new();
    for change in changes
        .iter()
        .filter(|c| scripts.contains(c.path.as_slice()))
    {
        match change.old {
            Side::File | Side::Link => old.push(change.path.as_slice()),
            _ => {
                let now = look_added(top, &rel_path(&change.path)?)?;
                if matches!(now, Found::File { .. } | Found::Link(_)) {
                    return Ok(scripts);
                }
            }
        }
    }
    let other = unlike(top, lock, local, &old, options).map_err(|e| cannot(&e))?;
    Ok(if other.is_empty() {
        HashSet::new()
    } else {
        scripts
    })
}

/// Look for the files that a turned move has yet to write but that hold their old text in another
/// form than git would write now. One that differs only in its line ends goes with `new`, so that it
/// is written too. The others come back with the reason: a filter can leave out what a person wrote.
/// Nothing for any other move, since git itself wrote what that left.
fn other_forms(
    top: &Path,
    lock: &MoveLock,
    ends: Ends,
    work: &Work,
    new: &mut New,
    options: &GitOptions,
) -> Result<BTreeMap<Vec<u8>, String>, GitError> {
    let Some(from) = ends.from else {
        return Ok(BTreeMap::new());
    };
    let mut files = Vec::new();
    for change in &work.changes {
        if change.new != Side::File || new.open.contains(&change.path) {
            continue;
        }
        let now = look(top, &rel_path(&change.path)?)?;
        let old = new.end.found(change.new, &change.path)?;
        if matches!(now, Found::File { .. }) && !same(&now, &old, false) {
            files.push((change.path.as_slice(), now, old));
        }
    }
    let asked: Vec<(&[u8], &Found)> = files.iter().map(|(path, now, _)| (*path, now)).collect();
    let (unchanged, mut open) = unchanged_in(top, lock, from, &asked, options);
    for (path, now, old) in files {
        if !unchanged.contains(path) {
            continue;
        }
        if same_lines(&now, &old) {
            new.forms.insert(path.to_vec(), now);
        } else {
            let why = "git takes it for the old file, but its text is not quite the same";
            open.insert(path.to_vec(), why.to_owned());
        }
    }
    Ok(open)
}

/// Whether two files differ at most in their line ends.
fn same_lines(a: &Found, b: &Found) -> bool {
    let lines = |found: &Found| match found {
        Found::File { bytes, .. } => {
            let lines = bytes.split(|&b| b == b'\n');
            let lines = lines.map(|line| line.strip_suffix(b"\r").unwrap_or(line).to_vec());
            Some(lines.collect::<Vec<_>>())
        }
        _ => None,
    };
    lines(a).is_some_and(|a| lines(b).is_some_and(|b| a == b))
}

/// Those of `files`, each a path of `tree` and what is on disk there, that git calls unchanged
/// from `tree`; and those it can't tell of, each with the reason.
fn unchanged_in(
    top: &Path,
    lock: &MoveLock,
    tree: &str,
    files: &[(&[u8], &Found)],
    options: &GitOptions,
) -> (HashSet<Vec<u8>>, BTreeMap<Vec<u8>, String>) {
    let ask = |files: &[(&[u8], &Found)]| -> Result<HashSet<Vec<u8>>, String> {
        let options = &filters::strict(top, options)?;
        let paths: Vec<&[u8]> = files.iter().map(|(path, _)| *path).collect();
        write_end(top, lock, tree, &paths, options)?.unchanged(top, files, options)
    };
    let mut unknown = BTreeMap::new();
    if files.is_empty() {
        return (HashSet::new(), unknown);
    }
    // Git ends at the first file it can't read or write, so then each gets a call of its own.
    let unchanged = ask(files).unwrap_or_else(|_| {
        let mut unchanged = HashSet::new();
        for file in files {
            match ask(std::slice::from_ref(file)) {
                Ok(one) => unchanged.extend(one),
                Err(why) => drop(unknown.insert(file.0.to_vec(), why)),
            }
        }
        unchanged
    });
    (unchanged, unknown)
}

/// `kept` without the files that hold what HEAD has, when the move was turned round: whatever wrote
/// them, no commit can send an old text with them.
fn changed_kept<'c>(
    top: &Path,
    lock: &MoveLock,
    ends: Ends,
    mut kept: Vec<Kept<'c>>,
    options: &GitOptions,
) -> Result<Vec<Kept<'c>>, GitError> {
    if ends.from.is_none() {
        return Ok(kept);
    }
    let mut files = Vec::new();
    for file in &kept {
        if let Some(path) = file.old {
            let now = look(top, &file.rel)?;
            if matches!(now, Found::File { .. }) {
                files.push((path, now));
            }
        }
    }
    let asked: Vec<(&[u8], &Found)> = files.iter().map(|(path, now)| (*path, now)).collect();
    let (unchanged, _) = unchanged_in(top, lock, ends.local, &asked, options);
    kept.retain(|file| !file.old.is_some_and(|path| unchanged.contains(path)));
    Ok(kept)
}

/// The first of `kept` that may be a file of the move all the same, since a filter that git writes
/// it with does not run as it did then, and why. Not one that somebody staged with a text of its
/// own. `early` has the doubts about the target's files from before the scripts came back, `open`
/// what [`other_forms`] could not decide.
fn doubtful(
    top: &Path,
    lock: &MoveLock,
    ends: Ends,
    kept: &[Kept],
    early: Option<BTreeMap<Vec<u8>, String>>,
    open: BTreeMap<Vec<u8>, String>,
    options: &GitOptions,
) -> Result<Option<(PathBuf, String)>, GitError> {
    if kept.is_empty() {
        return Ok(None);
    }
    let old: Vec<&[u8]> = kept.iter().filter_map(|k| k.old).collect();
    let new: Vec<&[u8]> = kept.iter().flat_map(|k| k.new.iter().copied()).collect();
    let Ends {
        local,
        target,
        from,
    } = ends;
    let old = doubts(top, lock, local, &old, false, options);
    // What tells an old file from an edit is also how git reads it.
    let mut new = doubts(top, lock, ends.source(), &new, from.is_some(), options);
    if let Some(early) = early {
        new.retain(|path, _| early.contains_key(path));
    }
    new.extend(open);
    if old.is_empty() && new.is_empty() {
        return Ok(None);
    }
    // A move only stages what one of its ends holds.
    let staged = match has_index(top, options)? {
        true => {
            let from = |end| differing(top, &["diff-index", "--cached"], &[end], options);
            let (mine, theirs) = (from(local)?, from(target)?);
            mine.intersection(&theirs).cloned().collect()
        }
        false => HashSet::new(),
    };
    let why = |k: &Kept| {
        let mine = k.old.and_then(|path| old.get(path));
        let why = mine.or_else(|| k.new.iter().find_map(|path| new.get(*path)))?;
        let paths = k.old.iter().chain(&k.new);
        let own = paths.into_iter().any(|path| staged.contains(*path));
        (!own).then(|| (k.rel.clone(), why.clone()))
    };
    Ok(kept.iter().find_map(why))
}

/// Whether `git add` of the file at `rel` would stage a text that neither of `ends` has there, which
/// is what [`doubtful`] takes for the person's own.
fn add_settles(top: &Path, rel: &Path, ends: (&str, &str), options: &GitOptions) -> bool {
    let args = [OsString::from("hash-object"), "--".into(), rel.into()];
    let Ok(out) = run::git(&args, top, options) else {
        return false;
    };
    let added = String::from_utf8_lossy(&out.stdout);
    let other = |end: &str| {
        let held = full_id(top, &format!("{end}:{}", shown(rel)), options);
        held.is_ok_and(|held| held.as_deref() != Some(added.trim()))
    };
    // It fails where a filter fails that git needs for `git add` too.
    out.status.success() && other(ends.0) && other(ends.1)
}

/// Whether the repository at `top` has its index file. An error when nobody can tell, since the undo
/// resets all of the index when there is none, and that would unstage the user's own files.
fn has_index(top: &Path, options: &GitOptions) -> Result<bool, GitError> {
    let named = run::git_paths(top, options, &["index"]);
    let Some([index]) = named.as_deref() else {
        return Err(cannot("git did not say where its index is"));
    };
    index.try_exists().map_err(|e| cannot(&e.to_string()))
}

/// Git's paths that the comparison `call` of `ends` names. All of them, also submodules and what
/// lies outside a sparse checkout, which [`changes`] leaves out.
fn differing(
    top: &Path,
    call: &[&str],
    ends: &[&str],
    options: &GitOptions,
) -> Result<HashSet<Vec<u8>>, GitError> {
    let names = [
        "-z",
        "--name-only",
        "--no-renames",
        "--ignore-submodules=none",
    ];
    let names = printed(&[call, &names, ends].concat(), top, options).map_err(|e| cannot(&e))?;
    let names = names.split(|&b| b == 0).filter(|name| !name.is_empty());
    Ok(names.map(<[u8]>::to_vec).collect())
}

/// Whether the file at git's `path` is a `.gitignore`.
fn holds_rules(path: &[u8]) -> bool {
    let name = path.rsplit(|&b| b == b'/').next();
    name.is_some_and(|name| name.eq_ignore_ascii_case(b".gitignore"))
}

/// Whether HEAD is still at `local`. An error when another git holds a lock that a write here
/// needs, when the user has a merge or conflicts open, or when nobody can tell.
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
        Ok(None) => {}
        Ok(Some(held)) => return Err(locked(&held)),
        Err(why) => return Err(cannot(&why)),
    }
    // The undo would take back what the merge brought to the move's files. Only aborting is
    // offered: a finished merge moves HEAD, and then what the move left half written stays as an
    // edit.
    match open_work(top, options)? {
        None => Ok(true),
        Some(Open::Merge) => Err(unfinished(
            "a merge is still open here",
            "Abort the merge instead of committing it",
        )),
        Some(Open::Conflicts) => Err(unfinished(
            "some files still have conflicts from git",
            "Resolve them",
        )),
    }
}

/// The merge or the conflicts the user has open in the repository holding `root`.
pub(super) fn open_work(root: &Path, options: &GitOptions) -> Result<Option<Open>, GitError> {
    let named = run::git_paths(root, options, &["MERGE_HEAD"]);
    let Some([merge]) = named.as_deref() else {
        return Err(GitError::Malformed(
            "git did not name its folder".to_owned(),
        ));
    };
    if merge.try_exists()? {
        return Ok(Some(Open::Merge));
    }
    // From the top, since git lists only what is below its folder.
    let top = top_folder(root, options)?;
    Ok(unmerged(&top, options)?.map(|_| Open::Conflicts))
}

/// The first unmerged file in the repository at `top`, and how many more there are.
pub(super) fn unmerged(
    top: &Path,
    options: &GitOptions,
) -> Result<Option<(String, usize)>, GitError> {
    let paths = unmerged_paths(top, options)?;
    let first = paths
        .first()
        .map(|p| String::from_utf8_lossy(p).into_owned());
    Ok(first.map(|first| (first, paths.len() - 1)))
}

/// The unmerged files git lists below `cwd`, relative to it, each once.
pub(super) fn unmerged_paths(cwd: &Path, options: &GitOptions) -> Result<Vec<Vec<u8>>, GitError> {
    list_unmerged(&["ls-files", "-u", "-z"].map(OsString::from), cwd, options)
}

/// Like [`unmerged_paths`], only those that git matches with one of `paths`, each taken literally.
pub(super) fn unmerged_among(
    cwd: &Path,
    paths: &[OsString],
    options: &GitOptions,
) -> Result<Vec<Vec<u8>>, GitError> {
    // To git no path means every path.
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let list = ["--literal-pathspecs", "ls-files", "-u", "-z", "--"];
    let mut args: Vec<OsString> = list.into_iter().map(OsString::from).collect();
    args.extend(paths.iter().cloned());
    list_unmerged(&args, cwd, options)
}

/// What the `ls-files -u -z` call `args` prints, as the names of the files.
fn list_unmerged(
    args: &[OsString],
    cwd: &Path,
    options: &GitOptions,
) -> Result<Vec<Vec<u8>>, GitError> {
    let out = run::git(args, cwd, options)?;
    if !out.status.success() {
        return Err(out.failed(args));
    }
    // A line per side that has the file, those of one file together, each path after a tab.
    let mut paths: Vec<Vec<u8>> = (out.stdout.split(|b| *b == 0))
        .filter_map(|entry| entry.splitn(2, |b| *b == b'\t').nth(1))
        .map(<[u8]>::to_vec)
        .collect();
    paths.dedup();
    Ok(paths)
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
                "left alone while a move was undone: it lies in another repository"
            );
        }
    }
}

/// Both refs, each with its id and the parents of its commit, from one git call. A ref whose file or
/// commit git cannot read is `Unfinished`. A git that lists neither has no repository or refuses this one,
/// which the caller's own git call reports.
fn records(root: &Path, options: &GitOptions) -> Result<Records, GitError> {
    // Not `rev-parse`, which would also take a tag or branch of this name that a fetch brought.
    let list = |format: &str, names: &[&str]| -> Result<Option<String>, GitError> {
        let out = run::git(&[&["for-each-ref", format], names].concat(), root, options)?;
        // A file that holds no id is no failure to git, which only warns of it.
        let told = String::from_utf8_lossy(&out.stderr);
        let broken = |name: &&&str| {
            let warning = format!("warning: ignoring broken ref {name}");
            told.lines().any(|line| line == warning)
        };
        if let Some(name) = names.iter().find(broken) {
            return Err(broken_file(root, name, options));
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        Ok(out.status.success().then_some(text))
    };
    let whole = "--format=%(refname) %(objectname) %(parent)%09%(contents:subject)";
    let text = match list(whole, &[LEFT_REF, MOVE_REF])? {
        Some(text) => text,
        // One unreadable commit fails the call for both refs; their names alone need no commit.
        None => {
            let names = list("--format=%(refname)", &[LEFT_REF, MOVE_REF])?.unwrap_or_default();
            let mut text = String::new();
            for name in [LEFT_REF, MOVE_REF] {
                if names.lines().any(|line| line == name) {
                    text += &list(whole, &[name])?.ok_or_else(|| unreadable(name))?;
                }
            }
            text
        }
    };
    // Compared whole, since git also lists the refs below a name.
    let find = |name: &'static str| {
        text.lines().find_map(|line| {
            let (line, subject) = line.split_once('\t').unwrap_or((line, ""));
            let mut words = line.split_whitespace();
            (words.next() == Some(name)).then_some(())?;
            Some(Record {
                name,
                id: words.next()?.to_owned(),
                parents: words.map(str::to_owned).collect(),
                turned: subject == TURNED,
            })
        })
    };
    Ok(Records {
        left: find(LEFT_REF),
        moving: find(MOVE_REF),
    })
}

/// The full id `name` resolves to; `None` when git fails or prints anything but an id.
pub(super) fn full_id(
    cwd: &Path,
    name: &str,
    options: &GitOptions,
) -> Result<Option<String>, GitError> {
    let out = run::git(&["rev-parse", "--verify", "-q", name], cwd, options)?;
    let text = String::from_utf8_lossy(&out.stdout);
    let id = text.trim();
    let whole = matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit());
    Ok((out.status.success() && whole).then(|| id.to_owned()))
}

/// HEAD's commit. One that cannot be read is an error: it does not prove that HEAD went elsewhere.
fn head_id(top: &Path, options: &GitOptions) -> Result<String, GitError> {
    full_id(top, "HEAD", options)?.ok_or_else(|| cannot("git finds no commit at HEAD"))
}

/// The top folder of the user's files. Git runs there, since the undo may remove the folder of
/// a collection further down.
pub(super) fn top_folder(root: &Path, options: &GitOptions) -> Result<PathBuf, GitError> {
    let args = ["rev-parse", "--show-toplevel"];
    let out = run::git(&args, root, options)?;
    if !out.status.success() {
        return Err(out.failed(&args));
    }
    run::line_path(&out.stdout)
        .ok_or_else(|| GitError::Malformed("the repository's path is not UTF-8".to_owned()))
}

/// Git's setting `name`, or `default` when nobody has set it.
pub(super) fn config_bool(
    top: &Path,
    name: &str,
    default: bool,
    options: &GitOptions,
) -> Result<bool, GitError> {
    let args = ["config", "--type=bool", "--get", name];
    let out = run::git(&args, top, options)?;
    match out.status.code() {
        Some(0) => Ok(out.stdout.trim_ascii() == b"true"),
        Some(1) => Ok(default),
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
    let sparse = sparse(top, opts)?;
    let raw = printed(&[&RAW_DIFF[..], &[local, target]].concat(), top, opts)?;
    let mut fields = raw.split(|&b| b == 0).filter(|field| !field.is_empty());
    let mut changes = Vec::new();
    while let Some(meta) = fields.next() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let modes = meta
            .strip_prefix(b":")
            .map(|rest| rest.splitn(3, |&b| b == b' ').collect::<Vec<_>>());
        let (Some([old, new, ids]), Some(path)) = (modes.as_deref(), fields.next()) else {
            return Err("git listed the changed files in an unknown way".to_owned());
        };
        let old_id = ids.split(|&b| b == b' ').next().unwrap_or_default();
        let (old, new) = (side_of(old)?, side_of(new)?);
        let pointer_only = old == Side::Submodule && new == Side::Submodule;
        if !pointer_only && !sparse.contains(path) {
            changes.push(Change {
                path: path.to_vec(),
                old,
                old_id: String::from_utf8_lossy(old_id).into_owned(),
                new,
                kept: false,
            });
        }
    }
    Ok(changes)
}

fn printed(args: &[&str], top: &Path, opts: &GitOptions) -> Result<Vec<u8>, String> {
    let out = run::git(args, top, opts).map_err(|e| e.to_string())?;
    match out.status.success() {
        true => Ok(out.stdout),
        false => Err(out.failed(args).to_string()),
    }
}

/// The paths outside the sparse checkout.
fn sparse(top: &Path, opts: &GitOptions) -> Result<HashSet<Vec<u8>>, String> {
    let marks = printed(&["ls-files", "-t", "-z"], top, opts)?;
    Ok(marks
        .split(|&b| b == 0)
        .filter_map(|entry| entry.strip_prefix(b"S "))
        .map(<[u8]>::to_vec)
        .collect())
}

/// Add to `changes` every path of `local` that both ends hold and that a path only the target has
/// may replace on this disk: git counts it as unchanged, so nothing else would bring it back.
fn work(
    top: &Path,
    local: &str,
    changes: Vec<Change>,
    opts: &GitOptions,
) -> Result<Work, GitError> {
    let mut work = Work {
        changes,
        added: HashMap::new(),
        submodules: Vec::new(),
        tracked: HashMap::new(),
        folds: false,
        accented: false,
        turned: false,
    };
    // By how many folders deep: whether such a path is not plain ASCII.
    let mut depths: HashMap<usize, bool> = HashMap::new();
    for (at, change) in work.changes.iter().enumerate() {
        if change.old == Side::Absent {
            let same = work.added.entry(twins::key(&change.path)).or_default();
            same.push(at);
            let accented = !change.path.is_ascii();
            work.accented |= accented;
            *depths.entry(depth(&change.path)).or_default() |= accented;
        }
    }
    if work.added.is_empty() {
        return Ok(work);
    }
    work.folds = match twins::ignores_case(top).map_err(|e| cannot(&e.to_string()))? {
        Some(folds) => folds,
        None => config_bool(top, "core.ignorecase", false, opts)?,
    };
    let folders: HashSet<&str> = work
        .added
        .keys()
        .flat_map(|k| twins::folder_keys(k))
        .collect();
    let known: HashSet<&[u8]> = work.changes.iter().map(|c| c.path.as_slice()).collect();
    let sparse = sparse(top, opts).map_err(|e| cannot(&e))?;
    let tree = printed(&["ls-tree", "-r", "-z", local], top, opts).map_err(|e| cannot(&e))?;
    let mut kept = Vec::new();
    for entry in tree.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        // `<mode> <type> <id>`, a tab, then the path.
        let mut halves = entry.splitn(2, |&b| b == b'\t');
        let (Some(meta), Some(path)) = (halves.next(), halves.next()) else {
            return Err(cannot("git listed its files in an unknown way"));
        };
        if sparse.contains(path) {
            continue;
        }
        let mode = meta.split(|&b| b == b' ').next().unwrap_or_default();
        let side = side_of(mode).map_err(|e| cannot(&e))?;
        // A name this system can't have is no file here.
        let Ok(rel) = rel_path(path) else {
            continue;
        };
        let key = twins::key(path);
        let beside = twins::folder_keys(&key).any(|folder| work.added.contains_key(folder));
        // Such a disk may also take two spellings of an accent, or `ß` and `ss`, for one name.
        // No list here knows them all, so one that is missing counts wherever that is possible.
        let accent = depths.get(&depth(path));
        let accent = accent.is_some_and(|theirs| *theirs || !path.is_ascii());
        let near = work.folds
            && (beside
                || folders.contains(key.as_str())
                || (accent && on_disk(top, &rel)?.is_none()));
        if !known.contains(path) && (near || work.added.contains_key(&key)) {
            kept.push(Change {
                path: path.to_vec(),
                old: side,
                old_id: String::new(),
                new: side,
                kept: true,
            });
        }
        if side == Side::Submodule {
            work.submodules.push(rel.clone());
        }
        work.tracked.entry(key).or_default().push(rel);
    }
    work.changes.extend(kept);
    Ok(work)
}

/// How many folders `path` lies in.
fn depth(path: &[u8]) -> usize {
    path.iter().filter(|&&b| b == b'/').count()
}

/// The entry of the disk at `rel`.
fn on_disk(top: &Path, rel: &Path) -> Result<Option<twins::Entry>, GitError> {
    twins::entry(&top.join(rel)).map_err(|e| stuck(rel, &e))
}

/// [`twins::key`] of a path as this system has it.
fn rel_key(rel: &Path) -> String {
    twins::key(shown(rel).as_bytes())
}

impl Work {
    /// The paths only the target has that are the same file on this disk as `rel`, a path of
    /// `local`.
    fn twins(&self, top: &Path, rel: &Path) -> Result<Vec<&Change>, GitError> {
        let mut twins = Vec::new();
        for &at in self.added.get(&rel_key(rel)).into_iter().flatten() {
            let theirs = rel_path(&self.changes[at].path)?;
            if self.one_file(top, &theirs, rel)? {
                twins.push(&self.changes[at]);
            }
        }
        Ok(twins)
    }

    /// Whether `rel`, on disk and only in the target, is the same file as a path of `local`. One
    /// that no difference in case explains is an error, as is a name that the disk spells in
    /// another way: whose file it is can't be told then. `entries` is filled by the first call.
    fn is_twin<'a>(
        &'a self,
        top: &Path,
        rel: &Path,
        entries: &mut Option<Entries<'a>>,
    ) -> Result<bool, GitError> {
        let key = rel_key(rel);
        for other in self.tracked.get(&key).into_iter().flatten() {
            if self.one_file_there(top, rel, other)? {
                return Ok(true);
            }
        }
        let entries = match entries {
            Some(entries) => entries,
            None => entries.insert(self.entries(top)?),
        };
        // Two plain names that differ in more than case are two files on every disk.
        let plain = |path: &Path| path.to_string_lossy().is_ascii();
        let here = on_disk(top, rel)?.and_then(|here| entries.get(&here));
        let mut others = here.into_iter().flatten();
        if others.any(|other| rel_key(other) != key && !(plain(rel) && plain(other))) {
            return Err(other_name(rel));
        }
        match twins::listed(top, rel).map_err(|e| stuck(rel, &e))? {
            true => Ok(false),
            false => Err(other_name(rel)),
        }
    }

    /// The entries of all paths of `local` that an accent can make the same file as a path only
    /// the target has.
    fn entries(&self, top: &Path) -> Result<Entries<'_>, GitError> {
        let mut entries = Entries::new();
        for rel in self.tracked.values().flatten() {
            if (self.accented || !rel.to_string_lossy().is_ascii())
                && let Some(here) = on_disk(top, rel)?
            {
                entries.entry(here).or_default().push(rel);
            }
        }
        Ok(entries)
    }

    fn one_file(&self, top: &Path, a: &Path, b: &Path) -> Result<bool, GitError> {
        twins::one_file(top, a, b, self.folds).map_err(|e| stuck(a, &e))
    }

    /// As `one_file` for a path that is on disk.
    fn one_file_there(&self, top: &Path, a: &Path, b: &Path) -> Result<bool, GitError> {
        twins::one_file(top, a, b, false).map_err(|e| stuck(a, &e))
    }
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

/// Have git write `paths` of `tree` into a new folder in the git dir, with its line endings and its
/// filters, which run at `top`, so the disk can be compared byte by byte.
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
    let index = folder.path().join("index");
    let layers = twins::layers(paths);
    let plain = opts;
    let opts = &filters::at_top(top, opts)?;
    // The folder makes every path longer, which could pass the old limit on Windows.
    let flags = ["-c", "submodule.recurse=false", "-c", "core.longpaths=true"];
    let git = |number: usize, args: &[&str], input: Option<Vec<u8>>| -> Result<(), String> {
        let files = folder.path().join(number.to_string());
        fs::create_dir_all(&files).map_err(|e| e.to_string())?;
        let place = Place {
            index: Some(&index),
            work_tree: Some(&files),
        };
        let args = [&flags[..], args].concat();
        // Filters can be slow, so nothing limits the time.
        let flag = CancelFlag::new();
        match git_stream_at(&args, &place, input, top, opts, &flag, &mut |_| {}) {
            Ok(done) if done.success => Ok(()),
            Ok(done) => Err(filters::as_written(&done.text(), top, plain)),
            Err(StreamError::Io(e)) => Err(e.to_string()),
            Err(StreamError::Cancelled { .. }) => Err("git was cancelled".to_owned()),
        }
    };
    git(0, &["read-tree", tree], None)?;
    for number in 0..layers.iter().max().map_or(0, |last| last + 1) {
        let mut input = Vec::new();
        for (path, _) in paths.iter().zip(&layers).filter(|(_, at)| **at == number) {
            input.extend_from_slice(path);
            input.push(0);
        }
        let args = ["checkout-index", "-q", "-f", "-z", "--stdin"];
        git(number, &args, Some(input))?;
    }
    let layers = paths.iter().map(|path| path.to_vec()).zip(layers).collect();
    Ok(End { folder, layers })
}

/// What git writes for a move's target, and the files it can't write yet: their filter runs a script
/// that is not on disk as the target has it.
struct New {
    end: End,
    open: HashSet<Vec<u8>>,
    /// Files on disk that are the target's too, only with other line ends.
    forms: HashMap<Vec<u8>, Found>,
}

impl New {
    fn of(end: End, open: HashSet<Vec<u8>>) -> Self {
        let forms = HashMap::new();
        Self { end, open, forms }
    }
}

/// [`write_end`] for the target of a move. A filter whose script comes with the target fails before
/// git has written that script, which says nothing about the move itself. `leave` says which of these
/// files may stay open.
fn target_end(
    top: &Path,
    lock: &MoveLock,
    target: &str,
    paths: &[&[u8]],
    leave: &dyn Fn(&[u8], &Stale) -> bool,
    options: &GitOptions,
) -> Result<New, String> {
    let error = match write_end(top, lock, target, paths, options) {
        Ok(end) => return Ok(New::of(end, HashSet::new())),
        Err(e) => e,
    };
    let Ok(filtered) = filtered(top, lock, target, paths, false, options) else {
        return Err(error);
    };
    let open = (filtered.changed.into_iter()).filter(|(path, stale)| leave(path, stale));
    let open: HashSet<Vec<u8>> = open.map(|(path, _)| path).collect();
    if open.is_empty() {
        return Err(error);
    }
    let rest = paths.iter().copied().filter(|path| !open.contains(*path));
    let end = write_end(top, lock, target, &rest.collect::<Vec<_>>(), options)?;
    Ok(New::of(end, open))
}

/// [`target_end`] with every file left open that git can't write now, for whatever reason.
fn written_now(
    top: &Path,
    lock: &MoveLock,
    target: &str,
    paths: &[&[u8]],
    options: &GitOptions,
) -> Result<New, String> {
    let writes = |path: &&[u8]| write_end(top, lock, target, &[path], options).is_ok();
    let (rest, open): (Vec<&[u8]>, Vec<&[u8]>) = paths.iter().copied().partition(writes);
    let end = write_end(top, lock, target, &rest, options)?;
    let open = open.into_iter().map(<[u8]>::to_vec).collect();
    Ok(New::of(end, open))
}

/// Those of an end's files that a filter writes.
struct Filtered<'p> {
    /// The filter runs a script that is not on disk as the end has it.
    changed: BTreeMap<Vec<u8>, Stale>,
    others: Vec<&'p [u8]>,
}

/// Why a filter does not run as an end has it.
struct Stale {
    /// The scripts that are not on disk as the end has them, as git's paths.
    scripts: Vec<Vec<u8>>,
    why: String,
}

/// Those of `paths` of `tree` that a filter writes, or with `any` also only reads. A script counts
/// when such a command of the filter names it, not when another script starts it.
fn filtered<'p>(
    top: &Path,
    lock: &MoveLock,
    tree: &str,
    paths: &[&'p [u8]],
    any: bool,
    options: &GitOptions,
) -> Result<Filtered<'p>, String> {
    let (mut changed, mut others) = (BTreeMap::new(), Vec::new());
    let filters = Filters::read(top, options)?;
    let end = write_end(top, lock, tree, &[], options)?;
    let names = end.filters_of(top, paths, options)?;
    let named = paths.iter().zip(names);
    let named: Vec<_> = named.filter(|(_, name)| filters.has(name, any)).collect();
    if !named.is_empty() {
        let args = ["ls-tree", "-r", "-z", "--name-only", tree];
        let tree_paths = printed(&args, top, options)?;
        let all: Vec<&[u8]> = tree_paths
            .split(|&b| b == 0)
            .filter(|path| !path.is_empty())
            .collect();
        let mut other = HashMap::new();
        for (path, name) in &named {
            if !other.contains_key(name) {
                let scripts = filters.scripts(name, &all, any);
                let scripts = unlike(top, lock, tree, &scripts, options)?;
                other.insert(name, scripts);
            }
            match other.get(name).map(Vec::as_slice) {
                Some(scripts @ [first, ..]) => {
                    let why = format!(
                        "its filter {} runs {}, which is missing or changed here",
                        String::from_utf8_lossy(name),
                        String::from_utf8_lossy(first)
                    );
                    let scripts = scripts.iter().map(|script| script.to_vec()).collect();
                    changed.insert(path.to_vec(), Stale { scripts, why });
                }
                _ => others.push(**path),
            }
        }
    }
    Ok(Filtered { changed, others })
}

/// Those of `paths` that are not on disk as `tree` has them, in any form that git takes for them.
fn unlike<'p>(
    top: &Path,
    lock: &MoveLock,
    tree: &str,
    paths: &[&'p [u8]],
    options: &GitOptions,
) -> Result<Vec<&'p [u8]>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let end = write_end(top, lock, tree, paths, options)?;
    let mut unlike = Vec::new();
    for &path in paths {
        let rel = rel_path(path).map_err(|e| e.to_string())?;
        let now = look_outside(top, &rel).map_err(|e| e.to_string())?;
        let alike = same(&now, &end.written(path, &rel)?, false)
            || (matches!(now, Found::File { .. })
                && end.unchanged(top, &[(path, &now)], options)?.contains(path));
        if !alike {
            unlike.push(path);
        }
    }
    Ok(unlike)
}

/// Those of `paths`, files of `tree`, that git may not write now as it did when the disk was last at
/// `tree`, each with the reason: a filter fails, or a script that it runs is not `tree`'s. A file on
/// disk that differs from such a text may still be the one that git wrote. With `any` also those that
/// git may not read as it did. All of `paths` when git can't say.
fn doubts(
    top: &Path,
    lock: &MoveLock,
    tree: &str,
    paths: &[&[u8]],
    any: bool,
    options: &GitOptions,
) -> BTreeMap<Vec<u8>, String> {
    let find = || -> Result<BTreeMap<Vec<u8>, String>, String> {
        let found = filtered(top, lock, tree, paths, any, options)?;
        let changed = found.changed.into_iter();
        let mut open: BTreeMap<_, _> = changed.map(|(path, stale)| (path, stale.why)).collect();
        if found.others.is_empty() {
            return Ok(open);
        }
        let options = &filters::strict(top, options)?;
        // Git ends at the first file it can't write, so then each gets a call of its own.
        if write_end(top, lock, tree, &found.others, options).is_err() {
            for path in found.others {
                if let Err(why) = write_end(top, lock, tree, &[path], options) {
                    open.insert(path.to_vec(), why);
                }
            }
        }
        Ok(open)
    };
    if paths.is_empty() {
        return BTreeMap::new();
    }
    find().unwrap_or_else(|e| {
        paths
            .iter()
            .map(|path| (path.to_vec(), e.clone()))
            .collect()
    })
}

impl New {
    /// Add what the target holds for `change` to `theirs`, unless git can't write that yet.
    fn add(&self, change: &Change, theirs: &mut Vec<Found>) -> Result<(), GitError> {
        if !self.open.contains(&change.path) {
            theirs.push(self.end.found(change.new, &change.path)?);
        }
        theirs.extend(self.forms.get(&change.path).cloned());
        Ok(())
    }
}

impl End {
    /// What `side` is at `path`. `Absent` and `Submodule` are answered without looking; a file or
    /// link that git did not write is an error, never `Absent`.
    fn found(&self, side: Side, path: &[u8]) -> Result<Found, GitError> {
        match side {
            Side::Absent => Ok(Found::Absent),
            Side::Submodule => Ok(Found::Submodule),
            Side::File | Side::Link => self.written(path, &rel_path(path)?).map_err(|e| cannot(&e)),
        }
    }

    /// The file or link that git wrote for `path`, which is `rel` on this system.
    fn written(&self, path: &[u8], rel: &Path) -> Result<Found, String> {
        let number = self.layers.get(path).copied().unwrap_or_default();
        // Without symbolic links git writes a link as a file, so either kind will do.
        match look_in(&self.folder.path().join(number.to_string()), rel) {
            Ok(found @ (Found::File { .. } | Found::Link(_))) => Ok(found),
            Ok(_) => Err(format!("git did not write {}", shown(rel))),
            Err(e) => Err(format!("{} cannot be read: {e}", shown(rel))),
        }
    }

    /// The name of the filter that this end's rules give to each of `paths`, in their order.
    fn filters_of(
        &self,
        top: &Path,
        paths: &[&[u8]],
        options: &GitOptions,
    ) -> Result<Vec<Vec<u8>>, String> {
        let (index, files) = (
            self.folder.path().join("index"),
            self.folder.path().join("0"),
        );
        let place = Place {
            index: Some(&index),
            work_tree: Some(&files),
        };
        let input = paths.iter().flat_map(|path| [*path, b"\0"].concat());
        let args = ["check-attr", "--cached", "-z", "--stdin", "filter"];
        let out = run::git_at(&args, &place, Some(input.collect()), top, options);
        let out = out.map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(out.failed(&args).to_string());
        }
        // Three fields for each: the path, the word `filter` and its value.
        let fields = out.stdout.split(|&b| b == 0);
        Ok(fields.skip(2).step_by(3).map(<[u8]>::to_vec).collect())
    }

    /// Those of `files`, each a path that git wrote for this end and a file to take its place, that
    /// git calls unchanged there. It goes by this end's own rules for line ends and filters, which
    /// take several forms of a text for one.
    fn unchanged(
        &self,
        top: &Path,
        files: &[(&[u8], &Found)],
        options: &GitOptions,
    ) -> Result<HashSet<Vec<u8>>, String> {
        // A rules file goes last: it would change the rules for the files beside it.
        let (rules, others): (Vec<_>, Vec<_>) =
            (files.iter().copied()).partition(|(at, _)| at.ends_with(b".gitattributes"));
        let mut unchanged = self.unchanged_together(top, &others, options)?;
        unchanged.extend(self.unchanged_together(top, &rules, options)?);
        Ok(unchanged)
    }

    fn unchanged_together(
        &self,
        top: &Path,
        files: &[(&[u8], &Found)],
        options: &GitOptions,
    ) -> Result<HashSet<Vec<u8>>, String> {
        let plain = options;
        let options = &filters::at_top(top, options)?;
        let index = self.folder.path().join("index");
        let mut asked: BTreeMap<usize, HashSet<&[u8]>> = BTreeMap::new();
        for (path, now) in files {
            let rel = rel_path(path).map_err(|e| e.to_string())?;
            let number = self.layers.get(*path).copied().unwrap_or_default();
            let at = self.folder.path().join(number.to_string()).join(rel);
            fs::remove_file(&at)
                .and_then(|()| put(&at, now))
                .map_err(|e| e.to_string())?;
            asked.entry(number).or_default().insert(path);
        }
        let mut unchanged = HashSet::new();
        for (number, paths) in asked {
            let files = self.folder.path().join(number.to_string());
            let place = Place {
                index: Some(&index),
                work_tree: Some(&files),
            };
            // Every path comes with an `H`, and one that differs or is missing also with a `C`.
            let args = ["ls-files", "-t", "-c", "-m", "-z"];
            let out = run::git_at(&args, &place, None, top, options).map_err(|e| e.to_string())?;
            if !out.status.success() {
                let text = out.failed(&args).to_string();
                return Err(filters::as_written(&text, top, plain));
            }
            let (mut known, mut other) = (HashSet::new(), HashSet::new());
            for entry in out.stdout.split(|&b| b == 0) {
                match entry {
                    [b'H', b' ', path @ ..] => known.insert(path),
                    [_, b' ', path @ ..] => other.insert(path),
                    _ => false,
                };
            }
            let same = |path: &&[u8]| known.contains(path) && !other.contains(path);
            unchanged.extend(paths.into_iter().filter(same).map(<[u8]>::to_vec));
        }
        Ok(unchanged)
    }
}

/// What is on disk at `rel`.
fn look(top: &Path, rel: &Path) -> Result<Found, GitError> {
    look_in(top, rel).map_err(|e| stuck(rel, &e))
}

/// What is on disk at `rel`, a path only the target has. In another repository's folder nothing
/// is the move's.
fn look_added(top: &Path, rel: &Path) -> Result<Found, GitError> {
    look_outside(top, rel).map_err(|e| stuck(rel, &e))
}

/// `look_added` with the system's own error.
fn look_outside(top: &Path, rel: &Path) -> io::Result<Found> {
    let above = repository_above(top, rel)?;
    above.map_or_else(|| look_in(top, rel), |folder| Ok(Found::Behind(folder)))
}

/// The first folder above `rel`, below the top, that holds a `.git` of its own.
fn repository_above(top: &Path, rel: &Path) -> io::Result<Option<PathBuf>> {
    for parent in twins::above(rel) {
        match top.join(parent).join(".git").symlink_metadata() {
            Ok(_) => return Ok(Some(parent.to_path_buf())),
            Err(e) if twins::not_there(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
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
fn all_at_local(top: &Path, work: &Work, old: &End, modes: bool) -> Result<bool, GitError> {
    let mut entries = None;
    for change in &work.changes {
        let rel = rel_path(&change.path)?;
        let there = match change.old {
            // A folder here holds files of my own end, or is no work of the move.
            Side::Absent => match look_added(top, &rel)? {
                Found::Absent | Found::Behind(_) | Found::Folder { empty: false } => true,
                Found::Folder { empty: true } if change.new != Side::Submodule => true,
                // The path of `local` that is the same file decides, further on.
                _ => work.is_twin(top, &rel, &mut entries)?,
            },
            side => {
                let (now, mine) = (look(top, &rel)?, old.found(side, &change.path)?);
                let twins = work.twins(top, &rel)?;
                match same(&now, &mine, modes) {
                    // The name counts too: a twin with the same text may have replaced the file.
                    true => {
                        twins.is_empty() || twins::listed(top, &rel).map_err(|e| stuck(&rel, &e))?
                    }
                    false => change.kept && twins.is_empty() && !(work.folds && gone(&now)),
                }
            }
        };
        if !there {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether a file is no longer at its path: it is missing, or a file or folder took its place.
fn gone(now: &Found) -> bool {
    matches!(now, Found::Absent | Found::Behind(_) | Found::Folder { .. })
}

/// What to do with a path of the move.
enum Step {
    Undo,
    Leave,
    /// This path, the user's own, stands where my end must return.
    InTheWay(PathBuf),
}

/// What the undo does at `rel`, where the disk has `now`, `local` holds `mine`, and the move may
/// have written any of `theirs`. Anything that git cannot have left there is a save and stays.
fn judge(now: &Found, rel: &Path, mine: &Found, theirs: &[Found], modes: bool) -> Step {
    if same(now, mine, modes) {
        return Step::Leave;
    }
    let written = |end: &Found| matches!(end, Found::File { .. } | Found::Link(_));
    let starts = |end: &Found, start: &[u8]| matches!(end, Found::File { bytes, .. } if bytes.starts_with(start));
    let undo = match now {
        Found::Behind(parent) => return Step::InTheWay(parent.clone()),
        Found::Absent => true,
        // Git empties a file before it writes it, so no end has to hold one.
        Found::File { bytes, .. } if bytes.is_empty() => {
            written(mine) || theirs.iter().any(written)
        }
        Found::File { bytes, .. } => {
            starts(mine, bytes) || theirs.iter().any(|end| starts(end, bytes))
        }
        Found::Link(_) => theirs.contains(now),
        Found::Folder { empty: true } => written(mine) || theirs.contains(&Found::Submodule),
        Found::Folder { empty: false } if written(mine) => {
            return Step::InTheWay(rel.to_path_buf());
        }
        Found::Folder { empty: false } | Found::Special | Found::Submodule => false,
    };
    if undo { Step::Undo } else { Step::Leave }
}

/// A file that an undo let be, since it is neither end's: its path, and git's paths of what `local`
/// and the target hold there.
struct Kept<'c> {
    rel: PathBuf,
    old: Option<&'c [u8]>,
    new: Vec<&'c [u8]>,
}

/// What an undo did.
struct Undone<'c> {
    written: HashSet<PathBuf>,
    kept: Vec<Kept<'c>>,
}

/// Put every changed path back to what `local` holds there, except where the user saved since. With
/// `only`, of `local`'s files just those come back. The move may have written any of `news`.
fn put_back<'c>(
    top: &Path,
    work: &'c Work,
    old: &End,
    news: &[New],
    modes: bool,
    only: Option<&HashSet<&[u8]>>,
) -> Result<Undone<'c>, GitError> {
    let mut entries = None;
    let mut written = HashSet::new();
    let mut kept = Vec::new();
    let is_file = |side| side == Side::File;
    // The target's own paths go first, so the folder or name of a returning file is free.
    let added = |c: &&Change| c.old == Side::Absent && !work.turned;
    for change in work.changes.iter().filter(added) {
        let rel = rel_path(&change.path)?;
        let mut theirs = Vec::new();
        for new in news {
            new.add(change, &mut theirs)?;
        }
        // Looked at again right here: a save since the first comparison must stay.
        let now = look_added(top, &rel)?;
        // The same file as one of `local`'s is never removed; it is judged as that one, below.
        let missing = match now {
            Found::Absent | Found::Behind(_) | Found::Folder { empty: false } => true,
            // A folder is what the move makes only for a submodule.
            Found::Folder { empty: true } => change.new != Side::Submodule,
            _ => false,
        };
        if !missing && work.is_twin(top, &rel, &mut entries)? {
            continue;
        }
        match judge(&now, &rel, &Found::Absent, &theirs, modes) {
            Step::Undo => remove(top, &rel)?,
            Step::Leave if matches!(now, Found::File { .. }) && is_file(change.new) => {
                let (old, new) = (None, vec![change.path.as_slice()]);
                kept.push(Kept { rel, old, new });
                continue;
            }
            Step::Leave => {}
            // Behind a link, a file or another repository nothing is the move's, and no folder there
            // is ours to remove.
            Step::InTheWay(_) => continue,
        }
        remove_empty_parents(top, &rel, &work.submodules);
    }
    let asked = |c: &&Change| only.is_none_or(|only| only.contains(c.path.as_slice()));
    let back = work.changes.iter().filter(|c| c.old != Side::Absent);
    for change in back.filter(asked) {
        let rel = rel_path(&change.path)?;
        let mine = old.found(change.old, &change.path)?;
        let twins = work.twins(top, &rel)?;
        let now = look(top, &rel)?;
        // Without a twin the move took an unchanged file away only to make room for a folder of
        // its name, or for a file named like its folder. It is put back, and nothing is removed.
        if change.kept && twins.is_empty() {
            if !(work.folds && gone(&now)) || same(&now, &mine, modes) {
                continue;
            }
            if matches!(now, Found::Folder { .. }) {
                return Err(in_the_way(&rel));
            }
        }
        let mut theirs = Vec::new();
        let own = (!change.kept).then_some(change);
        let targets: Vec<&Change> = own.into_iter().chain(twins.iter().copied()).collect();
        for new in news {
            for target in &targets {
                new.add(target, &mut theirs)?;
            }
        }
        let step = judge(&now, &rel, &mine, &theirs, modes);
        let left = matches!(step, Step::Leave) && !same(&now, &mine, modes);
        if left && matches!(now, Found::File { .. }) {
            let targets = targets.iter().filter(|c| is_file(c.new));
            kept.push(Kept {
                rel: rel.clone(),
                old: is_file(change.old).then_some(change.path.as_slice()),
                new: targets.map(|c| c.path.as_slice()).collect(),
            });
        }
        match step {
            Step::Undo => {
                restore(top, &rel, &mine)?;
                written.insert(rel);
            }
            Step::Leave if twins.is_empty() => {}
            Step::Leave => respell(top, &rel, twins[0]),
            Step::InTheWay(path) => return Err(in_the_way(&path)),
        }
    }
    Ok(Undone { written, kept })
}

/// Have the disk keep the files of `local` and the folders of every changed path, so a power cut
/// after the ref goes can't undo the undo. It runs once after the last write. On Unix each file is
/// synced, then each folder up to the top, which keeps the names. On Windows only the files are:
/// no call here forces their names out, those rest on the file system's own log.
fn keep(top: &Path, work: &Work, written: &HashSet<PathBuf>) -> Result<(), GitError> {
    let mut folders = HashSet::new();
    for change in &work.changes {
        let rel = rel_path(&change.path)?;
        let synced = match change.old {
            Side::File => sync_file(&top.join(&rel)),
            _ => Ok(()),
        };
        match synced {
            // An earlier call may have written it, so all are synced, but this one only answers
            // for its own.
            Err(e) if written.contains(&rel) => return Err(unsaved(&rel, &e)),
            _ => {}
        }
        folders.extend(rel.ancestors().skip(1).map(Path::to_path_buf));
    }
    if cfg!(unix) {
        for folder in folders {
            sync_folder(&top.join(&folder)).map_err(|e| unsaved(&folder, &e))?;
        }
    }
    Ok(())
}

/// Sync the file at `path`; what is no file any more is the user's own doing.
fn sync_file(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Err(e) if !twins::not_there(&e) => return Err(e),
        _ => return Ok(()),
    }
    // Windows syncs only what is open for writing.
    File::options()
        .read(true)
        .write(cfg!(windows))
        .open(path)?
        .sync_all()
}

/// Sync the names in the folder at `path`. What is no folder is never opened, since a pipe in its
/// place would block, and a disk without such a call has nothing more to offer.
pub(super) fn sync_folder(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Err(e) if !twins::not_there(&e) => return Err(e),
        _ => return Ok(()),
    }
    match File::open(path).and_then(|folder| folder.sync_all()) {
        Err(e) if twins::not_there(&e) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        synced => synced,
    }
}

/// Give the file at `rel` its own name again when the disk has it under its twin's. Best effort:
/// git takes both names for one here.
fn respell(top: &Path, rel: &Path, twin: &Change) {
    if let (Ok(false), Ok(theirs)) = (twins::listed(top, rel), rel_path(&twin.path)) {
        let _ = fs::rename(top.join(theirs), top.join(rel));
    }
}

/// Remove the file, link or empty folder at `rel`; a folder with files in it is refused.
fn remove(top: &Path, rel: &Path) -> Result<(), GitError> {
    remove_there(top, rel).map_err(|e| stuck(rel, &e))
}

/// `remove` with the system's own error.
fn remove_there(top: &Path, rel: &Path) -> io::Result<()> {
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
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Remove the folders above `rel` that hold nothing any more, up to but never the top or the
/// folder of one of `submodules`.
fn remove_empty_parents(top: &Path, rel: &Path, submodules: &[PathBuf]) {
    for parent in twins::above(rel) {
        let submodule =
            |sub: &PathBuf| !matches!(twins::one_file(top, parent, sub, false), Ok(false));
        if submodules.iter().any(submodule) {
            return;
        }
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
        Found::File { bytes, exec } => create(path, *exec)?.write_all(bytes),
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
pub(super) fn rel_path(path: &[u8]) -> Result<PathBuf, GitError> {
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

/// Bring the index back to `local` at the `recorded` paths of a move. What else is `staged` is the
/// user's and stays so; no file is written.
fn reset_index(
    top: &Path,
    local: &str,
    recorded: &HashSet<Vec<u8>>,
    staged: &HashSet<Vec<u8>>,
    options: &GitOptions,
) -> Result<(), GitError> {
    if staged.is_subset(recorded) {
        return read_tree_reset(top, local, options);
    }
    let mut input = Vec::new();
    for path in staged.intersection(recorded) {
        input.extend_from_slice(path);
        input.push(0);
    }
    // To git no path means every path.
    if input.is_empty() {
        return Ok(());
    }
    let args = [
        "-c",
        "submodule.recurse=false",
        "reset",
        "-q",
        "--pathspec-from-file=-",
        "--pathspec-file-nul",
        local,
    ];
    let out = run::git_write_input(&args, input, top, options)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(out.failed(&args)),
    }
}

/// Have git compare the text of the files that the move or its undo may have written. It takes a
/// file for changed by its size alone, and the index can hold the size of the same text with other
/// line ends. What is staged stays, `own` is not touched, nor is an entry that git was told not to
/// look at.
fn forget_sizes(
    top: &Path,
    changes: &[Change],
    own: &HashSet<&Vec<u8>>,
    options: &GitOptions,
) -> Result<(), GitError> {
    let files = changes
        .iter()
        .filter(|c| matches!(c.old, Side::File | Side::Link) && !own.contains(&c.path));
    let files: HashSet<&[u8]> = files.map(|c| c.path.as_slice()).collect();
    if files.is_empty() {
        return Ok(());
    }
    let listed = printed(&["ls-files", "-v", "-s", "-z"], top, options).map_err(|e| cannot(&e))?;
    let mut input = Vec::new();
    for entry in listed.split(|&b| b == 0) {
        // `H <mode> <id> <stage>`, a tab, then the path. Marked entries have another letter.
        let Some(entry) = entry.strip_prefix(b"H ") else {
            continue;
        };
        let mut halves = entry.splitn(2, |&b| b == b'\t');
        if let (Some(meta), Some(path)) = (halves.next(), halves.next())
            && meta.ends_with(b" 0")
            && files.contains(path)
        {
            input.extend_from_slice(entry);
            input.push(0);
        }
    }
    if input.is_empty() {
        return Ok(());
    }
    // An entry made this way has no size, and then git reads the file. `core.ignoreStat` would mark
    // it as one not to look at, which hides an edit.
    let args = [
        "-c",
        "core.ignoreStat=false",
        "update-index",
        "-z",
        "--index-info",
    ];
    let out = run::git_write_input(&args, input, top, options)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(out.failed(&args)),
    }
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

/// Write the target's end once, so a commit git cannot check out fails before anything moves. A file
/// whose filter needs a script that git writes before it is left to git's own move.
/// Returns where the files and links lie that the target no longer has.
pub(super) fn prove(
    root: &Path,
    lock: &MoveLock,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<Vec<PathBuf>, String> {
    let top = &top_folder(root, opts).map_err(|e| e.to_string())?;
    let changes = changes(top, local, target, opts)?;
    let paths: Vec<&[u8]> = changes
        .iter()
        .filter(|c| matches!(c.new, Side::File | Side::Link))
        .map(|c| c.path.as_slice())
        .collect();
    let written: HashSet<&[u8]> = paths.iter().copied().collect();
    // Git writes in the order of the names, by their bytes.
    let in_time = |path: &[u8], stale: &Stale| {
        let mut scripts = stale.scripts.iter().map(Vec::as_slice);
        scripts.all(|script| script < path && written.contains(script))
    };
    target_end(top, lock, target, &paths, &in_time, opts)?;
    Ok(gone_paths(top, &changes))
}

/// The files of `target`, where a switch from `local` has just put HEAD, that git did not write:
/// it says that the file differs from the index, both versions differ there, and the disk holds the
/// old file, nothing, or a cut-off piece of the new one. For a new name the old file is one that
/// `target` lacks and that is the same file on this disk. As git's paths, from the top folder. An
/// error when a filter that fails, or that the switch itself changed, leaves it open.
pub(super) fn unwritten(
    top: &Path,
    lock: &MoveLock,
    local: &str,
    target: &str,
    options: &GitOptions,
) -> Result<Vec<Vec<u8>>, String> {
    let args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=no",
        "--no-renames",
        // Shows a missing submodule whatever its settings say, and starts no git inside one.
        "--ignore-submodules=dirty",
    ];
    let status = printed(&args, top, options)?;
    let differs: HashSet<&[u8]> = status
        .split(|&b| b == 0)
        .filter_map(|entry| match entry {
            [b' ', b'M' | b'D' | b'T', b' ', path @ ..] => Some(path),
            _ => None,
        })
        .collect();
    if differs.is_empty() {
        return Ok(Vec::new());
    }
    let text = |e: GitError| e.to_string();
    let modes = config_bool(top, "core.fileMode", true, options).map_err(text)?;
    let changes = changes(top, local, target, options)?;
    let mut twins = HashMap::new();
    for old in deleted(&changes) {
        // A name this system can't have is no file here.
        if let Ok(rel) = rel_path(&old.path)
            && let Some(here) = on_disk(top, &rel).map_err(text)?
        {
            twins.insert(here, old);
        }
    }
    let mut missed = HashSet::new();
    // What is there instead of the new file, and the change that has the old one.
    let mut doubts = Vec::new();
    let mine = |c: &&Change| c.new != Side::Absent && differs.contains(c.path.as_slice());
    for change in changes.iter().filter(mine) {
        let rel = rel_path(&change.path).map_err(text)?;
        let now = look(top, &rel).map_err(text)?;
        if now == Found::Absent {
            missed.insert(change.path.as_slice());
            continue;
        }
        let old = match change.old {
            Side::Absent => {
                let here = on_disk(top, &rel).map_err(text)?;
                here.and_then(|here| twins.get(&here).copied())
            }
            _ => Some(change),
        };
        doubts.push((change, now, old));
    }
    if !doubts.is_empty() {
        let plain = options;
        let options = &filters::strict(top, options)?;
        let on = |side| matches!(side, Side::File | Side::Link);
        let new = doubts.iter().filter(|(c, ..)| on(c.new));
        let new: Vec<&[u8]> = new.map(|(c, ..)| c.path.as_slice()).collect();
        let old = doubts.iter().filter_map(|(.., old)| *old);
        let old: BTreeSet<&[u8]> = old
            .filter(|c| on(c.old))
            .map(|c| c.path.as_slice())
            .collect();
        let old: Vec<&[u8]> = old.into_iter().collect();
        let new = write_end(top, lock, target, &new, options)?;
        let old = write_end(top, lock, local, &old, options)?;
        // Saved in another form than git writes, so git has to say whether it is the old file.
        let mut unlike = Vec::new();
        // What neither end explains, by its path there.
        let (mut open_new, mut open_old) = (Vec::new(), Vec::new());
        for (change, now, before) in &doubts {
            let theirs = new.found(change.new, &change.path).map_err(text)?;
            if same(now, &theirs, modes) {
                continue;
            }
            if cut_off(now, &theirs) {
                missed.insert(change.path.as_slice());
                continue;
            }
            let Some(before) = before else {
                open_new.push(change.path.as_slice());
                continue;
            };
            let mine = old.found(before.old, &before.path).map_err(text)?;
            if same(now, &mine, modes) {
                missed.insert(change.path.as_slice());
            } else if matches!((now, &mine), (Found::File { .. }, Found::File { .. })) {
                unlike.push((before.path.as_slice(), now, change.path.as_slice()));
            } else {
                open_new.push(change.path.as_slice());
            }
        }
        let asked: Vec<_> = unlike.iter().map(|(at, now, _)| (*at, *now)).collect();
        let unchanged = old.unchanged(top, &asked, options)?;
        for (at, _, path) in unlike {
            if unchanged.contains(at) {
                missed.insert(path);
            } else {
                open_new.push(path);
                open_old.push(at);
            }
        }
        let filters = Filters::read(top, plain)?;
        let moved: Vec<&[u8]> = changes.iter().map(|c| c.path.as_slice()).collect();
        for (end, open) in [(&new, open_new), (&old, open_old)] {
            if open.is_empty() {
                continue;
            }
            let names = end.filters_of(top, &open, plain)?;
            let runs = |name: &[u8]| !filters.scripts(name, &moved, true).is_empty();
            if let Some(name) = names.iter().find(|name| runs(name)) {
                let name = String::from_utf8_lossy(name);
                return Err(format!("the switch changed what the filter {name} runs"));
            }
        }
    }
    let paths = changes.iter().map(|c| &c.path);
    Ok(paths
        .filter(|path| missed.contains(path.as_slice()))
        .cloned()
        .collect())
}

/// Whether `now` is only the beginning of `end`: git stopped while it wrote the file.
fn cut_off(now: &Found, end: &Found) -> bool {
    match (now, end) {
        (Found::File { bytes, .. }, Found::File { bytes: whole, .. }) => {
            bytes.len() < whole.len() && whole.starts_with(bytes)
        }
        _ => false,
    }
}

/// Where the files and links lie that a move deletes.
fn gone_paths(top: &Path, changes: &[Change]) -> Vec<PathBuf> {
    // A name this system can't have is no file here.
    let gone = deleted(changes).filter_map(|c| rel_path(&c.path).ok());
    gone.map(|rel| top.join(rel)).collect()
}

/// The files and links of a move's start that its target no longer has.
fn deleted(changes: &[Change]) -> impl Iterator<Item = &Change> {
    let gone = |c: &&Change| matches!(c.old, Side::File | Side::Link) && c.new == Side::Absent;
    changes.iter().filter(gone)
}

/// The files of `local` that neither HEAD nor the index has and that are still here, as the user
/// reads them.
pub(super) fn still_here(
    top: &Path,
    local: &str,
    options: &GitOptions,
) -> Result<Vec<String>, String> {
    let head = head_id(top, options).map_err(|e| e.to_string())?;
    let changes = changes(top, local, &head, options)?;
    let taken = Taken::read(top, options)?;
    let rels = deleted(&changes).filter_map(|c| rel_path(&c.path).ok());
    let here =
        |rel: &PathBuf| still_there(&top.join(rel)) && !matches!(taken.has(top, rel), Ok(true));
    Ok(rels.filter(here).map(|rel| shown(&rel)).collect())
}

/// Whether something that is no folder is still at one of `gone`. One look at the disk each.
fn any_left(gone: &[PathBuf]) -> bool {
    gone.iter().any(|path| still_there(path))
}

/// Whether something that is no folder is at `path`, or may be since the disk does not say.
fn still_there(path: &Path) -> bool {
    match path.symlink_metadata() {
        Ok(meta) => !meta.is_dir(),
        Err(e) => !twins::not_there(&e),
    }
}

/// Why a clean-up ended, and git's paths that later ones must still look at. `None` when it stopped
/// before it had looked at every path, or when none can be forgotten: the record stays as it is.
struct Stopped {
    error: GitError,
    watch: Option<Vec<Vec<u8>>>,
}

impl From<GitError> for Stopped {
    fn from(error: GitError) -> Self {
        Self { error, watch: None }
    }
}

/// Remove the files of `local` that a finished move to `target` could not. A path is left over when
/// the disk holds exactly `local`'s text there, as git writes or as it stores it, and neither HEAD
/// nor the index has it, wherever HEAD is, and git does not ignore it; all others stay. `Ok` when
/// none is left over any more, `NotRemoved` for the first that would not go or that git cannot
/// compare. `Unfinished` once git holds a lock: from then on nothing is removed. An ignored file
/// below one of the folders `rules` is `NotRemoved` too, since their rules may still change.
fn clear_left(
    top: &Path,
    lock: &MoveLock,
    local: &str,
    target: &str,
    rules: &[PathBuf],
    options: &GitOptions,
) -> Result<(), Stopped> {
    let changes = changes(top, local, target, options).map_err(|e| unlisted(&e))?;
    // A `.gitignore` that goes can show git a file that was let be, so only a pass that finds
    // nothing left ends this. Each one the team deleted may cost a pass, and so may a person's.
    let gone = deleted(&changes).filter(|c| holds_rules(&c.path)).count();
    let mut own = HashSet::new();
    for _ in 0..gone + 3 {
        match clear_pass(top, lock, local, &changes, &mut own, rules, options) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(mut stopped) => {
                let all = deleted(&changes).count();
                stopped.watch = stopped.watch.filter(|watch| watch.len() < all);
                return Err(stopped);
            }
        }
    }
    let error = GitError::Unfinished(
        "Old files may still be here, since git's ignore rules changed while they were removed. \
         Nothing is lost. Try again."
            .to_owned(),
    );
    Err(error.into())
}

/// One pass of [`clear_left`] over all of `changes`, with git's rules as they are now. `true` when
/// it found nothing left over, `false` when there was something, which is gone or let be by now.
/// `own` gets the files that are known to hold something else: a pass may remove the script that
/// the next one would need to see that again.
fn clear_pass(
    top: &Path,
    lock: &MoveLock,
    local: &str,
    changes: &[Change],
    own: &mut HashSet<PathBuf>,
    rules: &[PathBuf],
    options: &GitOptions,
) -> Result<bool, Stopped> {
    let mut there: Vec<(PathBuf, &Change)> = deleted(changes)
        .filter_map(|c| Some((rel_path(&c.path).ok()?, c)))
        .filter(|(rel, _)| still_there(&top.join(rel)))
        .collect();
    if there.is_empty() {
        return Ok(true);
    }
    // What somebody kept must not wait for git to write its old text, which may never work again.
    // This only takes paths out, so when it can't be told here, `clear_once` still finds out.
    let taken = Taken::read(top, options).ok();
    there.retain(|(rel, _)| {
        let has = |taken: &Taken| matches!(taken.has(top, rel), Ok(true));
        let may_be_left = matches!(
            look_outside(top, rel),
            Ok(Found::File { .. } | Found::Link(_)) | Err(_)
        );
        may_be_left && !taken.as_ref().is_some_and(has)
    });
    let rels: Vec<&Path> = there.iter().map(|(rel, _)| rel.as_path()).collect();
    let ignored = |rels: &[&Path]| {
        let taken = taken.as_ref()?;
        taken.ignored(top, rels, options).ok()
    };
    let kept_out = ignored(&rels).unwrap_or_default();
    let (hidden, there): (Vec<_>, Vec<_>) =
        (there.into_iter()).partition(|(rel, _)| kept_out.contains(rel));
    let Some((first, _)) = there.first() else {
        return let_be(top, lock, local, &hidden, rules, options).map(|()| true);
    };
    let uncompared = |e: &str| not_removed(first, &not_compared(e), there.len() - 1);
    let modes =
        config_bool(top, "core.fileMode", true, options).map_err(|e| uncompared(&e.to_string()))?;
    let stored = stored(top, &there, options).map_err(|e| uncompared(&e))?;
    let mut old = Vec::new();
    let mut unknown = BTreeMap::new();
    let written = written(top, lock, local, &there, options);
    for (((rel, _), written), stored) in there.iter().zip(written).zip(stored) {
        match forms(written, stored) {
            Ok(texts) => old.push((rel.as_path(), texts)),
            Err(why) => drop(unknown.insert(rel.as_path(), not_compared(&why))),
        }
    }
    let known: HashMap<&Path, &Vec<Found>> = old.iter().map(|(rel, texts)| (*rel, texts)).collect();
    let unlike: Vec<(&Path, &[u8])> = (there.iter())
        .filter(|(rel, _)| !own.contains(rel))
        .filter(|(rel, _)| {
            let texts = known.get(rel.as_path());
            texts.is_some_and(|texts| is_other_file(top, rel, texts, modes))
        })
        .map(|(rel, change)| (rel.as_path(), change.path.as_slice()))
        .collect();
    let paths: Vec<&[u8]> = unlike.iter().map(|(_, path)| *path).collect();
    let open = doubts(top, lock, local, &paths, false, options);
    for (rel, path) in unlike {
        match open.get(path) {
            Some(why) => drop(unknown.insert(rel, not_compared(why))),
            None => drop(own.insert(rel.to_path_buf())),
        }
    }
    old.retain(|(rel, _)| !unknown.contains_key(rel));
    // A scanner or an editor often holds a file only for a moment.
    let mut tried = clear_once(top, &old, modes, unknown.len(), options)?;
    for _ in 0..2 {
        if tried.stuck.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
        let again = clear_once(top, &old, modes, unknown.len(), options)?;
        tried = Tried {
            found: tried.found || again.found,
            ..again
        };
    }
    let mut stuck = tried.stuck;
    stuck.extend(unknown);
    let Some((rel, why)) = stuck.first_key_value() else {
        // Git took its time to write the old texts, so the rules count as they are now.
        let asked: Vec<&Path> = kept_out.iter().map(PathBuf::as_path).collect();
        let still = || ignored(&asked).is_some_and(|still| still == kept_out);
        let done = !tried.found && (kept_out.is_empty() || still());
        if done {
            let_be(top, lock, local, &hidden, rules, options)?;
        }
        return Ok(done);
    };
    let error = not_removed(rel, why, stuck.len() - 1);
    // An ignored file stays on record too: the rule may be one of the stuck files.
    let stays = |rel: &Path| stuck.contains_key(rel) || tried.ignored.contains(rel);
    let hidden = maybe_old(top, lock, local, &hidden, modes, options);
    let watch = (there.iter().filter(|(rel, _)| stays(rel)))
        .chain(hidden)
        .map(|(_, change)| change.path.clone())
        .collect();
    Err(Stopped {
        error,
        watch: Some(watch),
    })
}

/// Let the files `hidden` be, which git ignores. An error when one may hold `local`'s text and is
/// below one of the folders `rules`: the new rules there may show it to git.
fn let_be(
    top: &Path,
    lock: &MoveLock,
    local: &str,
    hidden: &[(PathBuf, &Change)],
    rules: &[PathBuf],
    options: &GitOptions,
) -> Result<(), Stopped> {
    let below = |(rel, _): &&(PathBuf, &Change)| rules.iter().any(|folder| rel.starts_with(folder));
    let hidden: Vec<_> = hidden.iter().filter(below).cloned().collect();
    let Some((first, _)) = hidden.first() else {
        return Ok(());
    };
    let modes = config_bool(top, "core.fileMode", true, options)
        .map_err(|e| not_removed(first, &not_compared(&e.to_string()), hidden.len() - 1))?;
    let old = maybe_old(top, lock, local, &hidden, modes, options);
    let Some((first, _)) = old.first() else {
        return Ok(());
    };
    let why = "git ignores it, maybe only until the switch is finished";
    Err(Stopped {
        error: not_removed(first, why, old.len() - 1),
        watch: Some(old.iter().map(|(_, change)| change.path.clone()).collect()),
    })
}

/// Those of `hidden`, the files git ignores, that are not known to hold something else than
/// `local`'s text. Asked with one call for all, so a text that git can't write keeps every one.
fn maybe_old<'a, 'c>(
    top: &Path,
    lock: &MoveLock,
    local: &str,
    hidden: &'a [(PathBuf, &'c Change)],
    modes: bool,
    options: &GitOptions,
) -> Vec<&'a (PathBuf, &'c Change)> {
    if hidden.is_empty() {
        return Vec::new();
    }
    let all: Vec<&[u8]> = hidden.iter().map(|(_, c)| c.path.as_slice()).collect();
    let end = write_end(top, lock, local, &all, options);
    let (Ok(end), Ok(stored)) = (end, stored(top, hidden, options)) else {
        return hidden.iter().collect();
    };
    let changed = |(rel, change): &(PathBuf, &Change), stored| {
        let texts = forms(end.written(&change.path, rel), stored);
        texts.is_ok_and(|texts| matches!(left_over(top, rel, &texts, modes), Ok(false)))
    };
    let (changed, mut kept): (Vec<_>, Vec<_>) =
        (hidden.iter().zip(stored)).partition(|(file, stored)| changed(file, stored.clone()));
    let paths: Vec<&[u8]> = (changed.iter())
        .map(|((_, change), _)| change.path.as_slice())
        .collect();
    let open = doubts(top, lock, local, &paths, false, options);
    let open = |((_, change), _): &(&(PathBuf, &Change), _)| open.contains_key(&change.path);
    kept.extend(changed.into_iter().filter(open));
    kept.into_iter().map(|(file, _)| file).collect()
}

/// Whether `rel` is a file that holds none of `texts`, those of an old file.
fn is_other_file(top: &Path, rel: &Path, texts: &[Found], modes: bool) -> bool {
    let is_file = |found: &Found| matches!(found, Found::File { .. });
    texts.iter().any(is_file)
        && look_outside(top, rel)
            .is_ok_and(|now| is_file(&now) && !texts.iter().any(|text| same(&now, text, modes)))
}

/// The forms an old text can have on disk: as git writes it, and as git stores it, since git also
/// takes a file for unchanged whose line ends it would write in another way.
fn forms(
    written: Result<Found, String>,
    stored: Result<Vec<u8>, String>,
) -> Result<Vec<Found>, String> {
    let (written, bytes) = (written?, stored?);
    let stored = match &written {
        Found::File { exec, .. } => Some(Found::File { bytes, exec: *exec }),
        _ => None,
    };
    Ok([Some(written), stored].into_iter().flatten().collect())
}

/// Whether `rel` holds exactly one of `texts`. Never `judge`, which also takes an empty or a cut
/// file for the move's.
fn left_over(top: &Path, rel: &Path, texts: &[Found], modes: bool) -> io::Result<bool> {
    let now = look_outside(top, rel)?;
    Ok(texts.iter().any(|text| same(&now, text, modes)))
}

/// What git writes for each of `paths` of `local`, or why it can't.
fn written(
    top: &Path,
    lock: &MoveLock,
    local: &str,
    paths: &[(PathBuf, &Change)],
    options: &GitOptions,
) -> Vec<Result<Found, String>> {
    let all: Vec<&[u8]> = paths.iter().map(|(_, c)| c.path.as_slice()).collect();
    // Git ends at the first file it can't write, so then each gets a call of its own.
    let together = write_end(top, lock, local, &all, options).ok();
    let text = |(rel, change): &(PathBuf, &Change)| match &together {
        Some(end) => end.written(&change.path, rel),
        None => write_end(top, lock, local, &[&change.path], options)?.written(&change.path, rel),
    };
    paths.iter().map(text).collect()
}

/// The bytes git has stored for the start of each of `paths`, or why it has none.
fn stored(
    top: &Path,
    paths: &[(PathBuf, &Change)],
    options: &GitOptions,
) -> Result<Vec<Result<Vec<u8>, String>>, String> {
    let ids: Vec<&str> = paths.iter().map(|(_, c)| c.old_id.as_str()).collect();
    let input = ids.iter().map(|id| format!("{id}\n")).collect::<String>();
    let args = ["cat-file", "--batch"];
    let out = run::git_input(&args, input.into_bytes(), top, options).map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(out.failed(&args).to_string());
    }
    let mut rest = out.stdout.as_slice();
    let blob = |id| next_blob(id, &mut rest).ok_or_else(|| format!("git has no object {id}"));
    Ok(ids.into_iter().map(blob).collect())
}

/// Take the answer for the blob `id` off the front of what `cat-file --batch` printed: a line
/// `<id> blob <size>`, the bytes and a line end. For an object it does not have, git prints another
/// line only.
fn next_blob(id: &str, rest: &mut &[u8]) -> Option<Vec<u8>> {
    let end = rest.iter().position(|&b| b == b'\n')?;
    let line = &rest[..end];
    *rest = &rest[end + 1..];
    let size = std::str::from_utf8(line).ok()?;
    let size: usize = size.strip_prefix(&format!("{id} blob "))?.parse().ok()?;
    let (bytes, after) = rest.split_at_checked(size)?;
    *rest = after.strip_prefix(b"\n")?;
    Some(bytes.to_vec())
}

/// What one try at the files left over came to.
struct Tried<'a> {
    /// Whether any was left over.
    found: bool,
    /// Those that would not go, and why.
    stuck: BTreeMap<&'a Path, String>,
    /// Those that were let be only because git ignores them.
    ignored: HashSet<&'a Path>,
}

/// One try at every path of `old`, each with the forms `local`'s text can have. An error that no
/// other try would change is `Err`, which counts `others`, the stuck files that are not in `old`, too.
///
/// The order guards against a git in a terminal. A switch that starts after the first look refuses,
/// since the file is there untracked; one that ran already holds its lock or has the path in the
/// index by then.
fn clear_once<'a>(
    top: &Path,
    old: &[(&'a Path, Vec<Found>)],
    modes: bool,
    others: usize,
    options: &GitOptions,
) -> Result<Tried<'a>, GitError> {
    let mut stuck = BTreeMap::new();
    let mut ignored = HashSet::new();
    let mut left = Vec::new();
    for (rel, texts) in old {
        match left_over(top, rel, texts, modes) {
            Ok(true) => left.push((*rel, texts)),
            Ok(false) => {}
            Err(e) => drop(stuck.insert(*rel, e.to_string())),
        }
    }
    let found = !left.is_empty();
    if let Some(&(first, _)) = left.first() {
        // Nothing is removed before these checks, so every file is still here.
        let none_go = |why: &str| not_removed(first, why, left.len() - 1 + stuck.len() + others);
        match known_lock(top, None, options) {
            Ok(None) => {}
            Ok(Some(held)) => return Err(locked_after(&held)),
            Err(why) => return Err(none_go(&why)),
        }
        let taken = Taken::read(top, options).map_err(|e| none_go(&e))?;
        // It could be another name of any file here.
        if let Some(why) = &taken.unseen {
            return Err(none_go(why));
        }
        // Asked anew too: no `add -A` takes in what git ignores, so that may stay.
        let rels: Vec<&Path> = left.iter().map(|(rel, _)| *rel).collect();
        let kept_out = taken.ignored(top, &rels, options);
        let kept_out = kept_out.map_err(|e| none_go(&e))?;
        for (rel, texts) in left {
            if kept_out.contains(rel) {
                ignored.insert(rel);
                continue;
            }
            let removed = taken.has(top, rel).and_then(|has| {
                if !has && left_over(top, rel, texts, modes)? {
                    remove_there(top, rel)?;
                    remove_empty_parents(top, rel, &taken.submodules);
                }
                Ok(())
            });
            if let Err(e) = removed {
                stuck.insert(rel, e.to_string());
            }
        }
    }
    Ok(Tried {
        found,
        stuck,
        ignored,
    })
}

/// What HEAD and the index hold: none of it is left over from a move.
struct Taken {
    paths: HashSet<PathBuf>,
    /// The entry of the disk each path leads to, since a disk can take two names for one.
    entries: HashSet<twins::Entry>,
    submodules: Vec<PathBuf>,
    /// Those of them that are in the index.
    staged_submodules: Vec<PathBuf>,
    /// Why the entry of one of the paths could not be looked up.
    unseen: Option<String>,
}

impl Taken {
    fn read(top: &Path, options: &GitOptions) -> Result<Self, String> {
        let mut taken = Self {
            paths: HashSet::new(),
            entries: HashSet::new(),
            submodules: Vec::new(),
            staged_submodules: Vec::new(),
            unseen: None,
        };
        let head = ["ls-tree", "-r", "-z", "--full-tree", "HEAD"];
        let head = match printed(&head, top, options) {
            Err(_) if unborn(top, options) => Vec::new(),
            list => list?,
        };
        // Both print a mode first and the path after a tab.
        let index = printed(&["ls-files", "-s", "-z"], top, options)?;
        for (list, staged) in [(head, false), (index, true)] {
            for entry in list.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
                let mut halves = entry.splitn(2, |&b| b == b'\t');
                let (Some(meta), Some(path)) = (halves.next(), halves.next()) else {
                    return Err("git listed its files in an unknown way".to_owned());
                };
                // A name this system can't have is no file here.
                let Ok(rel) = rel_path(path) else {
                    continue;
                };
                match twins::entry(&top.join(&rel)) {
                    Ok(here) => taken.entries.extend(here),
                    Err(e) => {
                        let why = format!("{} cannot be looked up: {e}", shown(&rel));
                        taken.unseen.get_or_insert(why);
                    }
                }
                if meta.starts_with(b"160000 ") {
                    taken.submodules.push(rel.clone());
                    if staged {
                        taken.staged_submodules.push(rel.clone());
                    }
                }
                taken.paths.insert(rel);
            }
        }
        Ok(taken)
    }

    /// Those of `paths`, none of which is in the index, that git ignores by any of its rules, as
    /// `add -A` does. Below a submodule no rule counts, and git fails when it is asked there.
    fn ignored(
        &self,
        top: &Path,
        paths: &[&Path],
        options: &GitOptions,
    ) -> Result<HashSet<PathBuf>, String> {
        let below = |rel: &Path| {
            self.staged_submodules
                .iter()
                .any(|sub| rel.starts_with(sub))
        };
        let mut open: Vec<&Path> = paths.iter().copied().filter(|rel| !below(rel)).collect();
        let mut ignored = check_ignore(top, &["check-ignore", "-z", "--stdin"], &open, options)?;
        // Git also reads a name as a pattern, and calls it not ignored when a tracked file fits it.
        // Without the index it does not, but may miss rules that a sparse checkout left out.
        let pattern = |rel: &Path| in_git(rel).iter().any(|b| b"*?[\\".contains(b));
        open.retain(|rel| pattern(rel) && !ignored.contains(*rel));
        let args = ["check-ignore", "--no-index", "-z", "--stdin"];
        ignored.extend(check_ignore(top, &args, &open, options)?);
        Ok(ignored)
    }

    /// Whether `rel` is one of these paths, or the same file on this disk as one.
    fn has(&self, top: &Path, rel: &Path) -> io::Result<bool> {
        if self.paths.contains(rel) {
            return Ok(true);
        }
        let here = twins::entry(&top.join(rel))?;
        Ok(here.is_some_and(|here| self.entries.contains(&here)))
    }
}

/// Those of `paths` that the `check-ignore` call `args` names.
fn check_ignore(
    top: &Path,
    args: &[&str],
    paths: &[&Path],
    options: &GitOptions,
) -> Result<HashSet<PathBuf>, String> {
    if paths.is_empty() {
        return Ok(HashSet::new());
    }
    // The call takes no `--literal-pathspecs`; `./` keeps a leading `:` from being magic.
    let ask = |rel: &&Path| [b"./", in_git(rel).as_slice(), b"\0"].concat();
    let input = paths.iter().flat_map(ask).collect();
    let out = run::git_input(args, input, top, options).map_err(|e| e.to_string())?;
    // Exit 1 says that none is ignored; anything else is git failing.
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(out.failed(args).to_string());
    }
    let named = (out.stdout.split(|&b| b == 0)).filter(|path| !path.is_empty());
    let rel = |path: &[u8]| rel_path(path.strip_prefix(b"./").unwrap_or(path));
    let rels = named.map(|path| rel(path).map_err(|e| e.to_string()));
    rels.collect()
}

/// Whether HEAD names a branch that has no commit yet. `false` when that is not certain, as for a
/// branch that git cannot read.
fn unborn(top: &Path, options: &GitOptions) -> bool {
    let Ok(branch) = current_branch(top, options) else {
        return false;
    };
    let name = format!("refs/heads/{branch}");
    // Git only warns of a broken branch, and does not list it.
    let silent = run::git(&["for-each-ref", &name], top, options)
        .is_ok_and(|out| out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    // It says nothing at all where it may not look.
    let no_file = |path: &PathBuf| matches!(twins::entry(path), Ok(None));
    // A name that is not UTF-8 was changed on the way here, so nothing is known of it.
    silent
        && !branch.contains(char::REPLACEMENT_CHARACTER)
        && run::git_paths(top, options, &[name])
            .is_some_and(|paths| !paths.is_empty() && paths.iter().all(no_file))
}

/// Record both ends; fails when a move is already recorded. Returns the ref's id.
pub(super) fn make_ref(
    root: &Path,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<String, GitError> {
    let id = move_commit(root, local, target, MOVE, opts)?;
    // The empty old value makes git refuse when the ref exists.
    write(&["update-ref", "--no-deref", MOVE_REF, &id, ""], root, opts)?;
    Ok(id)
}

/// The commit that names both ends of a move; `says` is [`MOVE`] or [`TURNED`].
fn move_commit(
    cwd: &Path,
    local: &str,
    target: &str,
    says: &str,
    opts: &GitOptions,
) -> Result<String, GitError> {
    let tree = format!("{target}^{{tree}}");
    let args = ["commit-tree", "-p", local, "-p", target, "-m", says, &tree];
    own_commit(&args, cwd, opts)
}

/// Run the `commit-tree` call `args` and return the commit's id. It has an identity of its own: the
/// user's may be missing, and nobody ever sees this commit.
fn own_commit(args: &[&str], cwd: &Path, opts: &GitOptions) -> Result<String, GitError> {
    let identity = ["user.name=Apinata", "user.email=apinata@localhost"];
    let out = run::git_write(args, &identity, cwd, opts)?;
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned()),
        false => Err(out.failed(args)),
    }
}

/// Delete the ref `name` while it still holds `id`.
pub(super) fn drop_ref(
    cwd: &Path,
    name: &str,
    id: &str,
    options: &GitOptions,
) -> Result<(), GitError> {
    let args = ["update-ref", "--no-deref", "-d", name, id];
    write(&args, cwd, options)
}

/// Make the record of the move `id` and delete the move ref, both or neither. Git writes new refs
/// before it deletes old ones, so a crash in between leaves both.
fn swap(top: &Path, id: &str, options: &GitOptions) -> Result<(), GitError> {
    let input = format!("create {LEFT_REF} {id}\ndelete {MOVE_REF} {id}\n");
    update_refs(top, input, options)
}

/// Change several refs in one git call, a line of `input` for each.
fn update_refs(top: &Path, input: String, options: &GitOptions) -> Result<(), GitError> {
    let args = ["update-ref", "--no-deref", "--stdin"];
    let out = run::git_write_input(&args, input.into_bytes(), top, options)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(out.failed(&args)),
    }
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
pub(super) fn shown(rel: &Path) -> String {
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
        "{INTERRUPTED}{what}. {SAFE}{advice}, then try again."
    ))
}

/// How [`unfinished`] begins, which [`Waiting`] replaces for a switch that is done.
const INTERRUPTED: &str = "A pull or a branch switch was interrupted, and ";

const SAFE: &str = "Nothing is lost. ";

/// What the texts say before the files that a finished switch has not written.
pub(super) const NOT_WRITTEN: &str = "not every file could be written here yet";

/// What `e` means while a move that was cut off is undone.
fn not_undone(e: GitError) -> GitError {
    match e {
        GitError::Unfinished(_) | GitError::NotRemoved { .. } => e,
        GitError::Busy { lock } => locked(&lock),
        other => cannot(&other.to_string()),
    }
}

/// What `e` means once a move is done and only its refs or left files remain. It may come after the
/// last file went, so it says nothing of files.
fn not_closed(e: GitError) -> GitError {
    let (what, advice) = match e {
        GitError::Unfinished(_) | GitError::NotRemoved { .. } => return e,
        GitError::Busy { lock } => (
            format!("git's lock {} is still there", lock.display()),
            "Delete the lock if no git process is running",
        ),
        other => (redact_url(other.to_string().trim()), "Fix this"),
    };
    GitError::Unfinished(format!(
        "A pull or a branch switch is done, but Apinata could not clean up after it: {}. Nothing \
         is lost. {advice}, then try again.",
        what.trim_end_matches('.')
    ))
}

/// Git cannot read the commit of the ref `name`.
fn unreadable(name: &str) -> GitError {
    no_record(name, &format!("run git update-ref -d {name}"))
}

/// The file behind the ref `name` holds no id. Git also refuses to delete such a ref.
fn broken_file(root: &Path, name: &str, options: &GitOptions) -> GitError {
    let file = match git_dir(root, options) {
        Some(dir) => dir.join(name).display().to_string(),
        None => format!("{name} in git's folder"),
    };
    no_record(name, &format!("delete the file {file}"))
}

/// Nobody knows which files the move behind the ref `name` was about; `way_out` gets rid of it.
fn no_record(name: &str, way_out: &str) -> GitError {
    let (what, look) = match name {
        LEFT_REF => (
            "A pull or a branch switch is done, but git cannot read its record, so an old file may \
             still be here",
            "Look for such a file among the changed files",
        ),
        _ => (
            "A pull or a branch switch may be half done here, and git cannot read its record",
            "Compare the changed files with the last commit",
        ),
    };
    GitError::Unfinished(format!(
        "{what}. Apinata changed nothing. {look}, then {way_out} and try again."
    ))
}

/// Git, or the repository, does not allow the undo; `why` is git's text.
fn cannot(why: &str) -> GitError {
    unfinished(
        &format!(
            "it could not be finished or undone: {}",
            redact_url(why.trim())
        ),
        "Fix this",
    )
}

/// Nobody can tell whether the file at `rel` is the move's or the person's; `why` says what is
/// missing for that. `add` says whether `git add` is a way out.
fn open_file(rel: &Path, why: &str, add: bool) -> GitError {
    let why = redact_url(why.trim());
    let name = shown(rel);
    unfinished(
        &format!(
            "nobody can say whether you changed {name}: {}",
            why.trim_end_matches('.')
        ),
        &match add {
            true => format!(
                "Delete {name} if you did not, or else keep it with git add or move it elsewhere"
            ),
            false => format!("Delete {name} if you did not, or else move it elsewhere"),
        },
    )
}

/// Another git holds `lock`, or a killed one left it.
fn locked(lock: &Path) -> GitError {
    unfinished(
        &format!("git's lock {} is still there", lock.display()),
        "Delete it if no git process is running",
    )
}

/// Another git holds `lock` once a move is done, so nothing was interrupted.
fn locked_after(lock: &Path) -> GitError {
    GitError::Unfinished(format!(
        "git's lock {} is still there, so an old file could not be removed here yet. Nothing \
         is lost. Delete the lock if no git process is running, then try again.",
        lock.display()
    ))
}

/// The move is done, but git does not say which files it deleted; `why` is git's text.
fn unlisted(why: &str) -> GitError {
    let why = redact_url(why.trim());
    GitError::Unfinished(format!(
        "git could not list the old files that have to go: {}. Nothing is lost. Fix this, then \
         try again.",
        why.trim_end_matches('.')
    ))
}

/// The old file at `rel`, which a finished move should have removed, is still here, and so are
/// `more` others; `why` is the system's or git's text.
fn not_removed(rel: &Path, why: &str, more: usize) -> GitError {
    let why = redact_url(why.trim());
    let first = why.trim_end_matches('.');
    GitError::NotRemoved {
        path: shown(rel),
        why: match more {
            0 => why,
            1 => format!("{first}; 1 more file is stuck too"),
            _ => format!("{first}; {more} more files are stuck too"),
        },
    }
}

/// The reason when git does not give a file's old text, so nobody knows whether it was changed.
fn not_compared(why: &str) -> String {
    format!(
        "it could not be compared with its old version: {}. If you changed the file, move it \
         elsewhere or keep it with git add",
        redact_url(why.trim()).trim_end_matches('.')
    )
}

const STUCK: &str = "could not be written or removed: ";

/// The file at `rel` cannot be read, removed or written.
fn stuck(rel: &Path, why: &io::Error) -> GitError {
    let advice = match is_full(why) {
        true => MAKE_SPACE,
        false => Advice::LocalFile.text(),
    };
    let advice = advice.trim_end_matches(", then try again.");
    unfinished(&format!("{} {STUCK}{why}", shown(rel)), advice)
}

const MAKE_SPACE: &str = "Free some space on the disk";

fn is_full(why: &io::Error) -> bool {
    use io::ErrorKind::{QuotaExceeded, StorageFull};
    matches!(why.kind(), StorageFull | QuotaExceeded)
}

/// The disk did not confirm that it keeps `rel`, a file or a folder.
fn unsaved(rel: &Path, why: &io::Error) -> GitError {
    let name = match shown(rel) {
        name if name.is_empty() => "the top folder".to_owned(),
        name => name,
    };
    let advice = match is_full(why) {
        true => MAKE_SPACE,
        false => "Check the disk",
    };
    unfinished(
        &format!("{name} could not be saved to the disk: {why}"),
        advice,
    )
}

/// The user's own file, link or folder at `rel` is where a file of my end must return.
fn in_the_way(rel: &Path) -> GitError {
    unfinished(
        &format!("{} is in the way of a file that belongs there", shown(rel)),
        "Move it away",
    )
}

/// The disk has another file under the name `rel`, or spells the name in another way.
fn other_name(rel: &Path) -> GitError {
    unfinished(
        &format!(
            "{} is also the name of another file on this disk",
            shown(rel)
        ),
        "Rename or move that file",
    )
}

#[cfg(test)]
mod tests {
    use super::super::testbed::Bed;
    use super::*;
    use std::fs;
    use std::io;
    use std::time::SystemTime;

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
            text.starts_with("A pull or a branch switch was interrupted, and git's lock "),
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

    // In every test below a path only the target has may be the same file as one `local` has.
    #[test]
    fn an_unchanged_file_with_a_twin_survives_a_move_that_wrote_nothing() {
        let bed = Bed::new();
        let local = bed.commit(&[("Foo.yml", Some("mine\n"))]);
        // `local`'s text is the start of the twin's, so it could pass for one cut short.
        let target = bed.beside(&local, &[("foo.yml", "mine\nand more\n")]);
        started(&bed, &local, &target);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("Foo.yml"), "mine\n");
        assert_eq!(bed.status(), "");
        assert!(!marked(&bed));
    }

    #[test]
    fn an_unchanged_file_comes_back_from_under_its_twin() {
        let bed = Bed::new();
        let local = bed.commit(&[("Foo.yml", Some("mine\n"))]);
        let target = bed.beside(&local, &[("foo.yml", "theirs\n")]);
        started(&bed, &local, &target);
        bed.git(&["reset", "-q", "--keep", &target]);
        bed.git(&["update-ref", "HEAD", &local]);
        assert_eq!(bed.read("foo.yml"), "theirs\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("Foo.yml"), "mine\n");
        assert_eq!(bed.status(), "");
        assert!(!marked(&bed));
    }

    #[test]
    fn a_save_over_a_twin_stays() {
        let bed = Bed::new();
        let local = bed.commit(&[("Foo.yml", Some("mine\n"))]);
        let target = bed.beside(&local, &[("foo.yml", "theirs\n")]);
        started(&bed, &local, &target);
        bed.replace("foo.yml", "saved\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("foo.yml"), "saved\n");
        if !bed.ignores_case() {
            assert_eq!(bed.read("Foo.yml"), "mine\n");
        }
        assert!(!marked(&bed));
    }

    #[test]
    fn the_text_of_each_of_two_twins_counts() {
        let twins = [("FOO.yml", "first text\n"), ("foo.yml", "second one\n")];
        for (last, _) in twins {
            for cut in ["", "f", "se"] {
                let bed = Bed::new();
                let local = bed.commit(&[("Foo.yml", Some("mine\n"))]);
                let target = bed.beside(&local, &twins);
                started(&bed, &local, &target);
                for (name, text) in twins {
                    bed.replace(name, text);
                }
                let text = twins.iter().find(|(name, _)| *name == last).unwrap().1;
                let text = if text.starts_with(cut) && !cut.is_empty() {
                    cut
                } else {
                    text
                };
                bed.replace(last, text);
                settle_move(&bed.root, &bed.opts).unwrap();
                assert_eq!(bed.read("Foo.yml"), "mine\n", "{last} {text:?}");
                assert_eq!(bed.status(), "", "{last} {text:?}");
                assert!(!marked(&bed));
            }
        }
    }

    #[test]
    fn a_file_in_a_folder_that_differs_only_in_case_is_no_twin() {
        let bed = Bed::new();
        let local = bed.commit(&[("Users/a.yml", Some("mine\n"))]);
        let target = bed.beside(&local, &[("users/b.yml", "theirs\n")]);
        started(&bed, &local, &target);
        bed.write("users/b.yml", "theirs\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("Users/a.yml"), "mine\n");
        assert!(!bed.root.join("users/b.yml").exists());
        assert_eq!(bed.status(), "");
        assert!(!marked(&bed));
    }

    // Git removes the old file before it writes the new one, so both names can be gone.
    #[test]
    fn a_missing_file_comes_back_only_where_its_twin_took_its_place() {
        let rows = [
            ("Foo.yml", "foo.yml"),
            ("A/x.yml", "a"),
            ("a", "A/x.yml"),
            ("d/A/x.yml", "D/a"),
        ];
        for (mine, theirs) in rows {
            for written in [false, true] {
                let bed = Bed::new();
                let local = bed.commit(&[(mine, Some("mine\n")), ("z", Some("z\n"))]);
                let target = bed.beside(&local, &[(theirs, "theirs\n")]);
                started(&bed, &local, &target);
                fs::remove_file(bed.root.join(mine)).unwrap();
                if let Some(folder) = Path::new(mine).parent().filter(|p| *p != Path::new("")) {
                    fs::remove_dir(bed.root.join(folder)).unwrap();
                }
                if written {
                    bed.write(theirs, "theirs\n");
                }
                settle_move(&bed.root, &bed.opts).unwrap();
                let what = format!("{mine} {theirs} written: {written}");
                if bed.ignores_case() {
                    assert_eq!(bed.read(mine), "mine\n", "{what}");
                    assert_eq!(bed.status(), "", "{what}");
                } else {
                    // Here the two never met, so the user deleted it.
                    assert_eq!(bed.status(), format!(" D {mine}\n"), "{what}");
                }
                assert!(!marked(&bed), "{what}");
            }
        }
    }

    #[test]
    fn a_save_where_an_unchanged_file_must_return_is_in_the_way() {
        for (mine, theirs, save) in [("A/x.yml", "a", "a"), ("a", "A/x.yml", "A/own.yml")] {
            let bed = Bed::new();
            let local = bed.commit(&[(mine, Some("mine\n"))]);
            let target = bed.beside(&local, &[(theirs, "theirs\n")]);
            started(&bed, &local, &target);
            if !bed.ignores_case() {
                continue;
            }
            fs::remove_file(bed.root.join(mine)).unwrap();
            let _ = fs::remove_dir(bed.root.join("A"));
            bed.write(save, "saved\n");
            let text = unfinished(settle_move(&bed.root, &bed.opts));
            assert!(
                text.contains("is in the way of a file that belongs there"),
                "{text}"
            );
            assert_eq!(bed.read(save), "saved\n");
            assert!(marked(&bed));
            fs::rename(bed.root.join(save), bed.root.join("moved")).unwrap();
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read(mine), "mine\n");
            assert_eq!(bed.read("moved"), "saved\n");
        }
    }

    #[test]
    fn the_folder_of_an_unchanged_submodule_stays() {
        let bed = Bed::new();
        let first = bed.commit(&[("z", Some("z\n"))]);
        bed.git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{first},Sub"),
        ]);
        fs::create_dir(bed.root.join("Sub")).unwrap();
        bed.git(&["commit", "-q", "-m", "sub"]);
        let local = bed.head();
        let target = bed.beside(&local, &[("sub/x", "theirs\n")]);
        started(&bed, &local, &target);
        bed.write("sub/x", "theirs\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(bed.root.join("Sub").is_dir());
        assert!(!bed.root.join("sub/x").exists());
        assert_eq!(bed.status(), "");
        assert!(!marked(&bed));
    }

    // Two spellings of one accent, which a disk may take for one name.
    #[test]
    fn a_name_that_differs_only_in_its_accents_is_refused_until_it_is_moved() {
        let rows = [
            ("cafe\u{301}.yml", "caf\u{e9}.yml"),
            ("stra\u{df}e.yml", "strasse.yml"),
            ("strasse.yml", "stra\u{df}e.yml"),
            ("caf\u{e9}.yml", "cafe\u{301}.yml"),
            ("caf\u{e9}/a.yml", "cafe\u{301}/a.yml"),
        ];
        for (mine, theirs) in rows {
            for written in [false, true] {
                let bed = Bed::new();
                bed.git(&["config", "core.quotePath", "false"]);
                let local = bed.commit(&[(mine, Some("mine\n"))]);
                let target = bed.beside(&local, &[(theirs, "theirs\n")]);
                started(&bed, &local, &target);
                let one = bed.root.join(theirs).exists();
                if written {
                    bed.replace(theirs, "theirs\n");
                }
                if one {
                    let text = unfinished(settle_move(&bed.root, &bed.opts));
                    assert!(
                        text.contains(&format!("{theirs} is also the name of")),
                        "{text}"
                    );
                    assert!(text.contains("Rename or move that file"), "{text}");
                    assert!(marked(&bed));
                    let moved = bed.dir().join("moved.yml");
                    fs::rename(bed.root.join(theirs), &moved).unwrap();
                    let kept = if written { "theirs\n" } else { "mine\n" };
                    assert_eq!(fs::read_to_string(moved).unwrap(), kept);
                }
                settle_move(&bed.root, &bed.opts).unwrap();
                assert!(!marked(&bed));
                assert_eq!(bed.read(mine), "mine\n", "{mine:?} written: {written}");
                assert_eq!(bed.status(), "", "{mine:?} written: {written}");
            }
        }
    }

    #[test]
    fn a_file_missing_under_another_accent_comes_back() {
        let rows = [
            ("caf\u{e9}.yml", "cafe\u{301}.yml"),
            ("cafe\u{301}.yml", "caf\u{e9}.yml"),
            ("stra\u{df}e.yml", "strasse.yml"),
            ("strasse.yml", "stra\u{df}e.yml"),
        ];
        for (mine, theirs) in rows {
            let bed = Bed::new();
            bed.git(&["config", "core.quotePath", "false"]);
            let local = bed.commit(&[(mine, Some("mine\n")), ("z", Some("z\n"))]);
            let target = bed.beside(&local, &[(theirs, "theirs\n")]);
            started(&bed, &local, &target);
            fs::remove_file(bed.root.join(mine)).unwrap();
            settle_move(&bed.root, &bed.opts).unwrap();
            assert!(!marked(&bed));
            if bed.ignores_case() {
                assert_eq!(bed.read(mine), "mine\n");
                assert_eq!(bed.status(), "", "{mine:?}");
            } else {
                // Here git never removes it for the other name, so the user did.
                assert_eq!(bed.status(), format!(" D {mine}\n"));
            }
        }
    }

    #[test]
    fn an_empty_folder_where_the_target_has_a_file_does_not_stop_the_undo() {
        let bed = Bed::new();
        let local = bed.commit(&[("A/x", Some("mine\n")), ("z", Some("z\n"))]);
        let target = bed.beside(&local, &[("a", "theirs\n")]);
        started(&bed, &local, &target);
        fs::remove_file(bed.root.join("A/x")).unwrap();
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!marked(&bed));
        if bed.ignores_case() {
            assert_eq!(bed.read("A/x"), "mine\n");
            assert_eq!(bed.status(), "");
        } else {
            assert_eq!(bed.status(), " D A/x\n");
        }
    }

    // The fourth look at HEAD is the one right before the ref goes.
    #[cfg(unix)]
    #[test]
    fn a_head_that_moves_before_the_ref_goes_is_unfinished() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old text\n"))]);
        let target = bed.commit(&[("a.txt", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("a.txt", "new te");
        let count = bed.dir().join("count");
        let opts = bed.with_git(&format!(
            "case \"$*\" in *'--verify -q HEAD') echo >> '{0}'\n\
             [ $(wc -l < '{0}') = 4 ] && \"$real\" update-ref HEAD {target};; esac",
            count.display()
        ));
        let text = unfinished(settle_move(&bed.root, &opts));
        assert!(
            text.contains("another program switched or committed"),
            "{text}"
        );
        assert!(marked(&bed));
    }

    // The file can't be opened any more once git has reset the index.
    #[cfg(unix)]
    #[test]
    fn a_restored_file_that_cannot_be_synced_keeps_the_ref() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old text\n"))]);
        let target = bed.commit(&[("a.txt", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("a.txt", "new te");
        let opts = bed.with_git("case \"$*\" in *'read-tree --reset'*) chmod 000 a.txt;; esac");
        let text = unfinished(settle_move(&bed.root, &opts));
        assert!(
            text.contains("a.txt could not be saved to the disk: "),
            "{text}"
        );
        assert!(marked(&bed));
        let mode = fs::Permissions::from_mode(0o644);
        fs::set_permissions(bed.root.join("a.txt"), mode).unwrap();
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(
            (bed.read("a.txt"), bed.status()),
            ("old text\n".into(), String::new())
        );
        assert!(!marked(&bed));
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
        assert!(
            text.contains("a.txt could not be written or removed: "),
            "{text}"
        );
        assert!(marked(&bed));
        drop(holder);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("a.txt"), "old text\n");
    }

    /// `main` and `side` disagree about each of `files`, and the index holds both; `side` deletes
    /// `b.txt`.
    fn disagree(bed: &Bed, files: &[&str]) {
        let all = |text: &'static str| files.iter().map(|f| (*f, Some(text))).collect::<Vec<_>>();
        let base = bed.commit(&all("base\n"));
        bed.git(&["switch", "-q", "-c", "side"]);
        let theirs: Vec<_> = (files.iter())
            .map(|f| (*f, (*f != "b.txt").then_some("side\n")))
            .collect();
        let side = bed.commit(&theirs);
        bed.git(&["switch", "-q", "main"]);
        let main = bed.commit(&all("main\n"));
        bed.git(&["read-tree", "-m", &base, &main, &side]);
    }

    // Git lists a file once for each side that has it.
    #[test]
    fn each_unmerged_file_counts_once() {
        let cases: [(&[&str], (&str, usize)); 3] = [
            (&["a.txt"], ("a.txt", 0)),
            (&["b.txt"], ("b.txt", 0)),
            (&["a.txt", "b.txt", "d/c.txt"], ("a.txt", 2)),
        ];
        for (files, (first, more)) in cases {
            let bed = Bed::new();
            disagree(&bed, files);
            let got = unmerged(&bed.root, &bed.opts).unwrap();
            assert_eq!(got, Some((first.to_owned(), more)), "{files:?}");
            let text = match crate::commit_all(&bed.root, "m", &bed.opts) {
                Err(crate::CommitError::Held(text)) => text,
                other => panic!("expected Held, got {other:?}"),
            };
            let start = match more {
                0 => format!("{first} has a conflict from git"),
                _ => format!("{first} and {more} more files have conflicts from git"),
            };
            assert!(text.starts_with(&start), "{text}");
            bed.git(&["add", "-A"]);
            assert_eq!(unmerged(&bed.root, &bed.opts).unwrap(), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_git_that_cannot_list_conflicts_commits_nothing() {
        let bed = Bed::new();
        disagree(&bed, &["a.txt"]);
        let (head, index) = (bed.head(), bed.git(&["ls-files", "-s"]));
        let opts =
            bed.with_git("case \"$*\" in *\"ls-files -u\"*) echo broken >&2; exit 3 ;; esac");
        let got = crate::commit_all(&bed.root, "m", &opts);
        assert!(matches!(got, Err(crate::CommitError::Git(_))), "{got:?}");
        assert_eq!((bed.head(), bed.git(&["ls-files", "-s"])), (head, index));
    }

    /// What a move from `local` to `target` left behind is removed, or named in the error.
    fn clear(bed: &Bed, local: &str, target: &str) -> Result<(), GitError> {
        let lock = take_lock(bed.root.join(".git")).unwrap();
        clear_left(&bed.root, &lock, local, target, &[], &bed.opts).map_err(|stopped| stopped.error)
    }

    /// HEAD at a target that deletes `d/gone.yml`, which is back on disk as git could not remove it.
    fn left(bed: &Bed) -> (String, String) {
        let local = bed.commit(&[
            ("d/gone.yml", Some("theirs\n")),
            ("other.yml", Some("other\n")),
        ]);
        let target = bed.commit(&[("d/gone.yml", None)]);
        bed.write("d/gone.yml", "theirs\n");
        (local, target)
    }

    #[test]
    fn a_left_file_goes_with_the_folder_it_empties() {
        let bed = Bed::new();
        let (local, target) = left(&bed);
        clear(&bed, &local, &target).unwrap();
        assert!(!bed.root.join("d").exists());
        assert_eq!((bed.head(), bed.status()), (target, String::new()));
        assert_eq!(bed.left(FOLDER), Vec::<String>::new());
    }

    // Git calls both clean, and this app saves with plain line ends whatever git writes.
    #[test]
    fn a_left_file_is_compared_with_what_git_writes_and_stores() {
        for text in ["one\r\ntwo\r\n", "one\ntwo\n"] {
            let bed = Bed::new();
            bed.git(&["config", "core.autocrlf", "true"]);
            let local = bed.commit(&[("d/gone.yml", Some("one\ntwo\n"))]);
            let target = bed.commit(&[("d/gone.yml", None)]);
            for other in ["one\ntwO\n", "one\r\ntwo\n", "one\ntwo\r\n", "one\ntwo", ""] {
                bed.write("d/gone.yml", other);
                clear(&bed, &local, &target).unwrap();
                assert_eq!(bed.read("d/gone.yml"), other);
            }
            bed.write("d/gone.yml", text);
            clear(&bed, &local, &target).unwrap();
            assert!(!bed.root.join("d").exists(), "{text:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_left_file_as_git_stores_it_stays_with_a_new_mode() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        bed.git(&["config", "core.autocrlf", "true"]);
        let (local, target) = left(&bed);
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(bed.root.join("d/gone.yml"), mode).unwrap();
        clear(&bed, &local, &target).unwrap();
        assert_eq!(bed.read("d/gone.yml"), "theirs\n");
    }

    #[test]
    fn a_left_file_that_somebody_changed_stays() {
        for text in ["theirs\nmine\n", "the", ""] {
            let bed = Bed::new();
            let (local, target) = left(&bed);
            bed.write("d/gone.yml", text);
            clear(&bed, &local, &target).unwrap();
            assert_eq!(bed.read("d/gone.yml"), text);
        }
    }

    #[test]
    fn an_indexed_or_committed_file_stays() {
        for commit in [false, true] {
            let bed = Bed::new();
            let (local, target) = left(&bed);
            bed.git(&["add", "d/gone.yml"]);
            if commit {
                bed.git(&["commit", "-q", "-m", "mine"]);
            }
            clear(&bed, &local, &target).unwrap();
            assert_eq!(bed.read("d/gone.yml"), "theirs\n", "committed: {commit}");
        }
    }

    #[test]
    fn a_left_file_in_another_repository_stays() {
        let bed = Bed::new();
        let (local, target) = left(&bed);
        bed.git(&["init", "-q", "d"]);
        clear(&bed, &local, &target).unwrap();
        assert_eq!(bed.read("d/gone.yml"), "theirs\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_behind_a_link_and_one_with_a_new_mode_stay() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let (local, target) = left(&bed);
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(bed.root.join("d/gone.yml"), mode).unwrap();
        clear(&bed, &local, &target).unwrap();
        assert_eq!(bed.read("d/gone.yml"), "theirs\n");
        let away = bed.dir().join("away");
        fs::remove_dir_all(bed.root.join("d")).unwrap();
        fs::create_dir(&away).unwrap();
        fs::write(away.join("gone.yml"), "theirs\n").unwrap();
        std::os::unix::fs::symlink(&away, bed.root.join("d")).unwrap();
        clear(&bed, &local, &target).unwrap();
        assert!(away.join("gone.yml").is_file());
    }

    /// `local` with the file `from` named `to`, made without the index or the disk, which may take
    /// both names for one.
    fn renamed(bed: &Bed, local: &str, from: &str, to: &str) -> String {
        let list = bed.git(&["-c", "core.quotePath=false", "ls-tree", local]);
        let lines = list.replace(from, to).into_bytes();
        let out = run::git_input(&["mktree"], lines, &bed.root, &bed.opts).unwrap();
        let tree = String::from_utf8(out.stdout).unwrap();
        let made = bed.git(&["commit-tree", tree.trim(), "-p", local, "-m", "x"]);
        made.trim().to_owned()
    }

    // Where the disk takes both names for one, the old name leads to the team's file.
    #[test]
    fn a_new_spelling_of_a_name_is_removed_only_where_it_is_another_file() {
        for (from, to) in [("Name.yml", "name.yml"), ("\u{e9}.yml", "e\u{301}.yml")] {
            let bed = Bed::new();
            let local = bed.commit(&[(from, Some("n\n"))]);
            let target = renamed(&bed, &local, from, to);
            fs::remove_file(bed.root.join(from)).unwrap();
            bed.git(&["reset", "-q", "--hard", &target]);
            let one = bed.root.join(from).exists();
            if !one {
                bed.write(from, "n\n");
            }
            clear(&bed, &local, &target).unwrap();
            assert_eq!(bed.read(to), "n\n");
            assert_eq!(bed.root.join(from).exists(), one, "{from}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_name_of_a_file_the_team_still_has_stays() {
        let bed = Bed::new();
        let local = bed.commit(&[("d/gone.yml", Some("theirs\n"))]);
        let target = bed.commit(&[("d/gone.yml", None), ("d/kept.yml", Some("theirs\n"))]);
        let kept = bed.root.join("d/kept.yml");
        fs::hard_link(kept, bed.root.join("d/gone.yml")).unwrap();
        clear(&bed, &local, &target).unwrap();
        assert_eq!(bed.read("d/gone.yml"), "theirs\n");
    }

    /// The path and the reason of the error.
    fn not_removed(got: Result<(), GitError>) -> (String, String) {
        match got {
            Err(GitError::NotRemoved { path, why }) => (path, why),
            other => panic!("expected NotRemoved, got {other:?}"),
        }
    }

    #[test]
    fn a_left_file_git_cannot_compare_is_named() {
        let bed = Bed::new();
        let local = bed.commit(&[
            (".gitattributes", Some("*.bad filter=need\n")),
            ("x.bad", Some("theirs\n")),
        ]);
        let target = bed.commit(&[("x.bad", None)]);
        bed.write("x.bad", "theirs\n");
        bed.git(&["config", "filter.need.required", "true"]);
        bed.git(&["config", "filter.need.smudge", "exit 1"]);
        assert_eq!(not_removed(clear(&bed, &local, &target)).0, "x.bad");
        // Deleting it by hand is the way out, and then git need not write it.
        fs::remove_file(bed.root.join("x.bad")).unwrap();
        clear(&bed, &local, &target).unwrap();
    }

    // A running switch holds one of these while it writes files that no list names yet.
    #[test]
    fn nothing_is_removed_under_a_git_lock() {
        for lock in ["index.lock", "HEAD.lock"] {
            let bed = Bed::new();
            let (local, target) = left(&bed);
            let held = format!(".git/{lock}");
            bed.write(&held, "");
            let text = unfinished(clear(&bed, &local, &target));
            assert!(
                text.contains(lock) && !text.contains("interrupted"),
                "{text}"
            );
            assert_eq!(bed.read("d/gone.yml"), "theirs\n");
            fs::remove_file(bed.root.join(&held)).unwrap();
            clear(&bed, &local, &target).unwrap();
            assert!(!bed.root.join("d").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_first_stuck_file_is_named_and_the_others_go() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let files = ["a/1.yml", "b/2.yml", "b/3.yml", "c/4.yml"];
        let local = bed.commit(&files.map(|f| (f, Some("theirs\n"))));
        let target = bed.commit(&files.map(|f| (f, None)));
        for file in files {
            bed.write(file, "theirs\n");
        }
        let mode = |m| fs::set_permissions(bed.root.join("b"), fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        let got = clear(&bed, &local, &target);
        mode(0o755).unwrap();
        let (path, why) = not_removed(got);
        assert_eq!(path, "b/2.yml");
        assert!(why.contains("denied"), "{why}");
        assert!(why.ends_with("; 1 more file is stuck too"), "{why}");
        assert_eq!(bed.status(), "?? b/\n");
        clear(&bed, &local, &target).unwrap();
        assert_eq!(bed.status(), "");
    }

    #[test]
    fn the_reason_counts_the_other_stuck_files() {
        let rows: [(&[&str], &str); 3] = [
            (&["a.bad"], "keep it with git add"),
            (&["a.bad", "b.bad"], "; 1 more file is stuck too"),
            (&["a.bad", "b.bad", "c.bad"], "; 2 more files are stuck too"),
        ];
        for (names, end) in rows {
            // With a broken branch nothing is known to be free of HEAD, so none of them may go.
            for broken in [false, true] {
                let bed = Bed::new();
                let (local, target) = left_unwritable(&bed, names);
                if broken {
                    bed.git(&["config", "filter.need.smudge", "cat"]);
                    bed.write(".git/refs/heads/main", "garbage\n");
                }
                let (path, why) = not_removed(clear(&bed, &local, &target));
                assert_eq!(path, "a.bad");
                assert_eq!(why.contains("stuck too"), names.len() > 1, "{why}");
                assert!(broken && names.len() == 1 || why.ends_with(end), "{why}");
            }
        }
    }

    // Nobody has committed this submodule yet, and its folder is all there is of it.
    #[test]
    fn the_folder_of_a_staged_submodule_stays() {
        let bed = Bed::new();
        let (local, target) = left(&bed);
        let entry = format!("160000,{local},d");
        bed.git(&["update-index", "--add", "--cacheinfo", &entry]);
        clear(&bed, &local, &target).unwrap();
        assert!(!bed.root.join("d/gone.yml").exists());
        assert!(bed.root.join("d").is_dir());
    }

    // Git answers for no path at all when it is asked about one below a submodule.
    #[test]
    fn an_ignored_file_stays_beside_a_staged_submodule() {
        let bed = Bed::new();
        let names = ["d/gone.yml", "e.yml"];
        let local = bed.commit(&names.map(|name| (name, Some("theirs\n"))));
        let target = bed.commit(&names.map(|name| (name, None)));
        for name in names {
            bed.write(name, "theirs\n");
        }
        let entry = format!("160000,{local},d");
        bed.git(&["update-index", "--add", "--cacheinfo", &entry]);
        bed.write(".git/info/exclude", "*.yml\n");
        clear(&bed, &local, &target).unwrap();
        assert!(!bed.root.join("d/gone.yml").exists());
        assert_eq!(bed.read("e.yml"), "theirs\n");
    }

    // Whether the file is there can't be told, so it is neither removed nor forgotten.
    #[cfg(unix)]
    #[test]
    fn a_left_file_in_a_folder_that_cannot_be_read_is_named() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let (local, target) = left(&bed);
        let mode = |m| fs::set_permissions(bed.root.join("d"), fs::Permissions::from_mode(m));
        mode(0o000).unwrap();
        let got = clear(&bed, &local, &target);
        mode(0o755).unwrap();
        assert_eq!(not_removed(got).0, "d/gone.yml");
        assert_eq!(bed.read("d/gone.yml"), "theirs\n");
    }

    /// `names` as `left` leaves them, where git can no longer write the ones that end in `.bad`.
    fn left_unwritable(bed: &Bed, names: &[&str]) -> (String, String) {
        bed.commit(&[(".gitattributes", Some("*.bad filter=need\n"))]);
        let all = |text| names.iter().map(|n| (*n, text)).collect::<Vec<_>>();
        let local = bed.commit(&all(Some("theirs\n")));
        let target = bed.commit(&all(None));
        for name in names {
            bed.write(name, "theirs\n");
        }
        bed.git(&["config", "filter.need.required", "true"]);
        bed.git(&["config", "filter.need.clean", "cat"]);
        bed.git(&["config", "filter.need.smudge", "exit 1"]);
        (local, target)
    }

    #[test]
    fn a_kept_file_that_git_cannot_write_is_not_named() {
        for commit in [false, true] {
            let bed = Bed::new();
            let (local, target) = left_unwritable(&bed, &["x.bad"]);
            // Before it is staged it may be an edit, so the text must offer to keep it.
            let (path, why) = not_removed(clear(&bed, &local, &target));
            assert_eq!(path, "x.bad");
            assert!(why.contains("keep it with git add"), "{why}");
            bed.git(&["add", "x.bad"]);
            if commit {
                bed.git(&["commit", "-q", "-m", "mine"]);
            }
            clear(&bed, &local, &target).unwrap();
            assert_eq!(bed.read("x.bad"), "theirs\n", "committed: {commit}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_behind_a_link_that_git_cannot_write_is_not_named() {
        let bed = Bed::new();
        let (local, target) = left_unwritable(&bed, &["d/x.bad"]);
        let away = bed.dir().join("away");
        fs::rename(bed.root.join("d"), &away).unwrap();
        std::os::unix::fs::symlink(&away, bed.root.join("d")).unwrap();
        clear(&bed, &local, &target).unwrap();
        assert!(away.join("x.bad").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_kept_file_that_cannot_be_read_is_not_named() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let (local, target) = left(&bed);
        bed.git(&["add", "d/gone.yml"]);
        let mode = |m| fs::set_permissions(bed.root.join("d"), fs::Permissions::from_mode(m));
        mode(0o000).unwrap();
        let got = clear(&bed, &local, &target);
        mode(0o755).unwrap();
        got.unwrap();
        assert_eq!(bed.read("d/gone.yml"), "theirs\n");
    }

    #[test]
    fn a_file_git_cannot_write_is_named_and_the_others_go() {
        let bed = Bed::new();
        let (local, target) = left_unwritable(&bed, &["a.yml", "m.bad", "z.yml"]);
        assert_eq!(not_removed(clear(&bed, &local, &target)).0, "m.bad");
        assert_eq!(bed.status(), "?? m.bad\n");
    }

    #[test]
    fn a_branch_without_a_commit_holds_only_what_is_staged() {
        for staged in [true, false] {
            let bed = Bed::new();
            let (local, target) = left(&bed);
            bed.git(&["checkout", "-q", "--orphan", "fresh"]);
            if staged {
                bed.git(&["add", "d/gone.yml"]);
            }
            clear(&bed, &local, &target).unwrap();
            assert_eq!(bed.root.join("d/gone.yml").exists(), staged);
        }
    }

    // Git can't say what HEAD holds, which is not the same as nothing.
    #[test]
    fn a_broken_branch_is_not_one_without_a_commit() {
        for text in ["garbage\n", ""] {
            let bed = Bed::new();
            let (local, target) = left(&bed);
            bed.write(".git/refs/heads/main", text);
            assert_eq!(not_removed(clear(&bed, &local, &target)).0, "d/gone.yml");
            assert_eq!(bed.read("d/gone.yml"), "theirs\n");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_whose_old_text_git_lost_is_named_and_the_others_go() {
        let bed = Bed::new();
        let names = ["a.yml", "m.yml", "z.yml"];
        let local = bed.commit(&names.map(|name| (name, Some(name))));
        let id = bed.git(&["rev-parse", "HEAD:m.yml"]);
        let target = bed.commit(&names.map(|name| (name, None)));
        for name in names {
            bed.write(name, name);
        }
        let (folder, file) = id.trim().split_at(2);
        fs::remove_file(bed.root.join(".git/objects").join(folder).join(file)).unwrap();
        assert_eq!(not_removed(clear(&bed, &local, &target)).0, "m.yml");
        assert_eq!(bed.status(), "?? m.yml\n");
    }

    /// [`left`], with the ref of the move that ended there.
    fn left_by_a_move(bed: &Bed) -> (String, String) {
        let (local, target) = left(bed);
        fs::remove_file(bed.root.join("d/gone.yml")).unwrap();
        started(bed, &local, &target);
        bed.git(&["reset", "-q", "--hard", &target]);
        bed.write("d/gone.yml", "theirs\n");
        (local, target)
    }

    /// Swap the move ref for the record of a finished move.
    fn record(bed: &Bed) {
        bed.git(&["update-ref", LEFT_REF, MOVE_REF]);
        bed.git(&["update-ref", "-d", MOVE_REF]);
    }

    /// Whether the move ref and the record are there.
    fn refs(bed: &Bed) -> (bool, bool) {
        let there = |name| !bed.git(&["for-each-ref", name]).is_empty();
        (there(MOVE_REF), there(LEFT_REF))
    }

    #[test]
    fn the_next_call_removes_what_a_finished_move_left() {
        for recorded in [false, true] {
            let bed = Bed::new();
            let (_, target) = left_by_a_move(&bed);
            if recorded {
                record(&bed);
            }
            settle_move(&bed.root, &bed.opts).unwrap();
            assert!(!bed.root.join("d").exists(), "recorded: {recorded}");
            assert_eq!((bed.head(), bed.status()), (target, String::new()));
            assert_eq!(refs(&bed), (false, false));
        }
    }

    /// A finished move, HEAD brought back to its start with `git reset <how>`, and work of
    /// somebody's, one file of it staged. Settling changes none of it.
    fn brought_back(how: &str, both: bool) {
        let bed = Bed::new();
        let local = bed.commit(&[
            ("a.txt", Some("old\n")),
            ("gone.yml", Some("theirs\n")),
            ("own.txt", Some("own\n")),
        ]);
        let target = bed.commit(&[("a.txt", Some("new\n")), ("gone.yml", None)]);
        started(&bed, &local, &target);
        if both {
            bed.git(&["update-ref", LEFT_REF, MOVE_REF]);
        } else {
            record(&bed);
        }
        bed.git(&["reset", "-q", "--hard", &target]);
        bed.write("gone.yml", "theirs\n");
        bed.git(&["reset", "-q", how, &local]);
        bed.write("own.txt", "mine\n");
        bed.write("late.txt", "late\n");
        bed.git(&["add", "late.txt"]);
        let now = || (bed.head(), bed.status(), bed.git(&["ls-files", "-s"]));
        let before = now();
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(now(), before, "{how}");
        let texts = ["a.txt", "gone.yml", "own.txt"].map(|f| bed.read(f));
        assert_eq!(texts, ["new\n", "theirs\n", "mine\n"], "{how}");
        assert_eq!(refs(&bed), (false, false), "{how}");
    }

    #[test]
    fn a_finished_move_is_never_undone() {
        brought_back("--mixed", false);
        brought_back("--soft", false);
    }

    // The swap makes the record first, so a crash inside it leaves both.
    #[test]
    fn both_refs_count_as_done() {
        brought_back("--mixed", true);
        brought_back("--soft", true);
    }

    #[test]
    fn a_finished_move_without_its_record_is_recorded() {
        let bed = Bed::new();
        let local = bed.commit(&[
            (".gitattributes", Some("*.bad filter=need\n")),
            ("x.bad", Some("theirs\n")),
        ]);
        let target = bed.commit(&[("x.bad", None)]);
        started(&bed, &local, &target);
        bed.git(&["reset", "-q", "--hard", &target]);
        bed.write("x.bad", "theirs\n");
        // Git cannot write the file to compare it, which stops the removal on every system.
        bed.git(&["config", "filter.need.required", "true"]);
        bed.git(&["config", "filter.need.smudge", "exit 1"]);
        for _ in 0..2 {
            assert_eq!(not_removed(settle_move(&bed.root, &bed.opts)).0, "x.bad");
            assert_eq!(refs(&bed), (false, true));
        }
        fs::remove_file(bed.root.join("x.bad")).unwrap();
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(refs(&bed), (false, false));
    }

    // The same below the tip, on a branch of its own history and without a branch.
    #[test]
    fn an_amended_tip_still_clears_the_file() {
        let heads: [&[&[&str]]; 4] = [
            &[&["commit", "-q", "--amend", "--allow-empty", "-m", "mine"]],
            &[&["commit", "-q", "--allow-empty", "-m", "late"]],
            &[
                &["switch", "-q", "--orphan", "side"],
                &["commit", "-q", "--allow-empty", "-m", "side"],
            ],
            &[&["switch", "-q", "--detach"]],
        ];
        for calls in heads {
            let bed = Bed::new();
            left_by_a_move(&bed);
            record(&bed);
            for args in calls {
                bed.git(args);
            }
            let head = bed.head();
            settle_move(&bed.root, &bed.opts).unwrap();
            assert!(!bed.root.join("d").exists(), "{calls:?}");
            assert_eq!((bed.head(), bed.status()), (head, String::new()));
            assert_eq!(refs(&bed), (false, false), "{calls:?}");
        }
    }

    #[test]
    fn an_amend_that_restores_the_file_keeps_it() {
        let bed = Bed::new();
        left_by_a_move(&bed);
        record(&bed);
        bed.git(&["add", "d/gone.yml"]);
        bed.git(&["commit", "-q", "--amend", "--allow-empty", "-m", "mine"]);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(
            (bed.read("d/gone.yml"), bed.status()),
            ("theirs\n".into(), String::new())
        );
        assert_eq!(refs(&bed), (false, false));
    }

    #[test]
    fn a_left_file_that_is_somebodys_now_ends_the_wait() {
        for staged in [false, true] {
            let bed = Bed::new();
            left_by_a_move(&bed);
            record(&bed);
            if staged {
                bed.git(&["add", "d/gone.yml"]);
            } else {
                bed.write("d/gone.yml", "mine\n");
            }
            let before = (bed.read("d/gone.yml"), bed.status());
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(
                (bed.read("d/gone.yml"), bed.status()),
                before,
                "staged: {staged}"
            );
            assert_eq!(refs(&bed), (false, false));
        }
    }

    #[test]
    fn a_git_lock_keeps_the_record() {
        let bed = Bed::new();
        left_by_a_move(&bed);
        record(&bed);
        bed.write(".git/index.lock", "");
        let text = unfinished(settle_move(&bed.root, &bed.opts));
        assert!(text.contains("index.lock"), "{text}");
        assert_eq!(refs(&bed), (false, true));
        assert_eq!(bed.read("d/gone.yml"), "theirs\n");
    }

    // On a disk without locks another window can start a move beside the record.
    #[test]
    fn a_record_and_a_cut_off_move_are_settled_in_turn() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old\n")), ("gone.yml", Some("theirs\n"))]);
        let middle = bed.commit(&[("gone.yml", None)]);
        let target = bed.commit(&[("a.txt", Some("new\n"))]);
        started(&bed, &local, &middle);
        record(&bed);
        started(&bed, &middle, &target);
        bed.write("a.txt", "new\n");
        bed.write("gone.yml", "theirs\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!bed.root.join("gone.yml").exists());
        assert_eq!(bed.read("a.txt"), "old\n");
        assert_eq!((bed.head(), bed.status()), (middle, String::new()));
        assert_eq!(refs(&bed), (false, false));
    }

    #[cfg(unix)]
    #[test]
    fn a_stuck_file_keeps_the_record_until_it_goes() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        left_by_a_move(&bed);
        let mode = |m| fs::set_permissions(bed.root.join("d"), fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        let got = settle_move(&bed.root, &bed.opts);
        mode(0o755).unwrap();
        assert_eq!(not_removed(got).0, "d/gone.yml");
        assert_eq!(refs(&bed), (false, true));
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(refs(&bed), (false, false));
        assert!(!bed.root.join("d").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_held_left_file_is_named_and_the_next_call_removes_it() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let bed = Bed::new();
        left_by_a_move(&bed);
        // 3 is FILE_SHARE_READ and FILE_SHARE_WRITE: others may not delete.
        let open = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(bed.root.join("d/gone.yml"));
        let holder = open.unwrap();
        assert_eq!(
            not_removed(settle_move(&bed.root, &bed.opts)).0,
            "d/gone.yml"
        );
        assert_eq!(refs(&bed), (false, true));
        drop(holder);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(refs(&bed), (false, false));
        assert!(!bed.root.join("d").exists());
    }

    // The lock can be on the ref that is made, and later on the ref that goes.
    #[test]
    fn a_locked_record_is_told_in_words_for_a_finished_pull() {
        let bed = Bed::new();
        left_by_a_move(&bed);
        let lock = format!(".git/{LEFT_REF}.lock");
        for recorded in [false, true] {
            if recorded {
                record(&bed);
            }
            bed.write(&lock, "");
            let text = unfinished(settle_move(&bed.root, &bed.opts));
            assert!(text.contains("apinata-left.lock is still there"), "{text}");
            assert!(!text.contains("interrupted"), "{text}");
            assert_eq!(refs(&bed), (!recorded, recorded));
            // Without the record nothing may go, since the next call would not look for it.
            assert_eq!(bed.root.join("d/gone.yml").exists(), !recorded);
            fs::remove_file(bed.root.join(&lock)).unwrap();
        }
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(refs(&bed), (false, false));
    }

    /// Leave the object that `name` leads to as an empty file, or without one.
    #[cfg(unix)]
    fn lose_commit(bed: &Bed, name: &str, empty: bool) {
        let id = bed.git(&["rev-parse", name]);
        let (folder, file) = id.trim().split_at(2);
        let path = bed.root.join(".git/objects").join(folder).join(file);
        fs::remove_file(&path).unwrap();
        if empty {
            fs::write(&path, "").unwrap();
        }
    }

    // A power loss can leave the commit empty.
    #[cfg(unix)]
    #[test]
    fn a_move_whose_commit_is_unreadable_is_named_until_its_ref_goes() {
        for empty in [true, false] {
            let bed = Bed::new();
            let local = bed.commit(&[("a.txt", Some("old text\n"))]);
            let target = bed.commit(&[("a.txt", Some("new text\n"))]);
            started(&bed, &local, &target);
            bed.write("a.txt", "new te");
            lose_commit(&bed, MOVE_REF, empty);
            let text = unfinished(settle_move(&bed.root, &bed.opts));
            assert!(text.contains("may be half done"), "{text}");
            let way_out = format!("git update-ref -d {MOVE_REF}");
            assert!(text.contains(&way_out), "{text}");
            assert_eq!((bed.head(), bed.read("a.txt")), (local, "new te".into()));
            bed.git(&["update-ref", "-d", MOVE_REF]);
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("a.txt"), "new te");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_record_whose_commit_is_unreadable_does_not_hide_a_move() {
        for empty in [true, false] {
            let bed = Bed::new();
            let local = bed.commit(&[("a.txt", Some("old\n")), ("gone.yml", Some("theirs\n"))]);
            let middle = bed.commit(&[("gone.yml", None)]);
            let target = bed.commit(&[("a.txt", Some("new\n"))]);
            started(&bed, &local, &middle);
            record(&bed);
            started(&bed, &middle, &target);
            bed.write("a.txt", "new\n");
            bed.write("gone.yml", "theirs\n");
            lose_commit(&bed, LEFT_REF, empty);
            let text = unfinished(settle_move(&bed.root, &bed.opts));
            assert!(
                text.starts_with("A pull or a branch switch is done, but "),
                "{text}"
            );
            let way_out = format!("git update-ref -d {LEFT_REF}");
            assert!(text.contains(&way_out), "{text}");
            assert_eq!(bed.status(), " M a.txt\n?? gone.yml\n");
            bed.git(&["update-ref", "-d", LEFT_REF]);
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("a.txt"), "old\n");
            assert_eq!(bed.read("gone.yml"), "theirs\n");
            assert_eq!(refs(&bed), (false, false));
        }
    }

    /// Put `bytes` in the file behind the ref `name` in the git folder `dir`.
    fn break_ref(dir: &Path, name: &str, bytes: &[u8]) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// Delete the file that `text` tells to delete.
    fn follow_advice(text: &str) {
        let (_, rest) = text.split_once("delete the file ").expect(text);
        let (path, _) = rest.split_once(" and try again.").expect(text);
        fs::remove_file(path).expect(path);
    }

    /// What a power loss or a failing disk leaves of a ref file.
    const BROKEN: [&[u8]; 3] = [b"", b"no id\n", &[0; 41]];

    #[test]
    fn a_broken_move_ref_is_named_until_its_file_goes() {
        for bytes in BROKEN {
            let bed = Bed::new();
            let local = bed.commit(&[("a.txt", Some("old text\n"))]);
            bed.write("a.txt", "new te");
            break_ref(&bed.root.join(".git"), MOVE_REF, bytes);
            let text = unfinished(settle_move(&bed.root, &bed.opts));
            assert!(text.contains("may be half done"), "{text}");
            assert!(!text.contains("update-ref"), "{text}");
            assert!(crate::commit_all(&bed.root, "m", &bed.opts).is_err());
            assert_eq!((bed.head(), bed.read("a.txt")), (local, "new te".into()));
            follow_advice(&text);
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("a.txt"), "new te");
        }
    }

    #[test]
    fn a_broken_record_does_not_hide_a_move() {
        for bytes in BROKEN {
            let bed = Bed::new();
            let local = bed.commit(&[("a.txt", Some("old\n")), ("gone.yml", Some("theirs\n"))]);
            let target = bed.commit(&[("a.txt", Some("new\n")), ("gone.yml", None)]);
            started(&bed, &local, &target);
            bed.write("a.txt", "new\n");
            break_ref(&bed.root.join(".git"), LEFT_REF, bytes);
            let text = unfinished(settle_move(&bed.root, &bed.opts));
            assert!(
                text.starts_with("A pull or a branch switch is done, but "),
                "{text}"
            );
            assert!(!text.contains("update-ref"), "{text}");
            assert_eq!(bed.status(), " M a.txt\n");
            assert!(marked(&bed));
            follow_advice(&text);
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(
                (bed.read("a.txt"), bed.status()),
                ("old\n".into(), String::new())
            );
            assert!(!marked(&bed));
        }
    }

    #[test]
    fn a_broken_ref_in_a_linked_worktree_is_named_by_its_own_file() {
        let bed = Bed::new();
        bed.commit(&[("a.txt", Some("old\n"))]);
        let side = bed.dir().join("side");
        bed.git(&["worktree", "add", "-q", side.to_str().unwrap()]);
        for name in [MOVE_REF, LEFT_REF] {
            break_ref(&git_dir(&side, &bed.opts).unwrap(), name, b"");
            settle_move(&bed.root, &bed.opts).unwrap();
            follow_advice(&unfinished(settle_move(&side, &bed.opts)));
            settle_move(&side, &bed.opts).unwrap();
        }
    }

    // The rule may be this computer's own, and git must take each name as it is.
    #[test]
    fn a_left_file_that_git_ignores_stays() {
        let mut names = vec!["d/gone.yml", "[a].yml"];
        if cfg!(unix) {
            names.push(":!odd.yml");
        }
        for in_config in [false, true] {
            let bed = Bed::new();
            let edits = |text| names.iter().map(|&n| (n, text)).collect::<Vec<_>>();
            let local = bed.commit(&edits(Some("theirs\n")));
            let target = bed.commit(&edits(None));
            started(&bed, &local, &target);
            bed.git(&["reset", "-q", "--hard", &target]);
            record(&bed);
            let rules = match in_config {
                true => bed.dir().join("rules"),
                false => bed.root.join(".git/info/exclude"),
            };
            if in_config {
                bed.git(&["config", "core.excludesFile", rules.to_str().unwrap()]);
            }
            fs::create_dir_all(rules.parent().unwrap()).unwrap();
            fs::write(rules, "*.yml\n").unwrap();
            for name in &names {
                bed.write(name, "theirs\n");
            }
            settle_move(&bed.root, &bed.opts).unwrap();
            for name in &names {
                assert_eq!(bed.read(name), "theirs\n", "{name}, {in_config}");
            }
            assert_eq!(refs(&bed), (false, false));
        }
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_removed_when_git_cannot_tell_what_it_ignores() {
        let bed = Bed::new();
        left_by_a_move(&bed);
        record(&bed);
        let fails = "case \"$*\" in *check-ignore*) echo broken >&2; exit 128 ;; esac";
        let (path, why) = not_removed(settle_move(&bed.root, &bed.with_git(fails)));
        assert_eq!(path, "d/gone.yml");
        assert!(why.contains("broken"), "{why}");
        assert_eq!(bed.read("d/gone.yml"), "theirs\n");
        assert_eq!(refs(&bed), (false, true));
    }

    // Git cannot write its old text either, which would name it for good.
    #[test]
    fn an_ignored_file_that_git_cannot_compare_is_not_named() {
        let bed = Bed::new();
        let local = bed.commit(&[
            (".gitattributes", Some("*.bad filter=need\n")),
            ("x.bad", Some("theirs\n")),
        ]);
        let target = bed.commit(&[("x.bad", None), (".gitignore", Some("*.bad\n"))]);
        bed.write("x.bad", "theirs\n");
        bed.git(&["config", "filter.need.required", "true"]);
        bed.git(&["config", "filter.need.smudge", "exit 1"]);
        clear(&bed, &local, &target).unwrap();
        assert_eq!(bed.read("x.bad"), "theirs\n");
    }

    /// `edits` deleted by a finished move whose record is there, and all of them back on disk.
    fn all_left(bed: &Bed, texts: &[(&str, &str)]) {
        for (name, text) in texts {
            bed.write(name, text);
        }
        bed.git(&["add", "-A", "-f"]);
        bed.git(&["commit", "-q", "-m", "all"]);
        let local = bed.head();
        let gone: Vec<_> = texts.iter().map(|(name, _)| (*name, None)).collect();
        let target = bed.commit(&gone);
        started(bed, &local, &target);
        bed.git(&["reset", "-q", "--hard", &target]);
        record(bed);
        for (name, text) in texts {
            bed.write(name, text);
        }
    }

    // Each rule file hides the next one, so only one of them can go at a time.
    #[test]
    fn a_file_does_not_outlive_the_left_rules_that_hid_it() {
        let bed = Bed::new();
        bed.commit(&[("other.txt", Some("other\n"))]);
        let texts = [
            (".gitignore", "a/.gitignore\n"),
            ("a/.gitignore", "*.yml\n"),
            ("a/x.yml", "theirs\n"),
        ];
        all_left(&bed, &texts);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!bed.root.join("a").exists() && !bed.root.join(".gitignore").exists());
        assert_eq!(bed.status(), "");
        assert_eq!(refs(&bed), (false, false));
    }

    // The person's own rule goes right after git was first asked. The other file is left over too,
    // or it is the person's by now.
    #[cfg(unix)]
    #[test]
    fn a_rule_that_goes_meanwhile_does_not_count() {
        for other in ["theirs\n", "mine\n"] {
            let bed = Bed::new();
            bed.commit(&[("other.txt", Some("other\n"))]);
            all_left(&bed, &[("x.yml", "theirs\n"), ("z.txt", "theirs\n")]);
            bed.write("z.txt", other);
            bed.write(".gitignore", "*.yml\n");
            let goes = "case \"$*\" in *check-ignore*) \"$real\" \"$@\"; code=$?; \
                        rm -f .gitignore; exit $code ;; esac";
            settle_move(&bed.root, &bed.with_git(goes)).unwrap();
            assert!(!bed.root.join(".gitignore").exists());
            assert!(!bed.root.join("x.yml").exists(), "{other}");
            assert_eq!(bed.root.join("z.txt").exists(), other == "mine\n");
            assert_eq!(refs(&bed), (false, false));
        }
    }

    // Read as a pattern, each name also stands for a file that git tracks.
    #[test]
    fn an_ignored_name_that_is_also_a_pattern_stays() {
        let mut names = vec!["[id].yml"];
        if cfg!(unix) {
            names.extend(["a*.yml", "b?.yml", "c\\d.yml"]);
        }
        let bed = Bed::new();
        let tracked = ["i.yml", "ab.yml", "bc.yml", "cd.yml"];
        bed.commit(&tracked.map(|name| (name, Some("mine\n"))));
        let texts: Vec<_> = names.iter().map(|&name| (name, "theirs\n")).collect();
        all_left(&bed, &texts);
        bed.write(".git/info/exclude", "*.yml\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        for name in names {
            assert!(bed.root.join(name).exists(), "{name}");
        }
        assert_eq!(refs(&bed), (false, false));
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_removed_when_git_cannot_tell_about_a_pattern() {
        let bed = Bed::new();
        bed.commit(&[("i.yml", Some("mine\n"))]);
        all_left(&bed, &[("[id].yml", "theirs\n"), ("z.txt", "theirs\n")]);
        let fails = "case \"$*\" in *--no-index*) echo broken >&2; exit 128 ;; esac";
        let (path, why) = not_removed(settle_move(&bed.root, &bed.with_git(fails)));
        assert_eq!(path, "[id].yml");
        assert!(why.contains("broken"), "{why}");
        assert!(bed.root.join("[id].yml").exists() && bed.root.join("z.txt").exists());
        assert_eq!(refs(&bed), (false, true));
    }

    /// The files the record still names.
    fn recorded(bed: &Bed) -> Vec<String> {
        let (local, end) = (format!("{LEFT_REF}^1"), format!("{LEFT_REF}^2"));
        let names = bed.git(&["diff-tree", "-r", "--name-only", &local, &end]);
        names.lines().map(str::to_owned).collect()
    }

    /// `names`, all left over by a finished move that `name` still holds whole. Git cannot compare
    /// the ones that end in `.bad`, which keeps them on every system.
    fn left_wide(bed: &Bed, names: &[&str], name: &str) {
        let (local, target) = left_unwritable(bed, names);
        let tree = format!("{target}^{{tree}}");
        let id = bed.git(&["commit-tree", &tree, "-p", &local, "-p", &target, "-m", "x"]);
        bed.git(&["update-ref", name, id.trim()]);
    }

    // The first clean-up of a move, and a whole record as an earlier version left it.
    #[test]
    fn a_file_put_back_stays_while_another_is_stuck() {
        for name in [MOVE_REF, LEFT_REF] {
            let bed = Bed::new();
            left_wide(&bed, &["a.yml", "m.bad"], name);
            assert_eq!(not_removed(settle_move(&bed.root, &bed.opts)).0, "m.bad");
            assert!(!bed.root.join("a.yml").exists(), "{name}");
            assert_eq!(recorded(&bed), ["m.bad"], "{name}");
            let id = bed.git(&["rev-parse", LEFT_REF]);
            bed.write("a.yml", "theirs\n");
            for _ in 0..2 {
                assert_eq!(not_removed(settle_move(&bed.root, &bed.opts)).0, "m.bad");
                assert_eq!(bed.read("a.yml"), "theirs\n", "{name}");
            }
            assert_eq!(bed.git(&["rev-parse", LEFT_REF]), id, "nothing got smaller");
            fs::remove_file(bed.root.join("m.bad")).unwrap();
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.status(), "?? a.yml\n", "{name}");
            assert_eq!(refs(&bed), (false, false));
            assert_eq!(bed.left(FOLDER), Vec::<String>::new());
        }
    }

    #[test]
    fn only_a_full_disk_is_a_reason_to_make_space() {
        for (kind, space) in [
            (io::ErrorKind::StorageFull, true),
            (io::ErrorKind::QuotaExceeded, true),
            (io::ErrorKind::PermissionDenied, false),
        ] {
            for text in [stuck, unsaved].map(|e| unfinished(Err(e(Path::new("a"), &kind.into())))) {
                assert_eq!(text.contains("space"), space, "{text}");
            }
            let text = unfinished(Err(stuck(Path::new("a"), &kind.into())));
            assert_eq!(text.contains("Make the folder writable"), !space, "{text}");
        }
    }

    // The rules go once the folder is open, and then they no longer hide the other file.
    #[cfg(unix)]
    #[test]
    fn an_ignored_file_stays_on_record_while_the_rules_are_stuck() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        bed.commit(&[("other.txt", Some("other\n"))]);
        let texts = [
            ("d/.gitignore", "*.yml\n"),
            ("d/x.yml", "theirs\n"),
            ("z.txt", "theirs\n"),
        ];
        all_left(&bed, &texts);
        let mode = |m| fs::set_permissions(bed.root.join("d"), fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        let got = settle_move(&bed.root, &bed.opts);
        mode(0o755).unwrap();
        assert_eq!(not_removed(got).0, "d/.gitignore");
        assert!(!bed.root.join("z.txt").exists());
        assert_eq!(recorded(&bed), ["d/.gitignore", "d/x.yml"]);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!bed.root.join("d").exists());
        assert_eq!((bed.status(), refs(&bed)), (String::new(), (false, false)));
    }

    #[cfg(unix)]
    #[test]
    fn a_record_that_cannot_shrink_stays_whole() {
        let bed = Bed::new();
        left_wide(&bed, &["a.yml", "m.bad"], LEFT_REF);
        let id = bed.git(&["rev-parse", LEFT_REF]);
        let full = bed.with_git("case \"$*\" in *--index-info*) echo full >&2; exit 1 ;; esac");
        let (path, why) = not_removed(settle_move(&bed.root, &full));
        assert_eq!(path, "m.bad");
        assert!(!why.contains("full"), "{why}");
        assert_eq!(bed.git(&["rev-parse", LEFT_REF]), id);
        assert_eq!(recorded(&bed), ["a.yml", "m.bad"]);
        assert_eq!(not_removed(settle_move(&bed.root, &bed.opts)).0, "m.bad");
        assert_eq!(recorded(&bed), ["m.bad"]);
    }

    #[test]
    fn a_pass_that_stopped_early_forgets_nothing() {
        let bed = Bed::new();
        bed.commit(&[("other.txt", Some("other\n"))]);
        all_left(&bed, &[("x.yml", "theirs\n"), ("z.txt", "theirs\n")]);
        bed.write("z.txt", "mine\n");
        bed.write(".git/index.lock", "");
        unfinished(settle_move(&bed.root, &bed.opts));
        assert_eq!(recorded(&bed), ["x.yml", "z.txt"]);
        fs::remove_file(bed.root.join(".git/index.lock")).unwrap();
        // Git also has to say what it ignores before anything counts as looked at.
        if cfg!(unix) {
            let opts = failing_ignore(&bed);
            assert_eq!(not_removed(settle_move(&bed.root, &opts)).0, "x.yml");
            assert_eq!(recorded(&bed), ["x.yml", "z.txt"]);
        }
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(refs(&bed), (false, false));
        assert_eq!(bed.read("z.txt"), "mine\n");
    }

    /// The options with a git that fails when it is asked what it ignores.
    fn failing_ignore(bed: &Bed) -> GitOptions {
        #[cfg(unix)]
        return bed.with_git("case \"$*\" in *check-ignore*) echo broken >&2; exit 128 ;; esac");
        #[cfg(not(unix))]
        bed.opts.clone()
    }

    #[test]
    fn an_ignored_file_that_somebody_changed_is_not_on_record() {
        let bed = Bed::new();
        left_wide(&bed, &["i.txt", "k.txt", "m.bad"], LEFT_REF);
        bed.write(".git/info/exclude", "*.txt\n");
        bed.write("i.txt", "mine\n");
        for _ in 0..2 {
            assert_eq!(not_removed(settle_move(&bed.root, &bed.opts)).0, "m.bad");
            assert_eq!(recorded(&bed), ["k.txt", "m.bad"]);
        }
        assert_eq!(bed.read("i.txt"), "mine\n");
    }

    // A clone can leave texts at the remote, and none is needed to name the files.
    #[cfg(unix)]
    #[test]
    fn a_record_shrinks_also_when_git_lacks_the_text_of_another_file() {
        let bed = Bed::new();
        bed.commit(&[("other.txt", Some("other\n"))]);
        left_wide(&bed, &["a.yml", "m.bad"], LEFT_REF);
        lose_commit(&bed, "HEAD:other.txt", false);
        assert_eq!(not_removed(settle_move(&bed.root, &bed.opts)).0, "m.bad");
        assert_eq!(recorded(&bed), ["m.bad"]);
    }

    #[test]
    fn an_undo_leaves_what_is_staged_elsewhere() {
        // Git writes the index last, so most often it holds nothing of the pull yet.
        for index_written in [true, false] {
            let bed = Bed::new();
            // The team hides this submodule from every comparison that does not ask for it.
            let hidden = "[submodule \"sub\"]\n\tpath = sub\n\turl = ./x\n\tignore = all\n";
            fs::create_dir(bed.root.join("sub")).unwrap();
            let point = |digit: &str| {
                let entry = format!("160000,{},sub", digit.repeat(40));
                bed.git(&["update-index", "--add", "--cacheinfo", &entry]);
            };
            point("1");
            let texts = [("a.txt", Some("old text\n")), ("own.txt", Some("own\n"))];
            let local = bed.commit(&[&texts[..], &[(".gitmodules", Some(hidden))]].concat());
            point("2");
            let target = bed.commit(&[("a.txt", Some("new text\n"))]);
            started(&bed, &local, &target);
            bed.write("a.txt", "new text\n");
            bed.write("own.txt", "mine\n");
            bed.git(&["add", "own.txt"]);
            if index_written {
                bed.git(&["add", "a.txt"]);
                point("2");
            }
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.status(), "M  own.txt\n", "{index_written}");
            assert_eq!(bed.read("a.txt"), "old text\n");
            let sub = bed.git(&["ls-files", "-s", "sub"]);
            assert!(sub.contains(&"1".repeat(40)), "{sub}");
        }
    }

    // Git can call a file changed by the size in its index alone, and that can be the size of another
    // form of the same text: this app saves plain line ends, whatever git writes.
    #[test]
    fn an_undone_file_is_not_changed_for_the_size_it_had() {
        let mut wrong = Vec::new();
        for (before, after, saved, back) in [
            ("true", "true", "old text\n", "old text\r\n"),
            // Without a conversion every version of git goes by the size.
            ("input", "false", "old text\r\n", "old text\n"),
        ] {
            // An undo can also be killed right after it wrote the file.
            for now in ["else", back] {
                let what = format!("{before}, {after}, {now:?}");
                let bed = Bed::new();
                bed.git(&["config", "core.autocrlf", before]);
                let local = bed.commit(&[("a.txt", Some("old text\n"))]);
                let target = bed.commit(&[("a.txt", Some("else, and longer\n"))]);
                started(&bed, &local, &target);
                bed.write("a.txt", saved);
                bed.git(&["add", "a.txt"]);
                assert_eq!(bed.status(), "", "{what}");
                bed.git(&["config", "core.autocrlf", after]);
                bed.write("a.txt", now);
                settle_move(&bed.root, &bed.opts).unwrap();
                assert_eq!(bed.read("a.txt"), back, "{what}");
                assert!(!marked(&bed));
                let status = bed.status();
                if !status.is_empty() {
                    wrong.push(format!("{what}: {status:?}"));
                    continue;
                }
                // Git refuses to switch over a file that it calls changed.
                bed.git(&["switch", "-q", "--detach", &target]);
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    // Somebody told git not to look at it, and without that mark a commit would take the edit in.
    #[test]
    fn an_undo_keeps_the_mark_that_hides_an_edit() {
        let bed = Bed::new();
        let texts = [("a.txt", Some("old text\n")), ("b.txt", Some("old\n"))];
        let local = bed.commit(&texts);
        let target = bed.commit(&[("a.txt", Some("new text\n")), ("b.txt", Some("new\n"))]);
        started(&bed, &local, &target);
        bed.git(&["update-index", "--assume-unchanged", "b.txt"]);
        bed.write("a.txt", "new te");
        bed.write("b.txt", "mine\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(
            (bed.read("a.txt"), bed.read("b.txt")),
            ("old text\n".into(), "mine\n".into())
        );
        assert_eq!(bed.git(&["ls-files", "-v"]), "H a.txt\nh b.txt\n");
        assert_eq!(bed.status(), "");
    }

    // With this setting git marks each entry that it makes, and then it shows no edit there.
    #[test]
    fn an_undo_hides_no_edit_where_git_ignores_file_times() {
        let bed = Bed::new();
        let texts = [("a.txt", Some("old text\n")), ("b.txt", Some("old\n"))];
        let local = bed.commit(&texts);
        let target = bed.commit(&[("a.txt", Some("new text\n")), ("b.txt", Some("new\n"))]);
        started(&bed, &local, &target);
        bed.git(&["config", "core.ignoreStat", "true"]);
        bed.write("a.txt", "new te");
        bed.write("b.txt", "mine\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("a.txt"), "old text\n");
        assert_eq!(bed.read("b.txt"), "mine\n");
        assert_eq!(bed.status(), " M b.txt\n");
    }

    // `add -A` does not take an ignored file back in, so a commit would delete it for everybody.
    #[test]
    fn an_undo_without_an_index_leaves_no_file_staged_for_deletion() {
        for linked in [false, true] {
            let bed = Bed::new();
            bed.write(".gitignore", "*.log\n");
            bed.write("kept.log", "kept\n");
            bed.git(&["add", "-f", "kept.log"]);
            let local = bed.commit(&[("a.txt", Some("old text\n"))]);
            let target = bed.commit(&[("a.txt", Some("new text\n"))]);
            let side = bed.dir().join("side");
            let at = if linked { &side } else { &bed.root };
            if linked {
                let add = [
                    "worktree",
                    "add",
                    "-q",
                    "--detach",
                    side.to_str().unwrap(),
                    &local,
                ];
                bed.git(&add);
            } else {
                bed.git(&["reset", "-q", "--hard", &local]);
            }
            make_ref(at, &local, &target, &bed.opts).unwrap();
            fs::write(at.join("a.txt"), "new text\n").unwrap();
            fs::remove_file(git_dir(at, &bed.opts).unwrap().join("index")).unwrap();
            settle_move(at, &bed.opts).unwrap();
            let status = bed.git(&["-C", at.to_str().unwrap(), "status", "--porcelain"]);
            assert_eq!(status, "", "linked: {linked}");
            assert_eq!(fs::read_to_string(at.join("a.txt")).unwrap(), "old text\n");
        }
    }

    // The undo must not take a failed question for a missing index and unstage everything.
    #[cfg(unix)]
    #[test]
    fn an_undo_that_cannot_find_the_index_waits_and_keeps_what_is_staged() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old text\n")), ("own.txt", Some("own\n"))]);
        let target = bed.commit(&[("a.txt", Some("new text\n"))]);
        started(&bed, &local, &target);
        bed.write("a.txt", "new text\n");
        bed.write("own.txt", "mine\n");
        bed.git(&["add", "own.txt"]);
        let opts = bed.with_git("case \"$*\" in *\"--git-path index\") exit 128 ;; esac");
        let text = unfinished(settle_move(&bed.root, &opts));
        assert!(
            text.contains("git did not say where its index is"),
            "{text}"
        );
        assert!(marked(&bed));
        assert_eq!(bed.status(), "M  own.txt\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!marked(&bed));
        assert_eq!(bed.status(), "M  own.txt\n");
        assert_eq!(bed.read("a.txt"), "old text\n");
    }

    #[test]
    fn texts_that_can_come_after_a_switch_name_no_team() {
        let path = Path::new("x");
        let errors = [
            not_closed(GitError::Timeout),
            no_record(LEFT_REF, "do this"),
            no_record(MOVE_REF, "do this"),
            cannot("x"),
            locked(path),
            locked_after(path),
            unlisted("x"),
            super::not_removed(path, "held", 0),
        ];
        let texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
        for text in &texts {
            assert!(!text.contains("team"), "{text}");
        }
        for text in texts[..5].iter().map(String::as_str).chain([BUSY]) {
            assert!(
                text.contains(" a pull or a branch switch ")
                    || text.starts_with("A pull or a branch switch "),
                "{text}"
            );
        }
    }

    #[test]
    fn only_the_text_right_after_a_pull_names_the_team() {
        assert_eq!(
            super::super::not_removed_text("a.yml", "it is open."),
            "a.yml is not in the version you have checked out, but the old file could not be \
             removed here: it is open. Close programs that use it or delete it yourself, then try \
             again. Commits, pulls and switches wait until it is gone."
        );
        assert_eq!(
            super::super::left_text("a.yml", "it is open."),
            "a.yml was deleted or renamed by your team but could not be removed here: it is open. \
             Close programs that use it or delete it yourself, then try again. Everything else is \
             up to date."
        );
    }

    /// HEAD on `feature`, which changes `a.txt` and adds `n.yml`. Returns the tip of `main`, then
    /// that of `feature`.
    fn switched(bed: &Bed) -> (String, String) {
        let local = bed.commit(&[("a.txt", Some("old text\n")), ("same.txt", Some("same\n"))]);
        bed.git(&["switch", "-q", "-c", "feature"]);
        let target = bed.commit(&[("a.txt", Some("new text\n")), ("n.yml", Some("theirs\n"))]);
        (local, target)
    }

    // A hook may change any file right after a switch, and git shows both in the same way.
    #[test]
    fn only_what_git_leaves_behind_counts_as_unwritten() {
        let rows = [
            ("a.txt", Some("old text\n"), true),
            ("a.txt", None, true),
            ("a.txt", Some(""), true),
            ("a.txt", Some("new te"), true),
            ("n.yml", None, true),
            ("n.yml", Some("the"), true),
            ("a.txt", Some("new text\n"), false),
            ("a.txt", Some("new text\nhook\n"), false),
            ("a.txt", Some("old te"), false),
            ("a.txt", Some("mine\n"), false),
            ("same.txt", None, false),
        ];
        for (name, now, counts) in rows {
            let bed = Bed::new();
            let (local, target) = switched(&bed);
            match now {
                Some(text) => bed.write(name, text),
                None => fs::remove_file(bed.root.join(name)).unwrap(),
            }
            let lock = take_lock(bed.root.join(".git")).unwrap();
            let got = unwritten(&bed.root, &lock, &local, &target, &bed.opts).unwrap();
            let want = if counts {
                vec![name.as_bytes()]
            } else {
                Vec::new()
            };
            assert_eq!(got, want, "{name}: {now:?}");
        }
    }

    /// HEAD at a commit that calls `ro/X.yml` `ro/x.yml` and changes it, with the old file still on
    /// disk. A disk that keeps both names gets a hard link, which is one file too. Returns both ends.
    fn renamed_in_case(bed: &Bed) -> (String, String) {
        let local = bed.commit(&[("ro/X.yml", Some("old text\n"))]);
        bed.git(&["rm", "-q", "ro/X.yml"]);
        let target = bed.commit(&[("ro/x.yml", Some("new text\n"))]);
        fs::remove_file(bed.root.join("ro/x.yml")).unwrap();
        bed.write("ro/X.yml", "old text\n");
        if !bed.ignores_case() {
            fs::hard_link(bed.root.join("ro/X.yml"), bed.root.join("ro/x.yml")).unwrap();
        }
        (local, target)
    }

    #[test]
    fn an_old_file_under_another_case_counts_as_unwritten() {
        let bed = Bed::new();
        let (local, target) = renamed_in_case(&bed);
        let lock = take_lock(bed.root.join(".git")).unwrap();
        let got = unwritten(&bed.root, &lock, &local, &target, &bed.opts).unwrap();
        assert_eq!(got, [b"ro/x.yml"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_only_kept_its_old_mode_counts_as_unwritten() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let mode = |m| fs::set_permissions(bed.root.join("run.sh"), fs::Permissions::from_mode(m));
        let local = bed.commit(&[("run.sh", Some("echo\n"))]);
        mode(0o755).unwrap();
        let target = bed.commit(&[]);
        mode(0o644).unwrap();
        let lock = take_lock(bed.root.join(".git")).unwrap();
        let got = unwritten(&bed.root, &lock, &local, &target, &bed.opts).unwrap();
        assert_eq!(got, [b"run.sh"]);
    }

    /// What [`unwritten`] names after a move from `local` to `target`, as text.
    fn missed(bed: &Bed, local: &str, target: &str) -> Vec<String> {
        let lock = take_lock(bed.root.join(".git")).unwrap();
        let got = unwritten(&bed.root, &lock, local, target, &bed.opts).unwrap();
        assert!(bed.left(FOLDER).is_empty());
        (got.into_iter().map(|path| String::from_utf8(path).unwrap())).collect()
    }

    // An editor may have saved the old file with other line ends than git writes, and git still
    // called it unchanged.
    #[test]
    fn an_old_file_in_any_form_git_knows_counts_as_unwritten() {
        let rows = [
            ("old text\r\n", true),
            ("old text\n", true),
            ("new text\r\n", false),
            ("old text\r\nmine\r\n", false),
        ];
        for (now, counts) in rows {
            let bed = Bed::new();
            bed.git(&["config", "core.autocrlf", "input"]);
            let (local, target) = switched(&bed);
            bed.write("a.txt", now);
            let want: &[&str] = if counts { &["a.txt"] } else { &[] };
            assert_eq!(missed(&bed, &local, &target), want, "{now:?}");
        }
    }

    // Rules that a hook wrote must not decide what the old file beside them is.
    #[test]
    fn a_rules_file_counts_in_any_form_too_and_only_for_itself() {
        let bed = Bed::new();
        bed.git(&["config", "core.autocrlf", "input"]);
        let local = bed.commit(&[
            (".gitattributes", Some("*.png binary\n")),
            ("a.txt", Some("old text\n")),
        ]);
        let target = bed.commit(&[
            (".gitattributes", Some("*.jpg binary\n")),
            ("a.txt", Some("new text\n")),
        ]);
        bed.write("a.txt", "old text\r\n");
        bed.write(".gitattributes", "*.png binary\r\n");
        assert_eq!(missed(&bed, &local, &target), [".gitattributes", "a.txt"]);
        bed.write(".gitattributes", "* -text\n");
        assert_eq!(missed(&bed, &local, &target), ["a.txt"]);
    }

    // The old file goes by the old rules, and what git wrote by the new ones.
    #[test]
    fn rules_that_the_same_switch_changes_do_not_hide_an_old_file() {
        let bed = Bed::new();
        let rules = |rule: &str| format!("*.txt {rule}\n");
        let local = bed.commit(&[
            (".gitattributes", Some(&rules("text eol=crlf"))),
            ("a.txt", Some("old text\r\n")),
            ("b.txt", Some("old text\r\n")),
            ("c.txt", Some("old text\r\n")),
        ]);
        let target = bed.commit(&[
            (".gitattributes", Some(&rules("-text"))),
            ("a.txt", Some("new text\n")),
            ("b.txt", Some("new text\n")),
            ("c.txt", Some("new text\n")),
        ]);
        bed.write("a.txt", "old text\r\n");
        bed.write("b.txt", "old text\n");
        bed.write("c.txt", "new text\r\n");
        assert_eq!(missed(&bed, &local, &target), ["a.txt", "b.txt"]);
        // Also when the rules themselves are stuck.
        bed.write(".gitattributes", &rules("text eol=crlf"));
        assert_eq!(
            missed(&bed, &local, &target),
            [".gitattributes", "a.txt", "b.txt"]
        );
    }

    #[test]
    fn a_file_where_a_submodule_belongs_counts_as_unwritten() {
        let bed = Bed::new();
        let local = bed.commit(&[("sub", Some("old text\n"))]);
        bed.git(&["rm", "-q", "sub"]);
        let entry = format!("160000,{local},sub");
        bed.git(&["update-index", "--add", "--cacheinfo", &entry]);
        bed.git(&["commit", "-q", "-m", "submodule"]);
        let target = bed.head();
        assert_eq!(missed(&bed, &local, &target), ["sub"]);
        bed.write("sub", "old text\n");
        assert_eq!(missed(&bed, &local, &target), ["sub"]);
        bed.write("sub", "mine\n");
        assert!(missed(&bed, &local, &target).is_empty());
        fs::remove_file(bed.root.join("sub")).unwrap();
        fs::create_dir(bed.root.join("sub")).unwrap();
        assert!(missed(&bed, &local, &target).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn an_old_link_counts_as_unwritten_and_is_not_followed() {
        use std::os::unix::fs::symlink;
        let bed = Bed::new();
        bed.write("same.txt", "new text\n");
        symlink("same.txt", bed.root.join("l")).unwrap();
        symlink("same.txt", bed.root.join("m")).unwrap();
        let local = bed.commit(&[("n", Some("old text\n"))]);
        for name in ["l", "m", "n"] {
            fs::remove_file(bed.root.join(name)).unwrap();
        }
        symlink("same.txt", bed.root.join("n")).unwrap();
        let target = bed.commit(&[("l", Some("new text\n")), ("m", Some("new text\n"))]);
        for name in ["l", "m", "n"] {
            fs::remove_file(bed.root.join(name)).unwrap();
        }
        symlink("same.txt", bed.root.join("l")).unwrap();
        symlink("n", bed.root.join("m")).unwrap();
        bed.write("n", "old text\n");
        assert_eq!(missed(&bed, &local, &target), ["l", "n"]);
        assert_eq!(bed.read("same.txt"), "new text\n");
    }

    // Git left the first alone on purpose, and a hook took the second out of git or staged it.
    #[test]
    fn a_file_outside_the_sparse_checkout_or_changed_in_the_index_does_not_count() {
        let bed = Bed::new();
        let (local, target) = switched(&bed);
        bed.git(&["sparse-checkout", "set", "--no-cone", "/same.txt"]);
        assert!(!bed.root.join("a.txt").exists());
        assert!(missed(&bed, &local, &target).is_empty());
        bed.git(&["sparse-checkout", "disable"]);
        bed.write("a.txt", "old text\n");
        assert_eq!(missed(&bed, &local, &target), ["a.txt"]);
        bed.git(&["add", "a.txt"]);
        assert!(missed(&bed, &local, &target).is_empty());
        bed.git(&["rm", "-q", "--cached", "a.txt"]);
        assert!(missed(&bed, &local, &target).is_empty());
    }

    // The filter leaves out what a save added, so git had called this old file unchanged.
    #[cfg(unix)]
    #[test]
    fn a_filter_decides_what_the_old_file_is() {
        let bed = Bed::new();
        bed.git(&["config", "filter.notes.clean", "sed '/^#/d'"]);
        bed.git(&["config", "filter.notes.smudge", "cat"]);
        bed.commit(&[(".gitattributes", Some("a.txt filter=notes\n"))]);
        let (local, target) = switched(&bed);
        bed.write("a.txt", "old text\n# note\n");
        assert_eq!(missed(&bed, &local, &target), ["a.txt"]);
        bed.write("a.txt", "new text\n# note\n");
        assert!(missed(&bed, &local, &target).is_empty());
        bed.write("a.txt", "mine\n# note\n");
        assert!(missed(&bed, &local, &target).is_empty());
    }

    /// A filter `f` for `a.txt`, whose scripts are in the repository: on disk each line starts with
    /// `SM:`, and lines with a `#` are left out of git.
    #[cfg(unix)]
    fn own_filter(bed: &Bed, required: bool) {
        use std::os::unix::fs::PermissionsExt as _;
        bed.write("tools/clean.sh", "#!/bin/sh\nsed -e '/#/d' -e 's/^SM://'\n");
        bed.write("tools/smudge.sh", "#!/bin/sh\nsed 's/^/SM:/'\n");
        for name in ["tools/clean.sh", "tools/smudge.sh"] {
            fs::set_permissions(bed.root.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        bed.commit(&[(".gitattributes", Some("a.txt filter=f=1\n"))]);
        bed.git(&["config", "filter.f=1.clean", "./tools/clean.sh %f"]);
        bed.git(&["config", "filter.f=1.smudge", "./tools/smudge.sh"]);
        bed.git(&["config", "filter.f=1.required", &required.to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn a_filter_in_the_repository_does_not_hide_an_unwritten_file() {
        for required in [false, true] {
            let bed = Bed::new();
            own_filter(&bed, required);
            let (local, target) = switched(&bed);
            let rows = [
                ("SM:old text\n", true),
                ("SM:old text\nSM:# note\n", true),
                ("SM:new te", true),
                ("SM:new text\n", false),
                ("SM:mine\n", false),
            ];
            for (now, counts) in rows {
                bed.write("a.txt", now);
                let want: &[&str] = if counts { &["a.txt"] } else { &[] };
                assert_eq!(missed(&bed, &local, &target), want, "{required}: {now:?}");
            }
        }
    }

    // Git goes on without a filter that fails, and one that changed may read the old file wrongly.
    #[cfg(unix)]
    #[test]
    fn a_filter_that_went_or_changed_leaves_it_open_what_was_written() {
        for script in [None, Some("#!/bin/sh\nsed 's/^/other /'\n")] {
            let bed = Bed::new();
            own_filter(&bed, false);
            let (local, _) = switched(&bed);
            let target = bed.commit(&[("tools/clean.sh", script)]);
            bed.write("a.txt", "SM:old text\nSM:# note\n");
            let lock = take_lock(bed.root.join(".git")).unwrap();
            let got = unwritten(&bed.root, &lock, &local, &target, &bed.opts);
            assert!(got.is_err(), "{script:?}: {got:?}");
        }
    }

    // As git's own switch would run it, but no git in it reaches the person's index.
    #[cfg(unix)]
    #[test]
    fn a_filter_runs_at_the_top_and_cannot_change_the_index() {
        let bed = Bed::new();
        let odd = bed.dir().join("50% it's");
        fs::rename(&bed.root, &odd).unwrap();
        let bed = bed.moved_to(odd);
        own_filter(&bed, true);
        let (local, target) = switched(&bed);
        bed.git(&["switch", "-q", "--detach", &local]);
        let seen = bed.dir().join("seen");
        let smudge = format!(
            "echo \"$PWD|$GIT_DIR|$GIT_WORK_TREE|$GIT_CONFIG_COUNT\" >> '{}'; \
             git rm -q --cached same.txt; ./tools/smudge.sh",
            seen.display()
        );
        bed.git(&["config", "filter.f=1.smudge", &smudge]);
        let lock = take_lock(bed.root.join(".git")).unwrap();
        prove(&bed.root, &lock, &local, &target, &bed.opts).unwrap();
        let top = fs::canonicalize(&bed.root).unwrap();
        let seen = fs::read_to_string(seen).unwrap();
        assert_eq!(seen, format!("{}|||\n", top.display()));
        assert_eq!(bed.status(), "");
        assert_eq!(bed.read("a.txt"), "SM:old text\n");
    }

    #[cfg(unix)]
    #[test]
    fn an_undo_writes_what_a_filter_in_the_repository_makes() {
        for required in [false, true] {
            let bed = Bed::new();
            own_filter(&bed, required);
            let (local, target) = switched(&bed);
            started(&bed, &local, &target);
            bed.write("a.txt", "SM:new te");
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("a.txt"), "SM:old text\n", "{required}");
            assert_eq!(bed.status(), "");
            assert!(!marked(&bed));
        }
    }

    /// Write a script of the repository.
    #[cfg(unix)]
    fn script(bed: &Bed, name: &str, text: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        bed.write(name, text);
        fs::set_permissions(bed.root.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// What the smudge script of the target puts before each line.
    #[cfg(unix)]
    const OTHER: &str = "#!/bin/sh\nsed 's/^/S2:/'\n";

    /// HEAD at a target that deleted `a.txt` and did `other` to the script that writes it; the old
    /// file is still here, and the move is on record.
    #[cfg(unix)]
    fn left_with_its_filter(other: Option<&str>, required: bool) -> (Bed, String) {
        let bed = Bed::new();
        own_filter(&bed, required);
        let (local, _) = switched(&bed);
        let target = bed.commit(&[("a.txt", None), ("tools/smudge.sh", other)]);
        // Git writes `a.txt` before the script it needs.
        bed.git(&["restore", "--source", &local, "tools"]);
        started(&bed, &local, &target);
        bed.git(&["reset", "-q", "--hard", &target]);
        bed.write("a.txt", "SM:old text\n");
        (bed, local)
    }

    #[cfg(unix)]
    #[test]
    fn a_left_file_whose_filter_went_or_changed_is_named_until_somebody_decides() {
        for other in [None, Some(OTHER)] {
            for required in [false, true] {
                for way in ["delete", "restore", "edit", "move"] {
                    let (bed, local) = left_with_its_filter(other, required);
                    let what = format!("{other:?}, {required}, {way}");
                    for _ in 0..2 {
                        let (path, why) = not_removed(settle_move(&bed.root, &bed.opts));
                        assert_eq!(path, "a.txt", "{what}");
                        assert!(!why.contains("unset "), "{why}");
                        let advice = "move it elsewhere or keep it with git add";
                        assert!(why.contains(advice), "{why}");
                        assert_eq!(bed.read("a.txt"), "SM:old text\n", "{what}");
                        assert_eq!(refs(&bed), (false, true), "{what}");
                    }
                    let file = bed.root.join("a.txt");
                    match way {
                        "delete" => fs::remove_file(&file).unwrap(),
                        // The old script says that this is the old file.
                        "restore" => {
                            let old = bed.git(&["show", &format!("{local}:tools/smudge.sh")]);
                            script(&bed, "tools/smudge.sh", &old);
                        }
                        "edit" => {
                            bed.write("a.txt", "SM:mine\n");
                            bed.git(&["add", "a.txt"]);
                        }
                        _ => fs::rename(&file, bed.root.join("b.txt")).unwrap(),
                    }
                    settle_move(&bed.root, &bed.opts).unwrap();
                    assert_eq!(refs(&bed), (false, false), "{what}");
                    assert_eq!(file.exists(), way == "edit", "{what}");
                    assert_eq!(bed.root.join("b.txt").exists(), way == "move");
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_left_file_whose_filter_fails_is_named() {
        let bed = Bed::new();
        own_filter(&bed, false);
        let (local, _) = switched(&bed);
        let target = bed.commit(&[("a.txt", None)]);
        bed.write("a.txt", "SM:mine\n");
        // It still runs as it did, so this is somebody's file.
        clear(&bed, &local, &target).unwrap();
        bed.write("a.txt", "SM:old text\n");
        bed.git(&["config", "filter.f=1.smudge", "exit 1"]);
        assert_eq!(not_removed(clear(&bed, &local, &target)).0, "a.txt");
        assert_eq!(bed.read("a.txt"), "SM:old text\n");
    }

    // The first pass removes the script, and the second could not tell any more.
    #[cfg(unix)]
    #[test]
    fn an_edit_is_known_after_its_script_is_removed() {
        let (bed, _) = left_with_its_filter(None, false);
        bed.write("a.txt", "SM:mine\n");
        script(&bed, "tools/smudge.sh", "#!/bin/sh\nsed 's/^/SM:/'\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert!(!bed.root.join("tools/smudge.sh").exists());
        assert_eq!(bed.read("a.txt"), "SM:mine\n");
        assert_eq!(refs(&bed), (false, false));
    }

    #[cfg(unix)]
    #[test]
    fn an_ignored_file_whose_filter_went_stays_on_record() {
        let bed = Bed::new();
        own_filter(&bed, false);
        let rules = "a.txt filter=f=1\n*.bad filter=need\n";
        bed.commit(&[(".gitattributes", Some(rules))]);
        let local = bed.commit(&[("a.txt", Some("SM:old text\n")), ("m.bad", Some("old\n"))]);
        let gone = [("a.txt", None), ("m.bad", None), ("tools/smudge.sh", None)];
        let target = bed.commit(&gone);
        started(&bed, &local, &target);
        bed.git(&["reset", "-q", "--hard", &target]);
        bed.git(&["config", "filter.need.required", "true"]);
        bed.git(&["config", "filter.need.smudge", "exit 1"]);
        bed.write(".git/info/exclude", "a.txt\n");
        bed.write("a.txt", "SM:old text\n");
        bed.write("m.bad", "old\n");
        assert_eq!(not_removed(settle_move(&bed.root, &bed.opts)).0, "m.bad");
        assert_eq!(recorded(&bed), ["a.txt", "m.bad"]);
    }

    /// A move from `SM:` to a target whose script is `other`, cut off before the index was written.
    #[cfg(unix)]
    fn cut_with_its_filter(other: Option<&str>, required: bool) -> (Bed, String) {
        let bed = Bed::new();
        own_filter(&bed, required);
        let (local, _) = switched(&bed);
        let target = bed.commit(&[("tools/smudge.sh", other)]);
        bed.git(&["restore", "--source", &local, "tools"]);
        started(&bed, &local, &target);
        (bed, target)
    }

    #[cfg(unix)]
    #[test]
    fn an_undo_brings_the_script_of_a_filter_back_first() {
        for required in [false, true] {
            // What the move wrote for `a.txt` and `n.yml` with each script.
            for (other, text) in [
                (Some(OTHER), "S2:new text\n"),
                (Some(OTHER), "SM:new text\n"),
                (Some(OTHER), "S2:new te"),
                (Some(OTHER), "SM:old text\n"),
                (None, "SM:new text\n"),
            ] {
                let (bed, _) = cut_with_its_filter(other, required);
                bed.write("a.txt", text);
                bed.write("n.yml", "theirs\n");
                match other {
                    Some(other) => script(&bed, "tools/smudge.sh", other),
                    None => fs::remove_file(bed.root.join("tools/smudge.sh")).unwrap(),
                }
                settle_move(&bed.root, &bed.opts).unwrap();
                assert_eq!(bed.read("a.txt"), "SM:old text\n", "{required}: {text:?}");
                assert_eq!(bed.status(), "", "{required}: {text:?}");
                assert!(!marked(&bed));
            }
        }
    }

    // The scripts are back already, so nobody can tell any more what the target's one wrote.
    #[cfg(unix)]
    #[test]
    fn a_file_that_an_undo_cannot_compare_is_named_until_somebody_decides() {
        for required in [false, true] {
            for way in ["delete", "restore", "edit"] {
                let (bed, _) = cut_with_its_filter(Some(OTHER), required);
                bed.write("a.txt", "S2:new text\n");
                for _ in 0..2 {
                    let text = unfinished(settle_move(&bed.root, &bed.opts));
                    assert!(text.contains("whether you changed a.txt"), "{text}");
                    assert!(text.contains("tools/smudge.sh"), "{text}");
                    assert!(text.contains("Delete a.txt if you did not"), "{text}");
                    assert_eq!(bed.read("a.txt"), "S2:new text\n");
                    assert!(marked(&bed));
                }
                match way {
                    "delete" => fs::remove_file(bed.root.join("a.txt")).unwrap(),
                    "restore" => drop(bed.git(&["restore", "a.txt"])),
                    _ => {
                        bed.write("a.txt", "SM:mine\n");
                        bed.git(&["add", "a.txt"]);
                    }
                }
                settle_move(&bed.root, &bed.opts).unwrap();
                assert!(!marked(&bed), "{way}");
                let want = if way == "edit" {
                    "SM:mine\n"
                } else {
                    "SM:old text\n"
                };
                assert_eq!(bed.read("a.txt"), want, "{way}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_edit_during_a_cut_off_move_stays_when_its_filter_still_runs() {
        let bed = Bed::new();
        own_filter(&bed, true);
        let (local, target) = switched(&bed);
        started(&bed, &local, &target);
        bed.write("a.txt", "SM:mine\n");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("a.txt"), "SM:mine\n");
        assert!(!marked(&bed));
    }

    /// `main` without a filter, and a target that brings a required one with its scripts and
    /// changes `z.txt`, which it applies to.
    #[cfg(unix)]
    fn filter_comes(bed: &Bed) -> (String, String) {
        let local = bed.commit(&[("z.txt", Some("old text\n"))]);
        script(bed, "tools/smudge.sh", "#!/bin/sh\nsed 's/^/SM:/'\n");
        let target = bed.commit(&[
            (".gitattributes", Some("z.txt filter=f\n")),
            ("z.txt", Some("new text\n")),
        ]);
        bed.git(&["reset", "-q", "--hard", &local]);
        bed.git(&["config", "filter.f.smudge", "./tools/smudge.sh"]);
        bed.git(&["config", "filter.f.clean", "sed 's/^SM://'"]);
        bed.git(&["config", "filter.f.required", "true"]);
        (local, target)
    }

    #[cfg(unix)]
    #[test]
    fn a_filter_whose_script_comes_with_the_target_does_not_stop_the_proof() {
        let bed = Bed::new();
        let (local, target) = filter_comes(&bed);
        let lock = take_lock(bed.root.join(".git")).unwrap();
        prove(&bed.root, &lock, &local, &target, &bed.opts).unwrap();
        // Git's own switch agrees.
        bed.git(&["switch", "-q", "--detach", &target]);
        assert_eq!(bed.read("z.txt"), "SM:new text\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_cut_off_move_that_brings_a_filter_is_undone() {
        for (brought, text) in [(false, None), (true, None), (true, Some("SM:new te"))] {
            let bed = Bed::new();
            let (local, target) = filter_comes(&bed);
            started(&bed, &local, &target);
            fs::remove_file(bed.root.join("z.txt")).unwrap();
            if brought {
                script(&bed, "tools/smudge.sh", "#!/bin/sh\nsed 's/^/SM:/'\n");
            }
            if let Some(text) = text {
                bed.write("z.txt", text);
            }
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("z.txt"), "old text\n");
            assert_eq!(bed.status(), "", "{brought}, {text:?}");
        }
    }

    // Git writes in the order of the names, and would stop with half of its files moved.
    #[cfg(unix)]
    #[test]
    fn a_required_filter_whose_script_comes_too_late_stops_the_proof() {
        for (smudge, fits) in [
            ("./a/one.sh", true),
            ("./tools/two.sh", false),
            ("./a/one.sh | ./tools/two.sh", false),
        ] {
            let bed = Bed::new();
            let local = bed.commit(&[("m.txt", Some("old text\n"))]);
            for name in ["a/one.sh", "tools/two.sh"] {
                script(&bed, name, "#!/bin/sh\nsed 's/^/SM:/'\n");
            }
            let target = bed.commit(&[
                (".gitattributes", Some("m.txt filter=f\n")),
                ("m.txt", Some("new text\n")),
            ]);
            bed.git(&["reset", "-q", "--hard", &local]);
            bed.git(&["config", "filter.f.smudge", smudge]);
            bed.git(&["config", "filter.f.required", "true"]);
            let lock = take_lock(bed.root.join(".git")).unwrap();
            let got = prove(&bed.root, &lock, &local, &target, &bed.opts);
            assert_eq!(got.is_ok(), fits, "{smudge}: {got:?}");
            if let Err(text) = got {
                assert!(text.contains("external filter"), "{text}");
            }
        }
    }

    // Git takes the file for the target's own, so staging it leaves the question open.
    #[cfg(unix)]
    #[test]
    fn git_add_is_only_offered_where_it_settles_the_question() {
        let settles = "or else keep it with git add or move it elsewhere";
        for (clean, text, offered) in [
            ("sed 's/^S[M2]://'", "S2:new text\n", false),
            ("sed 's/^S[M2]://'", "S2:mine\n", true),
            ("exit 1", "S2:mine\n", false),
        ] {
            let (bed, _) = cut_with_its_filter(Some(OTHER), true);
            bed.git(&["config", "filter.f=1.clean", clean]);
            bed.write("a.txt", text);
            let told = unfinished(settle_move(&bed.root, &bed.opts));
            assert!(
                told.contains("Delete a.txt if you did not, or else "),
                "{told}"
            );
            assert_eq!(told.contains(settles), offered, "{clean}: {told}");
            assert_eq!(told.contains("git add"), offered, "{clean}: {told}");
            if clean != "exit 1" {
                bed.git(&["add", "a.txt"]);
                assert_eq!(settle_move(&bed.root, &bed.opts).is_ok(), offered);
            }
            fs::rename(bed.root.join("a.txt"), bed.root.join("b.txt")).unwrap();
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("b.txt"), text);
        }
    }

    // It could be the target's file, cut off, which only the target's script can say.
    #[cfg(unix)]
    #[test]
    fn a_file_that_only_the_targets_filter_explains_is_named() {
        let bed = Bed::new();
        let (local, target) = filter_comes(&bed);
        started(&bed, &local, &target);
        bed.write("z.txt", "SM:new te");
        let text = unfinished(settle_move(&bed.root, &bed.opts));
        assert!(text.contains("whether you changed z.txt"), "{text}");
        assert!(marked(&bed));
        assert_eq!(bed.read("z.txt"), "SM:new te");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_filter_is_told_in_the_words_of_the_person() {
        let bed = Bed::new();
        let odd = bed.dir().join("50% it's");
        fs::rename(&bed.root, &odd).unwrap();
        let bed = bed.moved_to(odd);
        own_filter(&bed, true);
        let (local, target) = switched(&bed);
        bed.git(&["config", "filter.f=1.smudge", "./tools/none.sh 5%% %f"]);
        let lock = take_lock(bed.root.join(".git")).unwrap();
        let text = prove(&bed.root, &lock, &local, &target, &bed.opts).unwrap_err();
        let git = "external filter './tools/none.sh 5%% %f' failed";
        assert!(text.contains(git), "{text}");
        for ours in ["cd '", "exit 1", "unset "] {
            assert!(!text.contains(ours), "{text}");
        }
    }

    /// [`turn_round`] for a move to HEAD that did not write `files`; none means not known.
    fn turn(bed: &Bed, local: &str, files: &[&str]) {
        let head = bed.head();
        let id = make_ref(&bed.root, local, &head, &bed.opts).unwrap();
        let lock = take_lock(bed.root.join(".git")).unwrap();
        let files: Vec<_> = files.iter().map(|name| name.as_bytes().to_vec()).collect();
        let known = (!files.is_empty()).then_some(files.as_slice());
        turn_round(
            &bed.root,
            &lock,
            &id,
            (local, Some(&head)),
            known,
            &bed.opts,
        )
        .unwrap();
    }

    /// The files that differ between both ends of the record `name`.
    fn differs(bed: &Bed, name: &str) -> String {
        let (start, end) = (format!("{name}^1"), format!("{name}^2"));
        bed.git(&["diff-tree", "-r", "--name-only", &start, &end])
    }

    // Also when HEAD moved on: then the record calls the new files old, and they must stay.
    #[test]
    fn a_turned_record_writes_forward_and_takes_no_file() {
        for moved_on in [false, true] {
            let bed = Bed::new();
            bed.commit(&[("gone.yml", Some("gone\n")), ("mine.txt", Some("old\n"))]);
            let (local, _) = switched(&bed);
            bed.commit(&[("gone.yml", None), ("mine.txt", Some("new\n"))]);
            bed.write("a.txt", "old text\n");
            bed.write("gone.yml", "gone\n");
            turn(&bed, &local, &["a.txt", "n.yml"]);
            assert_eq!(differs(&bed, MOVE_REF), "a.txt\nn.yml\n");
            assert_eq!(differs(&bed, LEFT_REF), "gone.yml\n");
            bed.write("mine.txt", "old\n");
            if moved_on {
                bed.git(&["commit", "-q", "--allow-empty", "-m", "later"]);
            } else {
                fs::remove_file(bed.root.join("n.yml")).unwrap();
            }
            settle_move(&bed.root, &bed.opts).unwrap();
            let text = if moved_on { "old text\n" } else { "new text\n" };
            assert_eq!(bed.read("a.txt"), text);
            assert_eq!(bed.read("n.yml"), "theirs\n");
            assert_eq!(bed.read("mine.txt"), "old\n");
            assert!(!bed.root.join("gone.yml").exists());
            assert_eq!(refs(&bed), (false, false));
        }
    }

    // Somebody wrote it by hand and then took it out of git, which looks like an old file.
    #[test]
    fn a_turned_record_does_not_take_a_file_that_a_later_commit_untracks() {
        let bed = Bed::new();
        let (local, _) = switched(&bed);
        turn(&bed, &local, &["n.yml"]);
        bed.git(&["rm", "-q", "--cached", "n.yml"]);
        bed.git(&["commit", "-q", "-m", "untrack"]);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("n.yml"), "theirs\n");
        assert_eq!(refs(&bed), (false, false));
    }

    #[test]
    fn a_file_and_a_folder_of_one_name_do_not_wait_for_each_other() {
        for (old, new) in [("d", "d/n.yml"), ("d/o.yml", "d")] {
            let bed = Bed::new();
            let local = bed.commit(&[(old, Some("old\n")), ("own.txt", Some("own\n"))]);
            bed.git(&["rm", "-q", old]);
            bed.commit(&[(new, Some("new\n"))]);
            let at = bed.root.join("d");
            if at.is_dir() {
                fs::remove_dir_all(&at).unwrap();
            } else {
                fs::remove_file(&at).unwrap();
            }
            bed.write(old, "old\n");
            turn(&bed, &local, &[new]);
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read(new), "new\n");
            assert_eq!((bed.status(), refs(&bed)), (String::new(), (false, false)));
        }
    }

    #[test]
    fn a_file_renamed_in_case_alone_is_written_forward() {
        for known in [&["ro/x.yml"][..], &[]] {
            let bed = Bed::new();
            let (local, _) = renamed_in_case(&bed);
            turn(&bed, &local, known);
            assert_eq!(refs(&bed), (true, false));
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("ro/x.yml"), "new text\n");
            // The hard link's other name is not the move's to remove.
            let other = if bed.ignores_case() {
                ""
            } else {
                "?? ro/X.yml\n"
            };
            assert_eq!((bed.status().as_str(), refs(&bed)), (other, (false, false)));
        }
    }

    // A call that was killed can leave the two names as two files.
    #[test]
    fn an_old_name_that_became_a_file_of_its_own_stays() {
        let bed = Bed::new();
        if bed.ignores_case() {
            return;
        }
        let (local, _) = renamed_in_case(&bed);
        turn(&bed, &local, &["ro/x.yml"]);
        bed.replace("ro/x.yml", "new te");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("ro/x.yml"), "new text\n");
        assert_eq!(bed.read("ro/X.yml"), "old text\n");
        assert_eq!(refs(&bed), (false, false));
    }

    #[test]
    fn an_unwritten_file_is_known_by_its_old_line_ends() {
        let rule = Some("x.txt text eol=crlf\n");
        for (before, after, disk, want) in [
            (None, rule, "old\n", "new\r\n"),
            (rule, None, "old\r\n", "new\n"),
            // As an editor saved it, which git called unchanged.
            (rule, None, "old\n", "new\n"),
        ] {
            let bed = Bed::new();
            let with = |text, rule: Option<&'static str>, had: bool, hours: u64| {
                bed.write("x.txt", text);
                // Git compares the text of a file as new as its index, and the size of an older one.
                let file = File::options().write(true).open(bed.root.join("x.txt"));
                let old = SystemTime::now() - Duration::from_secs(hours * 3600);
                file.unwrap().set_modified(old).unwrap();
                let edits = (had || rule.is_some()).then_some((".gitattributes", rule));
                bed.commit(edits.as_slice())
            };
            let local = with("old\n", before, false, 2);
            with("new\n", after, before.is_some(), 1);
            bed.write("x.txt", disk);
            turn(&bed, &local, &["x.txt"]);
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("x.txt"), want);
            assert_eq!((bed.status(), refs(&bed)), (String::new(), (false, false)));
        }
    }

    // It goes by the strict rule for old files, though it once decided what the other one is.
    #[test]
    fn old_rules_that_somebody_changed_stay() {
        let bed = Bed::new();
        let rule = "x.txt text eol=crlf\n";
        let local = bed.commit(&[(".gitattributes", Some(rule)), ("x.txt", Some("old\n"))]);
        bed.commit(&[(".gitattributes", None), ("x.txt", Some("new\n"))]);
        bed.write(".gitattributes", rule);
        bed.write("x.txt", "old\r\n");
        turn(&bed, &local, &["x.txt"]);
        assert_eq!(differs(&bed, MOVE_REF), "x.txt\n");
        assert_eq!(differs(&bed, LEFT_REF), ".gitattributes\n");
        bed.write(".gitattributes", "x.txt");
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("x.txt"), "new\n");
        assert_eq!(bed.read(".gitattributes"), "x.txt");
        assert_eq!(refs(&bed), (false, false));
    }

    #[test]
    fn an_unwritten_file_with_other_line_ends_is_written() {
        for known in [&["a.txt"][..], &[]] {
            let bed = Bed::new();
            bed.git(&["config", "core.autocrlf", "input"]);
            let (local, _) = switched(&bed);
            bed.write("a.txt", "old text\r\n");
            turn(&bed, &local, known);
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("a.txt"), "new text\n");
            assert_eq!((bed.status(), refs(&bed)), (String::new(), (false, false)));
        }
    }

    // Git reads both as the old file, but the note is somebody's.
    #[cfg(unix)]
    #[test]
    fn an_unwritten_file_that_git_only_reads_as_old_waits_for_somebody() {
        for way in ["delete", "restore", "edit", "move"] {
            let bed = Bed::new();
            bed.git(&["config", "filter.notes.clean", "sed '/^#/d'"]);
            bed.git(&["config", "filter.notes.smudge", "cat"]);
            bed.commit(&[(".gitattributes", Some("a.txt filter=notes\n"))]);
            let (local, _) = switched(&bed);
            bed.write("a.txt", "old text\n# note\n");
            turn(&bed, &local, &["a.txt"]);
            for staged in [false, true] {
                let text = unfinished(settle_move(&bed.root, &bed.opts));
                assert!(text.contains("whether you changed a.txt"), "{text}");
                assert!(!text.contains("git add"), "{text}");
                assert_eq!(bed.read("a.txt"), "old text\n# note\n");
                assert_eq!(refs(&bed), (true, false));
                if !staged {
                    bed.git(&["add", "a.txt"]);
                }
            }
            bed.git(&["reset", "-q"]);
            let file = bed.root.join("a.txt");
            match way {
                "delete" => fs::remove_file(&file).unwrap(),
                "restore" => drop(bed.git(&["restore", "a.txt"])),
                "edit" => bed.write("a.txt", "mine\n# note\n"),
                _ => fs::rename(&file, bed.root.join("b.txt")).unwrap(),
            }
            settle_move(&bed.root, &bed.opts).unwrap();
            assert_eq!(refs(&bed), (false, false), "{way}");
            let want = match way {
                "edit" => "mine\n# note\n",
                _ => "new text\n",
            };
            assert_eq!(bed.read("a.txt"), want, "{way}");
            if way == "move" {
                assert_eq!(bed.read("b.txt"), "old text\n# note\n");
            }
        }
    }

    // What the switch brought reads and writes the old file in another way than the old scripts.
    #[cfg(unix)]
    #[test]
    fn an_unwritten_file_waits_when_the_switch_changed_its_filter() {
        let other = "#!/bin/sh\nsed 's/^/other /'\n";
        for (name, script, edited) in [
            ("tools/clean.sh", None),
            ("tools/clean.sh", Some(other)),
            ("tools/smudge.sh", Some(OTHER)),
        ]
        .into_iter()
        .flat_map(|(name, script)| [(name, script, false), (name, script, true)])
        {
            let what = format!("{name}, {script:?}, {edited}");
            let bed = Bed::new();
            own_filter(&bed, false);
            let (local, _) = switched(&bed);
            match script {
                Some(text) => bed.write(name, text),
                None => fs::remove_file(bed.root.join(name)).unwrap(),
            }
            // Only the script, since `add -A` may run it on `a.txt` too.
            bed.git(&["commit", "-q", "-m", "script", "--", name]);
            bed.write("a.txt", "SM:old text\nSM:# note\n");
            turn(&bed, &local, &[]);
            for _ in 0..2 {
                let text = unfinished(settle_move(&bed.root, &bed.opts));
                assert!(text.contains("whether you changed a.txt"), "{what}: {text}");
                assert_eq!(bed.read("a.txt"), "SM:old text\nSM:# note\n");
                assert_eq!(refs(&bed), (true, false));
            }
            if edited {
                bed.write("a.txt", "SM:mine\n");
                bed.git(&["add", "a.txt"]);
            } else {
                fs::remove_file(bed.root.join("a.txt")).unwrap();
            }
            settle_move(&bed.root, &bed.opts).unwrap();
            let end = if edited { "SM:mine\n" } else { ":new text\n" };
            assert!(bed.read("a.txt").ends_with(end), "{what}");
            assert_eq!(refs(&bed), (false, false), "{what}");
        }
    }

    // Git wrote it before the script came, so it is not what git would write now.
    #[cfg(unix)]
    #[test]
    fn a_written_file_does_not_wait_when_the_switch_changed_its_filter() {
        let bed = Bed::new();
        own_filter(&bed, false);
        let (local, _) = switched(&bed);
        bed.commit(&[("tools/smudge.sh", Some(OTHER))]);
        bed.write("a.txt", "SM:new text\n");
        turn(&bed, &local, &[]);
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(bed.read("a.txt"), "SM:new text\n");
        assert_eq!(refs(&bed), (false, false));
    }

    #[test]
    fn a_stuck_old_file_does_not_keep_a_new_one_from_being_written() {
        let bed = Bed::new();
        let (local, _) = left_unwritable(&bed, &["m.bad"]);
        bed.write("n.yml", "theirs\n");
        bed.git(&["add", "n.yml"]);
        bed.git(&["commit", "-q", "-m", "new"]);
        fs::remove_file(bed.root.join("n.yml")).unwrap();
        turn(&bed, &local, &["n.yml"]);
        assert_eq!(refs(&bed), (true, true));
        assert_eq!(not_removed(settle_move(&bed.root, &bed.opts)).0, "m.bad");
        assert_eq!(bed.read("n.yml"), "theirs\n");
        assert_eq!(refs(&bed), (false, true));
        fs::remove_file(bed.root.join("m.bad")).unwrap();
        settle_move(&bed.root, &bed.opts).unwrap();
        assert_eq!(refs(&bed), (false, false));
    }

    // Everything the wait is for is in the refs, so both must change or neither.
    #[test]
    fn a_record_that_cannot_be_turned_round_changes_nothing() {
        let bed = Bed::new();
        let (local, target) = switched(&bed);
        bed.commit(&[("same.txt", None)]);
        bed.write("a.txt", "old text\n");
        bed.write("same.txt", "same\n");
        let head = bed.head();
        let id = make_ref(&bed.root, &local, &head, &bed.opts).unwrap();
        let lock = take_lock(bed.root.join(".git")).unwrap();
        let ends = (local.as_str(), Some(head.as_str()));
        let turn = |file: &str| {
            let files = [file.as_bytes().to_vec()];
            turn_round(&bed.root, &lock, &id, ends, Some(&files), &bed.opts)
        };
        turn("own.txt").unwrap_err();
        let held = format!(".git/{MOVE_REF}.lock");
        bed.write(&held, "");
        turn("a.txt").unwrap_err();
        fs::remove_file(bed.root.join(&held)).unwrap();
        assert_eq!(bed.git(&["rev-parse", MOVE_REF]).trim(), id);
        assert_eq!(refs(&bed), (true, false));
        assert_ne!(target, head);
    }

    // The team hides the submodule from every comparison that does not ask for it.
    #[test]
    fn a_hidden_submodule_is_made_where_it_was_not_and_else_left_alone() {
        let bed = Bed::new();
        let point = |digit: &str, name: &str| {
            let entry = format!("160000,{},{name}", digit.repeat(40));
            bed.git(&["update-index", "--add", "--cacheinfo", &entry]);
        };
        let hidden = |name: &str| {
            format!("[submodule \"{name}\"]\n\tpath = {name}\n\turl = ./x\n\tignore = all\n")
        };
        let modules = hidden("sub") + &hidden("other");
        bed.write(".gitmodules", &modules);
        bed.write("sub", "old text\n");
        fs::create_dir(bed.root.join("other")).unwrap();
        bed.git(&["add", ".gitmodules", "sub"]);
        point("1", "other");
        bed.git(&["commit", "-q", "-m", "file"]);
        let local = bed.head();
        bed.git(&["rm", "-q", "--cached", "sub"]);
        point("1", "sub");
        point("2", "other");
        bed.git(&["commit", "-q", "-m", "submodule"]);
        for known in [&["sub"][..], &[]] {
            bed.replace("sub", "old text\n");
            turn(&bed, &local, known);
            assert_eq!(differs(&bed, MOVE_REF), "sub\n");
            point("3", "other");
            settle_move(&bed.root, &bed.opts).unwrap();
            assert!(bed.root.join("sub").is_dir());
            assert_eq!(refs(&bed), (false, false));
            let entry = bed.git(&["ls-files", "-s", "other"]);
            assert!(entry.contains(&"3".repeat(40)), "{entry}");
            fs::remove_dir(bed.root.join("sub")).unwrap();
        }
    }
}
