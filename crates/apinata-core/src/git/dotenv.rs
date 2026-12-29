//! Keeping a collection's `.env`, which holds secret values, out of git.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::run::Place;
use super::settle::{self, rel_path, sync_folder};
use super::{
    GitError, GitOptions, check_root, is_not_a_repo, run, settle_move, show_prefix, twins,
};
use crate::collection::{add_last_rule, append_dotenv_rule, refuse_special_file};

/// Where a collection's `.env` stands with git, as [`ignore_dotenv`] found or left it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DotenvGit {
    /// Git is missing or the collection is outside a repository; nothing was written.
    Outside,
    /// A rule git reads already ignores `.env`.
    Ignored,
    /// No rule ignored `.env`, so a `.env` line was appended to the collection's `.gitignore`.
    Added,
    /// Git tracks `.env`, which no ignore rule can change; nothing was written.
    Tracked,
}

/// Make git ignore `<root>/.env`, judged as `git check-ignore` judges it, so a rule anywhere
/// git reads counts and one undone by a later `!` rule does not. A missing rule is appended to
/// `<root>/.gitignore`, once a team pull that was cut off is undone. A pipe, socket or device at
/// that `.gitignore` is `Io` of kind `InvalidInput` before git runs; other git failures are errors.
pub fn ignore_dotenv(root: &Path, options: &GitOptions) -> Result<DotenvGit, GitError> {
    check_root(root)?;
    let gitignore = root.join(".gitignore");
    // Git would wait forever reading rules from a pipe.
    refuse_special_file(&gitignore)?;
    match show_prefix(root, options) {
        Ok(_) => {}
        Err(e) if is_not_a_repo(&e) => return Ok(DotenvGit::Outside),
        Err(GitError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(DotenvGit::Outside);
        }
        Err(e) => return Err(e),
    }
    if let Some(found) = standing(root, options)? {
        return Ok(found);
    }
    // A pull cut off inside `.gitignore` leaves part of it, and a line added there would make
    // that part look like the user's own. Undoing the pull can also bring a rule back.
    settle_move(root, options)?;
    if let Some(found) = standing(root, options)? {
        return Ok(found);
    }
    append_dotenv_rule(&gitignore)?;
    Ok(DotenvGit::Added)
}

/// `Tracked` or `Ignored` as git judges `.env` now, `None` when it needs a rule.
fn standing(root: &Path, options: &GitOptions) -> Result<Option<DotenvGit>, GitError> {
    let args = ["ls-files", "-z", "--cached", "--", ".env"];
    let out = run::git(&args, root, options)?;
    if !out.status.success() {
        return Err(out.failed(&args));
    }
    if !out.stdout.is_empty() {
        return Ok(Some(DotenvGit::Tracked));
    }
    // Exit 0 is ignored and 1 is not; anything else is git failing.
    let args = ["check-ignore", "-q", "--", ".env"];
    let out = run::git(&args, root, options)?;
    match out.status.code() {
        Some(0) => Ok(Some(DotenvGit::Ignored)),
        Some(1) => Ok(None),
        _ => Err(out.failed(&args)),
    }
}

/// Write the `.env` rule into the ignore file that belongs to this repository alone, whether or
/// not a `.env` is there. No commit and no pull changes that file.
pub(super) fn exclude_dotenv(root: &Path, options: &GitOptions) -> Result<(), GitError> {
    check_root(root)?;
    exclude(root, ".env", options).map_err(GitError::Io)
}

/// A `.env` that an automatic commit would take in: what is wrong, and what the user can do. Both
/// are parts of a sentence, since an undo and a commit each put their own words around them.
pub(super) struct Exposed {
    pub(super) what: String,
    pub(super) advice: &'static str,
    /// The file it is about, when git found one. An undo judges every `.gitignore` anew, so there
    /// only moving that file away is sure to help.
    pub(super) file: Option<String>,
}

/// Have git ignore every untracked `.env` in the repository at `top`. A missing rule goes into the
/// repository's own `info/exclude`, which no commit and no pull changes; without a `.env` that
/// needs one nothing is written.
pub(super) fn hide_dotenv(top: &Path, options: &GitOptions) -> Result<(), Exposed> {
    let mut open = open_dotenv(top, options).map_err(unknown)?;
    // The second round is for names in capitals, which `.env` misses when git minds case.
    for own_names in [false, true] {
        let Some(file) = open.first() else {
            return Ok(());
        };
        let rules = match own_names {
            false => BTreeSet::from([&b".env"[..]]),
            true => open.iter().map(|path| last_name(path)).collect(),
        };
        for rule in rules {
            exclude(top, &shown(rule), options).map_err(|why| Exposed {
                what: format!(
                    "{} may hold secrets, git does not ignore it, and the rule for that could \
                     not be written: {why}",
                    shown(file)
                ),
                advice: "Add a line with .env to a .gitignore",
                file: Some(shown(file)),
            })?;
        }
        // Asked anew, not taken for granted: this is exactly what `add -A` would take in.
        open = open_dotenv(top, options).map_err(unknown)?;
    }
    match open.first() {
        None => Ok(()),
        Some(file) => Err(Exposed {
            what: format!(
                "git would still take in {}, which may hold secrets, because a rule that starts \
                 with ! brings it back",
                shown(file)
            ),
            advice: "Remove that rule from the .gitignore, or commit the file by hand",
            file: Some(shown(file)),
        }),
    }
}

/// Take every `.env` that HEAD does not have out of the index again; the files stay. One saved
/// after [`hide_dotenv`] looked can still have got in. One that an open merge, cherry-pick or
/// revert has with the same content is in the history already and stays staged; one with other
/// content is an error that leaves the index alone, since either side may be the one to lose.
pub(super) fn unstage_dotenv(top: &Path, options: &GitOptions) -> Result<(), Exposed> {
    let mut staged = new_dotenv(top, options).map_err(unknown)?;
    let Some(first) = staged.first() else {
        return Ok(());
    };
    // Without an answer it is neither committed nor unstaged: the next commit would then delete
    // the team's file for everybody.
    let unclear = |why: GitError| Exposed {
        what: format!(
            "{}, which may hold secrets, is new here, and it is unclear whether your team shares \
             it: {why}",
            shown(first)
        ),
        advice: "Fix this",
        file: Some(shown(first)),
    };
    let mut theirs = Vec::new();
    for operation in OPERATIONS {
        let blobs = operation.dotenv(top, options).map_err(unclear)?;
        theirs.push((operation, blobs));
    }
    if theirs.iter().any(|(_, blobs)| !blobs.is_empty()) {
        let args = ["ls-files", "--stage", "-z"];
        let mine = dotenv_blobs(&args, top, options).map_err(unclear)?;
        let shared = |path: &Vec<u8>| {
            let mut same = mine.iter().filter(|blob| blob.path == *path);
            same.any(|blob| theirs.iter().any(|(_, blobs)| blobs.contains(blob)))
        };
        staged.retain(|path| !shared(path));
        for (operation, blobs) in &theirs {
            if let Some(blob) = blobs.iter().find(|blob| staged.contains(&blob.path)) {
                return Err(Exposed {
                    what: format!(
                        "{}, which may hold secrets, differs from the one that the open {} has",
                        shown(&blob.path),
                        operation.name
                    ),
                    advice: operation.advice,
                    file: Some(shown(&blob.path)),
                });
            }
        }
    }
    let Some(file) = staged.first() else {
        return Ok(());
    };
    unstage(top, &staged, options).map_err(|why| Exposed {
        what: format!(
            "{}, which may hold secrets, is new in git's index and could not be taken out: {why}",
            shown(file)
        ),
        advice: "Fix this",
        file: Some(shown(file)),
    })?;
    Err(Exposed {
        what: format!(
            "{}, which may hold secrets, was about to be committed for the first time, so it was \
             unstaged; the file itself is still there",
            shown(file)
        ),
        advice: "If your team should have it, commit it by hand with git add -f",
        file: Some(shown(file)),
    })
}

/// Every `.env` in the index that HEAD does not have.
fn new_dotenv(top: &Path, options: &GitOptions) -> Result<Vec<Vec<u8>>, GitError> {
    let args = [
        "diff",
        "--cached",
        "--name-only",
        "--no-renames",
        "--diff-filter=A",
        "-z",
    ];
    dotenv_among(&args, top, options)
}

/// Take the `.env` files `paths` out of the index and look whether they are gone.
fn unstage(top: &Path, paths: &[Vec<u8>], options: &GitOptions) -> Result<(), GitError> {
    take_out(top, paths, options)?;
    let left = new_dotenv(top, options)?;
    match left.iter().any(|path| paths.contains(path)) {
        true => Err(GitError::Malformed("git left it there".to_owned())),
        false => Ok(()),
    }
}

/// Take `paths` out of the index; git says nothing about one it did not find.
pub(super) fn take_out(
    top: &Path,
    paths: &[Vec<u8>],
    options: &GitOptions,
) -> Result<(), GitError> {
    let args = ["update-index", "--force-remove", "-z", "--stdin"];
    let mut input = paths.join(&0);
    input.push(0);
    let out = run::git_input(&args, input, top, options)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(out.failed(&args)),
    }
}

/// The path of every file in HEAD, submodules left out, as git's own bytes.
fn head_files(top: &Path, options: &GitOptions) -> Result<Vec<Vec<u8>>, GitError> {
    let listed = printed(
        &["ls-tree", "-r", "-z", "--full-tree", "HEAD"],
        top,
        options,
    )?;
    let mut found = Vec::new();
    for entry in listed.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        let Some(path) = entry.splitn(2, |&b| b == b'\t').nth(1) else {
            let why = "git listed its files in an unknown way";
            return Err(GitError::Malformed(why.to_owned()));
        };
        if !entry.starts_with(b"160000 ") {
            found.push(path.to_vec());
        }
    }
    Ok(found)
}

/// Make the index forget every `.env` that HEAD does not have, so that a hard reset leaves the
/// files alone. Unlike an automatic commit this also covers one in an open conflict.
pub(super) fn release_dotenv(top: &Path, options: &GitOptions) -> Result<(), GitError> {
    let indexed = || dotenv_among(&["ls-files", "--cached", "-z"], top, options);
    let mut mine = indexed()?;
    if mine.is_empty() {
        return Ok(());
    }
    let head = head_files(top, options)?;
    mine.retain(|path| !head.contains(path));
    // Git lists a path in a conflict once for each side.
    mine.dedup();
    if mine.is_empty() {
        return Ok(());
    }
    take_out(top, &mine, options)?;
    match indexed()?.iter().find(|path| mine.contains(path)) {
        None => Ok(()),
        Some(file) => {
            let why = format!("git left {} in its index", shown(file));
            Err(GitError::Malformed(why))
        }
    }
}

/// The first folder that holds a `.env` where HEAD has a file, and that `.env`: a hard reset
/// deletes such a folder whole, ignored files and repositories in it included.
pub(super) fn folder_in_the_way(
    top: &Path,
    options: &GitOptions,
) -> Result<Option<(String, String)>, GitError> {
    let replaced = replaced_folders(top, options)?;
    let mut held = (replaced.iter()).filter_map(|r| Some((&r.folder, r.dotenv.first()?)));
    Ok(held
        .next()
        .map(|(folder, file)| (settle::shown(folder), settle::shown(file))))
}

/// A real folder on disk where HEAD has a file, relative to the repository.
struct Replaced {
    folder: PathBuf,
    /// Every file and folder named `.env` below it.
    dotenv: Vec<PathBuf>,
    /// Every link by that name, which holds nothing itself.
    links: Vec<PathBuf>,
}

/// The disk is asked: git lists nothing of a repository in such a folder, and the disk knows
/// whether it ignores case.
fn replaced_folders(top: &Path, options: &GitOptions) -> Result<Vec<Replaced>, GitError> {
    let mut found = Vec::new();
    for path in head_files(top, options)? {
        // A name that is refused can't be on this disk.
        let Ok(folder) = rel_path(&path) else {
            continue;
        };
        match top.join(&folder).symlink_metadata() {
            Ok(meta) if meta.is_dir() => found.push(replaced(top, folder)?),
            Ok(_) => {}
            Err(e) if twins::not_there(&e) || e.kind() == io::ErrorKind::InvalidFilename => {}
            Err(e) => return Err(unreadable(&folder, &e)),
        }
    }
    Ok(found)
}

fn replaced(top: &Path, folder: PathBuf) -> Result<Replaced, GitError> {
    let (mut dotenv, mut links) = (Vec::new(), Vec::new());
    let mut open = vec![folder.clone()];
    while let Some(folder) = open.pop() {
        let failed = |e: io::Error| unreadable(&folder, &e);
        for entry in fs::read_dir(top.join(&folder)).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let kind = entry.file_type().map_err(failed)?;
            let path = folder.join(entry.file_name());
            if entry.file_name().eq_ignore_ascii_case(".env") {
                match kind.is_symlink() {
                    true => links.push(path),
                    false => dotenv.push(path),
                }
            } else if kind.is_dir() {
                open.push(path);
            }
        }
    }
    dotenv.sort();
    Ok(Replaced {
        folder,
        dotenv,
        links,
    })
}

fn unreadable(path: &Path, e: &io::Error) -> GitError {
    GitError::Malformed(format!("{} cannot be read: {e}", settle::shown(path)))
}

/// A `.env` that is a link.
pub(super) struct Linked {
    pub(super) link: String,
    /// Where the link ends, relative to the repository.
    pub(super) target: PathBuf,
}

/// Every `.env` that is a link, with its end when that exists inside the repository.
pub(super) fn linked_dotenv(top: &Path, options: &GitOptions) -> Result<Vec<Linked>, GitError> {
    let args = ["ls-files", "--cached", "--others", "-z"];
    let listed = dotenv_among(&args, top, options)?;
    let mut paths: BTreeSet<PathBuf> = listed.iter().filter_map(|p| rel_path(p).ok()).collect();
    for replaced in replaced_folders(top, options)? {
        paths.extend(replaced.links);
    }
    paths.retain(|path| top.join(path).is_symlink());
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let real_top = fs::canonicalize(top)?;
    let mut found = Vec::new();
    for path in paths {
        let link = settle::shown(&path);
        match fs::canonicalize(top.join(&path)) {
            Ok(end) => {
                if let Ok(target) = end.strip_prefix(&real_top)
                    && !target.as_os_str().is_empty()
                {
                    let target = target.to_path_buf();
                    found.push(Linked { link, target });
                }
            }
            Err(e) if leads_nowhere(&e) => {}
            Err(e) => {
                let why = format!("{link} is a link that can't be followed: {e}");
                return Err(GitError::Malformed(why));
            }
        }
    }
    Ok(found)
}

/// The first of `links` whose end a reset or a clean would delete now. A file that HEAD holds at an
/// end only goes back to the team's version, so it never counts.
pub(super) fn first_to_go<'a>(
    top: &Path,
    links: &'a [Linked],
    options: &GitOptions,
) -> Result<Option<&'a Linked>, GitError> {
    if links.is_empty() {
        return Ok(None);
    }
    let folds = twins::folds(top, options)?;
    let spelled = |path: &Path| match folds {
        true => PathBuf::from(path.to_string_lossy().to_lowercase()),
        false => path.to_path_buf(),
    };
    // A name that is refused can't be on this disk.
    let on_disk = |path: &Vec<u8>| rel_path(path).ok().map(|path| spelled(&path));
    let ends: Vec<PathBuf> = links.iter().map(|link| spelled(&link.target)).collect();
    let head = head_files(top, options)?;
    let mine = |args: &[&str]| -> Result<Vec<Vec<u8>>, GitError> {
        let mut found = twins::listed_names(args, top, options)?;
        found.retain(|path| {
            let at_an_end = |path: PathBuf| ends.iter().any(|end| path.starts_with(end));
            on_disk(path).is_some_and(at_an_end) && !head.contains(path)
        });
        Ok(found)
    };

    // The reset deletes what only the index has, but `release_dotenv` keeps a `.env`.
    let mut gone = mine(&["ls-files", "--cached", "-z"])?;
    gone.retain(|path| !last_name(path).eq_ignore_ascii_case(b".env"));
    // The clean deletes what no rule hides. The rules are HEAD's again after the reset, so one that
    // only an edit holds doesn't count. A new ignore file is still there and can take a rule back.
    // Another repository's folder ends in `/`, and the clean leaves it alone.
    gone.extend(mine(&["ls-files", "--others", "--exclude-standard", "-z"])?);
    let others = mine(&["ls-files", "--others", "-z"])?;
    gone.extend(shown_by_head(top, others, &head, options)?);
    gone.retain(|path| !path.ends_with(b"/"));
    let gone: Vec<PathBuf> = gone.iter().filter_map(on_disk).collect();
    let replaced = replaced_folders(top, options)?;
    let replaced: Vec<PathBuf> = replaced.iter().map(|r| spelled(&r.folder)).collect();
    let head: Vec<PathBuf> = head.iter().filter_map(on_disk).collect();

    let goes = |(link, end): &(&Linked, &PathBuf)| {
        gone.iter().any(|path| path.starts_with(end))
            // The reset puts a file where a folder is, or a folder where the file is.
            || (replaced.iter()).any(|path| path.starts_with(end) || end.starts_with(path))
            || (top.join(&link.target).is_file()
                && head.iter().any(|path| path != *end && path.starts_with(end)))
    };
    let found = links.iter().zip(&ends).find(goes);
    Ok(found.map(|(link, _)| link))
}

/// Those of `paths` that the ignore files in HEAD don't hide, whatever is on disk. Git reads such
/// files from a work tree only, so it gets one that holds nothing else.
fn shown_by_head(
    top: &Path,
    mut paths: Vec<Vec<u8>>,
    head: &[Vec<u8>],
    options: &GitOptions,
) -> Result<Vec<Vec<u8>>, GitError> {
    if paths.is_empty() {
        return Ok(paths);
    }
    let dir = tempfile::tempdir()?;
    let (index, files) = (dir.path().join("index"), dir.path().join("files"));
    fs::create_dir(&files)?;
    let place = Place {
        index: Some(&index),
        work_tree: Some(&files),
    };
    // With `./` in front no name reads as one of git's `:` patterns.
    let named = |path: &[u8]| [b"./", path, b"\0"].concat();
    let git = |args: &[&str], input| run::git_at(args, &place, Some(input), top, options);
    let rules = head.iter().filter(|path| last_name(path) == b".gitignore");
    let rules: Vec<u8> = rules.flat_map(|path| named(path)).collect();
    let read = ["-c", "submodule.recurse=false", "read-tree", "HEAD"];
    let write = ["checkout-index", "-q", "-f", "-z", "--stdin"];
    for (args, input) in [(&read[..], Vec::new()), (&write[..], rules)] {
        let out = git(args, input)?;
        if !out.status.success() {
            return Err(out.failed(args));
        }
    }
    let args = ["check-ignore", "--no-index", "-z", "--stdin"];
    let out = git(&args, paths.iter().flat_map(|path| named(path)).collect())?;
    // Exit 1 says that no name is ignored.
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(out.failed(&args));
    }
    let hidden: HashSet<&[u8]> = out.stdout.split_inclusive(|&b| b == 0).collect();
    paths.retain(|path| !hidden.contains(&named(path)[..]));
    Ok(paths)
}

/// Something unfinished that takes files from commits which HEAD does not have.
struct Operation {
    name: &'static str,
    /// The file in the git dir that names the commits.
    head: &'static str,
    /// Whether the files come from the parents of those commits: a revert brings back what was
    /// there before.
    parents: bool,
    advice: &'static str,
}

const OPERATIONS: [Operation; 3] = [
    Operation {
        name: "merge",
        head: "MERGE_HEAD",
        parents: false,
        advice: "Check what is staged and finish the merge by hand",
    },
    Operation {
        name: "cherry-pick",
        head: "CHERRY_PICK_HEAD",
        parents: false,
        advice: "Check what is staged and finish the cherry-pick by hand",
    },
    Operation {
        name: "revert",
        head: "REVERT_HEAD",
        parents: true,
        advice: "Check what is staged and finish the revert by hand",
    },
];

/// A path with the id of its content.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Blob {
    path: Vec<u8>,
    id: Vec<u8>,
}

impl Operation {
    /// Every `.env` in the commits this operation takes files from; none when it is not open.
    fn dotenv(&self, top: &Path, options: &GitOptions) -> Result<BTreeSet<Blob>, GitError> {
        let named = run::git_paths(top, options, &[self.head]);
        let Some([head]) = named.as_deref() else {
            let why = "git did not name its folder";
            return Err(GitError::Malformed(why.to_owned()));
        };
        let mut commits = commits_in(head)?;
        if self.parents {
            let mut before = Vec::new();
            for id in commits {
                let parents = printed(&["rev-parse", &format!("{id}^@")], top, options)?;
                let parents = String::from_utf8_lossy(&parents);
                before.extend(parents.lines().map(str::to_owned));
            }
            commits = before;
        }
        let mut found = BTreeSet::new();
        for id in &commits {
            let args = ["ls-tree", "-r", "-z", "--full-tree", id];
            found.extend(dotenv_blobs(&args, top, options)?);
        }
        Ok(found)
    }
}

/// The entries named `.env` that `ls-tree` or `ls-files --stage` lists: some fields with the id
/// among them, a tab, then the path.
fn dotenv_blobs(
    args: &[&str],
    top: &Path,
    options: &GitOptions,
) -> Result<BTreeSet<Blob>, GitError> {
    let listed = printed(args, top, options)?;
    let mut found = BTreeSet::new();
    for entry in listed.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        let mut halves = entry.splitn(2, |&b| b == b'\t');
        let (Some(fields), Some(path)) = (halves.next(), halves.next()) else {
            let why = "git listed its files in an unknown way";
            return Err(GitError::Malformed(why.to_owned()));
        };
        if !last_name(path).eq_ignore_ascii_case(b".env") {
            continue;
        }
        let id = fields.split(|&b| b == b' ').find(|field| is_id(field));
        let Some(id) = id else {
            let why = "git listed a file without its id";
            return Err(GitError::Malformed(why.to_owned()));
        };
        found.insert(Blob {
            path: path.to_vec(),
            id: id.to_vec(),
        });
    }
    Ok(found)
}

fn is_id(text: &[u8]) -> bool {
    matches!(text.len(), 40 | 64) && text.iter().all(u8::is_ascii_hexdigit)
}

/// The commits that git's state file at `path` names, one a line; none without the file.
fn commits_in(path: &Path) -> Result<Vec<String>, GitError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            let why = format!("{} cannot be read: {e}", path.display());
            return Err(GitError::Malformed(why));
        }
    };
    match !text.is_empty() && text.lines().all(|line| is_id(line.as_bytes())) {
        true => Ok(text.lines().map(str::to_owned).collect()),
        false => {
            let why = format!("{} names no commit", path.display());
            Err(GitError::Malformed(why))
        }
    }
}

fn unknown(why: GitError) -> Exposed {
    Exposed {
        what: format!("git could not tell whether it ignores every .env: {why}"),
        advice: "Fix this",
        file: None,
    }
}

/// Every `.env` below `top` that git neither tracks nor ignores. Git does not look into another
/// repository's folder, and no setting of `status` hides a file here.
fn open_dotenv(top: &Path, options: &GitOptions) -> Result<Vec<Vec<u8>>, GitError> {
    let args = ["ls-files", "--others", "--exclude-standard", "-z"];
    dotenv_among(&args, top, options)
}

/// The paths named `.env` that the git call `args` lists, in any case where the disk ignores it.
/// They stay git's own bytes, since a folder above may have a name that is no UTF-8.
fn dotenv_among(args: &[&str], top: &Path, options: &GitOptions) -> Result<Vec<Vec<u8>>, GitError> {
    let listed = printed(args, top, options)?;
    let mut found: Vec<Vec<u8>> = listed
        .split(|&b| b == 0)
        .filter(|path| last_name(path).eq_ignore_ascii_case(b".env"))
        .map(<[u8]>::to_vec)
        .collect();
    if found.iter().any(|path| last_name(path) != b".env") {
        let folds = twins::folds(top, options)?;
        found.retain(|path| folds || last_name(path) == b".env");
    }
    Ok(found)
}

/// What the git call `args` prints; an error when it fails.
pub(super) fn printed(
    args: &[&str],
    top: &Path,
    options: &GitOptions,
) -> Result<Vec<u8>, GitError> {
    let out = run::git(args, top, options)?;
    match out.status.success() {
        true => Ok(out.stdout),
        false => Err(out.failed(args)),
    }
}

fn last_name(path: &[u8]) -> &[u8] {
    path.rsplit(|&b| b == b'/').next().unwrap_or(path)
}

fn shown(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

/// Give `rule` the last word in the ignore file that belongs to the repository alone. Anything but
/// a plain file in a plain folder there is an error, see [`not_plain`], and stays as it is.
fn exclude(top: &Path, rule: &str, options: &GitOptions) -> io::Result<()> {
    let named = run::git_paths(top, options, &["info/exclude"]);
    let Some([path]) = named.as_deref() else {
        return Err(io::Error::other("git did not name its info/exclude"));
    };
    let folder = path.parent().unwrap_or(top);
    match folder.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(meta) => return Err(not_plain(folder, &meta, "folder")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(folder).map_err(|e| not_updated(folder, &e))?;
        }
        Err(e) => return Err(not_updated(folder, &e)),
    }
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(meta) => return Err(not_plain(path, &meta, "file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(not_updated(path, &e)),
    }
    add_last_rule(path, rule).map_err(|e| not_updated(path, &e))?;
    // An undo drops its ref right after this, so the rule has to outlive a power cut.
    if cfg!(unix) {
        for folder in [Some(folder), folder.parent()].into_iter().flatten() {
            sync_folder(folder).map_err(|e| not_updated(folder, &e))?;
        }
    }
    Ok(())
}

/// What stands at `path` is no plain file or folder. The kind tells the ways out apart:
/// `InvalidInput` is a link, `NotFound` a link that leads nowhere, and `Other` anything else.
fn not_plain(path: &Path, meta: &fs::Metadata, wanted: &str) -> io::Error {
    let kind = match path.metadata() {
        _ if !meta.is_symlink() => io::ErrorKind::Other,
        Err(e) if leads_nowhere(&e) => io::ErrorKind::NotFound,
        _ => io::ErrorKind::InvalidInput,
    };
    io::Error::new(kind, format!("{} is a link or no {wanted}", path.display()))
}

/// A system error names no file. Its kind goes, since [`not_plain`] gives kinds a meaning.
fn not_updated(path: &Path, e: &io::Error) -> io::Error {
    io::Error::other(format!("{} could not be updated: {e}", path.display()))
}

/// Whether following a link failed because nothing is at its end or it leads back to itself.
fn leads_nowhere(e: &io::Error) -> bool {
    #[cfg(unix)]
    const LOOP: i32 = libc::ELOOP;
    #[cfg(not(unix))]
    const LOOP: i32 = 1921;
    twins::not_there(e) || e.raw_os_error() == Some(LOOP)
}

#[cfg(test)]
mod tests {
    use super::super::testbed::Bed;
    use super::super::{commit_all, discard_changes};

    #[test]
    fn an_env_in_capitals_is_kept_out_where_the_disk_ignores_case() {
        // Git can mind case on such a disk, and then `.env` does not cover the other spelling.
        for (ignorecase, rules) in [("true", ".env\n"), ("false", ".env\n.ENV\n")] {
            let bed = Bed::new();
            if !bed.ignores_case() {
                return;
            }
            let head = bed.commit(&[("a", Some("a\n"))]);
            bed.git(&["config", "core.ignorecase", ignorecase]);
            bed.write(".git/info/exclude", "");
            bed.write("api/.ENV", "TOKEN=s3cret-value\n");
            commit_all(&bed.root, "m", &bed.opts).unwrap();
            assert_eq!(bed.head(), head, "{ignorecase}");
            assert_eq!(bed.git(&["ls-files"]), "a\n");
            assert_eq!(bed.read(".git/info/exclude"), rules);
            assert_eq!(bed.read("api/.ENV"), "TOKEN=s3cret-value\n");
        }
    }

    #[test]
    fn discard_keeps_an_env_in_capitals_where_the_disk_ignores_case() {
        for ignorecase in ["true", "false"] {
            let bed = Bed::new();
            if !bed.ignores_case() {
                return;
            }
            bed.commit(&[("a", Some("a\n"))]);
            bed.git(&["config", "core.ignorecase", ignorecase]);
            bed.write("api/.ENV", "TOKEN=s3cret-value\n");
            bed.write("new", "n\n");
            discard_changes(&bed.root, &bed.opts).unwrap();
            assert_eq!(bed.read("api/.ENV"), "TOKEN=s3cret-value\n", "{ignorecase}");
            assert!(!bed.root.join("new").exists());
            assert_eq!(bed.status(), "");
        }
    }
}
