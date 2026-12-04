//! Turning a folder outside any repository into a new one with `.env` ignored. Every refusal
//! is decided before anything is written.

use std::io;
use std::path::Path;

use super::{GitError, GitOptions, check_root, is_not_a_repo, run};

/// Whether a folder may become a new repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InitCheck {
    /// Outside any repository, with git installed and no `.git` of its own.
    Ready,
    /// Already inside a repository.
    InsideRepo,
    /// No `git` binary was found.
    Unavailable,
    /// A `.git` directory or file already sits in the folder.
    HasGitDir,
}

/// What [`init_repo`] did besides creating the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Initialized {
    /// Whether a `.env` line was added to the folder's `.gitignore`.
    pub gitignore_added: bool,
}

/// Why [`init_repo`] created no repository.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum InitError {
    /// The folder may not become a repository; nothing was written.
    #[error("{}", refused_text(*.0))]
    Refused(InitCheck),
    /// A file or git call failed.
    #[error(transparent)]
    Git(#[from] GitError),
}

/// Why a folder in `check` cannot become a repository, in plain words.
fn refused_text(check: InitCheck) -> &'static str {
    match check {
        InitCheck::Ready => "the folder can become a git repository",
        InitCheck::InsideRepo => "the folder is already inside a git repository",
        InitCheck::Unavailable => "git is not installed",
        InitCheck::HasGitDir => "the folder already has a .git",
    }
}

/// Whether `dir` may become a new repository. A `.git` of its own, even a broken one, is
/// `HasGitDir`; otherwise git is asked at `dir`, or at its nearest existing parent when `dir`
/// is not made yet. Git refusing for another reason (an unsafe owner, say) is an error. Git's
/// search stops at a filesystem boundary, so a folder on another mount inside a repository reads
/// as `Ready`.
pub fn init_check(dir: &Path, options: &GitOptions) -> Result<InitCheck, GitError> {
    match std::fs::symlink_metadata(dir.join(".git")) {
        Ok(_) => return Ok(InitCheck::HasGitDir),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) => {}
        Err(e) => return Err(GitError::Io(e)),
    }
    let base = dir
        .ancestors()
        .find(|a| !a.as_os_str().is_empty() && a.exists())
        .unwrap_or(Path::new("."));
    check_root(base)?;
    let args = ["rev-parse", "--show-prefix"];
    match run::git(&args, base, options) {
        Ok(out) if out.status.success() => Ok(InitCheck::InsideRepo),
        Ok(out) => match out.failed(&args) {
            e if is_not_a_repo(&e) => Ok(InitCheck::Ready),
            e => Err(e),
        },
        Err(GitError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(InitCheck::Unavailable),
        Err(e) => Err(e),
    }
}

/// Make the existing folder `root` a repository: `.env` goes into its `.gitignore` first, then
/// `git init` runs on the configured `init.defaultBranch`, or `main` when none is set. Nothing
/// is committed. Anything but [`InitCheck::Ready`] is `Refused`, and a setting git cannot read
/// is an error, both with nothing written; a git that fails partway leaves what it made, since
/// whose files those are cannot be proven.
pub fn init_repo(root: &Path, options: &GitOptions) -> Result<Initialized, InitError> {
    check_root(root)?;
    match init_check(root, options)? {
        InitCheck::Ready => {}
        other => return Err(InitError::Refused(other)),
    }
    let args = ["config", "--get", "init.defaultBranch"];
    let lookup = run::git(&args, root, options)?;
    // Exit 1 means unset; anything else that is not success is a config git cannot read.
    let config: &[&str] = match lookup.status.code() {
        Some(0) => &[],
        Some(1) => &["init.defaultBranch=main"],
        _ => return Err(lookup.failed(&args).into()),
    };
    let gitignore_added =
        crate::collection::add_dotenv_rule(&root.join(".gitignore")).map_err(GitError::Io)?;
    let args = ["init", "-q"];
    let out = run::git_write(&args, config, root, options)?;
    if !out.status.success() {
        return Err(out.failed(&args).into());
    }
    Ok(Initialized { gitignore_added })
}
