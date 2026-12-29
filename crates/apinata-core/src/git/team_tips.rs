//! What the team's branches have been: the tips each one had, and the commits of mine that a
//! replaced history no longer holds.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::branch::lines;
use super::sync::{failed, from_git};
use super::{GitOptions, SyncError, run};

/// How many ids one `merge-base` call takes: Windows ends a command line at about 32,000 characters.
const PART: usize = 400;

/// Where the last tip that my branch and the team's agreed on is noted, one ref for each branch.
const NOTES: &str = "refs/apinata/team/";

/// Where the commits a replaced history dropped are kept.
const KEPT: &str = "refs/apinata/rewritten/";

/// A git command that takes dropped commits out of the checked-out branch, with full ids.
/// Displayed, it is the command line with 12 digits of each id.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WayOut {
    /// `git rebase --onto <onto> <from>`: my own commits go on `onto`.
    Rebase {
        /// Where they go.
        onto: String,
        /// The commit they come after.
        from: String,
        /// Whether a merge is among them; a rebase leaves out what was changed inside one.
        merges: bool,
    },
}

impl fmt::Display for WayOut {
    // Commits only, never a branch: a name from the server may hold what a shell would run.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WayOut::Rebase { onto, from, .. } => {
                write!(f, "git rebase --onto {} {}", short(onto), short(from))
            }
        }
    }
}

/// The first 12 digits of the commit id `id`.
fn short(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}

/// A team branch as last fetched: the full tracking ref, the name without the remote, the commit.
pub(super) struct Team {
    pub(super) tracking: String,
    pub(super) name: String,
    pub(super) tip: String,
}

/// The part of our own refs' names that stands for the tracking ref `tracking`.
fn hash(tracking: &str) -> String {
    crate::digest::hex(&Sha256::digest(tracking.as_bytes())[..8])
}

/// The last commits that `local` shares with an earlier tip of one of `of` and that no tip in
/// `present` holds. Empty when nothing was dropped.
pub(super) fn dropped(
    root: &Path,
    local: &str,
    of: &[Team],
    present: &[Team],
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    dropped_by(root, local, of, present, PART, opts)
}

/// [`dropped`] with at most `part` ids in one `merge-base` call.
fn dropped_by(
    root: &Path,
    local: &str,
    of: &[Team],
    present: &[Team],
    part: usize,
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    let known = known_tips(root, of, opts)?;
    if known.is_empty() {
        return Ok(Vec::new());
    }
    // The list goes by commit dates. When clocks disagree it can hold too much, never too little, so
    // an empty one is an answer and anything else is settled by `merge-base`.
    let mut input = known.join("\n");
    for team in present {
        input.push_str("\n^");
        input.push_str(&team.tip);
    }
    let listed = answer(
        root,
        &["rev-list", "--ignore-missing", "--stdin"],
        input,
        opts,
    )?;
    let listed: HashSet<&str> = listed.lines().collect();
    if listed.is_empty() {
        return Ok(Vec::new());
    }
    let present: Vec<String> = present.iter().map(|team| team.tip.clone()).collect();
    let mut last = Vec::new();
    for commit in shared(root, local, &known, part, opts)? {
        if listed.contains(commit.as_str())
            && !shared(root, &commit, &present, part, opts)?.contains(&commit)
        {
            last.push(commit);
        }
    }
    independent(root, last, opts)
}

/// `commits` without those that another one of them holds.
fn independent(
    root: &Path,
    commits: Vec<String>,
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    if commits.len() < 2 {
        return Ok(commits);
    }
    let mut args = vec!["merge-base", "--independent"];
    args.extend(commits.iter().map(String::as_str));
    let text = lines(root, &args, opts).map_err(from_git)?;
    Ok(text.lines().map(str::to_owned).collect())
}

/// The last commits that `commit` shares with any of `ids`, at most `part` of them in one call. With
/// several calls, older ones can be among them. It holds `commit` itself when one of `ids` does.
fn shared(
    root: &Path,
    commit: &str,
    ids: &[String],
    part: usize,
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    let mut found: Vec<String> = Vec::new();
    for ids in ids.chunks(part) {
        let mut args = vec!["merge-base", "--all", commit];
        args.extend(ids.iter().map(String::as_str));
        let out = run::git(&args, root, opts).map_err(from_git)?;
        match out.status.code() {
            Some(0) => {}
            // Nothing in common.
            Some(1) => continue,
            _ => return Err(from_git(out.failed(&args))),
        }
        for id in String::from_utf8_lossy(&out.stdout).lines() {
            if !found.iter().any(|known| known == id) {
                found.push(id.to_owned());
            }
        }
    }
    Ok(found)
}

/// Every tip that the branches `of` are known to have had, each once.
fn known_tips(root: &Path, of: &[Team], opts: &GitOptions) -> Result<Vec<String>, SyncError> {
    // Without a ref, git would read the log of HEAD.
    if of.is_empty() {
        return Ok(Vec::new());
    }
    let mut tips = Vec::new();
    let refs: String = of.iter().map(|t| format!("{}\n", t.tracking)).collect();
    let args = [
        "log",
        "-g",
        "--stdin",
        "--no-show-signature",
        "--format=%H%x00%gD",
    ];
    let mut logged: Vec<String> = Vec::new();
    for line in answer(root, &args, refs, opts)?.lines() {
        let Some((id, entry)) = line.split_once('\0') else {
            return Err(failed(format!("unexpected log output: {line}")));
        };
        tips.push(id.to_owned());
        let name = entry.split_once("@{").map_or(entry, |(name, _)| name);
        if logged.last().is_none_or(|last| last != name) {
            logged.push(name.to_owned());
        }
    }
    // The log's oldest entry also says what the branch was before it, which no entry of its own
    // shows. Git stops at a ref with an empty log, so only those that printed something are asked.
    if !logged.is_empty() {
        let asked: String = logged
            .iter()
            .map(|name| format!("{name}@{{1980-01-01}}\n"))
            .collect();
        let args = ["cat-file", "--batch-check=%(objectname)"];
        let text = answer(root, &args, asked, opts)?;
        tips.extend(text.lines().filter(|l| is_id(l)).map(str::to_owned));
    }
    let hashes: HashSet<String> = of.iter().map(|team| hash(&team.tracking)).collect();
    let args = ["for-each-ref", "--format=%(objectname) %(refname)"];
    let ours = lines(root, &[&args[..], &[NOTES, KEPT]].concat(), opts).map_err(from_git)?;
    for (id, name) in ours.lines().filter_map(|l| l.split_once(' ')) {
        let of_team = match name.strip_prefix(NOTES) {
            Some(hash) => hashes.contains(hash),
            None => kept_team(name).is_some_and(|hash| hashes.contains(hash)),
        };
        if of_team {
            tips.push(id.to_owned());
        }
    }
    let mut seen = HashSet::new();
    tips.retain(|id| seen.insert(id.clone()));
    Ok(tips)
}

/// The hash in `name` when it is the kept tip of a team, `None` for any other ref.
fn kept_team(name: &str) -> Option<&str> {
    let (hash, rest) = name.strip_prefix(KEPT)?.split_once('/')?;
    rest.ends_with("/team").then_some(hash)
}

/// Whether `text` is a commit id and not the zeros git writes for none.
fn is_id(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_hexdigit())
        && text.bytes().any(|b| b != b'0')
}

/// What git prints for `args` with `input` on its stdin.
fn answer(
    root: &Path,
    args: &[&str],
    input: String,
    opts: &GitOptions,
) -> Result<String, SyncError> {
    let out = run::git_input(args, input.into_bytes(), root, opts).map_err(from_git)?;
    if !out.status.success() {
        return Err(from_git(out.failed(args)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The error for my `branch` at `local`, with the rebase after the first of `bases`.
pub(super) fn refusal(
    root: &Path,
    team: &Team,
    branch: &str,
    local: &str,
    bases: Vec<String>,
    opts: &GitOptions,
) -> SyncError {
    let from = bases.first().cloned().unwrap_or_default();
    let merges = match has_merges(root, &from, local, opts) {
        Ok(merges) => merges,
        Err(e) => return e,
    };
    SyncError::Rewritten {
        branch: team.name.clone(),
        local: branch.to_owned(),
        way: Box::new(WayOut::Rebase {
            onto: team.tip.clone(),
            from,
            merges,
        }),
        bases,
    }
}

/// Whether a merge is among the commits that `local` has after `base`.
fn has_merges(root: &Path, base: &str, local: &str, opts: &GitOptions) -> Result<bool, SyncError> {
    let range = format!("{base}..{local}");
    let args = ["rev-list", "--merges", "--max-count=1", &range];
    Ok(!lines(root, &args, opts).map_err(from_git)?.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testbed::Bed;

    const MAIN: &str = "refs/remotes/origin/main";

    /// The team's branch at `tip`, as a fetch leaves it.
    fn fetched(bed: &Bed, tip: &str) -> Team {
        bed.git(&["update-ref", "-m", "fetch", MAIN, tip]);
        Team {
            tracking: MAIN.to_owned(),
            name: "main".to_owned(),
            tip: tip.to_owned(),
        }
    }

    /// One commit after the other on the checked-out branch. Each number is what the clock of its
    /// author showed, in seconds after a fixed time.
    fn line(bed: &mut Bed, clocks: &[u64]) -> Vec<String> {
        let mut made = Vec::new();
        for (n, clock) in clocks.iter().enumerate() {
            let date = format!("{} +0000", 1_700_000_000 + clock);
            bed.opts = bed.opts.clone().env("GIT_COMMITTER_DATE", date);
            made.push(bed.commit(&[("n", Some(n.to_string().as_str()))]));
        }
        made
    }

    #[test]
    fn dropped_commits_are_found_when_clocks_disagree() {
        let mut bed = Bed::new();
        let clocks = [0, 86754, 86788, 87495, 87633, 87876, 88434, 88533, 3390];
        let c = line(&mut bed, &clocks);
        fetched(&bed, &c[8]);
        let team = [fetched(&bed, &c[5])];
        let got = dropped(&bed.root, &c[6], &team, &team, &bed.opts).unwrap();
        assert_eq!(got, [c[6].as_str()]);
    }

    /// The first commit is dated after all others, and I am still at it or up to date.
    #[test]
    fn a_clock_that_ran_ahead_is_no_rewrite() {
        let mut bed = Bed::new();
        let c = line(&mut bed, &[86400, 60, 120, 180, 240, 300, 360, 420, 480]);
        fetched(&bed, &c[0]);
        let team = [fetched(&bed, &c[8])];
        for local in [&c[0], &c[8]] {
            let got = dropped(&bed.root, local, &team, &team, &bed.opts).unwrap();
            assert!(got.is_empty(), "{got:?}");
        }
    }

    /// I merged two old histories, so one call alone finds only one of the two commits.
    #[test]
    fn many_old_tips_are_asked_in_parts() {
        let bed = Bed::new();
        let a = bed.commit(&[("a", Some("a"))]);
        let below = bed.commit(&[("below", Some("b"))]);
        let x = bed.commit(&[("x", Some("x"))]);
        bed.git(&["switch", "-q", "-c", "side", &a]);
        let y = bed.commit(&[("y", Some("y"))]);
        bed.git(&["merge", "-q", "-m", "both", &x]);
        for tip in [&below, &y, &x] {
            fetched(&bed, tip);
        }
        let team = [fetched(&bed, &a)];
        let mut want = [x, y];
        want.sort();
        for part in [1, 2, 400] {
            let got = dropped_by(&bed.root, &bed.head(), &team, &team, part, &bed.opts);
            let mut got = got.unwrap();
            got.sort();
            assert_eq!(got, want, "{part} in a call");
        }
    }
}
