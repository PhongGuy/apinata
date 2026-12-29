//! Keeping a collection's `.env`, which holds secret values, out of git.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

use super::settle::{config_bool, sync_folder};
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

/// A `.env` that an automatic commit would take in: what is wrong, and what the user can do. Both
/// are parts of a sentence, since an undo and a commit each put their own words around them.
pub(super) struct Exposed {
    pub(super) what: String,
    pub(super) advice: &'static str,
    /// Whether it is about a file git found. An undo judges every `.gitignore` anew, so there only
    /// moving that file away is sure to help.
    pub(super) found: bool,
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
                found: true,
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
            found: true,
        }),
    }
}

/// Take every `.env` that HEAD does not have out of the index again; the files stay. One saved
/// after [`hide_dotenv`] looked can still have got in. One that an open merge, cherry-pick or
/// revert brings is the team's own and stays staged.
pub(super) fn unstage_dotenv(top: &Path, options: &GitOptions) -> Result<(), Exposed> {
    let mut staged = new_dotenv(top, options).map_err(unknown)?;
    let Some(first) = staged.first() else {
        return Ok(());
    };
    // Without an answer it is neither committed nor unstaged: the next commit would then delete
    // the team's file for everybody.
    let theirs = brought_in(top, options).map_err(|why| Exposed {
        what: format!(
            "{}, which may hold secrets, is new here, and it is unclear whether your team shares \
             it: {why}",
            shown(first)
        ),
        advice: "Fix this",
        found: true,
    })?;
    staged.retain(|path| !theirs.contains(path));
    let Some(file) = staged.first() else {
        return Ok(());
    };
    unstage(top, &staged, options).map_err(|why| Exposed {
        what: format!(
            "{}, which may hold secrets, is new in git's index and could not be taken out: {why}",
            shown(file)
        ),
        advice: "Fix this",
        found: true,
    })?;
    Err(Exposed {
        what: format!(
            "{}, which may hold secrets, was about to be committed for the first time, so it was \
             unstaged; the file itself is still there",
            shown(file)
        ),
        advice: "If your team should have it, commit it by hand with git add -f",
        found: true,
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

/// Take `paths` out of the index and look whether they are gone: git says nothing about a path it
/// did not find.
fn unstage(top: &Path, paths: &[Vec<u8>], options: &GitOptions) -> Result<(), GitError> {
    let args = ["update-index", "--force-remove", "-z", "--stdin"];
    let mut input = paths.join(&0);
    input.push(0);
    let out = run::git_input(&args, input, top, options)?;
    if !out.status.success() {
        return Err(out.failed(&args));
    }
    let left = new_dotenv(top, options)?;
    match left.iter().any(|path| paths.contains(path)) {
        true => Err(GitError::Malformed("git left it there".to_owned())),
        false => Ok(()),
    }
}

/// Every `.env` in the commits that an unfinished merge, cherry-pick or revert takes files from.
fn brought_in(top: &Path, options: &GitOptions) -> Result<BTreeSet<Vec<u8>>, GitError> {
    let names = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"];
    let named = run::git_paths(top, options, &names);
    let Some([merge, pick, revert]) = named.as_deref() else {
        let why = "git did not name its folder";
        return Err(GitError::Malformed(why.to_owned()));
    };
    let mut commits = commits_in(merge)?;
    commits.extend(commits_in(pick)?);
    // A revert brings back what was there before the commit it names.
    for id in commits_in(revert)? {
        let parents = printed(&["rev-parse", &format!("{id}^@")], top, options)?;
        let parents = String::from_utf8_lossy(&parents);
        commits.extend(parents.lines().map(str::to_owned));
    }
    let mut found = BTreeSet::new();
    for id in &commits {
        let args = ["ls-tree", "-r", "-z", "--name-only", "--full-tree", id];
        found.extend(dotenv_among(&args, top, options)?);
    }
    Ok(found)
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
    let id =
        |line: &str| matches!(line.len(), 40 | 64) && line.bytes().all(|b| b.is_ascii_hexdigit());
    match !text.is_empty() && text.lines().all(id) {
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
        found: false,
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
        let folds = match twins::ignores_case(top)? {
            Some(folds) => folds,
            None => config_bool(top, "core.ignorecase", false, options)?,
        };
        found.retain(|path| folds || last_name(path) == b".env");
    }
    Ok(found)
}

fn printed(args: &[&str], top: &Path, options: &GitOptions) -> Result<Vec<u8>, GitError> {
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
/// a plain file in a plain folder there is an error and stays as it is.
fn exclude(top: &Path, rule: &str, options: &GitOptions) -> io::Result<()> {
    let named = run::git_paths(top, options, &["info/exclude"]);
    let Some([path]) = named.as_deref() else {
        return Err(io::Error::other("git did not name its info/exclude"));
    };
    let folder = path.parent().unwrap_or(top);
    match folder.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            let text = format!("{} is a link or no folder", folder.display());
            return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir_all(folder)?,
        Err(e) => return Err(e),
    }
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            let text = format!("{} is a link or no file", path.display());
            return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    add_last_rule(path, rule)?;
    // An undo drops its ref right after this, so the rule has to outlive a power cut.
    if cfg!(unix) {
        for folder in [Some(folder), folder.parent()].into_iter().flatten() {
            sync_folder(folder)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::commit_all;
    use super::super::testbed::Bed;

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
}
