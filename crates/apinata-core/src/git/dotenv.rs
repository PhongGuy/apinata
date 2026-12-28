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
            false => BTreeSet::from([".env"]),
            true => open.iter().map(|path| last_name(path)).collect(),
        };
        for rule in rules {
            exclude(top, rule, options).map_err(|why| Exposed {
                what: format!(
                    "{file} may hold secrets, git does not ignore it, and the rule for that \
                     could not be written: {why}"
                ),
                advice: "Add a line with .env to a .gitignore",
            })?;
        }
        // Asked anew, not taken for granted: this is exactly what `add -A` would take in.
        open = open_dotenv(top, options).map_err(unknown)?;
    }
    match open.first() {
        None => Ok(()),
        Some(file) => Err(Exposed {
            what: format!(
                "git would still take in {file}, which may hold secrets, because a rule that \
                 starts with ! brings it back"
            ),
            advice: "Remove that rule from the .gitignore, or commit the file by hand",
        }),
    }
}

/// Take every `.env` that HEAD does not have out of the index again; the files stay. One saved
/// after [`hide_dotenv`] looked can still have got in.
pub(super) fn unstage_dotenv(top: &Path, options: &GitOptions) -> Result<(), Exposed> {
    let args = [
        "diff",
        "--cached",
        "--name-only",
        "--no-renames",
        "--diff-filter=A",
        "-z",
    ];
    let staged = dotenv_among(&args, top, options).map_err(unknown)?;
    let Some(file) = staged.first() else {
        return Ok(());
    };
    for path in &staged {
        unstage(top, path, options).map_err(|why| Exposed {
            what: format!(
                "{path}, which may hold secrets, is new in git's index and could not be taken \
                 out: {why}"
            ),
            advice: "Fix this",
        })?;
    }
    Err(Exposed {
        what: format!(
            "{file}, which may hold secrets, was about to be committed for the first time, so it \
             was unstaged; the file itself is still there"
        ),
        advice: "If your team should have it, commit it by hand with git add -f",
    })
}

fn unstage(top: &Path, path: &str, options: &GitOptions) -> Result<(), GitError> {
    let args = ["update-index", "--force-remove", "--", path];
    let out = run::git_write(&args, &[], top, options)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(out.failed(&args)),
    }
}

fn unknown(why: GitError) -> Exposed {
    Exposed {
        what: format!("git could not tell whether it ignores every .env: {why}"),
        advice: "Fix this",
    }
}

/// Every `.env` below `top` that git neither tracks nor ignores. Git does not look into another
/// repository's folder, and no setting of `status` hides a file here.
fn open_dotenv(top: &Path, options: &GitOptions) -> Result<Vec<String>, GitError> {
    let args = ["ls-files", "--others", "--exclude-standard", "-z"];
    dotenv_among(&args, top, options)
}

/// The paths named `.env` that the git call `args` lists, in any case where the disk ignores it.
fn dotenv_among(args: &[&str], top: &Path, options: &GitOptions) -> Result<Vec<String>, GitError> {
    let out = run::git(args, top, options)?;
    if !out.status.success() {
        return Err(out.failed(args));
    }
    let mut found: Vec<String> = out
        .stdout
        .split(|&b| b == 0)
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .filter(|path| last_name(path).eq_ignore_ascii_case(".env"))
        .collect();
    if found.iter().any(|path| last_name(path) != ".env") {
        let folds = match twins::ignores_case(top)? {
            Some(folds) => folds,
            None => config_bool(top, "core.ignorecase", false, options)?,
        };
        found.retain(|path| folds || last_name(path) == ".env");
    }
    Ok(found)
}

fn last_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Give `rule` the last word in the ignore file that belongs to the repository alone. Anything but
/// a plain file there is an error and stays as it is.
fn exclude(top: &Path, rule: &str, options: &GitOptions) -> io::Result<()> {
    let named = run::git_paths(top, options, &["info/exclude"]);
    let Some([path]) = named.as_deref() else {
        return Err(io::Error::other("git did not name its info/exclude"));
    };
    let folder = path.parent().unwrap_or(top);
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            let text = format!("{} is a link or no file", path.display());
            return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir_all(folder)?,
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
