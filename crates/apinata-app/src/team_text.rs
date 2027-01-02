//! What the team dialogs say when a server call fails, when an address is unsafe, and what
//! stands in the way of a team collection's sync.

use std::path::Path;

use apinata_core::own_repositories_text;
use apinata_core::team::{
    Block, ClashError, Finding, ServerUrl, TeamError, TeamState, TeamStatus, escape_hidden,
};

use crate::workspace::ClashAnswer;

/// Why `answer` did not settle a clash and what to do about it; it follows "Could not settle
/// <path>: ".
pub fn clash_text(answer: ClashAnswer, error: &ClashError) -> String {
    let deletes = matches!(
        answer,
        ClashAnswer::DeleteAgain | ClashAnswer::DeleteWithoutTrash
    );
    match error {
        ClashError::Renamed if deletes => format!(
            "{error}, so nothing was deleted. Rename it back and try again, or choose Keep theirs."
        ),
        ClashError::Renamed => format!(
            "{error}, so nothing was written and your side is still kept. Rename it back and try \
             again."
        ),
        ClashError::TrashCannotHold { why } => format!(
            "{why}, so nothing was deleted. Delete it in your file manager, or choose Keep theirs."
        ),
        ClashError::NotAFile if matches!(answer, ClashAnswer::UseMine) => format!(
            "{error}, so nothing was written and your side is still kept. Rename what is there \
             and try again, or choose Keep theirs to drop your side."
        ),
        ClashError::Linked | ClashError::NotAFile | ClashError::UnsafeName => {
            format!("{error}, so nothing was changed.")
        }
        // The file may be changed or gone after any other, so nothing is said about it.
        _ => error.to_string(),
    }
}

/// The user text for `e` anywhere outside sign-in.
pub fn error_text(e: &TeamError) -> String {
    match e {
        TeamError::BadServerUrl(message) => message.clone(),
        TeamError::PasswordSignInOff => "This server does not offer password sign-in.".into(),
        TeamError::Unauthenticated => "You are signed out of this server. Sign in again.".into(),
        TeamError::Forbidden(_) => "Your role does not allow that.".into(),
        TeamError::NotFound(_) => "The server has no such workspace, or you cannot see it.".into(),
        TeamError::Conflict(_) => "A workspace with that name already exists in this team.".into(),
        TeamError::Invalid {
            field: Some(field),
            message,
        } => format!("{field}: {message}"),
        TeamError::Invalid {
            field: None,
            message,
        } => message.clone(),
        TeamError::RateLimited {
            retry_after_secs: Some(secs),
        } => {
            format!("Too many attempts. Try again in {secs} seconds.")
        }
        TeamError::RateLimited {
            retry_after_secs: None,
        } => "Too many attempts. Try again shortly.".into(),
        TeamError::Unavailable(_) => "The server is unavailable right now. Try again later.".into(),
        TeamError::Server { status, .. } => {
            format!("The server answered with an error (HTTP {status}).")
        }
        TeamError::Offline(_) => {
            "Could not reach the server. Check the address and your connection.".into()
        }
        TeamError::Client(message) => {
            format!("Apinata could not start its connection to servers: {message}")
        }
        TeamError::Timeout => "The server took too long to answer.".into(),
        TeamError::Protocol(_) => {
            "The server's answer was not understood. Is this a Potluck server?".into()
        }
        TeamError::Secrets(message) => {
            format!("The sign-in could not be saved in the system keychain: {message}")
        }
        TeamError::Store(message) => format!("The team server list could not be saved: {message}"),
        TeamError::Busy => {
            "Another Apinata window or command is changing the team server list. Try again.".into()
        }
        // Core already words these failures for people.
        TeamError::SsoOff
        | TeamError::SsoRefused
        | TeamError::AccountNotLinked
        | TeamError::SsoExpired
        | TeamError::SsoCodeInvalid
        | TeamError::SsoStateMismatch
        | TeamError::SsoTimeout
        | TeamError::SsoListen(_) => e.to_string(),
        _ => "Something went wrong talking to the server.".into(),
    }
}

/// The user text for `e` at sign-in, where a refusal means the password was wrong.
pub fn sign_in_error_text(e: &TeamError) -> String {
    match e {
        TeamError::Unauthenticated => "Sign-in failed. Check the username and password.".into(),
        other => error_text(other),
    }
}

/// Why a listed workspace cannot become a folder, given the check's `reason`.
pub fn unopenable_text(reason: &str) -> String {
    format!("This workspace cannot be opened: {reason}.")
}

/// A clone refused because `parent` already holds a folder called `name`.
pub fn folder_exists_text(name: &str, parent: &Path) -> String {
    format!(
        "A folder named {name} already exists in {}.",
        parent.display()
    )
}

/// A clone whose job ended without saying how.
pub fn clone_stopped_text() -> String {
    "The clone stopped unexpectedly. Try again.".to_owned()
}

/// A warning when `server` would carry the password and token over plain http to another machine.
pub fn server_warning(server: &ServerUrl) -> Option<&'static str> {
    server.is_unencrypted().then_some(
        "This address is not encrypted, so your password and token cross the network in clear.",
    )
}

/// One finding the server refused, as `{path}: {rule} ({code}: {detail}) on {git_ref}`. The code
/// shows only when it differs from the rule, and the parentheses only when they hold something.
///
/// The server reports a finding outside any file (a commit or tag message, or a
/// tag's target) with the path `/`, which no repository file can have. A word joiner follows
/// each slash of the ref, so a wrapped line breaks before the ref rather than inside it. Every
/// field comes from the server, so control, format and separator characters in it are shown
/// escaped rather than left to reorder or split the line.
pub fn finding_line(f: &Finding) -> String {
    let place = if f.path == "/" {
        "not in a file (a commit or tag message, or a tag's target)".to_owned()
    } else {
        escape_hidden(&f.path)
    };
    let git_ref = escape_hidden(&f.git_ref).replace('/', "/\u{2060}");
    let rule = escape_hidden(&f.rule);
    let code = (f.code != f.rule).then(|| escape_hidden(&f.code));
    let detail = f.detail.as_deref().map(escape_hidden);
    let note = match (code, detail) {
        (Some(code), Some(detail)) => format!(" ({code}: {detail})"),
        (Some(text), None) | (None, Some(text)) => format!(" ({text})"),
        (None, None) => String::new(),
    };
    format!("{place}: {rule}{note} on {git_ref}")
}

/// `line` as it is drawn: a word joiner follows each hyphen of a command flag such as
/// `--no-ff`, so a wrapped line never breaks inside one. Spoken text keeps the plain line.
pub fn flags_whole(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for word in line.split_inclusive(char::is_whitespace) {
        let flag = word.starts_with('-') && word.trim_end() != "-";
        match flag {
            true => out.push_str(&word.replace('-', "-\u{2060}")),
            false => out.push_str(word),
        }
    }
    out
}

/// What the person is told after the team replaced its history.
pub fn replaced_text(files: usize) -> String {
    let files = match files {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    format!(
        "Your team replaced its history, and {files} changed or went away here. What you had not \
         sent yet is kept. The old files stay on this computer for 90 days; the guide says how to \
         get one back."
    )
}

/// What the sync dialog says about `status` with `clashes` unsettled and `renames` secrets to
/// move, one line each. Offline, read-only and blocked folders end with how many local commits
/// wait for the server; a folder whose workspace is gone counts them among its own lines. The
/// repositories left out and a history that the team replaced come last, in every state.
pub fn problem_lines(status: &TeamStatus, clashes: usize, renames: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let waits = match &status.state {
        // Clashes and secret moves listed below are not in sync, even when the loop is idle.
        TeamState::Idle => {
            let parts = open_items(clashes, renames);
            lines.push(if parts.is_empty() {
                "In sync.".into()
            } else {
                format!("{}.", parts.join(", "))
            });
            false
        }
        TeamState::Offline => {
            lines.push(
                "The server cannot be reached. Changes are committed here and pushed once it is back."
                    .into(),
            );
            true
        }
        TeamState::ReadOnly { paused } => {
            lines.push("You can only read this workspace, so changes are not saved.".into());
            if *paused {
                lines.push(
                    "Files changed here outside the app hold back updates. Discard them to keep pulling."
                        .into(),
                );
            }
            true
        }
        // Nothing waits for a workspace that is gone, so its lines count the commits themselves.
        TeamState::Blocked(Block::Gone) => {
            gone_lines(status.unpushed, &mut lines);
            false
        }
        TeamState::Blocked(block) => {
            block_lines(block, &mut lines);
            true
        }
        _ => {
            lines.push("Syncing.".into());
            false
        }
    };
    if waits && status.unpushed > 0 {
        lines.push(match status.unpushed {
            1 => "1 local commit is not on the server yet.".into(),
            n => format!("{n} local commits are not on the server yet."),
        });
    }
    let left_out: Vec<String> = status.left_out.iter().map(|f| escape_hidden(f)).collect();
    lines.extend(own_repositories_text(&left_out, true));
    let mut submodules = status.submodules.clone();
    submodules.top = escape_hidden(&submodules.top.to_string_lossy()).into();
    for name in (submodules.left_out.iter_mut()).chain(&mut submodules.behind) {
        *name = escape_hidden(name);
    }
    lines.extend(submodules.left_out_text());
    lines.extend(submodules.behind_text());
    lines.extend(status.replaced.as_ref().map(|r| replaced_text(r.files)));
    lines
}

// A workspace that was deleted and one the person was taken out of look the same from here, so
// the first line claims neither.
fn gone_lines(unpushed: usize, lines: &mut Vec<String>) {
    lines.extend(
        [
            "This workspace is no longer on the server, or you no longer have access to it.",
            "Ask your team whether it was replaced. If it was, open the new one from Team workspaces.",
            "The files in this folder stay as they are, but nothing is sent or fetched anymore.",
        ]
        .map(str::to_owned),
    );
    match unpushed {
        0 => {}
        1 => lines.push("1 local commit was never sent.".into()),
        n => lines.push(format!("{n} local commits were never sent.")),
    }
    lines.push(
        "Keep this folder until you have what you need from it. Don't copy whole files into the \
         new workspace: they can bring back what your team removed, such as a leaked secret. Make \
         your changes there again."
            .into(),
    );
}

fn block_lines(block: &Block, lines: &mut Vec<String>) {
    match block {
        Block::Refused { findings, more } => {
            // Secrets keep their own heading; any other code, known or not, is a plain refusal.
            let (secrets, others): (Vec<&Finding>, Vec<&Finding>) =
                findings.iter().partition(|f| f.is_secret());
            if !secrets.is_empty() {
                lines.push("The server refused the push because it found secrets:".into());
                lines.extend(secrets.into_iter().map(finding_line));
            }
            if !others.is_empty() || findings.is_empty() {
                lines.push("The server refused the push:".into());
                lines.extend(others.into_iter().map(finding_line));
            }
            if *more > 0 {
                lines.push(format!("and {more} more"));
            }
            lines.push(if all_secrets(findings) {
                "Remove them, save, then Retry.".into()
            } else {
                "Fix them, save, then Retry.".into()
            });
        }
        Block::SignedOut => lines.push(
            "You are signed out of this team server. Changes are committed here until you sign in again."
                .into(),
        ),
        Block::Hook { output } => {
            lines.push("A commit hook refused the commit:".into());
            lines.push(output.trim().into());
        }
        Block::Failed { message } => {
            lines.push("Sync failed:".into());
            lines.push(message.trim().into());
        }
        Block::Held { message }
        | Block::InTheWay { message }
        | Block::NotRemoved { message }
        | Block::NotWritten { message } => lines.push(message.trim().into()),
        _ => lines.push("Sync stopped.".into()),
    }
}

/// Whether any listed finding is a secret, which the short labels name ahead of other refusals.
fn any_secret(findings: &[Finding]) -> bool {
    findings.iter().any(Finding::is_secret)
}

/// Whether there are findings and every one is a secret, so removing them is the whole fix.
fn all_secrets(findings: &[Finding]) -> bool {
    !findings.is_empty() && findings.iter().all(Finding::is_secret)
}

/// How a team collection's sync stands, for the status bar's tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    /// Up to date with the server.
    Synced,
    /// Pulling, committing or pushing.
    Syncing,
    /// The server cannot be reached; commits wait locally.
    Offline,
    /// Something needs the user before sync goes on.
    Problem,
}

// The counted items still waiting on the user, such as "1 clash to settle", none when zero.
fn open_items(clashes: usize, renames: usize) -> Vec<String> {
    let counted = |n: usize, one: &str, many: &str, rest: &str| {
        (n > 0).then(|| format!("{n} {} {rest}", if n == 1 { one } else { many }))
    };
    [
        counted(clashes, "clash", "clashes", "to settle"),
        counted(renames, "secret", "secrets", "to move"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The status-bar kind and text for a team collection. A block wins, then a paused
/// read-only folder, then unsettled clashes and secrets to move, then the loop's state.
pub fn sync_status(
    status: &TeamStatus,
    read_only: bool,
    clashes: usize,
    renames: usize,
) -> (SyncKind, String) {
    let problem = |text: &str| (SyncKind::Problem, format!("problem: {text}"));
    match &status.state {
        TeamState::Blocked(block) => problem(match block {
            Block::Refused { findings, .. } if any_secret(findings) => "secrets found",
            Block::Refused { .. } => "push refused",
            Block::SignedOut => "signed out",
            Block::Gone => "workspace unavailable",
            Block::Hook { .. } => "commit hook refused",
            Block::Failed { .. } => "sync failed",
            Block::Held { .. } => "waiting for you",
            Block::InTheWay { .. } => "something is in the way",
            Block::NotRemoved { .. } => "a file could not be removed",
            Block::NotWritten { .. } => "a branch switch is not finished",
            _ => "sync stopped",
        }),
        TeamState::ReadOnly { paused: true } => problem("outside edits"),
        _ if clashes > 0 || renames > 0 => problem(&open_items(clashes, renames).join(", ")),
        TeamState::Offline if status.unpushed > 0 => (
            SyncKind::Offline,
            format!("offline, {} unpushed", status.unpushed),
        ),
        TeamState::Offline => (SyncKind::Offline, "offline".into()),
        TeamState::Idle | TeamState::ReadOnly { .. } if read_only => {
            (SyncKind::Synced, "synced, read only".into())
        }
        TeamState::Idle | TeamState::ReadOnly { .. } => (SyncKind::Synced, "synced".into()),
        _ => (SyncKind::Syncing, "syncing".into()),
    }
}

/// The toast that announces `block` on the collection called `name`.
pub fn problem_toast(name: &str, block: &Block) -> String {
    let reason = match block {
        Block::Refused { findings, .. } if any_secret(findings) => "the server found secrets",
        Block::Refused { .. } => "the server refused the push",
        Block::SignedOut => "you are signed out",
        Block::Gone => "the workspace is gone, or you no longer have access to it",
        Block::Hook { .. } => "a commit hook refused the commit",
        Block::Failed { .. } => "git failed",
        Block::Held { .. } => "something in git is waiting for you",
        Block::InTheWay { .. } => "something is in the way",
        Block::NotRemoved { .. } => "an old file could not be removed here",
        Block::NotWritten { .. } => "a branch switch is not finished here",
        _ => "it needs you",
    };
    format!("Sync of {name} stopped: {reason}.")
}

/// The toast for the first refused edit in the read-only collection called `name`.
pub fn read_only_toast(name: &str) -> String {
    format!("You can only read {name}, so your changes are not saved.")
}
