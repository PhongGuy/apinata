//! Pull (fetch, then fast-forward only) and push (only ever adding to what is there) for the branch
//! HEAD is on.

use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::branch::{self, SwitchError, Untracked, lines};
use super::nested::IGNORED_FILES;
use super::own_files::path_list;
use super::rebase::{merge_to, name_a_merge, write_step};
use super::stream::{CancelFlag, StreamError, git_stream_capture};
use super::team_tips::{self, Excuses, Team, WayOut};
use super::{
    FetchError, GitError, GitOptions, busy_message, check_root, left_text, nested,
    not_removed_text, redact_url, run, settle_move,
};

/// What a pull did to the current branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Pulled {
    /// The local branch, such as `main`.
    pub branch: String,
    /// Its upstream as `<remote>/<branch>`, such as `origin/main`.
    pub upstream: String,
    /// The full commit id the branch was at before.
    pub from: String,
    /// The full commit id it is at now; equal to `from` when nothing was new.
    pub to: String,
    /// How many local commits the upstream does not have.
    pub ahead: usize,
    /// What the pull could not remove here and what to do; everything else is up to date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
}

/// What a push sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Pushed {
    /// The local branch pushed.
    pub branch: String,
    /// Where it went, as `<remote>/<branch>`.
    pub upstream: String,
    /// The remote branch's id before; `None` for a new branch, equal to `to` when up to date.
    pub from: Option<String>,
    /// The full id pushed.
    pub to: String,
    /// Whether `--set-upstream` made it the branch's upstream.
    pub upstream_set: bool,
    /// Why the upstream could not be set, although the branch was sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_error: Option<String>,
}

/// Why a pull or push did not finish.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SyncError {
    /// HEAD is not on a branch.
    #[error("HEAD is detached; switch to a branch first")]
    Detached,
    /// The branch tracks no remote branch, or the one it tracks is gone.
    #[error("{}", no_upstream_text(branch, gone.as_deref()))]
    NoUpstream {
        /// The local branch.
        branch: String,
        /// The upstream (`<remote>/<branch>`) when it was set but no longer exists.
        gone: Option<String>,
    },
    /// The working tree has staged, unstaged or untracked changes.
    #[error("commit or discard your changes before pulling")]
    Dirty,
    /// Both the branch and its upstream have commits the other lacks.
    #[error(
        "the branch and {upstream} have diverged ({ahead} local and {behind} upstream commits)"
    )]
    Diverged {
        /// The upstream as `<remote>/<branch>`.
        upstream: String,
        /// Local commits the upstream lacks.
        ahead: usize,
        /// Upstream commits the branch lacks.
        behind: usize,
    },
    /// The remote refused the push.
    #[error("the remote rejected the push ({reason})")]
    Rejected {
        /// Git's reason, such as `non-fast-forward`.
        reason: String,
        /// Git's error output.
        stderr: String,
    },
    /// Another git process holds the repository's lock file at `lock`.
    #[error("{}", busy_message(lock))]
    Busy {
        /// The lock file, such as `.git/index.lock`.
        lock: PathBuf,
    },
    /// A pull or a branch switch before this pull is done, but an old file could not be removed
    /// here; nothing was changed.
    #[error("{}", not_removed_text(path, why))]
    NotRemoved {
        /// The file, relative to the repository's top folder.
        path: String,
        /// What the system or git said about it.
        why: String,
    },
    /// The fast-forward failed after it had already changed files.
    #[error("the fast-forward to {upstream} stopped after it changed the files: {stderr}")]
    Partial {
        /// The upstream as `<remote>/<branch>`.
        upstream: String,
        /// Git's error output.
        stderr: String,
    },
    /// The call was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// Git refused or failed; this is its text.
    #[error("{stderr}")]
    Failed {
        /// Git's error output.
        stderr: String,
    },
    /// The upstream holds two names that are one file on this disk; nothing was changed.
    #[error("{}", twins_text(name, other, *here))]
    Twins {
        /// One of the names; the one the branch has, when `here`.
        name: String,
        /// The other name.
        other: String,
        /// Whether the branch has `name` and not `other`, so renaming it here lets the pull through.
        here: bool,
    },
    /// Mine and the team's unpulled changes use one name, once for a file and once for a folder;
    /// nothing was changed.
    #[error("{}", file_against_folder_text(name, *here))]
    FileAgainstFolder {
        /// The name both sides use, relative to the repository's top folder.
        name: String,
        /// Whether renaming it here lets the pull through.
        here: bool,
    },
    /// The pull would replace these files, which git does not track here; nothing was changed.
    #[error("{}", in_the_way_text(paths))]
    InTheWay {
        /// Relative to the repository's top folder.
        paths: Vec<String>,
    },
    /// The move would put files or a submodule into this folder, which is a git repository of its
    /// own and not that submodule's copy; nothing was changed.
    #[error("{}", nested::in_the_way_text("your team", path, *submodule, *tracked))]
    RepositoryInTheWay {
        /// Relative to the repository's top folder.
        path: String,
        /// Whether a submodule would come to the folder itself, not files below it.
        submodule: bool,
        /// Whether git tracks files in the folder, so that only its `.git` has to leave.
        tracked: bool,
    },
    /// The move would put files in the place of this submodule or into its folder, and that, or a
    /// submodule inside it, may have commits that the branch's version lacks; nothing was changed.
    #[error("{}", nested::submodule_in_the_way_text("your team", path))]
    SubmoduleInTheWay {
        /// Relative to the repository's top folder.
        path: String,
    },
    /// The branch and its upstream share no commit; nothing was changed.
    #[error(
        "Your copy and the team's have no commit in common, so they can't be joined. Nothing was \
         changed. Close Apinata and copy this folder to another place. Then run git reset --hard \
         \"@{{u}}\" in this folder and put back only what you changed."
    )]
    NoSharedCommit,
    /// Git has no name and email to record the replayed commits with; nothing changed.
    #[error("git needs your name and email before it can replay local commits")]
    NoIdentity,
    /// The history of `branch` was replaced, and my branch still holds commits it dropped. Nothing was
    /// moved or sent.
    #[error("{}", rewritten_text(branch, local, way, *other, [paths, repositories, submodules]))]
    Rewritten {
        /// The replaced branch. The remote's name is in front only when it is another one than my
        /// branch goes to.
        branch: String,
        /// My branch.
        local: Box<str>,
        /// The last commits my branch shares with old histories; more than one when these disagree.
        bases: Box<[String]>,
        /// The command that takes the dropped commits out.
        way: Box<WayOut>,
        /// Files that git does not track and the command would replace or delete, and a git
        /// repository of its own that it would write into; they have to be moved first. One in a folder
        /// with tracked files is named by its `.git`. Relative to the repository's top folder.
        paths: Box<[String]>,
        /// Those of `paths` that are git repositories of their own, which have to be emptied but stay.
        repositories: Box<[String]>,
        /// Submodules that the command would put files in the place of although they, or one inside
        /// them, may have commits that the branch's version lacks. One may be in `repositories` too.
        submodules: Box<[String]>,
        /// Whether the commits come only from other branches than the one my branch is tied to.
        other: bool,
    },
    /// Git could not be started or read.
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn no_upstream_text(branch: &str, gone: Option<&str>) -> String {
    match gone {
        None => format!("{branch} has no upstream branch"),
        Some(upstream) => format!("the upstream {upstream} of {branch} is gone from the remote"),
    }
}

/// What to do about `name` and `other`: rename `name` when it is `here`, else ask a teammate.
fn twins_text(name: &str, other: &str, here: bool) -> String {
    let way_out = match here {
        true => format!("Rename {name}"),
        false => "Ask a teammate to rename one".to_owned(),
    };
    format!(
        "{name} and {other} are the same file on this computer's disk. Nothing was changed. \
         {way_out}, then try again."
    )
}

/// What to do about `name`: rename mine when that helps `here`, else ask a teammate.
fn file_against_folder_text(name: &str, here: bool) -> String {
    let way_out = match here {
        true => "Rename yours",
        false => "Ask a teammate to rename theirs",
    };
    format!(
        "You and your team both have {name}, but only one of them is a folder. Nothing was \
         changed. {way_out}, then try again."
    )
}

fn in_the_way_text(paths: &[String]) -> String {
    let them = if paths.len() == 1 { "it" } else { "them" };
    format!(
        "Nothing was pulled: it would replace your own {}, which git does not track. Move {them} \
         to another folder, then pull again.",
        path_list(paths)
    )
}

/// What to move or push before the command may run, one kind to a line. A repository's folder stays:
/// git may have a submodule there, and would show the folder as deleted. So do the tracked files of a
/// folder that is named by its `.git`.
fn move_first_text(paths: &[String], repositories: &[String], submodules: &[String]) -> String {
    let (mut files, mut tracked) = (Vec::new(), Vec::new());
    for path in paths.iter().filter(|path| !repositories.contains(path)) {
        match path.strip_suffix("/.git") {
            Some(folder) => tracked.push(folder.to_owned()),
            None => files.push(path.clone()),
        }
    }
    let mut asks = Vec::new();
    if !files.is_empty() {
        let them = if files.len() == 1 { "it" } else { "them" };
        asks.push(format!(
            "move {} to another folder: git does not track {them}, and the command would write \
             there.",
            path_list(&files)
        ));
    }
    // Before a folder is emptied, which would break its link to its git folder.
    if !submodules.is_empty() {
        let (these, them, names, place) = match submodules {
            [_] => ("the submodule", "it", "its name", "its place"),
            _ => ("the submodules", "them", "their names", "their place"),
        };
        asks.push(format!(
            "commit and push what you changed in {these} {} or in a submodule inside {them}, copy \
             {IGNORED_FILES}, and \
             run git submodule update --init --recursive --checkout with {names} in the top folder of \
             your git repository: the command would put one or more files in {place}, and there may \
             be commits that your branch's version lacks.",
            path_list(submodules)
        ));
    }
    match &tracked[..] {
        [] => {}
        [one] => asks.push(format!(
            "move {one}/.git to a folder outside your collection's git repository and leave the \
             other files in {one} where they are: {one} is a git repository of its own, and the \
             command would write there."
        )),
        _ => asks.push(format!(
            "move the .git in each of these folders to a folder of its own outside your \
             collection's git repository and leave their other files where they are: {}. Each is a \
             git repository of its own, and the command would write there.",
            path_list(&tracked)
        )),
    }
    match repositories {
        [] => {}
        [one] => asks.push(format!(
            "move everything in {one} to a folder outside your collection's git repository, hidden \
             files too and .git last, and leave {one} itself empty: it is a git repository of its \
             own, and the command would write there."
        )),
        // In one folder together their `.git` would collide.
        _ => asks.push(format!(
            "move everything in each of these folders to a folder of its own outside your \
             collection's git repository, hidden files too and .git last, and leave the \
             folders themselves empty: {}. Each is a git repository of its own, and the command \
             would write there.",
            path_list(repositories)
        )),
    }
    let mut text = "\n".to_owned();
    for (at, ask) in asks.iter().enumerate() {
        let start = if at == 0 { "First" } else { "Then" };
        text.push_str(&format!("{start} {ask}\n"));
    }
    text
}

/// What happened to `branch`, the command that takes the dropped commits out of `local`, and what to
/// mind about it, one item to a line so that the command can be copied. With `other` it blames nobody,
/// since the person may have replaced that history from here. What is in the way comes first: the
/// paths, the repositories among them, and the submodules.
fn rewritten_text(
    branch: &str,
    local: &str,
    way: &WayOut,
    other: bool,
    in_the_way: [&[String]; 3],
) -> String {
    let removed = format!(
        "The history of {branch} was replaced, and {local} still holds commits that were removed \
         from it. Nothing was sent."
    );
    let (what, to) = match (way, other) {
        (WayOut::Rebase { .. }, false) => (
            format!("Your team replaced the history of {branch}. Nothing was changed or sent."),
            "To take over the new history and keep your own commits",
        ),
        (WayOut::Rebase { .. }, true) => (
            removed,
            "To take them out and keep the commits you made after them",
        ),
        (WayOut::Reset { .. }, false) => (
            format!(
                "Your team replaced the history of {branch}, and Apinata can't tell which commits \
                 here are only yours. Nothing was changed or sent."
            ),
            "To take the team's version",
        ),
        (WayOut::Reset { .. }, true) => (
            format!("{removed} Apinata can't take them out and keep your own commits in place."),
            "To go back to a state without them",
        ),
    };
    let first = match in_the_way {
        [[], _, []] => " ".to_owned(),
        [paths, repositories, submodules] => move_first_text(paths, repositories, submodules),
    };
    let mind = match way {
        WayOut::Rebase { merges: false, .. } => {
            "If git reports a conflict, git rebase --abort takes you back."
        }
        WayOut::Rebase { merges: true, .. } => {
            "If git reports a conflict, git rebase --abort takes you back.\n\
             What you changed inside a merge commit is not carried over; check it afterwards."
        }
        WayOut::Reset { .. } => {
            "Your old files stay on this computer for 90 days; the guide says how to list what you \
             had not sent and copy it back."
        }
    };
    format!(
        "{what}{first}{to}, run this in the collection's folder: {way}\n\
         Run it while {local} is checked out, before you commit or fetch again; otherwise pull or \
         push again for a new command.\n{mind}"
    )
}

/// Fetch the upstream of the branch HEAD is on and fast-forward to it. A detached HEAD, an
/// unborn branch, a missing upstream or a change refuses before the fetch. A submodule that the
/// person moved is a change; one that the branch moved past, or with only edits inside, isn't, and its
/// folder stays as it is. A diverged branch is refused after the fetch, with nothing touched, and so
/// is one that would replace a file git does not track here, write into a git repository of its own,
/// which is `RepositoryInTheWay`, or put files in the place of a submodule that may have commits the
/// branch's version lacks, which is `SubmoduleInTheWay`, or that holds commits the upstream dropped,
/// which is `Rewritten`. When the remote's default branch holds those,
/// only a diverged branch is refused, with a merge that keeps their ids.
/// A file of the team's that a pull before could not remove refuses this one, which is `NotRemoved`;
/// one that this pull could not remove is told in `left`. Only `cancel` stops the fetch early.
pub fn pull(root: &Path, cancel: &CancelFlag, opts: &GitOptions) -> Result<Pulled, SyncError> {
    pull_reporting(root, cancel, opts, &mut || {})
}

/// [`pull`], calling `fetched` once the fetch has finished and before the fast-forward starts;
/// from then on `cancel` no longer stops the pull. A pull refused before the fetch never calls it;
/// one refused after it, as with `RepositoryInTheWay` or `SubmoduleInTheWay`, has called it.
/// When another program moves the branch meanwhile, the step after the fetch starts over once.
pub fn pull_reporting(
    root: &Path,
    cancel: &CancelFlag,
    opts: &GitOptions,
    fetched: &mut dyn FnMut(),
) -> Result<Pulled, SyncError> {
    check_root(root).map_err(from_git)?;
    let branch = current_branch(root, opts)?;
    let full = format!("refs/heads/{branch}");
    let Some(head) = verify(root, &full, opts)? else {
        return Err(failed(format!("{branch} has no commits yet; commit first")));
    };
    let up = upstream_of(root, &branch, opts)?;
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    team_tips::remember_last(root, &head, &up.remote, &up.tracking, opts);
    branch::fetch_only(root, &up.remote, cancel, opts).map_err(from_fetch)?;
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    fetched();
    team_tips::fetched(root, &up.remote, opts);
    for _ in 0..2 {
        match forward(root, &branch, &up, opts) {
            // Dirty with a clean tree: HEAD moved, for one because another program finished the
            // same pull first. That is no edit of the user's.
            Err(SyncError::Dirty) => {
                branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
            }
            done => return done,
        }
    }
    Err(failed(
        "Another program switched or moved the branch meanwhile, so this pull changed nothing. Try \
         again in a moment."
            .to_owned(),
    ))
}

/// The step of a pull after its fetch: fast-forward `branch` to `up`, or say why not. `Dirty` when
/// something changed meanwhile, be it a file, the branch or which one is checked out.
fn forward(
    root: &Path,
    branch: &str,
    up: &UpstreamRef,
    opts: &GitOptions,
) -> Result<Pulled, SyncError> {
    let full = format!("refs/heads/{branch}");
    let Some(head) = verify(root, &full, opts)? else {
        return Err(failed(format!("{branch} has no commits yet; commit first")));
    };
    let UpstreamRef {
        remote,
        tracking,
        name: upstream,
        ..
    } = up;
    let Some(oid) = verify(root, &format!("{tracking}^{{commit}}"), opts)? else {
        return Err(SyncError::NoUpstream {
            branch: branch.to_owned(),
            gone: Some(upstream.clone()),
        });
    };
    // Before the counts: a server that went back gives nothing to pull there.
    let team = team_tips::team(root, remote, tracking.clone(), oid.clone(), opts)?;
    let looked = team_tips::look(root, remote, &head, Some(&team), Excuses::Count, opts)?;
    if let Some(found) = &looked.found
        // What another branch dropped may stay for now: nothing here gets a new id, and a push looks.
        && !found.other
    {
        return Err(team_tips::refusal(
            root,
            remote,
            found,
            Some(&team),
            branch,
            &head,
            opts,
        ));
    }
    let (ahead, behind) = counts(root, &full, &oid, opts)?;
    let pulled = |to: String| Pulled {
        branch: branch.to_owned(),
        upstream: upstream.clone(),
        from: head.clone(),
        to,
        ahead,
        left: None,
    };
    match (ahead, behind) {
        (_, 0) => {
            team_tips::pulled(root, &team, opts);
            return Ok(pulled(head.clone()));
        }
        (0, _) => {}
        // A rebase in a terminal, as `Diverged` advises, would hide those commits from every later look.
        _ if looked.held_by.is_some() => {
            let name = &team.name;
            return Err(name_a_merge(root, name, false, branch, &head, &oid, opts));
        }
        _ => {
            return Err(SyncError::Diverged {
                upstream: upstream.clone(),
                ahead,
                behind,
            });
        }
    }
    let top = &merge_to(root, branch, upstream, &head, &oid, opts)?;
    // The pull is done, so nothing that goes wrong from here on is its error; the next call names it.
    let left = match settle_move(top, opts) {
        Err(GitError::NotRemoved { path, why }) => Some(left_text(&path, &why)),
        _ => None,
    };
    team_tips::pulled(top, &team, opts);
    Ok(Pulled {
        left,
        ..pulled(oid)
    })
}

/// Which way a sync goes, for [`sync_targets`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncDirection {
    /// A [`pull`], which fetches from the remote's URLs.
    Pull,
    /// A [`push`] to the upstream, which goes to the remote's push URLs. It can also ask the URL that
    /// is fetched from, when that is the same server.
    Push,
}

/// Where a pull or a push of the branch HEAD is on would go, read from the config without
/// contacting anything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SyncTargets {
    /// Every URL contacted, as git resolves them with `insteadOf` and `pushInsteadOf`.
    pub urls: Vec<String>,
    /// Every proxy that may carry an http or https URL there: `remote.<name>.proxy`,
    /// `http.proxy` (as matched for the URL) and the proxy environment variables.
    pub proxies: Vec<String>,
    /// Settings that make git run another command or reach a host it was not given:
    /// `remote.<name>.uploadpack`, `receivepack` or `vcs`, `core.gitProxy` or
    /// `GIT_PROXY_COMMAND` for a `git://` URL, and `http.followRedirects` set to follow.
    pub overrides: Vec<String>,
}

/// The proxy variables curl reads, in both cases since either may be honoured.
const PROXY_VARS: [&str; 6] = [
    "http_proxy",
    "HTTP_PROXY",
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
];

/// The [`SyncTargets`] of a pull or a push to the upstream. A detached HEAD or a branch with no
/// upstream is refused as the sync itself would refuse it.
pub fn sync_targets(
    root: &Path,
    direction: SyncDirection,
    opts: &GitOptions,
) -> Result<SyncTargets, SyncError> {
    check_root(root).map_err(from_git)?;
    let branch = current_branch(root, opts)?;
    let remote = upstream_of(root, &branch, opts)?.remote;
    let urls = |push: &[&str]| -> Result<Vec<String>, SyncError> {
        let args = [&["remote", "get-url", "--all"], push, &["--", &remote]].concat();
        let text = lines(root, &args, opts).map_err(from_git)?;
        Ok(text.lines().map(str::to_owned).collect())
    };
    let urls = match direction {
        SyncDirection::Pull => urls(&[])?,
        SyncDirection::Push => {
            let mut to = urls(&["--push"])?;
            // Git asks only the first of several.
            let fetch = urls(&[])?.into_iter().next().unwrap_or_default();
            if !to.contains(&fetch) && to.iter().all(|to| team_tips::one_server(&fetch, to)) {
                to.push(fetch);
            }
            to
        }
    };
    let mut targets = SyncTargets::default();
    for key in ["uploadpack", "receivepack", "vcs"] {
        let key = format!("remote.{remote}.{key}");
        if config_value(root, &["config", "--get", &key], opts)?.is_some() {
            targets.overrides.push(key);
        }
    }
    // Over-counting is safe here: a proxy that `no_proxy` or a closer setting would skip is
    // still listed, so it only ever asks for more trust.
    let http = |url: &&String| {
        let lower = url.to_ascii_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
    };
    for url in &urls {
        if url.to_ascii_lowercase().starts_with("git://") {
            let set = config_value(root, &["config", "--get-all", "core.gitProxy"], opts)?;
            if set.is_some() {
                targets.overrides.push("core.gitProxy".to_owned());
            }
            if opts
                .env_value("GIT_PROXY_COMMAND")
                .is_some_and(|v| !v.is_empty())
            {
                targets.overrides.push("GIT_PROXY_COMMAND".to_owned());
            }
        }
        // A URL-specific setting beats the `-c http.followRedirects=false` the sync passes.
        if http(&url) {
            let args = ["config", "--get-urlmatch", "http.followRedirects", url];
            let follows = config_value(root, &args, opts)?.is_some_and(|v| {
                !["false", "no", "off", "0"].contains(&v.trim().to_ascii_lowercase().as_str())
            });
            if follows {
                targets.overrides.push("http.followRedirects".to_owned());
            }
        }
    }
    for url in urls.iter().filter(http) {
        let remote_key = format!("remote.{remote}.proxy");
        let configured = [
            config_value(root, &["config", "--get", &remote_key], opts)?,
            config_value(root, &["config", "--get-urlmatch", "http.proxy", url], opts)?,
        ];
        let env = PROXY_VARS.iter().filter_map(|name| opts.env_value(name));
        for proxy in configured.into_iter().flatten().chain(env) {
            if !proxy.is_empty() && !targets.proxies.contains(&proxy) {
                targets.proxies.push(proxy);
            }
        }
    }
    targets.urls = urls;
    Ok(targets)
}

/// The value git config prints for `args`, `None` when it is unset.
pub(super) fn config_value(
    root: &Path,
    args: &[&str],
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    let out = run::git(args, root, opts).map_err(from_git)?;
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    if !out.status.success() {
        return Err(from_git(out.failed(args)));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(Some(text.trim_end_matches('\n').to_owned()))
}

/// Push the branch HEAD is on to its upstream, or with `set_upstream` to the same name on that
/// remote and make it the upstream. A push to the upstream only ever adds to the tip that was last
/// fetched: it is `Rejected` when the branch lacks that tip or the server's is another. Publishing
/// fetches first. Either is `Rewritten` when the branch holds commits that the upstream dropped, or
/// that another branch of any remote dropped and no branch there or at the target holds now. Commits
/// that the upstream dropped may go when the remote's default branch holds them; the server is asked
/// whether it still does, and the push is `Rejected` when that branch has moved and `Failed` when
/// another one took its place. A detached HEAD, an unborn branch, a missing or gone upstream or an
/// unknown remote refuses before git pushes. Uncommitted changes do not matter. A branch that was sent,
/// but whose upstream could not be set, is no error; `Pushed` tells why.
pub fn push(
    root: &Path,
    set_upstream: Option<&str>,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<Pushed, SyncError> {
    check_root(root).map_err(from_git)?;
    let branch = current_branch(root, opts)?;
    let full = format!("refs/heads/{branch}");
    let Some(to) = verify(root, &format!("{full}^{{commit}}"), opts)? else {
        return Err(failed(format!("{branch} has no commits yet; commit first")));
    };
    let (remote, dst, upstream, tracking) = match set_upstream {
        Some(remote) => {
            configured_remote(root, remote, opts)?;
            (
                remote.to_owned(),
                full.clone(),
                format!("{remote}/{branch}"),
                format!("refs/remotes/{remote}/{branch}"),
            )
        }
        None => {
            let up = upstream_of(root, &branch, opts)?;
            if up.gone {
                return Err(SyncError::NoUpstream {
                    branch,
                    gone: Some(up.name),
                });
            }
            configured_remote(root, &up.remote, opts)?;
            (up.remote, up.remote_ref, up.name, up.tracking)
        }
    };
    // Setting the upstream writes the config; refuse while another process holds it.
    if set_upstream.is_some()
        && let Some(lock) = run::git_paths(root, opts, &["config.lock"])
            .and_then(|paths| paths.into_iter().find(|lock| lock.exists()))
    {
        return Err(SyncError::Busy { lock });
    }
    let publishes = set_upstream.is_some();
    if publishes {
        // Nobody may have fetched here since another branch was replaced.
        branch::fetch_only(root, &remote, cancel, opts).map_err(from_fetch)?;
        if cancel.is_cancelled() {
            return Err(SyncError::Cancelled);
        }
        team_tips::fetched(root, &remote, opts);
    }
    let team = checked(
        root, &remote, &tracking, publishes, &branch, &to, cancel, opts,
    )?;
    // The commit that was looked at, so a branch that moves meanwhile sends nothing else.
    let refspec = format!("{to}:{dst}");
    // Always with the id: git would else compare with a ref that any fetch may move.
    let lease = team
        .as_ref()
        .filter(|team| !team.two_servers)
        .map(|team| format!("--force-with-lease={dst}:{}", team.tip));
    // A remote reached over http must not hand the push on to another host.
    let mut args = vec![
        "-c",
        "http.followRedirects=false",
        "push",
        "--porcelain",
        "--no-recurse-submodules",
        "--no-follow-tags",
    ];
    args.extend(lease.as_deref());
    args.extend(["--", &remote, &refspec]);
    let done = match git_stream_capture(&args, root, opts, cancel, &mut |_| {}) {
        Ok(done) => done,
        Err(StreamError::Io(e)) => return Err(SyncError::Io(e)),
        Err(StreamError::Cancelled { killed }) => {
            return Err(killed_push(
                root,
                &tracking,
                set_upstream.is_some(),
                killed,
                opts,
            ));
        }
    };
    // The porcelain line comes first: a remote's lock refusal names a `.lock` path that a
    // local lock lookup would mistake for one of ours.
    let line = porcelain_ref(&done.stdout);
    if !done.success
        && let Some(('!', summary)) = line
    {
        // Git's words for a server tip other than the leased one; a pull comes first there too.
        let reason = match rejection_reason(summary) {
            "stale info" => "fetch first",
            reason => reason,
        };
        return Err(SyncError::Rejected {
            reason: reason.to_owned(),
            stderr: redact_url(&done.stderr),
        });
    }
    let from = match (done.success, line) {
        (true, Some((' ', summary))) => {
            let Some((before, _)) = summary.split_once("..") else {
                return Err(failed("unexpected push result".to_owned()));
            };
            match verify(root, &format!("{before}^{{commit}}"), opts)? {
                Some(oid) => Some(oid),
                None => {
                    return Err(failed("unknown commit in the push result".to_owned()));
                }
            }
        }
        (true, Some(('=', _))) => Some(to.clone()),
        (true, Some(('*', _))) => None,
        (true, _) => {
            return Err(failed(
                "git reported a successful push but no pushed ref".to_owned(),
            ));
        }
        (false, _) => return Err(failed(redact_url(&done.stderr))),
    };
    // With an id, git itself would silently set no upstream.
    let upstream_error = match publishes {
        true => track(root, &branch, &remote, &dst, opts).err(),
        false => None,
    };
    team_tips::remember_last(root, &to, &remote, &tracking, opts);
    Ok(Pushed {
        branch,
        upstream,
        from,
        to,
        upstream_set: publishes && upstream_error.is_none(),
        upstream_error: upstream_error.map(|e| e.to_string()),
    })
}

/// Make `dst` on `remote` the upstream of `branch`, with what `git push --set-upstream` writes. `git
/// branch --set-upstream-to` refuses a branch that the remote's fetch setting leaves out.
fn track(
    root: &Path,
    branch: &str,
    remote: &str,
    dst: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let rebases = config_value(root, &["config", "--get", "branch.autoSetupRebase"], opts)?;
    let mut values = vec![("remote", remote), ("merge", dst)];
    if matches!(rebases.as_deref(), Some("always" | "remote")) {
        values.push(("rebase", "true"));
    }
    for (name, value) in values {
        let key = format!("branch.{branch}.{name}");
        write_step(&["config", "--replace-all", &key, value], root, opts)?;
    }
    Ok(())
}

/// Look before a push of my `branch` at `local`. Commits that the upstream behind `tracking` or another
/// branch dropped are `Rewritten`. Returns the upstream as last fetched, `None` when `publishes` and the
/// server has none yet; a branch that lacks its tip is `Rejected`. Asks the server only when its default
/// branch excuses a drop.
#[allow(clippy::too_many_arguments)] // one step of the push, split off for its length
fn checked(
    root: &Path,
    remote: &str,
    tracking: &str,
    publishes: bool,
    branch: &str,
    local: &str,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<Option<Team>, SyncError> {
    let own = match verify(root, &format!("{tracking}^{{commit}}"), opts)? {
        Some(tip) => Some(team_tips::team(
            root,
            remote,
            tracking.to_owned(),
            tip,
            opts,
        )?),
        None if publishes => None,
        None => return Err(failed(format!("{tracking} does not name a commit"))),
    };
    let looked = team_tips::look(root, remote, local, own.as_ref(), Excuses::Count, opts)?;
    if let Some(found) = looked.found {
        return Err(team_tips::refusal(
            root,
            remote,
            &found,
            own.as_ref(),
            branch,
            local,
            opts,
        ));
    }
    // A leased push would overwrite what the branch lacks. Another server's tip is not known here,
    // so there git itself refuses.
    if let Some(own) = &own
        && !own.two_servers
        && !team_tips::holds(root, local, &own.tip, opts)?
    {
        return Err(SyncError::Rejected {
            reason: "non-fast-forward".to_owned(),
            stderr: String::new(),
        });
    }
    if let Some(main) = &looked.held_by {
        still_main(root, remote, main, cancel, opts)?;
    }
    Ok(own)
}

/// Refuse unless the server's default branch is still `main`, at the commit that was last fetched: it
/// may have dropped the same commits since then.
fn still_main(
    root: &Path,
    remote: &str,
    main: &Team,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let args = [
        "-c",
        "http.followRedirects=false",
        "ls-remote",
        "--symref",
        "--",
        remote,
        "HEAD",
    ];
    let answer = match git_stream_capture(&args, root, opts, cancel, &mut |_| {}) {
        Ok(done) if done.success => done.stdout,
        Ok(done) => return Err(failed(redact_url(&done.text()))),
        Err(StreamError::Io(e)) => return Err(SyncError::Io(e)),
        Err(StreamError::Cancelled { .. }) => return Err(SyncError::Cancelled),
    };
    let Some((branch, tip)) = remote_head(&answer) else {
        return Err(failed(format!(
            "The server doesn't say which branch is the main branch of {remote}. Nothing was sent. Run \
             this in the collection's folder, then push again:\n\
             git fetch --prune {remote}\n\
             If that doesn't help, the main branch has to be set on the server."
        )));
    };
    if team_tips::fetched_to(root, remote, branch, &main.tracking, opts)? {
        return match tip == main.tip {
            true => Ok(()),
            false => Err(SyncError::Rejected {
                reason: "fetch first".to_owned(),
                stderr: String::new(),
            }),
        };
    }
    // Not `Rewritten`: team sync would pull, find nothing and push again without end. The fetch comes
    // first, since `set-head` takes only a branch that is known here.
    Err(failed(format!(
        "The main branch of {remote} is another one now. Nothing was sent. Run these two commands in \
         the collection's folder, then push again:\n\
         git fetch --prune {remote}\n\
         git remote set-head {remote} --auto"
    )))
}

/// The full name of the server's default branch and its commit in what `ls-remote --symref` printed for
/// `HEAD`, which also matches branches that end in it.
fn remote_head(answer: &str) -> Option<(&str, &str)> {
    let head = || {
        let named = answer.lines().filter_map(|line| line.split_once('\t'));
        named.filter(|(_, name)| *name == "HEAD").map(|(is, _)| is)
    };
    let branch = head().find_map(|is| is.strip_prefix("ref: "))?;
    let tip = head().find(|is| !is.starts_with("ref: "))?;
    Some((branch, tip))
}

/// The flag and summary of the one ref line in `push --porcelain` output: the line whose second
/// byte is a tab. The `To` and tracking lines are skipped.
fn porcelain_ref(stdout: &str) -> Option<(char, &str)> {
    let line = stdout
        .lines()
        .find(|l| l.as_bytes().get(1) == Some(&b'\t'))?;
    let flag = line.chars().next()?;
    let summary = line.splitn(3, '\t').nth(2)?;
    Some((flag, summary.trim()))
}

/// The parenthesized reason after a rejection summary's status, such as `fetch first` in
/// `[rejected] (fetch first)`; the whole summary when there is none.
fn rejection_reason(summary: &str) -> &str {
    // The reason may hold parentheses itself, so read from the first `(` after the bracketed
    // status to the final `)`.
    let after = summary.find(']').map_or(0, |close| close + 1);
    let Some(open) = summary[after..].find('(') else {
        return summary;
    };
    let inner = &summary[after + open + 1..];
    inner.strip_suffix(')').unwrap_or(inner)
}

/// A push stopped by the cancel flag. A killed git may have left the tracking-ref lock, and a held
/// config lock is in the way of setting the upstream; report the first one still held and never delete
/// it.
fn killed_push(
    root: &Path,
    tracking: &str,
    set_upstream: bool,
    killed: bool,
    opts: &GitOptions,
) -> SyncError {
    if !killed {
        return SyncError::Cancelled;
    }
    let mut names = vec![format!("{tracking}.lock")];
    if set_upstream {
        names.push("config.lock".to_owned());
    }
    run::git_paths(root, opts, &names)
        .and_then(|paths| paths.into_iter().find(|lock| lock.exists()))
        .map_or(SyncError::Cancelled, |lock| SyncError::Busy { lock })
}

/// Refuse anything but the name of a configured remote, so a URL, path or option never reaches
/// git as one.
fn configured_remote(root: &Path, remote: &str, opts: &GitOptions) -> Result<(), SyncError> {
    if remote.is_empty() || remote.starts_with('-') {
        return Err(failed("invalid remote name".to_owned()));
    }
    let configured = branch::remotes(root, opts).map_err(from_git)?;
    if !configured.iter().any(|name| name == remote) {
        return Err(failed(format!(
            "{} is not a configured remote",
            redact_url(remote)
        )));
    }
    Ok(())
}

/// The first lock a move of `branch` and its files would need that some other process already
/// holds; without a branch only the index and HEAD count. `None` only when none of the locks is
/// there: the error, git's or the disk's, means that nobody can tell.
pub(super) fn known_lock(
    root: &Path,
    branch: Option<&str>,
    opts: &GitOptions,
) -> Result<Option<PathBuf>, String> {
    let names = lock_names(branch);
    let locks = run::git_paths(root, opts, &names)
        .filter(|locks| locks.len() == names.len())
        .ok_or("git did not say where its locks are")?;
    for lock in locks {
        match lock.try_exists() {
            Ok(true) => return Ok(Some(lock)),
            Ok(false) => {}
            Err(e) => return Err(format!("{} cannot be looked up: {e}", lock.display())),
        }
    }
    Ok(None)
}

fn lock_names(branch: Option<&str>) -> Vec<String> {
    let mut names = vec!["index.lock".to_owned(), "HEAD.lock".to_owned()];
    names.extend(branch.map(|name| format!("refs/heads/{name}.lock")));
    names
}

/// Why a failed fast-forward failed. Staged changes come first: a late lock refusal also
/// leaves the checkout half written, and that is what the user must know about.
pub(super) fn merge_failed(
    root: &Path,
    upstream: &str,
    stderr: &str,
    opts: &GitOptions,
) -> SyncError {
    let staged = run::git(&["diff", "--cached", "--quiet"], root, opts)
        .is_ok_and(|out| out.status.code() == Some(1));
    if staged {
        return SyncError::Partial {
            upstream: upstream.to_owned(),
            stderr: redact_url(stderr),
        };
    }
    match run::refused_lock(stderr, root) {
        Some(lock) => SyncError::Busy { lock },
        None => failed(redact_url(stderr)),
    }
}

/// The branch HEAD is on; exit 1 from `symbolic-ref -q` means HEAD is detached.
pub(super) fn current_branch(root: &Path, opts: &GitOptions) -> Result<String, SyncError> {
    let args = ["symbolic-ref", "-q", "HEAD"];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    if out.status.code() == Some(1) {
        return Err(SyncError::Detached);
    }
    if !out.status.success() {
        return Err(from_git(out.failed(&args)));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    match text.trim_end_matches('\n').strip_prefix("refs/heads/") {
        Some(name) if !name.is_empty() => Ok(name.to_owned()),
        _ => Err(failed(format!("HEAD points at {}", text.trim()))),
    }
}

/// The full id `name` resolves to, `None` when there is no such name. A git that fails is an error.
pub(super) fn verify(
    root: &Path,
    name: &str,
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    let args = ["rev-parse", "--verify", "-q", name];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    match out.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())),
        Some(1) => Ok(None),
        _ => Err(from_git(out.failed(&args))),
    }
}

/// A branch's upstream as git configures it.
pub(super) struct UpstreamRef {
    pub(super) remote: String,
    /// The remote-tracking ref, such as `refs/remotes/origin/main`.
    pub(super) tracking: String,
    /// The branch on the remote, such as `refs/heads/main`.
    pub(super) remote_ref: String,
    /// `<remote>/<branch>`, such as `origin/main`.
    pub(super) name: String,
    /// Whether the remote-tracking ref no longer exists.
    pub(super) gone: bool,
}

/// The upstream of `branch`. A branch with no upstream, or one that tracks a local branch, has
/// none.
pub(super) fn upstream_of(
    root: &Path,
    branch: &str,
    opts: &GitOptions,
) -> Result<UpstreamRef, SyncError> {
    let full = format!("refs/heads/{branch}");
    let format = "--format=%(refname)%00%(upstream)%00%(upstream:remotename)%00\
                  %(upstream:remoteref)%00%(upstream:track)";
    let text = lines(root, &["for-each-ref", format, &full], opts).map_err(from_git)?;
    // The pattern also matches refs below `full`, so only the exact refname counts.
    let fields: Vec<&str> = text
        .lines()
        .map(|l| l.split('\0').collect::<Vec<_>>())
        .find(|f| f.first() == Some(&full.as_str()))
        .unwrap_or_default();
    let field = |i: usize| fields.get(i).copied().unwrap_or("");
    let (tracking, remote, remote_ref, track) = (field(1), field(2), field(3), field(4));
    if tracking.is_empty() || remote.is_empty() || remote == "." {
        return Err(SyncError::NoUpstream {
            branch: branch.to_owned(),
            gone: None,
        });
    }
    let name = remote_ref.strip_prefix("refs/heads/").unwrap_or(remote_ref);
    Ok(UpstreamRef {
        remote: remote.to_owned(),
        tracking: tracking.to_owned(),
        remote_ref: remote_ref.to_owned(),
        name: format!("{remote}/{name}"),
        gone: track == "[gone]",
    })
}

/// Commits only on `full` (ahead) and only on `oid` (behind).
pub(super) fn counts(
    root: &Path,
    full: &str,
    oid: &str,
    opts: &GitOptions,
) -> Result<(usize, usize), SyncError> {
    let range = format!("{full}...{oid}");
    let text =
        lines(root, &["rev-list", "--left-right", "--count", &range], opts).map_err(from_git)?;
    let mut parts = text.split_whitespace().map(str::parse::<usize>);
    match (parts.next(), parts.next()) {
        (Some(Ok(ahead)), Some(Ok(behind))) => Ok((ahead, behind)),
        _ => Err(failed(format!(
            "unexpected rev-list output: {}",
            text.trim()
        ))),
    }
}

pub(super) fn failed(stderr: String) -> SyncError {
    SyncError::Failed { stderr }
}

/// A [`GitError`] as a sync error: I/O and a held lock keep their kind, everything else carries
/// its text.
pub(super) fn from_git(e: GitError) -> SyncError {
    match e {
        GitError::Io(e) => SyncError::Io(e),
        GitError::Busy { lock } => SyncError::Busy { lock },
        GitError::NotRemoved { path, why } => SyncError::NotRemoved { path, why },
        other => failed(redact_url(&other.to_string())),
    }
}

pub(super) fn from_switch(e: SwitchError) -> SyncError {
    match e {
        SwitchError::Dirty => SyncError::Dirty,
        SwitchError::Busy { lock } => SyncError::Busy { lock },
        SwitchError::NotRemoved { path, why } => SyncError::NotRemoved { path, why },
        SwitchError::Failed { stderr } => SyncError::Failed { stderr },
        e @ (SwitchError::WouldOverwrite { .. }
        | SwitchError::RepositoryInTheWay { .. }
        | SwitchError::SubmoduleInTheWay { .. }) => failed(e.to_string()),
        SwitchError::Io(e) => SyncError::Io(e),
    }
}

pub(super) fn from_fetch(e: FetchError) -> SyncError {
    match e {
        FetchError::Cancelled => SyncError::Cancelled,
        FetchError::Busy { lock } => SyncError::Busy { lock },
        FetchError::Failed { stderr } => SyncError::Failed { stderr },
        FetchError::Io(e) => SyncError::Io(e),
    }
}

#[cfg(test)]
mod tests {
    use super::{rejection_reason, remote_head};

    #[test]
    fn the_servers_head_is_told_from_branches_that_end_in_it() {
        let own = "ref: refs/heads/main\tHEAD\n1a\tHEAD\n";
        let other = "ref: refs/heads/x\trefs/remotes/a/HEAD\n2b\trefs/heads/a/HEAD\n";
        let main = Some(("refs/heads/main", "1a"));
        assert_eq!(remote_head(own), main);
        assert_eq!(remote_head(&format!("{own}{other}")), main);
        assert_eq!(remote_head(&format!("{other}{own}")), main);
        // No commit is checked out by a branch there, or the server names none.
        for none in ["", other, "1a\tHEAD\n", "ref: refs/heads/main\tHEAD\n"] {
            assert_eq!(remote_head(none), None, "{none:?}");
        }
    }

    #[test]
    fn a_rejection_reason_keeps_nested_parentheses() {
        assert_eq!(
            rejection_reason("[remote rejected] (declined (policy))"),
            "declined (policy)"
        );
        assert_eq!(rejection_reason("[rejected] (fetch first)"), "fetch first");
    }

    #[test]
    fn a_rejection_reason_without_brackets_is_read_from_the_first_parenthesis() {
        assert_eq!(rejection_reason("(a (b) c)"), "a (b) c");
        assert_eq!(rejection_reason("no reason"), "no reason");
    }
}
