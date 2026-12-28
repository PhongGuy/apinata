//! Keeping a collection's `.env`, which holds secret values, out of git.

use std::io;
use std::path::Path;

use super::{GitError, GitOptions, check_root, is_not_a_repo, run, settle_move, show_prefix};
use crate::collection::{append_dotenv_rule, refuse_special_file};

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
