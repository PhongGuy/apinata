//! What the team's branches have been: the tips each one had, and the commits of mine that a
//! replaced history no longer holds.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::branch::{self, lines};
use super::own_files::lost_to_a_command;
use super::rebase::write_step;
use super::renames::is_ancestor;
use super::sync::{current_branch, failed, from_git, upstream_of, verify};
use super::url::{RemoteHost, remote_host};
use super::{GitOptions, SyncError, run};

/// How many ids one `merge-base` call takes: Windows ends a command line at about 32,000 characters.
const PART: usize = 400;

/// Where the last tip that my branch and the team's agreed on is noted, one ref for each branch.
const NOTES: &str = "refs/apinata/team/";

/// Where the commits a replaced history dropped are kept.
const KEPT: &str = "refs/apinata/rewritten/";

/// Where the last tips from before a rewrite are kept while a local branch shares commits with them.
const DROPPED: &str = "refs/apinata/dropped/";

/// How long the kept commits stay, in seconds.
const KEEP_FOR: u64 = 90 * 24 * 60 * 60;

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
    /// `git reset --keep <to>`: the branch goes to `to`, and my commits are only kept aside.
    Reset {
        /// Where the branch goes.
        to: String,
    },
}

impl fmt::Display for WayOut {
    // Commits only, never a branch: a name from the server may hold what a shell would run.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WayOut::Rebase { onto, from, .. } => {
                write!(f, "git rebase --onto {} {}", short(onto), short(from))
            }
            WayOut::Reset { to } => write!(f, "git reset --keep {}", short(to)),
        }
    }
}

/// The first 12 digits of the commit id `id`.
fn short(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}

/// A team branch as last fetched: the full tracking ref, the name without the remote, the commit.
#[derive(Clone)]
pub(super) struct Team {
    pub(super) tracking: Vec<u8>,
    pub(super) name: String,
    pub(super) tip: String,
    /// Whether pushes go to another server than fetches; then only a fetch tells the team's tip.
    pub(super) two_servers: bool,
}

/// The branch behind `tracking` at `tip`; asks git for the addresses of `remote`.
pub(super) fn team(
    root: &Path,
    remote: &str,
    tracking: String,
    tip: String,
    opts: &GitOptions,
) -> Result<Team, SyncError> {
    let two_servers = two_servers(root, remote, opts)?;
    Ok(named_team(remote, tracking.into_bytes(), tip, two_servers))
}

fn named_team(remote: &str, tracking: Vec<u8>, tip: String, two_servers: bool) -> Team {
    let shown = String::from_utf8_lossy(&tracking);
    let name = shown
        .strip_prefix(&format!("refs/remotes/{remote}/"))
        .unwrap_or(&shown)
        .to_owned();
    Team {
        tracking,
        name,
        tip,
        two_servers,
    }
}

/// What was last fetched from a remote.
struct Fetched {
    branches: Vec<Team>,
    /// Refs that the remote's fetch setting takes from elsewhere, such as pull requests. They outlive
    /// a purge, so they say nothing about what a branch holds.
    others: Vec<Team>,
    /// The tracking ref of its default branch, `None` when that isn't known here.
    main: Option<Vec<u8>>,
}

impl Fetched {
    fn default_branch(&self) -> Option<&Team> {
        let main = self.main.as_ref()?;
        self.branches.iter().find(|team| team.tracking == *main)
    }
}

fn fetched_from(root: &Path, remote: &str, opts: &GitOptions) -> Result<Fetched, SyncError> {
    let below = format!("refs/remotes/{remote}/");
    let format = "--format=%(objectname)%00%(refname)%00%(symref)";
    let text = answer(root, &["for-each-ref", format, &below], Vec::new(), opts)?;
    let mut fetched = Fetched {
        branches: Vec::new(),
        others: Vec::new(),
        main: None,
    };
    // A remote that was never fetched may lack an address too, and has nothing to say.
    if text.is_empty() {
        return Ok(fetched);
    }
    let two_servers = two_servers(root, remote, opts)?;
    let setting = FetchSetting::read(root, remote, opts)?;
    for line in rows(&text) {
        let [tip, name, symref] = line.split(|&b| b == 0).collect::<Vec<_>>()[..] else {
            return Err(unexpected("for-each-ref", line));
        };
        let tip = String::from_utf8_lossy(tip).into_owned();
        // `origin/HEAD` only points at another branch, the default one.
        if symref.is_empty() {
            let team = named_team(remote, name.to_vec(), tip, two_servers);
            match setting.takes_a_branch(name) {
                true => fetched.branches.push(team),
                false => fetched.others.push(team),
            }
        } else if name == format!("{below}HEAD").as_bytes() {
            fetched.main = Some(symref.to_vec());
        }
    }
    Ok(fetched)
}

/// The `fetch` values of a remote.
struct FetchSetting {
    /// What is taken, and the ref here that it goes to.
    takes: Vec<(Vec<u8>, Vec<u8>)>,
    leaves_out: Vec<Vec<u8>>,
}

impl FetchSetting {
    fn read(root: &Path, remote: &str, opts: &GitOptions) -> Result<FetchSetting, SyncError> {
        let key = format!("remote.{remote}.fetch");
        let args = ["config", "-z", "--get-all", &key];
        let out = run::git(&args, root, opts).map_err(from_git)?;
        // Exit 1 is no value at all.
        if !matches!(out.status.code(), Some(0 | 1)) {
            return Err(from_git(out.failed(&args)));
        }
        let (mut takes, mut leaves_out) = (Vec::new(), Vec::new());
        for value in out.stdout.split(|&b| b == 0) {
            if let Some(left_out) = value.strip_prefix(b"^") {
                leaves_out.push(left_out.to_vec());
            } else if let Some(colon) = value.iter().position(|&b| b == b':') {
                let from = value[..colon].strip_prefix(b"+").unwrap_or(&value[..colon]);
                takes.push((from.to_vec(), value[colon + 1..].to_vec()));
            }
        }
        Ok(FetchSetting { takes, leaves_out })
    }

    /// Whether the ref `name` here comes from a branch there. `origin/*` also matches what a second
    /// value puts at `origin/pr/*`, so nothing else may lead to it.
    fn takes_a_branch(&self, name: &[u8]) -> bool {
        let left_out = |from: &[u8]| {
            let mut patterns = self.leaves_out.iter();
            patterns.any(|pattern| through(pattern, pattern, from).is_some())
        };
        let from = self
            .takes
            .iter()
            .filter_map(|(from, to)| through(to, from, name));
        let mut from = from.filter(|from| !left_out(from)).peekable();
        from.peek().is_some() && from.all(|from| is_a_branch(&from))
    }
}

/// Whether a fetch from `remote` puts `branch`, a full name there, at the ref `tracking` here.
pub(super) fn fetched_to(
    root: &Path,
    remote: &str,
    branch: &str,
    tracking: &[u8],
    opts: &GitOptions,
) -> Result<bool, SyncError> {
    let setting = FetchSetting::read(root, remote, opts)?;
    // The setting may write a branch in any of the forms that git knows it by.
    let names = ["", "refs/", "refs/heads/"].map(|left_out| branch.strip_prefix(left_out));
    let leads_there = |(from, to): &(Vec<u8>, Vec<u8>)| {
        let mut names = names.iter().flatten();
        names.any(|name| through(from, to, name.as_bytes()).as_deref() == Some(tracking))
    };
    Ok(setting.takes.iter().any(leads_there))
}

/// What `name`, matched by `pattern`, is in `other`: a `*` is the same text in both.
fn through(pattern: &[u8], other: &[u8], name: &[u8]) -> Option<Vec<u8>> {
    let star = |text: &[u8]| text.iter().position(|&b| b == b'*');
    let Some(at) = star(pattern) else {
        return (pattern == name).then(|| other.to_vec());
    };
    let text = name.strip_prefix(&pattern[..at])?;
    let text = text.strip_suffix(&pattern[at + 1..])?;
    let at = star(other)?;
    Some([&other[..at], text, &other[at + 1..]].concat())
}

/// Whether a fetch takes `from` from the branches; git also knows them by a shorter name.
fn is_a_branch(from: &[u8]) -> bool {
    let short = !from.contains(&b'/') && from != b"HEAD";
    short || from.starts_with(b"refs/heads/") || from.starts_with(b"heads/")
}

/// Whether any push to `remote` goes to another server than the one that is fetched from.
fn two_servers(root: &Path, remote: &str, opts: &GitOptions) -> Result<bool, SyncError> {
    let get = ["remote", "get-url", "--all"];
    let fetch = lines(root, &[&get[..], &["--", remote]].concat(), opts).map_err(from_git)?;
    let push = [&get[..], &["--push", "--", remote]].concat();
    let push = lines(root, &push, opts).map_err(from_git)?;
    let fetch = fetch.lines().next().unwrap_or("");
    Ok(push.lines().any(|push| !one_server(fetch, push)))
}

/// Whether the address `push` leads to the same server and repository as `fetch`.
pub(super) fn one_server(fetch: &str, push: &str) -> bool {
    let (RemoteHost::Host(from), RemoteHost::Host(to)) = (remote_host(fetch), remote_host(push))
    else {
        return bare(fetch) == bare(push);
    };
    let (a, b) = (Address::read(fetch), Address::read(push));
    // Two schemes of one server never share a port.
    from == to && a.path == b.path && (a.scheme != b.scheme || a.port == b.port)
}

/// An address or path without the slash and the `.git` at its end.
fn bare(text: &str) -> &str {
    let text = text.trim_end_matches('/');
    text.strip_suffix(".git").unwrap_or(text)
}

/// What `remote_host` leaves out of a remote's address.
struct Address<'a> {
    scheme: String,
    port: Option<&'a str>,
    path: &'a str,
}

impl<'a> Address<'a> {
    fn read(url: &'a str) -> Address<'a> {
        let url = url.trim();
        let path = |text: &'a str| bare(text.trim_start_matches('/'));
        let Some((scheme, rest)) = url.split_once("://") else {
            // `user@host:path`, where a bracketed host holds colons of its own.
            let colon = url.find(':').unwrap_or(0);
            let colon = match url[..colon].contains('[') {
                true => url.find("]:").map_or(colon, |end| end + 1),
                false => colon,
            };
            return Address {
                scheme: "ssh".to_owned(),
                port: None,
                path: path(url[colon..].trim_start_matches(':')),
            };
        };
        let (authority, rest) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next().unwrap_or("");
        let after = host.rsplit(']').next().unwrap_or("");
        let scheme = scheme.to_ascii_lowercase();
        let usual = match scheme.as_str() {
            "ssh" => "22",
            "https" => "443",
            "http" => "80",
            _ => "",
        };
        let port = after.split_once(':').map(|(_, port)| port);
        Address {
            scheme,
            port: port.filter(|port| *port != usual),
            path: path(rest),
        }
    }
}

/// The part of our own refs' names that stands for the tracking ref `tracking`.
fn hash(tracking: &[u8]) -> String {
    crate::digest::hex(&Sha256::digest(tracking)[..8])
}

/// What a look says.
pub(super) struct Looked {
    pub(super) found: Option<Found>,
    /// The default branch of my own upstream's remote, when it holds all that my upstream dropped.
    pub(super) held_by: Option<Team>,
}

/// The dropped commits that a look found.
pub(super) struct Found {
    /// The branch to name: my own upstream if it dropped something, else the first other one by name,
    /// those of the remote that is pushed to before the rest.
    pub(super) team: Team,
    /// Whether my own upstream dropped nothing.
    pub(super) other: bool,
    /// The last commits my branch shares with old histories, each after the tracking ref of a
    /// branch that dropped it.
    pub(super) bases: Vec<(Vec<u8>, String)>,
}

/// Whether a drop may be excused because the default branch of its own or another remote holds the
/// commits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Excuses {
    Count,
    /// For a step that gives commits new ids, or that may take them out: an excuse can end, and only
    /// the old ids tell then.
    Ignore,
}

/// Look for commits in `local` that were dropped: by `own`, the branch mine is tied to, by the
/// branches of `remote` together, or by those of another remote. No branch of either remote holds
/// these now. `remote` is the one that is pushed to. When `excuses` count, what `own` dropped doesn't
/// matter while `held_by` holds it, and what another branch dropped doesn't while the default branch
/// of another remote does, unless its own remote's default branch dropped it too. All of this goes by
/// the last fetch.
pub(super) fn look(
    root: &Path,
    remote: &str,
    local: &str,
    own: Option<&Team>,
    excuses: Excuses,
    opts: &GitOptions,
) -> Result<Looked, SyncError> {
    // My own upstream is asked by itself: together, a branch that still holds the commits hides them.
    let mut bases = Vec::new();
    if let Some(own) = own {
        let alone = std::slice::from_ref(own);
        for base in dropped(root, local, alone, alone, opts)? {
            bases.push((own.tracking.clone(), base));
        }
    }
    let mut here = fetched_from(root, remote, opts)?;
    // Only now: finding the drop also kept the old tips, which tell when this excuse is gone.
    let held_by = match own {
        Some(own) => holds_all(root, local, own, here.default_branch(), &bases, opts)?,
        None => None,
    };
    if held_by.is_some() && excuses == Excuses::Count {
        bases.clear();
    }
    let other = bases.is_empty();
    here.branches = with_own(here.branches, own);
    let mut remotes = vec![here];
    for name in other_remotes(root, remote, opts)? {
        let mut there = fetched_from(root, &name, opts)?;
        for team in &mut there.branches {
            team.name = format!("{name}/{}", team.name);
        }
        remotes.push(there);
    }
    // First without excuses and for every remote: this also keeps the old tips, for when an excuse is
    // gone. Which branch dropped what takes a call for each branch, so only the rest is asked for it.
    let mut any = false;
    for (at, asked) in remotes.iter().enumerate() {
        let present = present(&remotes, at);
        match other {
            true => any |= !dropped(root, local, &asked.branches, &present, opts)?.is_empty(),
            false => {
                dropped_together(root, local, &asked.branches, &present, &mut bases, opts)?;
            }
        }
    }
    if any {
        bases = not_excused(root, local, &remotes, excuses, opts)?;
    }
    let last = bases.iter().map(|(_, base)| base.clone()).collect();
    let last = independent(root, last, opts)?;
    // A later one from elsewhere can have commits below it that my own upstream never had, which are
    // not to be left out unasked. So what my own upstream dropped stays beside it.
    let mine = own.map(|own| own.tracking.as_slice());
    bases.retain(|(of, base)| last.contains(base) || Some(of.as_slice()) == mine);
    let team = match own {
        Some(own) if !other => Some(own),
        _ => remotes
            .iter()
            .flat_map(|remote| &remote.branches)
            .find(|team| bases.iter().any(|(tracking, _)| *tracking == team.tracking)),
    };
    let found = team.cloned().map(|team| Found { team, other, bases });
    Ok(Looked { found, held_by })
}

/// `main`, the default branch of the remote of `own`, when it holds all that `own` dropped, which ends
/// at `bases`. Not when a look has seen it drop any of that: it may only have it back by mistake.
fn holds_all(
    root: &Path,
    local: &str,
    own: &Team,
    main: Option<&Team>,
    bases: &[(Vec<u8>, String)],
    opts: &GitOptions,
) -> Result<Option<Team>, SyncError> {
    // What the server that is fetched from holds says nothing about another one.
    let main = main.filter(|_| !own.two_servers);
    let Some(main) = main.filter(|_| !bases.is_empty()) else {
        return Ok(None);
    };
    // By itself, which keeps its old tips: asked with the others, a branch that still holds the
    // commits would hide that this one dropped them.
    let alone = std::slice::from_ref(main);
    dropped(root, local, alone, alone, opts)?;
    let below = format!("{DROPPED}{}/", hash(&main.tracking));
    let args = ["for-each-ref", "--format=%(objectname)", &below];
    let old = lines(root, &args, opts).map_err(from_git)?;
    let old: Vec<String> = old.lines().map(str::to_owned).collect();
    for (_, base) in bases {
        if !holds(root, &main.tip, base, opts)? {
            return Ok(None);
        }
        for commit in shared(root, base, &old, PART, opts)? {
            if !holds(root, &own.tip, &commit, opts)? {
                return Ok(None);
            }
        }
    }
    Ok(Some(main.clone()))
}

/// The branches that say what the one of `remotes` at `at` still holds: its own, and those of the first
/// one, which is pushed to and already has what they hold.
fn present(remotes: &[Fetched], at: usize) -> Vec<Team> {
    let mut present = remotes[at].branches.clone();
    if at > 0 {
        present.extend_from_slice(&remotes[0].branches);
    }
    present
}

/// What the branches of `remotes` dropped, without what a branch lost after it was merged elsewhere:
/// the default branch of another remote holds that.
fn not_excused(
    root: &Path,
    local: &str,
    remotes: &[Fetched],
    excuses: Excuses,
    opts: &GitOptions,
) -> Result<Vec<(Vec<u8>, String)>, SyncError> {
    let count = excuses == Excuses::Count;
    let default = |remote: &Fetched| remote.default_branch().filter(|_| count).cloned();
    let defaults: Vec<Option<Team>> = remotes.iter().map(default).collect();
    let mut bases = Vec::new();
    for (at, asked) in remotes.iter().enumerate() {
        let mut present = present(remotes, at);
        // Without a known default branch, any of them could be the one that a purge was made in.
        let Some(main) = &defaults[at] else {
            dropped_together(root, local, &asked.branches, &present, &mut bases, opts)?;
            continue;
        };
        // By itself: asked together, a later drop that is excused would hide an earlier one that isn't.
        let alone = std::slice::from_ref(main);
        dropped_together(root, local, alone, &present, &mut bases, opts)?;
        let mut rest = asked.branches.clone();
        rest.retain(|team| team.tracking != main.tracking);
        let others = defaults.iter().enumerate().filter(|(n, _)| *n != at);
        present.extend(others.filter_map(|(_, main)| main.clone()));
        dropped_together(root, local, &rest, &present, &mut bases, opts)?;
    }
    Ok(bases)
}

/// Add to `bases` what the branches `of` dropped and no tip in `present` holds, each with the branch
/// that dropped it.
fn dropped_together(
    root: &Path,
    local: &str,
    of: &[Team],
    present: &[Team],
    bases: &mut Vec<(Vec<u8>, String)>,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let mut open = dropped(root, local, of, present, opts)?;
    open.retain(|id| !bases.iter().any(|(_, base)| base == id));
    for team in of {
        if open.is_empty() {
            break;
        }
        for base in dropped(root, local, std::slice::from_ref(team), present, opts)? {
            if let Some(at) = open.iter().position(|id| *id == base) {
                bases.push((team.tracking.clone(), open.swap_remove(at)));
            }
        }
    }
    match open.is_empty() {
        true => Ok(()),
        false => Err(failed(
            "The team's branches changed during the check. Try again.".to_owned(),
        )),
    }
}

/// The names of all remotes but `remote`.
fn other_remotes(root: &Path, remote: &str, opts: &GitOptions) -> Result<Vec<String>, SyncError> {
    let mut names = branch::remotes(root, opts).map_err(from_git)?;
    names.retain(|name| name != remote);
    Ok(names)
}

/// `teams` with `own` among them, which a remote may keep outside its usual place.
fn with_own(mut teams: Vec<Team>, own: Option<&Team>) -> Vec<Team> {
    if let Some(own) = own
        && !teams.iter().any(|team| team.tracking == own.tracking)
    {
        teams.push(own.clone());
    }
    teams
}

/// The last commits that `local` shares with an earlier tip of one of `of` and that no tip in
/// `present` holds. Empty when nothing was dropped.
fn dropped(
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
    let tips = ids(&known);
    let mut input = tips.join("\n");
    for team in present {
        input.push_str("\n^");
        input.push_str(&team.tip);
    }
    let args = ["rev-list", "--parents", "--ignore-missing", "--stdin"];
    let text = answer(root, &args, input.into_bytes(), opts)?;
    let mut listed: HashMap<String, Vec<String>> = HashMap::new();
    for line in String::from_utf8_lossy(&text).lines() {
        let mut ids = line.split(' ').map(str::to_owned);
        if let Some(id) = ids.next() {
            listed.insert(id, ids.collect());
        }
    }
    if listed.is_empty() {
        return Ok(Vec::new());
    }
    let present: Vec<String> = present.iter().map(|team| team.tip.clone()).collect();
    // What cannot be kept is still found below.
    let _ = keep_old(root, &known, &listed, &present, opts);
    let mut last = Vec::new();
    for commit in shared(root, local, &tips, part, opts)? {
        if listed.contains_key(&commit)
            && !shared(root, &commit, &present, part, opts)?.contains(&commit)
        {
            last.push(commit);
        }
    }
    let last = independent(root, last, opts)?;
    above_the_cut(root, last, &present, opts)
}

/// `commits` without those that a tip of `present` may hold below the place where a shallow clone was
/// cut: such a history says nothing about what the server dropped.
fn above_the_cut(
    root: &Path,
    commits: Vec<String>,
    present: &[String],
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    if commits.is_empty() {
        return Ok(commits);
    }
    let shallow = run::git_paths(root, opts, &["shallow"])
        .and_then(|paths| paths.into_iter().next())
        .ok_or_else(|| failed("git did not name its folder".to_owned()))?;
    let cut = match fs::read_to_string(shallow) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(commits),
        Err(e) => return Err(SyncError::Io(e)),
    };
    let cut: HashSet<&str> = cut.lines().collect();
    let mut kept = Vec::new();
    for commit in commits {
        let input = format!("{}\n^{commit}", present.join("\n"));
        let after = answer(root, &["rev-list", "--stdin"], input.into_bytes(), opts)?;
        if !String::from_utf8_lossy(&after)
            .lines()
            .any(|id| cut.contains(id))
        {
            kept.push(commit);
        }
    }
    Ok(kept)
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

/// A tip that a team's branch is known to have had.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Known {
    /// The [`hash`] of its tracking ref.
    of: String,
    id: String,
}

/// Every tip that the branches `of` are known to have had, each once for a branch.
fn known_tips(root: &Path, of: &[Team], opts: &GitOptions) -> Result<Vec<Known>, SyncError> {
    // Without a ref, git would read the log of HEAD.
    if of.is_empty() {
        return Ok(Vec::new());
    }
    let mut tips = logged_tips(root, of, opts)?;
    let hashes: HashSet<String> = of.iter().map(|team| hash(&team.tracking)).collect();
    let args = ["for-each-ref", "--format=%(objectname) %(refname)"];
    let args = [&args[..], &[NOTES, KEPT, DROPPED]].concat();
    let ours = lines(root, &args, opts).map_err(from_git)?;
    for (id, name) in ours.lines().filter_map(|l| l.split_once(' ')) {
        let of = name.strip_prefix(NOTES).or_else(|| kept_team(name));
        let of = of.or_else(|| Some(name.strip_prefix(DROPPED)?.split_once('/')?.0));
        if let Some(of) = of.filter(|of| hashes.contains(*of)) {
            tips.push(Known {
                of: of.to_owned(),
                id: id.to_owned(),
            });
        }
    }
    let mut seen = HashSet::new();
    tips.retain(|tip| seen.insert(tip.clone()));
    Ok(tips)
}

/// The commits of `known`, each once.
fn ids(known: &[Known]) -> Vec<String> {
    let mut seen = HashSet::new();
    let ids = known.iter().map(|tip| &tip.id);
    ids.filter(|id| seen.insert(*id)).cloned().collect()
}

/// Keep the last of the `known` tips whose dropped commits a local branch still shares: git forgets a
/// removed tip after a while, and the look needs it for as long as the branch lives. `listed` holds
/// the dropped commits with their parents. Best effort; the next look tries again.
fn keep_old(
    root: &Path,
    known: &[Known],
    listed: &HashMap<String, Vec<String>>,
    present: &[String],
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let mut input = String::new();
    for tip in present {
        input.push_str(&format!("^{tip}\n"));
    }
    let args = ["rev-list", "--branches", "--ignore-missing", "--stdin"];
    let mine = answer(root, &args, input.into_bytes(), opts)?;
    let mine = String::from_utf8_lossy(&mine);
    let shared: Vec<&str> = mine.lines().filter(|id| listed.contains_key(*id)).collect();
    if shared.is_empty() {
        return Ok(());
    }
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, parents) in listed {
        for parent in parents {
            children.entry(parent).or_default().push(id);
        }
    }
    let after = reached(shared, |id| children.get(id).cloned().unwrap_or_default());
    let parents_of = |id: &str| -> Vec<&str> {
        let parents = listed.get(id).into_iter().flatten();
        parents.map(String::as_str).collect()
    };
    let mut teams: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for tip in known.iter().filter(|tip| listed.contains_key(&tip.id)) {
        teams.entry(&tip.of).or_default().push(&tip.id);
    }
    let args = ["for-each-ref", "--format=%(refname) %(objectname)", DROPPED];
    let there = lines(root, &args, opts).map_err(from_git)?;
    let there: HashSet<(&str, &str)> = there
        .lines()
        .filter_map(|line| {
            let (name, id) = line.split_once(' ')?;
            Some((name.strip_prefix(DROPPED)?.split_once('/')?.0, id))
        })
        .collect();
    let mut input = String::new();
    for (of, tips) in teams {
        let below = reached(
            tips.iter().flat_map(|tip| parents_of(tip)).collect(),
            parents_of,
        );
        for tip in tips {
            if after.contains(tip) && !below.contains(tip) && !there.contains(&(of, tip)) {
                let name = format!("{DROPPED}{of}/{}-{}", now(), short(tip));
                input.push_str(&format!("create {name} {tip}\n"));
            }
        }
    }
    match input.is_empty() {
        true => Ok(()),
        false => update_refs(root, input, opts),
    }
}

/// `from` and everything that can be reached from there by `next`.
fn reached<'a>(from: Vec<&'a str>, next: impl Fn(&str) -> Vec<&'a str>) -> HashSet<&'a str> {
    let (mut found, mut open) = (HashSet::new(), from);
    while let Some(id) = open.pop() {
        if found.insert(id) {
            open.extend(next(id));
        }
    }
    found
}

/// Change all refs that `input` names, or none.
fn update_refs(root: &Path, input: String, opts: &GitOptions) -> Result<(), SyncError> {
    let args = ["update-ref", "--stdin"];
    let out = run::git_write_input(&args, input.into_bytes(), root, opts).map_err(from_git)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(from_git(out.failed(&args))),
    }
}

/// What git's own logs of the branches `of` say about the team's tips.
fn logged_tips(root: &Path, of: &[Team], opts: &GitOptions) -> Result<Vec<Known>, SyncError> {
    let mut tips = Vec::new();
    let mut refs = Vec::new();
    for team in of {
        refs.extend_from_slice(&team.tracking);
        refs.push(b'\n');
    }
    let args = [
        "log",
        "-g",
        "--stdin",
        "--no-show-signature",
        // Or a setting of the person's would write the names in another one.
        "--encoding=UTF-8",
        "--format=%H%x00%gD%x00%gs",
    ];
    let pushed_elsewhere: HashSet<&[u8]> = of
        .iter()
        .filter(|t| t.two_servers)
        .map(|t| t.tracking.as_slice())
        .collect();
    // Each ref that has a log, and whether its oldest entry came from the team's server. Git prints
    // the entries of all refs by date, so those of one ref need not follow each other.
    let mut logged: BTreeMap<Vec<u8>, bool> = BTreeMap::new();
    for line in rows(&answer(root, &args, refs, opts)?) {
        let [id, entry, why] = line.splitn(3, |&b| b == 0).collect::<Vec<_>>()[..] else {
            return Err(unexpected("log", line));
        };
        let end = entry.windows(2).position(|two| two == b"@{");
        let name = &entry[..end.unwrap_or(entry.len())];
        let theirs = !(pushed_elsewhere.contains(name) && why.starts_with(b"update by push"));
        if theirs {
            tips.push(Known {
                of: hash(name),
                id: String::from_utf8_lossy(id).into_owned(),
            });
        }
        logged.insert(name.to_vec(), theirs);
    }
    logged.retain(|_, theirs| *theirs);
    // The log's oldest entry also says what the branch was before it, which no entry of its own
    // shows. Git stops at a ref with an empty log, so only those that printed something are asked.
    if !logged.is_empty() {
        let mut asked = Vec::new();
        for name in logged.keys() {
            asked.extend_from_slice(name);
            asked.extend_from_slice(b"@{1980-01-01}\n");
        }
        let args = ["cat-file", "--batch-check=%(objectname)"];
        let text = answer(root, &args, asked, opts)?;
        // One line for each name.
        let ids = String::from_utf8_lossy(&text);
        for (name, id) in logged.keys().zip(ids.lines()).filter(|(_, id)| is_id(id)) {
            tips.push(Known {
                of: hash(name),
                id: id.to_owned(),
            });
        }
    }
    Ok(tips)
}

/// The lines of what git printed, as bytes: git takes any name for a branch, also one that is no
/// UTF-8.
fn rows(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|&b| b == b'\n').filter(|line| !line.is_empty())
}

fn unexpected(command: &str, line: &[u8]) -> SyncError {
    let line = String::from_utf8_lossy(line);
    failed(format!("unexpected {command} output: {line}"))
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
    input: Vec<u8>,
    opts: &GitOptions,
) -> Result<Vec<u8>, SyncError> {
    let out = run::git_input(args, input, root, opts).map_err(from_git)?;
    if !out.status.success() {
        return Err(from_git(out.failed(args)));
    }
    Ok(out.stdout)
}

/// Whether `local` holds the commit `tip`.
pub(super) fn holds(
    root: &Path,
    local: &str,
    tip: &str,
    opts: &GitOptions,
) -> Result<bool, SyncError> {
    if tip == local {
        return Ok(true);
    }
    let without = format!("^{local}");
    let args = ["rev-list", "--max-count=1", tip, &without];
    // Clocks that disagree can only make this list too long, so an empty one settles it.
    if lines(root, &args, opts).map_err(from_git)?.is_empty() {
        return Ok(true);
    }
    is_ancestor(root, tip, local, opts).map_err(from_git)
}

/// Keep the `base` that the branch behind `tracking` dropped and my tip `local`, once per pair. The
/// days of a pair that is there already start again.
pub(super) fn keep(
    root: &Path,
    tracking: &[u8],
    base: &str,
    local: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let below = format!("{KEPT}{}/", hash(tracking));
    let pair = format!("-{}-{}", short(local), short(base));
    let dirs = || -> Result<Vec<String>, SyncError> {
        let args = ["for-each-ref", "--format=%(refname)", &below];
        let text = lines(root, &args, opts).map_err(from_git)?;
        let names: HashSet<&str> = text.lines().collect();
        let dirs = names.iter().filter_map(|name| name.strip_suffix("/team"));
        let whole = dirs
            .filter(|dir| dir.ends_with(&pair) && names.contains(format!("{dir}/mine").as_str()));
        Ok(whole.map(str::to_owned).collect())
    };
    let old = dirs()?;
    // A time that is ahead of a wrong clock stays.
    let made = old
        .iter()
        .filter_map(|dir| made_at(dir.strip_prefix(&below)?));
    let dir = format!("{below}{}{pair}", made.fold(now(), u64::max));
    if old.contains(&dir) {
        return Ok(());
    }
    let refs = [("team", base), ("mine", local)];
    let moved = rename_pair(root, &old, &dir, &refs, opts);
    // Another window may have been faster.
    if moved.is_err() && dirs()?.iter().any(|dir| !old.contains(dir)) {
        return Ok(());
    }
    moved
}

/// Make `refs` (each a last part and an id) below `to` and delete them below each of `from`, all of
/// it or nothing.
fn rename_pair(
    root: &Path,
    from: &[String],
    to: &str,
    refs: &[(&str, &str)],
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let mut input = String::new();
    for (part, id) in refs {
        input.push_str(&format!("create {to}/{part} {id}\n"));
        for from in from {
            input.push_str(&format!("delete {from}/{part} {id}\n"));
        }
    }
    update_refs(root, input, opts)
}

/// The time at the start of the name of a pair or an old tip, in unix seconds.
fn made_at(name: &str) -> Option<u64> {
    name.split('-').next()?.parse().ok()
}

/// Unix seconds; 0 when the clock is before 1970, which makes nothing look old.
pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Move the note to the team's tip when `local` holds it and nothing dropped. `fetched` says that
/// our own fetch just told that tip; with two servers nothing else counts. Best effort.
pub(super) fn remember(root: &Path, local: &str, team: &Team, fetched: bool, opts: &GitOptions) {
    if fetched || !team.two_servers {
        let _ = move_note(root, local, team, opts);
    }
}

/// [`remember`] what the last fetch left at `tracking`, before the next one replaces it.
pub(super) fn remember_last(
    root: &Path,
    local: &str,
    remote: &str,
    tracking: &str,
    opts: &GitOptions,
) {
    if let Ok(Some(tip)) = verify(root, &format!("{tracking}^{{commit}}"), opts)
        && let Ok(team) = team(root, remote, tracking.to_owned(), tip, opts)
    {
        remember(root, local, &team, false, opts);
    }
}

/// After our own fetch from `remote`: [`remember`] its tips for all local branches that have them.
/// With two servers nothing else tells them.
pub(super) fn fetched(root: &Path, remote: &str, opts: &GitOptions) {
    let _ = note_fetched(root, remote, opts);
}

fn note_fetched(root: &Path, remote: &str, opts: &GitOptions) -> Result<(), SyncError> {
    let format = "--format=%(objectname)%00%(upstream)%00%(upstream:track)";
    let args = ["for-each-ref", format, "refs/heads/"];
    let mine = answer(root, &args, Vec::new(), opts)?;
    let args = ["for-each-ref", "--format=%(refname) %(objectname)", NOTES];
    let notes = lines(root, &args, opts).map_err(from_git)?;
    let notes: HashSet<&str> = notes.lines().collect();
    let teams = fetched_from(root, remote, opts)?.branches;
    for line in rows(&mine) {
        let [local, tracking, track] = line.split(|&b| b == 0).collect::<Vec<_>>()[..] else {
            return Err(unexpected("for-each-ref", line));
        };
        // A branch that is behind holds no new tip.
        if String::from_utf8_lossy(track).contains("behind") {
            continue;
        }
        if let Some(team) = teams.iter().find(|team| team.tracking == tracking)
            && !notes.contains(format!("{NOTES}{} {}", hash(tracking), team.tip).as_str())
        {
            remember(root, &String::from_utf8_lossy(local), team, true, opts);
        }
    }
    Ok(())
}

/// After a pull that worked: [`remember`] the tip it fetched for the branch as it is now, and clean up
/// what is old enough.
pub(super) fn pulled(root: &Path, team: &Team, opts: &GitOptions) {
    if let Ok(Some(local)) = verify(root, "HEAD", opts) {
        remember(root, &local, team, true, opts);
    }
    forget_old(root, now(), opts);
}

fn move_note(root: &Path, local: &str, team: &Team, opts: &GitOptions) -> Result<(), SyncError> {
    let note = format!("{NOTES}{}", hash(&team.tracking));
    let old = verify(root, &note, opts)?;
    if old.as_deref() == Some(team.tip.as_str()) || !holds(root, local, &team.tip, opts)? {
        return Ok(());
    }
    let own = std::slice::from_ref(team);
    if !dropped(root, local, own, own, opts)?.is_empty() {
        return Ok(());
    }
    // Another worktree may still hold what the old note names.
    if let Some(old) = &old
        && !holds(root, &team.tip, old, opts)?
        && !is_kept(root, &team.tracking, old, opts)?
    {
        keep(root, &team.tracking, old, local, opts)?;
    }
    // With the old value, of two windows one wins and the other changes nothing.
    let old = old.unwrap_or_else(|| "0".repeat(team.tip.len()));
    write_step(&["update-ref", &note, &team.tip, &old], root, opts)
}

/// Whether `tip` is a kept tip of the branch behind `tracking`.
fn is_kept(root: &Path, tracking: &[u8], tip: &str, opts: &GitOptions) -> Result<bool, SyncError> {
    let below = format!("{KEPT}{}/", hash(tracking));
    let args = ["for-each-ref", "--format=%(objectname) %(refname)", &below];
    let text = lines(root, &args, opts).map_err(from_git)?;
    Ok(text
        .lines()
        .filter_map(|l| l.split_once(' '))
        .any(|(id, name)| id == tip && name.ends_with("/team")))
}

/// Clean up the pairs and the old tips that are 90 days old at `now` (unix seconds). Best effort.
pub(super) fn forget_old(root: &Path, now: u64, opts: &GitOptions) {
    let format = "--format=%(objectname) %(committerdate:unix) %(refname)";
    let Ok(text) = lines(root, &["for-each-ref", format, KEPT, DROPPED], opts) else {
        return;
    };
    for line in text.lines() {
        let [id, date, name] = line.splitn(3, ' ').collect::<Vec<_>>()[..] else {
            continue;
        };
        let old_tip = name.strip_prefix(DROPPED);
        let below = old_tip.or_else(|| name.strip_prefix(KEPT));
        let Some((hash, rest)) = below.and_then(|n| n.split_once('/')) else {
            continue;
        };
        let Some(made) = made_at(rest) else {
            continue;
        };
        if made.saturating_add(KEEP_FOR) > now {
            continue;
        }
        // Nothing is kept before it was committed, so the clock was wrong then; the days start now.
        if old_tip.is_none()
            && (made == 0 || date.parse::<u64>().is_ok_and(|date| date > made))
            && let Some((dir, part)) = name.rsplit_once('/')
            && let Some((_, pair)) = rest.split_once('-')
            && let Some((pair, _)) = pair.split_once('/')
        {
            let to = format!("{KEPT}{hash}/{now}-{pair}");
            let _ = rename_pair(root, &[dir.to_owned()], &to, &[(part, id)], opts);
            continue;
        }
        // My own old commits only help me; the team's keep a branch of mine from sending it back.
        let goes = rest.ends_with("/mine")
            || (old_tip.is_some() || rest.ends_with("/team"))
                && still_held(root, hash, id, opts).is_ok_and(|held| !held);
        if goes {
            let _ = write_step(&["update-ref", "-d", name, id], root, opts);
        }
    }
}

/// Whether a local branch shares a commit with the kept `tip` that the branch behind `hash` lacks now.
/// When that one is gone, the branches of all remotes count instead.
fn still_held(root: &Path, hash: &str, tip: &str, opts: &GitOptions) -> Result<bool, SyncError> {
    let args = ["for-each-ref", "--format=%(objectname) %(refname)"];
    let all = answer(root, &args, Vec::new(), opts)?;
    let its_own = rows(&all).find_map(|line| {
        let space = line.iter().position(|&b| b == b' ')?;
        let (id, name) = (&line[..space], &line[space + 1..]);
        (self::hash(name) == hash).then(|| String::from_utf8_lossy(id).into_owned())
    });
    // Another branch may hold the commits on purpose, and mine could still bring them back to this one.
    let mut present: Vec<String> = its_own.into_iter().collect();
    if present.is_empty() {
        for remote in branch::remotes(root, opts).map_err(from_git)? {
            let branches = fetched_from(root, &remote, opts)?.branches;
            present.extend(branches.into_iter().map(|team| team.tip));
        }
    }
    let args = ["for-each-ref", "--format=%(objectname)", "refs/heads/"];
    let mine = lines(root, &args, opts).map_err(from_git)?;
    let mine: Vec<String> = mine.lines().map(str::to_owned).collect();
    for commit in shared(root, tip, &mine, PART, opts)? {
        if !shared(root, &commit, &present, PART, opts)?.contains(&commit) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether nothing in `<base>..<local>` was ever on the server: no known and no present tip of
/// `own` or of anything fetched from `remote` or another remote holds a commit of it.
fn only_mine(
    root: &Path,
    remote: &str,
    own: Option<&Team>,
    base: &str,
    local: &str,
    opts: &GitOptions,
) -> Result<bool, SyncError> {
    let mut teams = Vec::new();
    for name in std::iter::once(remote.to_owned()).chain(other_remotes(root, remote, opts)?) {
        let fetched = fetched_from(root, &name, opts)?;
        teams.extend(fetched.branches);
        teams.extend(fetched.others);
    }
    let teams = with_own(teams, own);
    let mut tips = ids(&known_tips(root, &teams, opts)?);
    tips.extend(teams.into_iter().map(|team| team.tip));
    // Not by counting commits, which goes wrong when clocks disagree.
    for commit in shared(root, local, &tips, PART, opts)? {
        if !is_ancestor(root, &commit, base, opts).map_err(from_git)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The error for what a look found in my `branch` at `local`. The pairs are kept first; one that
/// can't be is the error when the way out is a reset, which would lose my commits.
pub(super) fn refusal(
    root: &Path,
    remote: &str,
    found: &Found,
    own: Option<&Team>,
    branch: &str,
    local: &str,
    opts: &GitOptions,
) -> SyncError {
    let refused = way_out(root, remote, found, own, local, opts).and_then(|way| {
        let (target, from) = match &way {
            WayOut::Rebase { onto, from, .. } => (onto, Some(from.as_str())),
            WayOut::Reset { to } => (to, None),
        };
        let lost = lost_to_a_command(root, local, target, from, opts)?;
        Ok((way, lost))
    });
    match refused {
        Ok((way, lost)) => SyncError::Rewritten {
            branch: found.team.name.clone(),
            local: branch.into(),
            bases: found.bases.iter().map(|(_, base)| base.clone()).collect(),
            way: Box::new(way),
            paths: lost.paths.into(),
            repositories: lost.repositories.into(),
            submodules: lost.submodules.into(),
            other: found.other,
        },
        Err(e) => e,
    }
}

/// Keep the checked-out branch as it is now when it still holds dropped commits, as a refusal does.
/// Asks no server, so it goes by what was fetched last.
pub(crate) fn keep_unsent(root: &Path, opts: &GitOptions) -> Result<(), SyncError> {
    let branch = current_branch(root, opts)?;
    let up = upstream_of(root, &branch, opts)?;
    let tip = verify(root, &format!("{}^{{commit}}", up.tracking), opts)?;
    let (Some(local), Some(tip)) = (verify(root, "HEAD", opts)?, tip) else {
        return Ok(());
    };
    let own = team(root, &up.remote, up.tracking, tip, opts)?;
    let looked = look(root, &up.remote, &local, Some(&own), Excuses::Ignore, opts)?;
    if let Some(found) = looked.found {
        for (tracking, base) in &found.bases {
            keep(root, tracking, base, &local, opts)?;
        }
    }
    Ok(())
}

/// Keep what `found` names, and the command that is safe for `local`.
fn way_out(
    root: &Path,
    remote: &str,
    found: &Found,
    own: Option<&Team>,
    local: &str,
    opts: &GitOptions,
) -> Result<WayOut, SyncError> {
    // Each one is tried, whatever becomes of the others.
    let kept: Vec<Result<(), SyncError>> = found
        .bases
        .iter()
        .map(|(tracking, base)| keep(root, tracking, base, local, opts))
        .collect();
    let onto = &found.team.tip;
    let holds_own = match own {
        Some(own) => holds(root, onto, &own.tip, opts)?,
        None => true,
    };
    // A rebase gives commits new ids. One that was on the server could be removed there later, and no
    // look would find it under its new id.
    if let [(_, from)] = &found.bases[..]
        && holds_own
        && only_mine(root, remote, own, from, local, opts)?
    {
        return Ok(WayOut::Rebase {
            onto: onto.clone(),
            from: from.clone(),
            merges: has_merges(root, from, local, opts)?,
        });
    }
    kept.into_iter().collect::<Result<(), SyncError>>()?;
    Ok(WayOut::Reset {
        to: own.map_or(onto, |own| &own.tip).clone(),
    })
}

/// Whether a merge is among the commits that `local` has after `base`.
pub(super) fn has_merges(
    root: &Path,
    base: &str,
    local: &str,
    opts: &GitOptions,
) -> Result<bool, SyncError> {
    let range = format!("{base}..{local}");
    let args = ["rev-list", "--merges", "--max-count=1", &range];
    Ok(!lines(root, &args, opts).map_err(from_git)?.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testbed::Bed;

    const MAIN: &str = "refs/remotes/origin/main";
    const DAY: u64 = 24 * 60 * 60;

    /// The team's branch at `tip`, as a fetch leaves it.
    fn fetched(bed: &Bed, tip: &str) -> Team {
        bed.git(&["update-ref", "-m", "fetch", MAIN, tip]);
        Team {
            tracking: MAIN.into(),
            name: "main".to_owned(),
            tip: tip.to_owned(),
            two_servers: false,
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

    fn refs(bed: &Bed, below: &str) -> Vec<String> {
        let text = bed.git(&["for-each-ref", "--format=%(objectname)", below]);
        text.lines().map(str::to_owned).collect()
    }

    /// The unix time `days` from now.
    fn after(days: u64) -> u64 {
        let now = std::time::SystemTime::now();
        let now = now.duration_since(std::time::UNIX_EPOCH).unwrap();
        now.as_secs() + days * DAY
    }

    /// `main` is back at the first of three commits, the old tip is kept, and `topic` is at the
    /// commit below it, as a branch made before the last change is.
    fn aged(bed: &Bed) -> String {
        bed.git(&["remote", "add", "origin", "/nowhere/origin.git"]);
        let a = bed.commit(&[("a", Some("a"))]);
        bed.commit(&[("secret", Some("s"))]);
        bed.git(&["branch", "topic"]);
        let old = bed.commit(&[("c", Some("c"))]);
        fetched(bed, &old);
        let team = fetched(bed, &a);
        bed.git(&["reset", "-q", "--hard", &a]);
        keep(&bed.root, &team.tracking, &old, &old, &bed.opts).unwrap();
        old
    }

    #[test]
    fn the_note_moves_with_the_team_and_an_old_one_is_kept() {
        let bed = Bed::new();
        let a = bed.commit(&[("a", Some("a"))]);
        let b = bed.commit(&[("b", Some("b"))]);
        remember(&bed.root, &b, &fetched(&bed, &b), false, &bed.opts);
        assert_eq!(refs(&bed, "refs/apinata/team"), [b.as_str()]);
        // My branch still holds what the team dropped, so the note stays.
        let team = fetched(&bed, &a);
        remember(&bed.root, &b, &team, false, &bed.opts);
        assert_eq!(refs(&bed, "refs/apinata/team"), [b.as_str()]);
        remember(&bed.root, &a, &team, false, &bed.opts);
        assert_eq!(refs(&bed, "refs/apinata/team"), [a.as_str()]);
        assert_eq!(refs(&bed, "refs/apinata/rewritten/*/*/team"), [b.as_str()]);
    }

    #[test]
    fn a_push_to_another_server_is_no_tip_of_the_team() {
        let cases = [(false, false), (false, true), (true, false), (true, true)];
        for (first_is_a_push, one_server) in cases {
            let bed = Bed::new();
            let a = bed.commit(&[("a", Some("a"))]);
            let mine = bed.commit(&[("b", Some("b"))]);
            if !first_is_a_push {
                fetched(&bed, &a);
            }
            bed.git(&["update-ref", "-m", "update by push", MAIN, &mine]);
            let mut team = fetched(&bed, &a);
            team.two_servers = !one_server;
            let of = std::slice::from_ref(&team);
            let got = dropped(&bed.root, &mine, of, of, &bed.opts).unwrap();
            if one_server {
                assert_eq!(got, [mine.as_str()], "one server");
                continue;
            }
            assert!(got.is_empty(), "two servers");
            remember(&bed.root, &mine, &team, false, &bed.opts);
            assert!(refs(&bed, "refs/apinata/team").is_empty());
            remember(&bed.root, &mine, &team, true, &bed.opts);
            assert_eq!(refs(&bed, "refs/apinata/team"), [a.as_str()]);
        }
    }

    /// Git prints the entries of several logs by date, here with `side` between the two of `main`.
    #[test]
    fn logs_of_several_branches_are_told_apart() {
        let mut bed = Bed::new();
        let a = bed.commit(&[("a", Some("a"))]);
        let mine = bed.commit(&[("b", Some("b"))]);
        let side = "refs/remotes/origin/side";
        for (at, why, name, tip) in [
            (1, "update by push", MAIN, &mine),
            (2, "fetch", side, &a),
            (3, "fetch", MAIN, &a),
        ] {
            let date = format!("{} +0000", 1_700_000_000 + at);
            bed.opts = bed.opts.clone().env("GIT_COMMITTER_DATE", date);
            bed.git(&["update-ref", "-m", why, name, tip]);
        }
        let team = |tracking: &str| Team {
            tracking: tracking.into(),
            name: String::new(),
            tip: a.clone(),
            two_servers: true,
        };
        let teams = [team(MAIN), team(side)];
        assert_eq!(ids(&known_tips(&bed.root, &teams, &bed.opts).unwrap()), [a]);
    }

    #[test]
    fn addresses_of_one_server_are_told_from_others() {
        let main = "https://team.invalid/core/api.git";
        for (fetch, push, one) in [
            (main, "ssh://git@team.invalid/core/api", true),
            (main, "git@team.invalid:core/api.git", true),
            (main, "https://ada@Team.invalid/core/api/", true),
            (
                "https://team.invalid:8443/a",
                "ssh://team.invalid:22/a",
                true,
            ),
            (main, "https://team.invalid:443/core/api.git", true),
            ("ssh://git@team.invalid:22/a", "git@team.invalid:a", true),
            ("http://team.invalid:80/a", "http://team.invalid/a", true),
            ("ssh://team.invalid:2222/a", "git@team.invalid:a", false),
            (main, "https://team.invalid:8443/core/api.git", false),
            (main, "https://other.invalid/core/api.git", false),
            (main, "https://team.invalid/core/web.git", false),
            ("/srv/a.git", "/srv/a", true),
            ("/srv/a.git", "/srv/b.git", false),
        ] {
            assert_eq!(one_server(fetch, push), one, "{fetch} {push}");
        }
    }

    #[test]
    fn a_branch_below_the_old_tip_keeps_the_pair() {
        for fork in [false, true] {
            let bed = Bed::new();
            let old = aged(&bed);
            if fork {
                bed.git(&["remote", "add", "fork", "/nowhere/fork.git"]);
                bed.git(&["update-ref", "refs/remotes/fork/main", &old]);
            }
            forget_old(&bed.root, after(89), &bed.opts);
            assert_eq!(refs(&bed, "refs/apinata/rewritten").len(), 2);
            forget_old(&bed.root, after(91), &bed.opts);
            assert_eq!(refs(&bed, "refs/apinata/rewritten").len(), 1, "{fork}");
            assert_eq!(
                refs(&bed, "refs/apinata/rewritten/*/*/team"),
                [old.as_str()]
            );
        }
    }

    #[test]
    fn the_pair_goes_with_the_last_such_branch() {
        let bed = Bed::new();
        aged(&bed);
        bed.git(&["branch", "-D", "topic"]);
        forget_old(&bed.root, after(91), &bed.opts);
        assert!(refs(&bed, "refs/apinata/rewritten").is_empty());
    }

    /// The branch may come back on the server, and my old one could still send the commits.
    #[test]
    fn a_pair_of_a_deleted_branch_stays() {
        let bed = Bed::new();
        let old = aged(&bed);
        bed.git(&["update-ref", "refs/remotes/origin/other", MAIN]);
        bed.git(&["update-ref", "-d", MAIN]);
        forget_old(&bed.root, after(91), &bed.opts);
        assert_eq!(refs(&bed, "refs/apinata/rewritten"), [old.as_str()]);
        bed.git(&["branch", "-D", "topic"]);
        forget_old(&bed.root, after(91), &bed.opts);
        assert!(refs(&bed, "refs/apinata/rewritten").is_empty());
    }

    /// Dates alone would say that the present tip holds what `main` shares with the old one.
    #[test]
    fn a_pair_stays_when_clocks_disagree() {
        let mut bed = Bed::new();
        bed.git(&["remote", "add", "origin", "/nowhere/origin.git"]);
        let clocks = [0, 86754, 86788, 87495, 87633, 87876, 88434, 88533, 3390];
        let c = line(&mut bed, &clocks);
        let team = fetched(&bed, &c[5]);
        keep(&bed.root, &team.tracking, &c[8], &c[8], &bed.opts).unwrap();
        for (at, left) in [(&c[6], 1), (&c[5], 0)] {
            bed.git(&["reset", "-q", "--hard", at]);
            forget_old(&bed.root, after(91), &bed.opts);
            assert_eq!(refs(&bed, "refs/apinata/rewritten").len(), left);
        }
    }

    #[test]
    fn a_tip_from_a_clock_that_ran_ahead_is_held() {
        let mut bed = Bed::new();
        let c = line(&mut bed, &[86400, 60, 120, 180, 240, 300, 360, 420, 480]);
        assert!(holds(&bed.root, &c[8], &c[0], &bed.opts).unwrap());
        assert!(!holds(&bed.root, &c[0], &c[8], &bed.opts).unwrap());
    }

    #[test]
    fn a_teammates_commit_is_not_only_mine_when_their_clock_is_behind() {
        let mut bed = Bed::new();
        bed.git(&["remote", "add", "origin", "/nowhere/origin.git"]);
        let c = line(&mut bed, &[DAY, DAY + 60, DAY + 120]);
        bed.git(&["switch", "-q", "-c", "theirs"]);
        let theirs = line(&mut bed, &[180, 240, 300, 360, 420]);
        let team = fetched(&bed, &theirs[4]);
        bed.git(&["switch", "-q", "main"]);
        let mine = line(&mut bed, &[DAY + 480]);
        let ask = |base: &str| {
            let own = Some(&team);
            only_mine(&bed.root, "origin", own, base, &mine[0], &bed.opts).unwrap()
        };
        assert!(!ask(&c[1]), "the team holds the commit after it");
        assert!(ask(&c[2]));
    }

    /// Move what is kept to the time `made`, as a clock that showed it would have named it.
    fn made_then(bed: &Bed, made: u64) {
        let format = "--format=%(objectname) %(refname)";
        for line in bed.git(&["for-each-ref", format, KEPT]).lines() {
            let (id, name) = line.split_once(' ').unwrap();
            let (dir, part) = name.rsplit_once('/').unwrap();
            let (below, named) = dir.rsplit_once('/').unwrap();
            let (_, pair) = named.split_once('-').unwrap();
            bed.git(&["update-ref", &format!("{below}/{made}-{pair}/{part}"), id]);
            bed.git(&["update-ref", "-d", name]);
        }
    }

    #[test]
    fn a_pair_that_is_kept_again_stays_for_another_90_days() {
        let bed = Bed::new();
        let old = aged(&bed);
        bed.git(&["branch", "-D", "topic"]);
        let made = after(0) - 91 * DAY;
        made_then(&bed, made);
        keep(
            &bed.root,
            &fetched(&bed, &old).tracking,
            &old,
            &old,
            &bed.opts,
        )
        .unwrap();
        assert_eq!(refs(&bed, KEPT).len(), 2);
        let names = bed.git(&["for-each-ref", "--format=%(refname)", KEPT]);
        assert!(!names.contains(&format!("/{made}-")), "{names}");
        forget_old(&bed.root, after(89), &bed.opts);
        assert_eq!(refs(&bed, KEPT).len(), 2);
        forget_old(&bed.root, after(91), &bed.opts);
        assert!(refs(&bed, KEPT).is_empty());
    }

    /// The first clock is at its start, the second one shows a day before the commits were made.
    #[test]
    fn a_pair_from_a_wrong_clock_does_not_go_at_once() {
        for made in [0, 1_000_000_000] {
            let bed = Bed::new();
            aged(&bed);
            bed.git(&["branch", "-D", "topic"]);
            made_then(&bed, made);
            for (day, left) in [(0, 2), (89, 2), (91, 0)] {
                forget_old(&bed.root, after(day), &bed.opts);
                assert_eq!(refs(&bed, KEPT).len(), left, "{made} day {day}");
            }
        }
    }

    /// The notes and kept commits of a version before must be found again.
    #[test]
    fn a_branch_keeps_its_place_among_our_refs() {
        assert_eq!(hash(MAIN.as_bytes()), "463eb9639a36dd41");
    }

    #[test]
    fn only_what_comes_from_a_branch_is_one() {
        let setting = |values: &[&str]| {
            let bed = Bed::new();
            for value in values {
                bed.git(&["config", "--add", "remote.origin.fetch", value]);
            }
            FetchSetting::read(&bed.root, "origin", &bed.opts).unwrap()
        };
        let usual = "+refs/heads/*:refs/remotes/origin/*";
        let pulls = "+refs/pull/*/head:refs/remotes/origin/pr/*";
        let one = "refs/heads/main:refs/remotes/origin/main";
        let all = "+refs/*:refs/remotes/origin/*";
        for (values, name, branch) in [
            (&[usual][..], "main", true),
            (&[usual], "pr/1", true),
            (&[usual, pulls], "pr/1", false),
            (&[usual, pulls], "feat/x", true),
            (&[one], "main", true),
            (&["main:refs/remotes/origin/main"], "main", true),
            (&[one], "old", false),
            (&[all], "heads/main", true),
            (&[all], "pull/1/head", false),
            (&[usual, "^refs/heads/tmp/*"], "tmp/x", false),
            (&[], "main", false),
        ] {
            let name = format!("refs/remotes/origin/{name}");
            let got = setting(values).takes_a_branch(name.as_bytes());
            assert_eq!(got, branch, "{values:?} {name}");
        }
    }

    /// The old tips that are kept, after a look for each of `mine`.
    fn old_tips(bed: &Bed, team: &Team, mine: &[&str]) -> Vec<String> {
        let team = std::slice::from_ref(team);
        for local in mine {
            dropped(&bed.root, local, team, team, &bed.opts).unwrap();
        }
        refs(bed, "refs/apinata/dropped")
    }

    #[test]
    fn an_old_tip_stays_while_a_branch_holds_part_of_it() {
        let bed = Bed::new();
        let old = aged(&bed);
        let team = fetched(&bed, &bed.head());
        assert_eq!(old_tips(&bed, &team, &["topic", "topic"]), [old.as_str()]);
        forget_old(&bed.root, after(91), &bed.opts);
        assert_eq!(refs(&bed, "refs/apinata/dropped"), [old.as_str()]);
        bed.git(&["branch", "-D", "topic"]);
        forget_old(&bed.root, after(89), &bed.opts);
        assert_eq!(refs(&bed, "refs/apinata/dropped"), [old.as_str()]);
        forget_old(&bed.root, after(91), &bed.opts);
        assert!(refs(&bed, "refs/apinata/dropped").is_empty());
    }

    #[test]
    fn an_old_tip_with_a_wrong_time_stays_while_needed() {
        for made in [0, after(1000)] {
            let bed = Bed::new();
            let old = aged(&bed);
            let team = fetched(&bed, &bed.head());
            old_tips(&bed, &team, &["topic"]);
            let below = "refs/apinata/dropped";
            let name = bed.git(&["for-each-ref", "--format=%(refname)", below]);
            let (dir, pair) = name.trim().rsplit_once('/').unwrap();
            let (_, tip) = pair.split_once('-').unwrap();
            bed.git(&["update-ref", &format!("{dir}/{made}-{tip}"), &old]);
            bed.git(&["update-ref", "-d", name.trim()]);
            for day in [0, 91, 2000] {
                forget_old(&bed.root, after(day), &bed.opts);
                assert_eq!(refs(&bed, below), [old.as_str()], "{made} {day}");
            }
            bed.git(&["branch", "-D", "topic"]);
            forget_old(&bed.root, after(2000), &bed.opts);
            assert!(refs(&bed, below).is_empty());
        }
    }

    #[test]
    fn only_the_last_old_tip_is_kept() {
        for fork in [false, true] {
            let bed = Bed::new();
            let a = bed.commit(&[("a", Some("a"))]);
            let b = bed.commit(&[("b", Some("b"))]);
            bed.git(&["branch", "topic"]);
            let c = bed.commit(&[("c", Some("c"))]);
            if fork {
                bed.git(&["reset", "-q", "--hard", &b]);
            }
            let d = bed.commit(&[("d", Some("d"))]);
            for tip in [&b, &c, &d] {
                fetched(&bed, tip);
            }
            let team = fetched(&bed, &a);
            bed.git(&["reset", "-q", "--hard", &a]);
            let mut want = if fork { vec![c, d] } else { vec![d] };
            want.sort();
            let mut got = old_tips(&bed, &team, &["topic"]);
            got.sort();
            assert_eq!(got, want);
        }
    }

    /// What was removed while both addresses were one server stays removed.
    #[test]
    fn a_new_push_address_brings_no_removed_commit_back() {
        let bed = Bed::new();
        let a = bed.commit(&[("a", Some("a"))]);
        let mine = bed.commit(&[("b", Some("b"))]);
        bed.git(&["update-ref", "-m", "update by push", MAIN, &mine]);
        let mut team = fetched(&bed, &a);
        for two_servers in [false, true] {
            team.two_servers = two_servers;
            let of = std::slice::from_ref(&team);
            let got = dropped(&bed.root, &mine, of, of, &bed.opts).unwrap();
            assert_eq!(got, [mine.as_str()], "{two_servers}");
        }
    }

    /// `backup` still has the old state, which says nothing about what `main` dropped.
    #[test]
    fn another_branch_with_the_old_commits_lets_nothing_go() {
        let bed = Bed::new();
        let old = aged(&bed);
        bed.git(&["update-ref", "refs/remotes/origin/backup", &old]);
        let team = fetched(&bed, &bed.head());
        assert_eq!(old_tips(&bed, &team, &["topic"]), [old.as_str()]);
        let kept = ["refs/apinata/rewritten/*/*/team", "refs/apinata/dropped"];
        forget_old(&bed.root, after(91), &bed.opts);
        for below in kept {
            assert_eq!(refs(&bed, below), [old.as_str()], "{below}");
        }
        bed.git(&["branch", "-D", "topic"]);
        forget_old(&bed.root, after(91), &bed.opts);
        for below in kept {
            assert!(refs(&bed, below).is_empty(), "{below}");
        }
    }

    /// The tip of `main` was read before another program's fetch moved it back.
    #[test]
    fn the_default_branch_never_excuses_itself() {
        let bed = Bed::new();
        let old = aged(&bed);
        let head = "refs/remotes/origin/HEAD";
        bed.git(&["symbolic-ref", head, MAIN]);
        let own = fetched(&bed, &bed.head());
        fetched(&bed, &old);
        for excuses in [Excuses::Count, Excuses::Ignore] {
            let got = look(&bed.root, "origin", &old, Some(&own), excuses, &bed.opts);
            let Looked { found, held_by } = got.unwrap();
            assert!(held_by.is_none() && !found.unwrap().other);
        }
    }

    #[test]
    fn the_servers_branch_is_told_by_the_fetch_setting() {
        let main = "refs/heads/main";
        for (value, branch, tracking, same) in [
            ("+refs/heads/*:refs/remotes/origin/*", main, "main", true),
            ("+refs/heads/*:refs/remotes/origin/*", main, "trunk", false),
            (
                "+refs/heads/*:refs/remotes/origin/x/*",
                main,
                "x/main",
                true,
            ),
            ("+refs/heads/*:refs/remotes/origin/x/*", main, "main", false),
            ("main:refs/remotes/origin/main", main, "main", true),
            ("heads/main:refs/remotes/origin/main", main, "main", true),
            (
                "refs/heads/trunk:refs/remotes/origin/main",
                main,
                "main",
                false,
            ),
        ] {
            let bed = Bed::new();
            bed.git(&["config", "remote.origin.fetch", value]);
            let tracking = format!("refs/remotes/origin/{tracking}");
            let got = fetched_to(&bed.root, "origin", branch, tracking.as_bytes(), &bed.opts);
            assert_eq!(got.unwrap(), same, "{value} {tracking}");
        }
    }
}
