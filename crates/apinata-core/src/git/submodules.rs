//! Submodules whose folder is at another commit than the index has: the person moved them, or the
//! branch moved past them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use super::dotenv::printed;
use super::nested::IGNORED_FILES;
use super::own_files::path_list;
use super::settle::{full_id, rel_path, top_folder};
use super::{GitError, GitOptions, nested, run, team_tips};

/// What a commit or stage did with submodules that are at another commit than the branch has. Names
/// start at the repository's top folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubmoduleNotes {
    /// The repository's top folder; empty when both lists are.
    pub top: PathBuf,
    /// Left out, since it isn't clear that the person moved them.
    pub left_out: Vec<String>,
    /// Taken, though the commit may not contain the one the branch had.
    pub behind: Vec<String>,
}

impl SubmoduleNotes {
    /// Says which submodules were left out and what to do. `None` without any.
    pub fn left_out_text(&self) -> Option<String> {
        let (these, versions, names, them, yours) = match self.left_out.len() {
            0 => return None,
            1 => (
                "This submodule is at another commit",
                "version",
                "its name",
                "it",
                "your version",
            ),
            _ => (
                "These submodules are at other commits",
                "versions",
                "their names",
                "them",
                "your version of one",
            ),
        };
        // With `--checkout`, since the person's settings can make a plain update merge or do nothing,
        // and named, since it would put back every other submodule too.
        Some(format!(
            "Left out: {}. {these} than your branch has, and it isn't clear that you chose that. To \
             get your branch's {versions}, run `git submodule update --init --recursive --checkout` \
             with {names} in {}. If you made commits in {them}, put them on a branch first. Also \
             copy {IGNORED_FILES} first, since the command may replace them. To \
             commit {yours} instead, run `git add` with its name.",
            path_list(&self.left_out),
            self.top.display()
        ))
    }

    /// Says which ones were committed and may lack the team's last update. `None` without any.
    pub fn behind_text(&self) -> Option<String> {
        self.behind_as("Committed")
    }

    /// [`behind_text`](Self::behind_text) for when the commit failed: they are still staged, so the
    /// next commit takes them.
    pub fn staged_behind_text(&self) -> Option<String> {
        self.behind_as("Staged")
    }

    fn behind_as(&self, done: &str) -> Option<String> {
        let (version, update) = match self.behind.len() {
            0 => return None,
            1 => ("version", "update of it"),
            _ => ("versions", "updates of them"),
        };
        Some(format!(
            "{done} {} at your {version}, which may not include your team's last {update}.",
            path_list(&self.behind)
        ))
    }
}

/// Git may drop the entries of commits that nothing leads to after this many seconds, so an older
/// log can hide a commit that the branch had.
const KEPT: u64 = 30 * 24 * 60 * 60;

/// One line of a HEAD log: an id, and when it was written.
struct Entry {
    id: String,
    at: u64,
}

/// A submodule whose folder is at another commit than the index has.
#[derive(Clone)]
struct Moved {
    /// Git's own bytes, from the repository's top folder.
    path: Vec<u8>,
    /// The commit that the index has.
    index: String,
    /// The commit that the folder is at.
    here: String,
    /// The branch never had it, so there is no update of the team's to lack.
    new: bool,
}

/// The submodules that commits staged and then failed to take. To the next look they are no moves of
/// the person's anymore.
#[derive(Default)]
pub(crate) struct Untold(Vec<Moved>);

impl Untold {
    /// Keeps what `look` found, which is about to be staged.
    pub(super) fn keep(&mut self, look: &Look) {
        for one in look.moved.iter().filter(|one| !one.new) {
            self.0.retain(|had| had.path != one.path);
            self.0.push(one.clone());
        }
    }

    /// Names those that HEAD has now as they were staged, without the ones in `look`, and whose
    /// commit may lack the one that the branch had. Forgets all of them.
    pub(super) fn tell(&mut self, top: &Path, look: &Look, options: &GitOptions) -> Vec<String> {
        let mut behind = Vec::new();
        for one in std::mem::take(&mut self.0) {
            if look.moved.iter().any(|new| new.path == one.path) {
                continue;
            }
            let name = String::from_utf8_lossy(&one.path).into_owned();
            let now = full_id(top, &format!("HEAD:{name}"), options);
            if matches!(now, Ok(Some(id)) if id == one.here)
                && !contains(top, &one.path, &one.here, &one.index, options)
            {
                behind.push(name);
            }
        }
        behind
    }
}

/// The submodules whose folder isn't what the index has.
#[derive(Default)]
pub(super) struct Look {
    /// The branch moved past these, or it can't be told who moved.
    left: Vec<Vec<u8>>,
    moved: Vec<Moved>,
    /// Deleted, replaced by something else, or listed without a commit: all the person's doing.
    gone: Vec<Vec<u8>>,
}

/// The entry that put a submodule where it is, from its log, newest first. `None` when there is
/// none, or when its time can't be compared with the branch's log.
fn last_move(own: &[Entry], now: u64) -> Option<&Entry> {
    // An entry that changed nothing, as a reset writes, is no move.
    let [last, _] = own.array_windows().find(|[new, old]| new.id != old.id)?;
    let in_order = own.is_sorted_by(|new, old| new.at >= old.at);
    (in_order && last.at <= now && now - last.at <= KEPT).then_some(last)
}

/// Whether the person moved a submodule to where it is: `own` is its log and `branch` the commits
/// that the branch had for it, both newest first, and `index` is the commit it has now. `by_hand`
/// says that only the person can have added one that the branch never had. Anything unclear is a no,
/// since a wrong yes undoes the team's update.
fn chosen(
    own: &[Entry],
    branch: &[(Option<&str>, u64)],
    index: &str,
    by_hand: bool,
    now: u64,
) -> bool {
    let Some(last) = last_move(own, now) else {
        return false;
    };
    if !branch.is_sorted_by(|new, old| new.1 >= old.1) {
        return false;
    }
    let (here, moved) = (last.id.as_str(), last.at);
    let (since, before): (Vec<_>, Vec<_>) = branch.iter().partition(|(_, at)| *at >= moved);
    // Within one second the order is unknown, so what the branch had before it has to agree too.
    let Some(before) = before.first() else {
        return false;
    };
    if by_hand && branch.iter().all(|(had, _)| had.is_none()) {
        return true;
    }
    let mut around = since.iter().filter(|(_, at)| *at == moved).chain([before]);
    around.all(|(had, _)| *had == Some(index)) && !since.iter().any(|(had, _)| *had == Some(here))
}

/// What `by_hand` looks for in the git folder: work in progress that stages other people's files, and
/// the storage that keeps such work and HEAD's log out of files. HEAD's log comes last.
const STATE: [&str; 8] = [
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "SQUASH_MSG",
    "rebase-merge",
    "rebase-apply",
    "reftable",
    "logs/HEAD",
];

/// The tree without files, by the kind of id that the repository has.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const EMPTY_TREE_SHA256: &str = "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";

/// The most names in one call, since Windows limits the length of a command line.
const NAMES: usize = 100;

/// What the index of a repository has besides files.
pub(super) struct Index {
    pub(super) unmerged: Vec<Vec<u8>>,
    pub(super) submodules: Vec<Vec<u8>>,
}

/// The unmerged files, each once, and the submodules in the index of the repository at `top`,
/// without unmerged ones.
pub(super) fn index(top: &Path, options: &GitOptions) -> Result<Index, GitError> {
    let listed = printed(&["ls-files", "-s", "-z"], top, options)?;
    let (mut unmerged, mut submodules) = (Vec::new(), Vec::new());
    for line in listed.split(|&b| b == 0).filter(|line| !line.is_empty()) {
        // An unmerged file has a line per side.
        let (meta, path) = staged(line)?;
        if !meta.ends_with(b" 0") {
            unmerged.push(path.to_vec());
        } else if meta.starts_with(b"160000 ") {
            submodules.push(path.to_vec());
        }
    }
    unmerged.dedup();
    Ok(Index {
        unmerged,
        submodules,
    })
}

/// Takes `<mode> <id> <stage>`, a tab and a path apart: what is before the tab, and the path.
fn staged(line: &[u8]) -> Result<(&[u8], &[u8]), GitError> {
    let tab = line.iter().position(|&b| b == b'\t').ok_or_else(unknown)?;
    Ok((&line[..tab], &line[tab + 1..]))
}

/// What `ls-files -t -s -o -z` printed, taken apart.
#[derive(Default)]
pub(super) struct Listed {
    /// Every name, each followed by a NUL, as git reads them from stdin.
    pub(super) names: Vec<u8>,
    /// The untracked ones, in the same form.
    pub(super) untracked: Vec<u8>,
    /// The submodules in the index, conflicts aside.
    pub(super) submodules: Vec<Vec<u8>>,
}

/// Takes the output of `ls-files -t -s -o -z` apart. Only the tag tells an untracked file from a
/// line of the index, since its name may look like one.
pub(super) fn listed(out: &[u8]) -> Result<Listed, GitError> {
    let mut listed = Listed::default();
    for line in out.split(|&b| b == 0).filter(|line| !line.is_empty()) {
        let (tag, rest) = line.split_at_checked(2).ok_or_else(unknown)?;
        let path = if tag == b"? " {
            listed.untracked.extend_from_slice(rest);
            listed.untracked.push(0);
            rest
        } else {
            let (meta, path) = staged(rest)?;
            if meta.starts_with(b"160000 ") && meta.ends_with(b" 0") {
                listed.submodules.push(path.to_vec());
            }
            path
        };
        listed.names.extend_from_slice(path);
        listed.names.push(0);
    }
    Ok(listed)
}

/// Tells for each of `submodules`, named from `top`, who moved it. None of them is unmerged.
pub(super) fn look(
    top: &Path,
    submodules: &[Vec<u8>],
    options: &GitOptions,
) -> Result<Look, GitError> {
    let mut look = Look::default();
    let mut differ = Vec::new();
    for names in submodules.chunks(NAMES) {
        let args = with_names(&DIFFER, names.iter().map(Vec::as_slice))?;
        let out = run::git(&args, top, options)?;
        if !out.status.success() {
            return Err(out.failed(&args));
        }
        let (moved, gone) = differing(&out.stdout)?;
        differ.extend(moved);
        look.gone.extend(gone);
    }
    let logs = differ.iter().map(|one| own_log(top, one, options));
    let logs: Vec<Vec<Entry>> = logs.collect::<Result<_, _>>()?;
    let now = team_tips::now();
    // The branch's log can only confirm a move that a submodule's own log shows.
    let shows: Vec<bool> = (logs.iter().map(|own| last_move(own, now).is_some())).collect();
    if !shows.contains(&true) {
        look.left = differ.into_iter().map(|one| one.path).collect();
        return Ok(look);
    }
    let mut history = history(top, &differ, now, options)?;
    let never: Vec<bool> = (differ.iter().zip(shows))
        .map(|(one, shows)| shows && history.of(&one.path).iter().all(|(had, _)| had.is_none()))
        .collect();
    let (mut changed, mut added) = (Vec::new(), false);
    if never.contains(&true) {
        let tree = full_id(top, "HEAD^{tree}", options)?;
        if let Some(tree) = &tree {
            changed = changed_since(top, tree, options)?;
            let paths: Vec<&[u8]> = changed.iter().map(|old| old.path.as_slice()).collect();
            history.read(&paths, top, options)?;
        }
        added = !changed.iter().any(|old| old.gone)
            && by_hand(top, tree.as_deref(), &mut history, options)?;
    }
    for ((mut one, own), never) in differ.into_iter().zip(logs).zip(never) {
        // It may be one of these under a new name. What the branch had is then under the old one.
        let renamed = |old: &&Changed| never && old.id == one.index;
        let old: Vec<&Changed> = changed.iter().filter(renamed).collect();
        // A folder that was never at the index's commit isn't where that was added from.
        let from_here = own.iter().any(|had| had.id == one.index);
        let (path, added) = match old.as_slice() {
            [] => (&one.path, added && from_here),
            [old] => (&old.path, false),
            _ => (&one.path, false),
        };
        if chosen(&own, &history.of(path), &one.index, added, now) {
            one.new = never && old.is_empty();
            look.moved.push(one);
        } else {
            look.left.push(one.path);
        }
    }
    Ok(look)
}

impl Look {
    /// `submodules` without those the person moved, deleted or replaced.
    pub(super) fn left_out_of(&self, submodules: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        let moved = self.moved.iter().map(|one| &one.path);
        let taken: HashSet<&Vec<u8>> = moved.chain(&self.gone).collect();
        let left = submodules.into_iter().filter(|path| !taken.contains(path));
        left.collect()
    }
}

/// The path in a porcelain v1 `entry` about an unstaged change of what may be a submodule, from the
/// repository's top folder. `root` is the collection's folder, which may lie below the top, so a
/// folder of that name in `root` or in any folder above it is enough here. [`none_moved`] is exact.
pub(super) fn changed<'e>(entry: &'e [u8], root: &Path) -> Option<&'e [u8]> {
    let path = entry.strip_prefix(b" M ")?;
    let rel = rel_path(path).ok()?;
    // Only the real path has the top folder above it when `root` is relative or a link.
    let root = fs::canonicalize(root).ok()?;
    let mut above = root.ancestors();
    above
        .any(|folder| real_folder(&folder.join(&rel)))
        .then_some(path)
}

/// Whether all `paths`, as [`changed`] found them, are submodules that the person didn't move.
/// Without any path git isn't asked.
pub(super) fn none_moved(
    paths: &[&[u8]],
    root: &Path,
    options: &GitOptions,
) -> Result<bool, GitError> {
    if paths.is_empty() {
        return Ok(true);
    }
    let top = top_folder(root, options)?;
    // A folder above the repository may have the name of an edited file.
    for path in paths {
        if !real_folder(&top.join(rel_path(path)?)) {
            return Ok(false);
        }
    }
    let submodules: Vec<Vec<u8>> = paths.iter().map(|path| path.to_vec()).collect();
    let look = look(&top, &submodules, options)?;
    // One deleted since the status is a change too.
    Ok(look.moved.is_empty() && look.gone.is_empty())
}

/// Whether `path` is a folder and no link to one.
fn real_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

/// What to tell about the submodules that a commit or stage looked at; `taken` says that the moved
/// ones are now committed or staged. `earlier` are more names for `behind`.
pub(super) fn notes(
    top: &Path,
    look: &Look,
    taken: bool,
    earlier: Vec<String>,
    options: &GitOptions,
) -> SubmoduleNotes {
    let mut behind = match taken {
        true => behind(top, &look.moved, options),
        false => Vec::new(),
    };
    behind.extend(earlier);
    let left_out: Vec<String> = look.left.iter().map(|path| nested::plain(path)).collect();
    let top = match left_out.is_empty() && behind.is_empty() {
        true => PathBuf::new(),
        false => top.to_owned(),
    };
    SubmoduleNotes {
        top,
        left_out,
        behind,
    }
}

/// Those of `moved` whose commit doesn't contain the one the index had, or can't be compared.
fn behind(top: &Path, moved: &[Moved], options: &GitOptions) -> Vec<String> {
    let mut behind = Vec::new();
    // One that the branch never had lacks no update of the team's.
    for one in moved.iter().filter(|one| !one.new) {
        // The commit stands by now, so a call that fails only names it.
        if !contains(top, &one.path, "HEAD", &one.index, options) {
            behind.push(String::from_utf8_lossy(&one.path).into_owned());
        }
    }
    behind
}

/// Whether the commit `newer` contains `older`, both as the submodule at `path` names them. False
/// too when git can't tell, as without one of them.
pub(super) fn contains(
    top: &Path,
    path: &[u8],
    newer: &str,
    older: &str,
    options: &GitOptions,
) -> bool {
    let Some(dir) = git_dir(path) else {
        return false;
    };
    let mut args = vec![dir];
    args.extend(["merge-base", "--is-ancestor", older, newer].map(OsString::from));
    run::git(&args, top, options).is_ok_and(|out| out.status.success())
}

/// Whether a submodule at any depth inside the one in the folder `at` has another commit, staged or
/// checked out, than the HEAD around it. Edits don't count, and neither does one that isn't checked
/// out. True too when git can't tell.
pub(super) fn commits_inside(at: PathBuf, options: &GitOptions) -> bool {
    let mut open = vec![at];
    while let Some(at) = open.pop() {
        let Ok(inside) = inside(&at, options) else {
            return true;
        };
        for (path, moved) in inside {
            let Ok(rel) = rel_path(&path) else {
                return true;
            };
            let folder = at.join(rel);
            if !real_folder(&folder) || matches!(folder.join(".git").try_exists(), Ok(false)) {
                continue;
            }
            if moved {
                return true;
            }
            open.push(folder);
        }
    }
    false
}

/// The submodules that HEAD or the index of the repository in the folder `at` has, and whether each
/// has another commit there or in its folder than in HEAD.
fn inside(at: &Path, options: &GitOptions) -> Result<BTreeMap<Vec<u8>, bool>, GitError> {
    // Without these git would take the repository around a folder whose own one is broken.
    let own = ["--git-dir=.git", "--work-tree=."];
    let listed = printed(&[&own[..], &["ls-files", "-s", "-z"]].concat(), at, options)?;
    let mut found = BTreeMap::new();
    for line in listed.split(|&b| b == 0).filter(|line| !line.is_empty()) {
        let (meta, path) = staged(line)?;
        if meta.starts_with(b"160000 ") {
            found.insert(path.to_vec(), false);
        }
    }
    let listed = printed(&[&own[..], &INSIDE].concat(), at, options)?;
    let mut rest = listed.as_slice();
    while !rest.is_empty() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let meta = field(&mut rest).ok_or_else(unknown)?;
        let path = field(&mut rest).ok_or_else(unknown)?;
        let mut modes = meta.split(|&b| b == b' ').take(2);
        if modes.any(|mode| mode.ends_with(b"160000")) {
            found.insert(path.to_vec(), true);
        }
    }
    Ok(found)
}

/// Compares the files of a repository with its HEAD, and only the commits of its submodules, whatever
/// the settings hide.
const INSIDE: [&str; 7] = [
    "diff-index",
    "--raw",
    "-z",
    "--no-renames",
    "--ignore-submodules=dirty",
    "HEAD",
    "--",
];

/// Lists the named submodules at another commit, deleted or replaced, whatever the settings hide.
/// Only the patch has the commit that a folder is at.
const DIFFER: [&str; 14] = [
    "--literal-pathspecs",
    "diff-files",
    "--raw",
    "-z",
    "-p",
    "--full-index",
    "--submodule=short",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-renames",
    "--no-abbrev",
    "--ignore-submodules=dirty",
    "--",
];

/// Gives what the named paths have in each tree, compared with the empty one.
const COMPARE: [&str; 10] = [
    "--literal-pathspecs",
    "diff-tree",
    "--stdin",
    "-r",
    "-z",
    "--raw",
    "--no-abbrev",
    "--no-renames",
    "--ignore-submodules=none",
    "--",
];

/// `args` followed by `names`.
fn with_names<'a>(
    args: &[&str],
    names: impl Iterator<Item = &'a [u8]>,
) -> Result<Vec<OsString>, GitError> {
    let args = args.iter().map(|arg| Ok(OsString::from(arg)));
    let names = names.map(|name| rel_path(name).map(PathBuf::into_os_string));
    args.chain(names).collect()
}

fn unknown() -> GitError {
    GitError::Malformed("git listed the submodules in an unknown way".to_owned())
}

/// Takes the bytes up to the next NUL off `rest`; `None` without a NUL.
fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let end = rest.iter().position(|&b| b == 0)?;
    let (field, after) = rest.split_at(end);
    *rest = &after[1..];
    Some(field)
}

/// Takes the output of `diff-files` apart: the submodules at another commit, and those that are gone
/// or that the index lists without a commit.
fn differing(out: &[u8]) -> Result<(Vec<Moved>, Vec<Vec<u8>>), GitError> {
    let (mut moved, mut gone, mut rest) = (Vec::new(), Vec::new(), out);
    while !rest.is_empty() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let meta = field(&mut rest).ok_or_else(unknown)?;
        // An empty field ends the list. The patch after it may hold any byte, so it stays whole.
        if meta.is_empty() {
            break;
        }
        let path = field(&mut rest).ok_or_else(unknown)?.to_vec();
        let parts: Vec<&[u8]> = meta.split(|&b| b == b' ').collect();
        let (mode, id, letter) = match parts.as_slice() {
            &[b":160000", mode, id, _, letter] => (mode, id, letter),
            // Listed by `git add -N`, without a commit. The person named it, so a commit takes it.
            [b":000000", _, _, _, b"A"] => {
                gone.push(path);
                continue;
            }
            _ => return Err(unknown()),
        };
        if (mode, letter) == (b"160000", b"M") {
            moved.push(Moved {
                path,
                index: String::from_utf8_lossy(id).into_owned(),
                here: String::new(),
                new: false,
            });
        } else {
            gone.push(path);
        }
    }
    // Lines of content start with a sign or a space, so only git's own lines look like this.
    let mut ids = rest.split(|&b| b == b'\n').filter_map(|line| {
        let ids = line.strip_prefix(b"index ")?.strip_suffix(b" 160000")?;
        std::str::from_utf8(ids).ok()?.split_once("..")
    });
    for one in &mut moved {
        match ids.next() {
            Some((index, here)) if index == one.index => one.here = here.to_owned(),
            _ => return Err(unknown()),
        }
    }
    match ids.next() {
        Some(_) => Err(unknown()),
        None => Ok((moved, gone)),
    }
}

/// The submodule's log; empty when its newest entry isn't at `one.here`.
fn own_log(top: &Path, one: &Moved, options: &GitOptions) -> Result<Vec<Entry>, GitError> {
    let Some(dir) = git_dir(&one.path) else {
        return Ok(Vec::new());
    };
    let own = log(Some(&dir), "%H", top, options)?;
    let current = own.first().is_some_and(|last| last.id == one.here);
    Ok(if current { own } else { Vec::new() })
}

/// HEAD's log with `id` (`%H` or `%T`) for each entry, newest first. Empty when git can't read it or
/// a line is not understood. `dir` is a `--git-dir=` option.
fn log(
    dir: Option<&OsString>,
    id: &str,
    top: &Path,
    options: &GitOptions,
) -> Result<Vec<Entry>, GitError> {
    let format = format!("--format={id} %gd");
    let ask = [
        "log",
        "-g",
        "--no-show-signature",
        "--date=unix",
        &format,
        "HEAD",
        "--",
    ];
    let args: Vec<OsString> = (dir.cloned().into_iter())
        .chain(ask.map(OsString::from))
        .collect();
    let out = run::git(&args, top, options)?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    let entry = |line: &str| {
        let (id, at) = line.split_once(" HEAD@{")?;
        let at = at.strip_suffix('}')?.parse().ok()?;
        let id = id.to_owned();
        Some(Entry { id, at })
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let entries: Option<Vec<Entry>> = text.lines().map(entry).collect();
    Ok(entries.unwrap_or_default())
}

/// The `--git-dir=<path>/.git` of a submodule. Without it git would take the repository around a
/// folder whose own one is broken.
fn git_dir(path: &[u8]) -> Option<OsString> {
    let mut option = OsString::from("--git-dir=");
    option.push(rel_path(path).ok()?);
    option.push("/.git");
    Some(option)
}

/// A submodule of HEAD where the index has something else.
struct Changed {
    path: Vec<u8>,
    /// The commit that HEAD has.
    id: String,
    /// The index has no submodule there, not even at another commit.
    gone: bool,
}

/// The branch's log as trees, and the submodules' commits by tree and path.
#[derive(Default)]
struct History {
    entries: Vec<Entry>,
    commits: HashMap<(String, Vec<u8>), String>,
}

impl History {
    /// The commits that the branch had for the submodule `path`, newest first.
    fn of(&self, path: &[u8]) -> Vec<(Option<&str>, u64)> {
        let had = |entry: &Entry| self.commits.get(&(entry.id.clone(), path.to_vec()));
        let entries = self.entries.iter();
        entries
            .map(|entry| (had(entry).map(String::as_str), entry.at))
            .collect()
    }

    /// Adds what each tree has at `paths`. Forgets everything when git can't read all of it.
    fn read(&mut self, paths: &[&[u8]], top: &Path, options: &GitOptions) -> Result<(), GitError> {
        let trees: BTreeSet<&str> = self.entries.iter().map(|entry| entry.id.as_str()).collect();
        if trees.is_empty() {
            return Ok(());
        }
        let mut input = String::new();
        for tree in trees {
            let empty = match tree.len() {
                64 => EMPTY_TREE_SHA256,
                _ => EMPTY_TREE,
            };
            input.push_str(&format!("{empty} {tree}\n"));
        }
        for part in paths.chunks(NAMES) {
            let args = with_names(&COMPARE, part.iter().copied())?;
            let out = run::git_input(&args, input.clone().into_bytes(), top, options)?;
            // Git passes over a tree that it lacks, as in a partial clone, and only complains.
            if !out.status.success() || !out.stderr.is_empty() {
                *self = History::default();
                return Ok(());
            }
            self.commits.extend(commits(&out.stdout)?);
        }
        Ok(())
    }
}

/// What the branch had for the `moved` submodules as far back as a move counts. Empty when git
/// can't read all of it.
fn history(
    top: &Path,
    moved: &[Moved],
    now: u64,
    options: &GitOptions,
) -> Result<History, GitError> {
    let mut entries = log(None, "%T", top, options)?;
    // One entry more tells what the branch had before the oldest move that counts.
    let young = |entry: &Entry| now.saturating_sub(entry.at) <= KEPT;
    let count = entries.iter().rposition(young).map_or(0, |last| last + 1);
    entries.truncate(count + 1);
    let mut history = History {
        entries,
        commits: HashMap::new(),
    };
    let paths: Vec<&[u8]> = moved.iter().map(|one| one.path.as_slice()).collect();
    history.read(&paths, top, options)?;
    Ok(history)
}

/// Whether only the person can have added a submodule that no entry has: HEAD, whose tree is `tree`,
/// is the newest entry and nothing is open that stages other people's work. Gives a branch without a
/// commit or a log its one empty entry, if the repository has no ref at all.
fn by_hand(
    top: &Path,
    tree: Option<&str>,
    history: &mut History,
    options: &GitOptions,
) -> Result<bool, GitError> {
    let paths = run::git_paths(top, options, &STATE).unwrap_or_default();
    // What can't be looked up may be there.
    let there = |path: &PathBuf| !matches!(path.try_exists(), Ok(false));
    let [open @ .., head_log] = paths.as_slice() else {
        return Ok(false);
    };
    if paths.len() != STATE.len() || open.iter().any(there) {
        return Ok(false);
    }
    if let Some(tree) = tree {
        return Ok(history.entries.first().is_some_and(|last| last.id == tree));
    }
    if there(head_log) {
        return Ok(false);
    }
    // With the logs switched off, a branch started without a commit beside others looks new too.
    let refs = run::git(&["for-each-ref", "--count=1"], top, options)?;
    if !(refs.status.success() && refs.stdout.is_empty() && refs.stderr.is_empty()) {
        return Ok(false);
    }
    let id = EMPTY_TREE.to_owned();
    history.entries = vec![Entry { id, at: 0 }];
    Ok(true)
}

/// Lists what the index has other than the tree named after it.
const STAGED: [&str; 7] = [
    "diff-index",
    "--cached",
    "--raw",
    "-z",
    "--no-abbrev",
    "--no-renames",
    "--ignore-submodules=none",
];

/// The submodules of HEAD's `tree` that aren't the same in the index. A rename stages the team's
/// commit under a name that the branch never had, and another submodule may take the old one.
fn changed_since(top: &Path, tree: &str, options: &GitOptions) -> Result<Vec<Changed>, GitError> {
    let args = [&STAGED[..], &[tree, "--"]].concat();
    let listed = printed(&args, top, options)?;
    let (mut changed, mut rest) = (Vec::new(), listed.as_slice());
    while !rest.is_empty() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let meta = field(&mut rest).ok_or_else(unknown)?;
        let path = field(&mut rest).ok_or_else(unknown)?.to_vec();
        let parts: Vec<&[u8]> = meta.split(|&b| b == b' ').collect();
        let &[old, new, id, _, _] = parts.as_slice() else {
            return Err(unknown());
        };
        if old == b":160000" {
            changed.push(Changed {
                path,
                id: String::from_utf8_lossy(id).into_owned(),
                gone: new != b"160000",
            });
        }
    }
    Ok(changed)
}

/// Takes the output of `diff-tree --stdin -z` apart.
fn commits(out: &[u8]) -> Result<HashMap<(String, Vec<u8>), String>, GitError> {
    let mut found = HashMap::new();
    let (mut tree, mut rest) = (None, out);
    loop {
        // A line `<empty> <tree>` for each tree, several in a row when some lack every path.
        while !rest.is_empty() && !rest.starts_with(b":") {
            let end = rest.iter().position(|&b| b == b'\n');
            let (pair, after) = rest.split_at(end.ok_or_else(unknown)?);
            let pair = std::str::from_utf8(pair).map_err(|_| unknown())?;
            tree = Some(pair.split_once(' ').ok_or_else(unknown)?.1);
            rest = &after[1..];
        }
        if rest.is_empty() {
            return Ok(found);
        }
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let meta = field(&mut rest).ok_or_else(unknown)?;
        let path = field(&mut rest).ok_or_else(unknown)?;
        let parts: Vec<&[u8]> = meta.split(|&b| b == b' ').collect();
        let (&[_, mode, _, id, _], Some(tree)) = (parts.as_slice(), tree) else {
            return Err(unknown());
        };
        if mode == b"160000" {
            let id = String::from_utf8_lossy(id).into_owned();
            found.insert((tree.to_owned(), path.to_vec()), id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testbed::Bed;
    use super::{Entry, KEPT, Moved, behind, chosen, commits, differing, look, team_tips};

    /// Ids and times, newest first.
    type Log<'a> = &'a [(&'a str, u64)];

    fn log(entries: &[(&str, u64)]) -> Vec<Entry> {
        let entry = |&(id, at): &(&str, u64)| Entry {
            id: id.to_owned(),
            at,
        };
        entries.iter().map(entry).collect()
    }

    /// Whether a folder with the log `own` was moved on purpose, where `branch` had these commits
    /// and has `I` now.
    fn told(own: &[(&str, u64)], branch: &[(&str, u64)], now: u64) -> bool {
        let branch: Vec<(Option<&str>, u64)> = branch
            .iter()
            .map(|&(id, at)| ((id != "-").then_some(id), at))
            .collect();
        chosen(&log(own), &branch, "I", false, now)
    }

    #[test]
    fn only_a_clear_move_is_the_persons() {
        let own = [("C", 50), ("J", 10)];
        let now = 100;
        assert!(told(&own, &[("I", 40), ("J", 5)], now));
        // Entries that don't move the folder don't count.
        assert!(told(
            &[("C", 90), ("C", 50), ("J", 10)],
            &[("J", 80), ("I", 40)],
            now
        ));
        let unclear: [(&str, Log, Log, u64); 11] = [
            ("the branch had another", &own, &[("I", 60), ("J", 5)], now),
            ("the branch had none", &own, &[("I", 60), ("-", 5)], now),
            (
                "the branch had C since",
                &own,
                &[("I", 80), ("C", 70), ("I", 40)],
                now,
            ),
            (
                "C in the same second",
                &own,
                &[("I", 50), ("C", 50), ("I", 40)],
                now,
            ),
            (
                "a pull in the same second",
                &own,
                &[("I", 50), ("J", 40)],
                now,
            ),
            ("the branch's log is too short", &own, &[("I", 50)], now),
            ("no branch log", &own, &[], now),
            ("no change in the log", &[("C", 50)], &[("I", 40)], now),
            ("the future", &own, &[("I", 40)], 49),
            (
                "its times run backwards",
                &[("C", 50), ("J", 60)],
                &[("I", 40)],
                now,
            ),
            (
                "the branch's run backwards",
                &own,
                &[("I", 40), ("J", 45)],
                now,
            ),
        ];
        for (why, own, branch, now) in unclear {
            assert!(!told(own, branch, now), "{why}");
        }
    }

    /// Only the person can have put it there, when nothing is open that could have.
    #[test]
    fn a_submodule_the_branch_never_had_is_the_persons() {
        let own = log(&[("C", 50), ("J", 10)]);
        let never = [(None, 80), (None, 40)];
        assert!(chosen(&own, &never, "I", true, 100));
        assert!(!chosen(&own, &never, "I", false, 100), "a merge is open");
        assert!(
            !chosen(&own, &never[..1], "I", true, 100),
            "the log is too short"
        );
        assert!(!chosen(&own, &[], "I", true, 100), "no log");
        assert!(!chosen(&own, &never, "I", true, 51 + KEPT), "too old");
        let once = [(None, 80), (None, 40), (Some("I"), 30)];
        assert!(
            !chosen(&own, &once, "I", true, 100),
            "it had one and lost it"
        );
        // A branch without a commit counts as one entry from the start of time.
        assert!(chosen(&own, &[(None, 0)], "I", true, 100));
    }

    #[test]
    fn a_move_counts_for_as_long_as_git_keeps_every_entry() {
        let (own, branch) = ([("C", 50), ("J", 10)], [("I", 40)]);
        assert!(told(&own, &branch, 50 + KEPT));
        assert!(!told(&own, &branch, 51 + KEPT));
    }

    const I: &str = "1111111111111111111111111111111111111111";
    const C: &str = "2222222222222222222222222222222222222222";

    /// The patch of a file that took a submodule's place may hold any text.
    #[test]
    fn the_list_and_its_patch_give_each_folders_commit() {
        let none = "0".repeat(40);
        let raw = format!(
            ":160000 160000 {I} {none} M\0a [b]\0:160000 000000 {I} {none} D\0gone\0\
             :160000 100644 {I} {none} T\0file\0:160000 160000 {C} {none} M\0z\0\0\
             diff --git a/a [b] b/a [b]\nindex {I}..{C} 160000\n--- a/a [b]\t\n+++ b/a [b]\t\n\
             @@ -1 +1 @@\n-Subproject commit {I}\n+Subproject commit {C}\n\
             diff --git a/file b/file\nnew file mode 100644\nindex {none}..{C}\n--- /dev/null\n\
             +++ b/file\n@@ -0,0 +1 @@\n+index {I}..{I} 160000\n\
             diff --git a/z b/z\nindex {C}..{I} 160000\n"
        );
        let (moved, gone) = differing(raw.as_bytes()).unwrap();
        let moved: Vec<_> = moved
            .iter()
            .map(|one| (one.path.as_slice(), one.index.as_str(), one.here.as_str()))
            .collect();
        assert_eq!(moved, [(&b"a [b]"[..], I, C), (&b"z"[..], C, I)]);
        assert_eq!(gone, [b"gone".to_vec(), b"file".to_vec()]);
        let (moved, gone) = differing(b"").unwrap();
        assert!(moved.is_empty() && gone.is_empty());
        let short = format!(":160000 160000 {I} {none} M\0a\0\0");
        assert!(differing(short.as_bytes()).is_err(), "no commit for it");
        // `git add -N` leaves an entry without a commit, and only this letter goes with it.
        let (moved, gone) =
            differing(format!(":000000 160000 {none} {none} A\0own\0\0").as_bytes()).unwrap();
        assert!(moved.is_empty() && gone == [b"own".to_vec()]);
        for odd in [
            ":000000 160000 {none} {none} M",
            ":100644 160000 {none} {none} T",
        ] {
            let odd = odd.replace("{none}", &none);
            assert!(differing(format!("{odd}\0own\0\0").as_bytes()).is_err());
        }
    }

    #[test]
    fn each_trees_commits_are_told_apart() {
        let none = "0".repeat(40);
        let raw = format!(
            "e t1\n:000000 160000 {none} {I} A\0a\0:000000 160000 {none} {C} A\0b\0\
             e t2\ne t3\n:000000 160000 {none} {C} A\0a\0:000000 100644 {none} {I} A\0b\0"
        );
        let found = commits(raw.as_bytes()).unwrap();
        let at = |tree: &str, path: &[u8]| found.get(&(tree.to_owned(), path.to_vec())).cloned();
        assert_eq!(
            (at("t1", b"a"), at("t1", b"b")),
            (Some(I.into()), Some(C.into()))
        );
        assert_eq!((at("t2", b"a"), at("t3", b"a")), (None, Some(C.into())));
        assert_eq!(at("t3", b"b"), None, "a file");
    }

    /// The commit stands by then, so an answer that can't be had is no error.
    #[test]
    fn what_cannot_be_compared_is_named_unless_it_is_new() {
        let bed = Bed::new();
        let nowhere = bed.opts.clone().env("PATH", bed.dir().join("none"));
        let moved = [("old", false), ("added", true)].map(|(path, new)| Moved {
            path: path.into(),
            index: I.into(),
            here: C.into(),
            new,
        });
        assert_eq!(behind(&bed.root, &moved, &nowhere), ["old"]);
    }

    /// With the logs switched off, a branch without a commit looks the same whether the repository
    /// is new or the submodule came from another branch.
    #[test]
    fn without_a_log_only_a_new_repository_never_had_a_submodule() {
        for new in [true, false] {
            let mut bed = Bed::new();
            let now = team_tips::now();
            let mut git = |ago: u64, args: &[&str]| {
                let date = format!("{} +0000", now - ago);
                bed.opts = bed.opts.clone().env("GIT_COMMITTER_DATE", date);
                bed.git(args)
            };
            git(9000, &["config", "core.logAllRefUpdates", "false"]);
            git(9000, &["init", "-q", "sub"]);
            git(9000, &["-C", "sub", "config", "user.name", "Test"]);
            git(
                9000,
                &["-C", "sub", "config", "user.email", "t@example.com"],
            );
            for ago in [9000, 8000] {
                let commit = ["-C", "sub", "commit", "-q", "--allow-empty", "-m", "x"];
                git(ago, &commit);
            }
            let team = git(8000, &["-C", "sub", "rev-parse", "HEAD"]);
            let entry = format!("160000,{},sub", team.trim());
            git(7000, &["update-index", "--add", "--cacheinfo", &entry]);
            if !new {
                git(7000, &["commit", "-q", "-m", "the team's"]);
            }
            git(5000, &["-C", "sub", "checkout", "-q", "HEAD^"]);
            if !new {
                git(4000, &["checkout", "-q", "--orphan", "other"]);
            }
            assert!(!bed.root.join(".git/logs/HEAD").exists());
            let look = look(&bed.root, &[b"sub".to_vec()], &bed.opts).unwrap();
            let moved: Vec<_> = look.moved.iter().map(|one| one.path.as_slice()).collect();
            match new {
                true => assert_eq!((moved, look.left.len()), (vec![&b"sub"[..]], 0)),
                false => assert_eq!((moved, look.left), (vec![], vec![b"sub".to_vec()])),
            }
        }
    }
}
