//! The person's own files that git does not track here, which a pull or a switch must never
//! replace.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::branch::{self, Untracked};
use super::dotenv::printed;
use super::nested;
use super::settle::{self, shown};
use super::submodules::{commits_inside, contains};
use super::sync::{failed, from_git, from_switch};
use super::twins::{self, Entry};
use super::{GitOptions, SwitchError, SyncError, run};

/// `InTheWay` when moving the files from `local` to `target` would replace a file of the person's
/// that git does not track here, `RepositoryInTheWay` when it would write into a git repository of
/// its own, `SubmoduleInTheWay` when it would replace a submodule that may have a commit of the
/// person's; `Dirty` when git also shows changes. Changes nothing.
pub(super) fn refuse_own(
    root: &Path,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let top = settle::top_folder(root, opts).map_err(from_git)?;
    let moved = moved(&top, local, target, opts)?;
    let Some(stop) = stopped_by(&top, &moved, By::Pull, opts)? else {
        return Ok(());
    };
    // A change that git shows too is the caller's to commit first.
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    Err(match stop {
        Stop::Repository(Mixed {
            path,
            submodule,
            tracked,
        }) => SyncError::RepositoryInTheWay {
            path,
            submodule,
            tracked,
        },
        Stop::Submodule(path) => SyncError::SubmoduleInTheWay { path },
        Stop::Files(own) => {
            let paths: BTreeSet<String> = own.into_iter().map(|own| own.name).collect();
            SyncError::InTheWay {
                paths: paths.into_iter().collect(),
            }
        }
    })
}

/// What a command in a terminal would replace, delete or write into, in the order of the names.
pub(super) struct Lost {
    /// Files and repositories; one in a folder with tracked files is named by its `.git`.
    pub(super) paths: Vec<String>,
    /// The folders among them that are git repositories of their own.
    pub(super) repositories: Vec<String>,
    /// Submodules that a file would replace although they may have commits that the branch lacks.
    pub(super) submodules: Vec<String>,
}

/// The files that a command in a terminal would replace or delete although git does not track them
/// here: a reset from `local` to `target` or, with `from`, a rebase of the commits after it onto
/// `target`. That one also writes and deletes what these commits held only for a while. Each
/// git repository of its own that the command would replace or write into is named, as [`Lost`] says.
pub(super) fn lost_to_a_command(
    root: &Path,
    local: &str,
    target: &str,
    from: Option<&str>,
    opts: &GitOptions,
) -> Result<Lost, SyncError> {
    let top = settle::top_folder(root, opts).map_err(from_git)?;
    let mut moved = moved(&top, local, target, opts)?;
    if let Some(from) = from {
        let range = format!("{from}..{local}");
        let args = [
            "log",
            "-z",
            "--raw",
            "--no-merges",
            "--no-renames",
            "--no-abbrev",
            "--ignore-submodules=none",
            "--no-show-signature",
            "--format=",
            &range,
            "--",
        ];
        let raw = printed(&args, &top, opts).map_err(from_git)?;
        let (mut replayed, mut touched) = (HashMap::new(), HashSet::new());
        for change in changes(&raw)? {
            // A name this system cannot have is at no path here.
            let Ok(rel) = settle::rel_path(change.path) else {
                continue;
            };
            if change.letter != b"D" {
                replayed.insert(rel.clone(), change.mode == SUBMODULE);
            }
            touched.insert(rel);
        }
        // The same content is no comfort for a file that a later commit deletes.
        for new in moved.new.iter_mut().filter(|n| touched.contains(&n.rel)) {
            new.file = None;
        }
        moved
            .new
            .extend(replayed.into_iter().map(|(rel, submodule)| New {
                rel,
                submodule,
                arrives: None,
                file: None,
            }));
    }
    let own = in_the_way(&top, &moved, By::Pull, opts)?;
    let (mut paths, mut repositories) = (BTreeSet::new(), BTreeSet::new());
    // With `submodule.recurse` the command resets a submodule's folder, so that is named too.
    for Mixed { path, tracked, .. } in mixed_with(&top, &moved, Folders::MayMove, opts)? {
        match tracked {
            true => paths.insert(format!("{path}/.git")),
            false => repositories.insert(path),
        };
    }
    for Own { name, .. } in own {
        // A file is to take the place of this folder, which may hold more that git does not track.
        if let Some(folder) = name.strip_suffix("/.git") {
            let index = Index::read(&top, &moved.deleted, opts)?;
            // Inside a submodule only its own index could tell which files are mine.
            if any_below(&top, Path::new(folder), index.paths.keys())? {
                paths.extend(first_inside(&top, Path::new(folder), &index)?);
            }
        }
        match is_repository(&top, Path::new(&name))? {
            true => repositories.insert(name),
            false => paths.insert(name),
        };
    }
    // What is further down in a repository leaves with everything else in it.
    let all = repositories.clone();
    let outside = |path: &String| {
        let mut above = twins::above(Path::new(path));
        !above.any(|folder| all.contains(&shown(folder)))
    };
    paths.retain(outside);
    repositories.retain(outside);
    let mut submodules = replaced_submodules(&top, &moved, opts)?;
    submodules.retain(outside);
    paths.extend(repositories.iter().cloned());
    Ok(Lost {
        paths: paths.into_iter().collect(),
        repositories: repositories.into_iter().collect(),
        submodules,
    })
}

/// `WouldOverwrite` when a switch from HEAD to `target` would replace a file that git does not
/// track here, which git itself does without a word in and around submodules, and
/// `RepositoryInTheWay` when it would write into a git repository of its own. `SubmoduleInTheWay`
/// when it would replace a submodule that may have a commit of the person's. Changes nothing. Returns
/// whether the switch has to leave the folders of submodules alone, as [`may_reset_a_copy`] says.
pub(super) fn refuse_switch(
    root: &Path,
    target: &str,
    opts: &GitOptions,
) -> Result<bool, SwitchError> {
    // Before the first commit there is nothing to compare with, and git looks by itself.
    let Some(head) = settle::full_id(root, "HEAD", opts).map_err(branch::from_git)? else {
        return Ok(false);
    };
    let look = || {
        let top = settle::top_folder(root, opts).map_err(from_git)?;
        let moved = moved(&top, &head, target, opts)?;
        let stop = stopped_by(&top, &moved, By::Switch, opts)?;
        Ok((stop, may_reset_a_copy(&top, &moved, opts)?))
    };
    let (stop, alone) = look().map_err(|e| match e {
        SyncError::Io(e) => SwitchError::Io(e),
        SyncError::Busy { lock } => SwitchError::Busy { lock },
        SyncError::Failed { stderr } => SwitchError::Failed { stderr },
        other => SwitchError::Failed {
            stderr: other.to_string(),
        },
    })?;
    match stop {
        None => Ok(alone),
        Some(Stop::Repository(Mixed {
            path,
            submodule,
            tracked,
        })) => Err(SwitchError::RepositoryInTheWay {
            path,
            submodule,
            tracked,
        }),
        Some(Stop::Submodule(path)) => Err(SwitchError::SubmoduleInTheWay { path }),
        Some(Stop::Files(own)) => Err(SwitchError::WouldOverwrite {
            paths: own.into_iter().map(|own| own.name).collect(),
        }),
    }
}

/// What moves the files. A pull may replace a file with the same content and one that the system
/// writes; for a switch every file counts, as it does for git.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Pull,
    Switch,
}

/// A file of the person's that would be replaced. Those in a folder that has to go come first, as
/// git lists them.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Own {
    alone: bool,
    name: String,
}

/// Why a move does not start.
enum Stop {
    Repository(Mixed),
    /// At least one file.
    Files(BTreeSet<Own>),
    /// Its commits would go out of sight.
    Submodule(String),
}

/// What the move would mix or replace. The repository is told first, since
/// emptying it also moves the files in it out of the way, but not while it is a submodule with commits
/// that this would take out of sight. Files come before a submodule that a file would replace.
fn stopped_by(
    top: &Path,
    moved: &Moved,
    by: By,
    opts: &GitOptions,
) -> Result<Option<Stop>, SyncError> {
    let mixed = mixed_with(top, moved, Folders::Stay, opts)?;
    if let Some(mixed) = mixed.into_iter().next() {
        let submodules = replaced_submodules(top, moved, opts)?;
        return Ok(Some(match submodules.contains(&mixed.path) {
            true => Stop::Submodule(mixed.path),
            false => Stop::Repository(mixed),
        }));
    }
    let own = in_the_way(top, moved, by, opts)?;
    if !own.is_empty() {
        return Ok(Some(Stop::Files(own)));
    }
    let replaced = replaced_submodules(top, moved, opts)?;
    Ok(replaced.into_iter().next().map(Stop::Submodule))
}

/// A git repository of its own in the way of a move: files would go below it, or a submodule to it.
struct Mixed {
    path: String,
    submodule: bool,
    /// Whether git tracks files in the folder, which the move deletes.
    tracked: bool,
}

/// What a move does with the folders of submodules.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Folders {
    Stay,
    /// It follows the person's settings.
    MayMove,
}

/// The git repositories of their own that the move would put files below or a submodule at. A
/// submodule may come to its own copy when that is at its commit already or the `folders` stay. Files
/// may go into one that git ignores and into a tracked folder with a `.git`, so git is asked for its
/// list, but only when a `.git` lies above something new.
fn mixed_with(
    top: &Path,
    moved: &Moved,
    folders: Folders,
    opts: &GitOptions,
) -> Result<Vec<Mixed>, SyncError> {
    let mixed = |own: &Path, submodule| Mixed {
        path: shown(own),
        submodule,
        tracked: false,
    };
    let (mut found, mut below) = (Vec::new(), Vec::new());
    // Each folder once, so a large pull pays by the folder and not by the file.
    let above: BTreeSet<&Path> = moved
        .new
        .iter()
        .flat_map(|n| twins::above(&n.rel))
        .collect();
    for folder in above {
        if is_repository(top, folder)? {
            match in_submodule(top, folder, &moved.submodules)? {
                Some(own) => found.push(mixed(own, false)),
                None => below.push(folder),
            }
        }
    }
    if !below.is_empty() {
        let args = ["ls-files", "--others", "--exclude-standard", "-z"];
        let listed = printed(&args, top, opts).map_err(from_git)?;
        let listed = nested::repositories(&listed);
        let names = listed.iter().filter_map(|name| name.strip_suffix(b"/"));
        let own: Vec<PathBuf> = names
            .filter_map(|name| settle::rel_path(name).ok())
            .collect();
        for folder in below {
            if let Some(own) = same_place(top, folder, &own)? {
                found.push(mixed(own, false));
            }
        }
    }
    for new in &moved.new {
        let Some(commit) = &new.arrives else {
            continue;
        };
        // One that the team only spells otherwise was the submodule's copy before, too.
        if !is_repository(top, &new.rel)? || same_place(top, &new.rel, &moved.submodules)?.is_some()
        {
            continue;
        }
        // At the same commit it would still miss the files that the move deletes.
        let tracked = any_below(top, &new.rel, &moved.deleted)?;
        // The copy that the branch left here is where the submodule belongs. At another commit it shows
        // as changed, and a commit of everything leaves it out unless the person moved it.
        let belongs = || -> Result<bool, SyncError> {
            let here = settle::full_id(&top.join(&new.rel), "HEAD", opts).map_err(from_git)?;
            Ok(match here {
                Some(here) if here == *commit => true,
                Some(_) => folders == Folders::Stay && is_our_submodule(top, &new.rel, opts)?,
                None => false,
            })
        };
        if tracked || !belongs()? {
            let mixed = mixed(&new.rel, true);
            found.push(Mixed { tracked, ..mixed });
        }
    }
    Ok(found)
}

/// Whether the repository in `rel` is a submodule of this one, made for that folder: its `.git` is a
/// file that leads into the folder where this repository keeps them, in a linked worktree its own,
/// and from there back to `rel`. A copy or a moved folder leads back elsewhere.
fn is_our_submodule(top: &Path, rel: &Path, opts: &GitOptions) -> Result<bool, SyncError> {
    let link = rel.join(".git");
    let meta = top.join(&link).symlink_metadata();
    if !meta.map_err(|e| no_look(&link, &e))?.is_file() {
        return Ok(false);
    }
    // Links and, on Windows, short names would hide that one folder lies in the other.
    let real = |path: PathBuf| fs::canonicalize(path).ok();
    let ask = |what: &str, at: &Path| -> Result<Option<PathBuf>, SyncError> {
        let out = run::git(&["rev-parse", what], at, opts).map_err(from_git)?;
        let path = run::line_path(&out.stdout).filter(|_| out.status.success());
        Ok(path.and_then(real))
    };
    let at = top.join(rel);
    let Some(theirs) = ask("--absolute-git-dir", &at)? else {
        return Ok(false);
    };
    let Some(ours) = ask("--absolute-git-dir", top)? else {
        return Ok(false);
    };
    if !theirs.starts_with(ours.join("modules")) {
        return Ok(false);
    }
    let tree = ask("--show-toplevel", &at)?;
    Ok(tree.is_some() && tree == real(at))
}

/// Whether git could reset something of the person's if it moved the submodules along. A folder that
/// isn't a checked out submodule yet may hold something, and an untracked repository may be the same
/// submodule under another path: git would then drive both from one git folder.
fn may_reset_a_copy(top: &Path, moved: &Moved, opts: &GitOptions) -> Result<bool, SyncError> {
    let mut unfilled = false;
    for Coming { rel, new } in &moved.coming {
        // What is checked out and changed stopped the switch or made it careful before.
        if !new && entry(top, &rel.join(".git"))?.is_some() {
            continue;
        }
        unfilled = true;
        match fs::read_dir(top.join(rel)) {
            Ok(mut inside) => {
                if inside.next().is_some() {
                    return Ok(true);
                }
            }
            Err(e) if twins::not_there(&e) => {}
            Err(e) => return Err(no_look(rel, &e)),
        }
    }
    if !unfilled {
        return Ok(false);
    }
    let args = ["ls-files", "--others", "--exclude-standard", "-z"];
    let listed = printed(&args, top, opts).map_err(from_git)?;
    Ok(!nested::repositories(&listed).is_empty())
}

/// The submodules that files would replace or go into although they, or one inside them, may have a
/// commit that the branch's version lacks. One with its git folder inside isn't among them: it keeps
/// its commits when it is moved, and [`mixed_with`] or [`in_the_way`] names it.
fn replaced_submodules(
    top: &Path,
    moved: &Moved,
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    let mut found = Vec::new();
    for old in &moved.left {
        let at = top.join(&old.rel);
        let linked = || {
            let meta = at.join(".git").symlink_metadata();
            !meta.is_ok_and(|meta| meta.is_dir())
        };
        // Without a file there the folder stays, and with it what was committed in it.
        if is_repository(top, &old.rel)?
            && linked()
            && (is_replaced(top, &old.rel, &moved.new)?
                || any_below(top, &old.rel, moved.new.iter().map(|new| &new.rel))?)
            && (!contains(top, &old.name, &old.commit, "HEAD", opts) || commits_inside(at, opts))
        {
            found.push(shown(&old.rel));
        }
    }
    Ok(found)
}

/// Whether one of the `new` files comes to the folder `rel` or to one above it.
fn is_replaced(top: &Path, rel: &Path, new: &[New]) -> Result<bool, SyncError> {
    let files = new.iter().filter(|new| !new.submodule);
    let files: Vec<PathBuf> = files.map(|new| new.rel.clone()).collect();
    for part in [rel].into_iter().chain(twins::above(rel)) {
        if same_place(top, part, &files)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The name of `folder` when it is one of `submodules` or further down in one, where git lists
/// nothing.
fn in_submodule<'a>(
    top: &Path,
    folder: &'a Path,
    submodules: &'a [PathBuf],
) -> Result<Option<&'a Path>, SyncError> {
    if let Some(own) = same_place(top, folder, submodules)? {
        return Ok(Some(own));
    }
    for above in twins::above(folder) {
        if same_place(top, above, submodules)?.is_some() {
            return Ok(Some(folder));
        }
    }
    Ok(None)
}

/// Whether a `.git` lies in the folder `rel`. Behind a link it is outside: git replaces the link, which
/// counts as a file, and leaves what it leads to alone.
fn is_repository(top: &Path, rel: &Path) -> Result<bool, SyncError> {
    if entry(top, &rel.join(".git"))?.is_none() {
        return Ok(false);
    }
    for part in [rel].into_iter().chain(twins::above(rel)) {
        let meta = top.join(part).symlink_metadata();
        if meta.map_err(|e| no_look(part, &e))?.is_symlink() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether one of `paths` is below `folder`, be it under another name on a disk that takes both for
/// one.
fn any_below<'a>(
    top: &Path,
    folder: &Path,
    paths: impl IntoIterator<Item = &'a PathBuf>,
) -> Result<bool, SyncError> {
    let depth = folder.components().count();
    let mut folders = BTreeSet::new();
    for path in paths {
        folders.extend(twins::above(path).find(|above| above.components().count() == depth));
    }
    let folders: Vec<PathBuf> = folders.into_iter().map(Path::to_owned).collect();
    Ok(same_place(top, folder, &folders)?.is_some())
}

/// The one of `names` that is the entry of the disk at `rel`, be it under another name on a disk
/// that takes both for one.
fn same_place<'a>(
    top: &Path,
    rel: &Path,
    names: &'a [PathBuf],
) -> Result<Option<&'a Path>, SyncError> {
    if let Some(name) = names.iter().find(|name| *name == rel) {
        return Ok(Some(name));
    }
    let key = |rel: &Path| twins::key(shown(rel).as_bytes());
    let wanted = key(rel);
    for name in names.iter().filter(|name| key(name) == wanted) {
        let there = entry(top, name)?;
        if there.is_some() && there == entry(top, rel)? {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// The files that git does not track here and that the move would replace; for a folder in the way
/// the first one in it.
fn in_the_way(
    top: &Path,
    moved: &Moved,
    by: By,
    opts: &GitOptions,
) -> Result<BTreeSet<Own>, SyncError> {
    let mut hits = BTreeMap::new();
    for new in &moved.new {
        if let Some((rel, meta)) = in_place(top, new)? {
            let same_place = rel == new.rel && meta.is_file();
            let file = new.file.as_ref().filter(|_| same_place && by == By::Pull);
            hits.insert(rel, (!meta.is_dir(), file));
        }
    }
    let mut own = BTreeSet::new();
    // Nearly every move ends here, so the index is read only when something is there.
    if hits.is_empty() {
        return Ok(own);
    }
    let mut index = Index::read(top, &moved.deleted, opts)?;
    let mut files = Vec::new();
    for (rel, (alone, file)) in hits {
        match (first_at(top, &rel, &mut index, by)?, file) {
            (Some(_), Some(file)) => files.push(file),
            (name, _) => own.extend(name.map(|name| Own { alone, name })),
        }
    }
    let differing = differing(top, files, opts)?.into_iter();
    own.extend(differing.map(|name| Own { alone: true, name }));
    Ok(own)
}

/// [`own_at`], where a switch is told of a file that the system writes only when there is no other.
fn first_at(
    top: &Path,
    rel: &Path,
    index: &mut Index<'_>,
    by: By,
) -> Result<Option<String>, SyncError> {
    index.system_files_count = false;
    let own = own_at(top, rel, index)?;
    if own.is_some() || by == By::Pull {
        return Ok(own);
    }
    index.system_files_count = true;
    own_at(top, rel, index)
}

/// `paths` as git names them, with each folder replaced by the first untracked file in it, one
/// that the system writes only when there is no other. A folder that can't be read stays as it is.
pub(super) fn named(root: &Path, mut paths: Vec<String>, opts: &GitOptions) -> Vec<String> {
    let Ok(top) = settle::top_folder(root, opts) else {
        return paths;
    };
    let is_folder = |path: &String| {
        let meta = top.join(path).symlink_metadata();
        meta.is_ok_and(|meta| meta.is_dir())
    };
    if !paths.iter().any(is_folder) {
        return paths;
    }
    let Ok(mut index) = Index::read(&top, &[], opts) else {
        return paths;
    };
    for path in paths.iter_mut().filter(|path| is_folder(path)) {
        if let Ok(Some(own)) = first_at(&top, Path::new(path), &mut index, By::Switch) {
            *path = own;
        }
    }
    paths
}

/// The first five of `paths`, then "and N more".
pub(crate) fn path_list(paths: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut list = paths[..paths.len().min(SHOWN)].join(", ");
    if paths.len() > SHOWN {
        list.push_str(&format!(" and {} more", paths.len() - SHOWN));
    }
    list
}

/// The mode of a submodule.
const SUBMODULE: &[u8] = b"160000";

/// A regular file of the target: its path as git has it, and the id of its content.
struct Blob {
    name: Vec<u8>,
    id: String,
}

/// Where a move may write something git does not have there yet, or changes a submodule: git
/// replaces what is at one without a look.
struct New {
    rel: PathBuf,
    /// What is written: a submodule leaves a folder in its place alone.
    submodule: bool,
    /// The commit of a submodule that only the target has at this path.
    arrives: Option<String>,
    /// Set when a regular file is written, but not where git has a submodule: whatever file is
    /// there is the person's.
    file: Option<Blob>,
}

/// A submodule that only the first of the two commits has at this path.
struct Left {
    /// The path as git has it.
    name: Vec<u8>,
    rel: PathBuf,
    commit: String,
}

/// A submodule of the second commit that the first one doesn't have like that.
struct Coming {
    rel: PathBuf,
    /// The first commit has no submodule there.
    new: bool,
}

struct Moved {
    new: Vec<New>,
    coming: Vec<Coming>,
    left: Vec<Left>,
    /// The paths that only the first of the two commits has.
    deleted: Vec<PathBuf>,
    /// Those of them that are submodules.
    submodules: Vec<PathBuf>,
}

fn moved(top: &Path, local: &str, target: &str, opts: &GitOptions) -> Result<Moved, SyncError> {
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-renames",
        "--no-abbrev",
        "--ignore-submodules=none",
        local,
        target,
        // Or git asks whether `HEAD` means a file of that name.
        "--",
    ];
    let raw = printed(&args, top, opts).map_err(from_git)?;
    let (mut new, mut left) = (Vec::new(), Vec::new());
    let (mut deleted, mut submodules) = (Vec::new(), Vec::new());
    let mut coming = Vec::new();
    for change in changes(&raw)? {
        let Change { mode, path, .. } = change;
        let over_submodule = change.old_mode == SUBMODULE;
        let is_file = matches!(mode, b"100644" | b"100755") && !over_submodule;
        let id = || String::from_utf8_lossy(change.id).into_owned();
        // A name this system cannot have is at no path here.
        if over_submodule
            && mode != SUBMODULE
            && let Ok(rel) = settle::rel_path(path)
        {
            left.push(Left {
                name: path.to_vec(),
                rel,
                commit: String::from_utf8_lossy(change.old_id).into_owned(),
            });
        }
        if mode == SUBMODULE {
            coming.push(Coming {
                rel: rel_path(path)?,
                new: !over_submodule,
            });
        }
        match change.letter {
            b"T" | b"M" if !over_submodule => {}
            b"A" | b"T" | b"M" => new.push(New {
                rel: rel_path(path)?,
                submodule: mode == SUBMODULE,
                arrives: (mode == SUBMODULE && change.letter == b"A").then(id),
                file: is_file.then(|| Blob {
                    name: path.to_vec(),
                    id: id(),
                }),
            }),
            // A name this system cannot have is at no path here.
            b"D" => {
                if let Ok(rel) = settle::rel_path(path) {
                    if over_submodule {
                        submodules.push(rel.clone());
                    }
                    deleted.push(rel);
                }
            }
            _ => {}
        }
    }
    Ok(Moved {
        new,
        coming,
        left,
        deleted,
        submodules,
    })
}

/// One file in git's raw list of changes.
struct Change<'a> {
    old_mode: &'a [u8],
    mode: &'a [u8],
    old_id: &'a [u8],
    id: &'a [u8],
    letter: &'a [u8],
    path: &'a [u8],
}

fn changes(raw: &[u8]) -> Result<Vec<Change<'_>>, SyncError> {
    let mut fields = fields(raw);
    let mut changes = Vec::new();
    while let Some(meta) = fields.next() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let parts: Vec<_> = meta.split(|&b| b == b' ').collect();
        let ([old_mode, mode, old_id, id, letter], Some(path)) = (&parts[..], fields.next()) else {
            let text = "git listed the changed files in an unknown way";
            return Err(failed(text.to_owned()));
        };
        changes.push(Change {
            old_mode: old_mode.strip_prefix(b":").unwrap_or(old_mode),
            mode,
            old_id,
            id,
            letter,
            path,
        });
    }
    Ok(changes)
}

/// What has to go before `new` can be written: what is there, or the highest file or link in the
/// place of a folder above it. No link is followed.
fn in_place(top: &Path, new: &New) -> Result<Option<(PathBuf, fs::Metadata)>, SyncError> {
    let rel = new.rel.as_path();
    let mut above: Vec<&Path> = twins::above(rel).collect();
    above.reverse();
    for part in above.into_iter().chain([rel]) {
        match top.join(part).symlink_metadata() {
            Ok(meta) if meta.is_dir() && (part != rel || new.submodule) => {}
            Ok(meta) => return Ok(Some((part.to_owned(), meta))),
            Err(e) if twins::not_there(&e) => return Ok(None),
            Err(e) => return Err(no_look(part, &e)),
        }
    }
    Ok(None)
}

/// Whether the system writes this file by itself, over and over, and nobody would miss it.
fn from_system(rel: &Path) -> bool {
    rel.file_name().is_some_and(|name| {
        [".DS_Store", "Thumbs.db", "desktop.ini"]
            .iter()
            .any(|own| name.eq_ignore_ascii_case(own))
    })
}

/// The names of the `files` whose content on disk is not the one git has for them, neither as it
/// is nor as `git add` would store it. One that git cannot read counts too.
fn differing(
    top: &Path,
    mut files: Vec<&Blob>,
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    let as_it_is = ["hash-object", "--no-filters", "--stdin-paths"];
    let as_added = ["hash-object", "--stdin-paths"];
    for args in [&as_it_is[..], &as_added] {
        if files.is_empty() {
            break;
        }
        let names = files.iter().flat_map(|file| quoted(&file.name)).collect();
        // Git stops at the first file it cannot read, with the ids so far already printed.
        let out = run::git_input(args, names, top, opts).map_err(from_git)?;
        let ids = String::from_utf8_lossy(&out.stdout);
        let mut ids = ids.lines();
        files.retain(|file| ids.next() != Some(file.id.as_str()));
    }
    let names = files.iter().map(|file| String::from_utf8_lossy(&file.name));
    Ok(names.map(Cow::into_owned).collect())
}

/// `name` as a quoted line that git reads back exactly, whatever is in it.
pub(super) fn quoted(name: &[u8]) -> Vec<u8> {
    let bytes: String = name.iter().map(|byte| format!("\\{byte:03o}")).collect();
    format!("\"{bytes}\"\n").into_bytes()
}

/// [`first_own`], asked of the submodule when `rel` is inside one.
fn own_at(top: &Path, rel: &Path, index: &Index<'_>) -> Result<Option<String>, SyncError> {
    let mut above: Vec<&Path> = twins::above(rel).collect();
    above.reverse();
    for folder in above {
        if index.tracked(top, folder)?.is_some() {
            let rest = rel.strip_prefix(folder).unwrap_or(rel);
            return own_in_submodule(top, folder, rest, index);
        }
    }
    first_own(top, rel, index)
}

/// [`own_at`] for `rest` in the submodule `folder`, everything in it when `rest` is empty. A
/// submodule that keeps its repository in the folder is the answer itself.
fn own_in_submodule(
    top: &Path,
    folder: &Path,
    rest: &Path,
    outer: &Index<'_>,
) -> Result<Option<String>, SyncError> {
    let (at, opts) = (top.join(folder), outer.opts);
    let mut index = match at.join(".git").symlink_metadata() {
        Ok(meta) if meta.is_file() => Index::of_submodule(&at, opts)?,
        Ok(_) => return Ok(Some(shown(folder))),
        // Git started there would answer for the repository above, and nothing there is tracked.
        Err(e) if twins::not_there(&e) => Index::new(&[], opts),
        Err(e) => return Err(no_look(folder, &e)),
    };
    index.system_files_count = outer.system_files_count;
    let own = match rest.as_os_str().is_empty() {
        true => first_inside(&at, rest, &index)?,
        false => own_at(&at, rest, &index)?,
    };
    Ok(own.map(|name| format!("{}/{name}", shown(folder))))
}

/// The first file at or below `rel` that the index does not have; a repository of its own there is
/// named by its folder, or by its `.git` when the index has files in that folder. `None` when nothing
/// would be lost. No link is followed.
fn first_own(top: &Path, rel: &Path, index: &Index<'_>) -> Result<Option<String>, SyncError> {
    let at = top.join(rel);
    match at.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) if from_system(rel) && !index.system_files_count => return Ok(None),
        // Git does not track what is there instead of a submodule's folder.
        Ok(_) => {
            let tracked = index.tracked(top, rel)? == Some(Kind::File);
            return Ok((!tracked).then(|| shown(rel)));
        }
        Err(e) if twins::not_there(&e) => return Ok(None),
        Err(e) => return Err(no_look(rel, &e)),
    }
    if index.tracked(top, rel)?.is_some() {
        return own_in_submodule(top, rel, Path::new(""), index);
    }
    if entry(top, &rel.join(".git"))?.is_some() {
        return Ok(Some(match any_below(top, rel, index.paths.keys())? {
            true => format!("{}/.git", shown(rel)),
            false => shown(rel),
        }));
    }
    first_inside(top, rel, index)
}

/// [`first_own`] for everything in the folder `rel` but its `.git`, in the order of the names.
fn first_inside(top: &Path, rel: &Path, index: &Index<'_>) -> Result<Option<String>, SyncError> {
    let list = || -> io::Result<Vec<OsString>> {
        let names = fs::read_dir(top.join(rel))?.map(|entry| Ok(entry?.file_name()));
        names.collect()
    };
    let mut names = list().map_err(|e| no_look(rel, &e))?;
    names.sort();
    for name in names {
        // In a submodule this file only says where its repository is; anywhere else it is named alone.
        if name == ".git" {
            continue;
        }
        if let Some(own) = first_own(top, &rel.join(name), index)? {
            return Ok(Some(own));
        }
    }
    Ok(None)
}

/// What git has at a path; a link counts as a file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Submodule,
}

/// What git tracks in the files at one top folder.
struct Index<'a> {
    opts: &'a GitOptions,
    /// Whether a file that the system writes by itself is the person's too.
    system_files_count: bool,
    paths: HashMap<PathBuf, Kind>,
    /// The paths by [`twins::key`], for a disk that ignores case.
    by_key: HashMap<String, Vec<PathBuf>>,
    /// Where the disk keeps the files that the move deletes.
    gone: HashSet<Entry>,
}

impl<'a> Index<'a> {
    fn new(names: &[(Kind, &[u8])], opts: &'a GitOptions) -> Index<'a> {
        let (mut paths, mut by_key) = (HashMap::new(), HashMap::<_, Vec<_>>::new());
        for (kind, name) in names {
            let Ok(rel) = settle::rel_path(name) else {
                continue;
            };
            // A file with conflicts is listed once for each side.
            if paths.insert(rel.clone(), *kind).is_none() {
                by_key.entry(twins::key(name)).or_default().push(rel);
            }
        }
        Index {
            opts,
            system_files_count: false,
            paths,
            by_key,
            gone: HashSet::new(),
        }
    }

    fn read(top: &Path, deleted: &[PathBuf], opts: &'a GitOptions) -> Result<Index<'a>, SyncError> {
        let raw = printed(&["ls-files", "-s", "-z"], top, opts).map_err(from_git)?;
        let names: Vec<_> = fields(&raw).filter_map(staged).collect();
        let mut index = Index::new(&names, opts);
        for rel in deleted {
            if index.paths.get(rel) != Some(&Kind::Submodule) {
                index.gone.extend(entry(top, rel)?);
            }
        }
        Ok(index)
    }

    /// The files of the submodule at `top` that are as its index has them. A mark that tells git
    /// not to look at a file hides an edit from `status`, so such a file is left out too.
    fn of_submodule(top: &Path, opts: &'a GitOptions) -> Result<Index<'a>, SyncError> {
        let marked = printed(&["ls-files", "-v", "-s", "-z"], top, opts).map_err(from_git)?;
        let args = [
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=no",
            "--no-renames",
            "--ignore-submodules=all",
        ];
        let status = printed(&args, top, opts).map_err(from_git)?;
        // Two letters and a space, then the path.
        let edited: HashSet<_> = fields(&status).filter_map(|line| line.get(3..)).collect();
        let names = fields(&marked).filter_map(|line| staged(line.strip_prefix(b"H ")?));
        let names: Vec<_> = names.filter(|(_, name)| !edited.contains(name)).collect();
        Ok(Index::new(&names, opts))
    }

    /// What git has for the entry of the disk at `rel`, under this name or, on a disk that takes
    /// both for one, under another.
    fn tracked(&self, top: &Path, rel: &Path) -> Result<Option<Kind>, SyncError> {
        if let Some(kind) = self.paths.get(rel) {
            return Ok(Some(*kind));
        }
        let Some(there) = entry(top, rel)? else {
            return Ok(None);
        };
        if self.gone.contains(&there) {
            return Ok(Some(Kind::File));
        }
        let key = twins::key(shown(rel).as_bytes());
        for other in self.by_key.get(&key).into_iter().flatten() {
            if entry(top, other)?.as_ref() == Some(&there) {
                return Ok(self.paths.get(other).copied());
            }
        }
        Ok(None)
    }
}

/// The kind and the path in a line of `ls-files -s`: `<mode> <id> <stage>`, a tab, the path.
fn staged(line: &[u8]) -> Option<(Kind, &[u8])> {
    let tab = line.iter().position(|&b| b == b'\t')?;
    let kind = match line.starts_with(SUBMODULE) {
        true => Kind::Submodule,
        false => Kind::File,
    };
    Some((kind, &line[tab + 1..]))
}

/// The parts of what git prints under `-z`.
fn fields(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    raw.split(|&b| b == 0).filter(|field| !field.is_empty())
}

fn entry(top: &Path, rel: &Path) -> Result<Option<Entry>, SyncError> {
    twins::entry(&top.join(rel)).map_err(|e| no_look(rel, &e))
}

fn rel_path(path: &[u8]) -> Result<PathBuf, SyncError> {
    settle::rel_path(path).map_err(|_| {
        let name = String::from_utf8_lossy(path);
        failed(format!("{name} is no file name on this computer"))
    })
}

fn no_look(rel: &Path, why: &io::Error) -> SyncError {
    failed(format!("{} cannot be looked up: {why}", shown(rel)))
}
