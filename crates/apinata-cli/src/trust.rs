//! `apinata trust`: edit one collection's trusted and denied hosts in the per-user trust file.
//! `apinata trust scripts` approves the collection's script texts in the script trust file.
//! Every change loads and saves the file under its lock, so none made by another program is
//! lost, and a file that fails to load is never saved over.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, anyhow, bail};
use apinata_core::{
    Collection, ContextOptions, McpPlan, PlanOptions, ScriptDecision, ScriptTextKind, ScriptTrust,
    TrustError, TrustStore, VarContext, is_hidden_char, is_variation_selector, plan_script_texts,
    typed_host,
};

use crate::collection_arg;
use crate::run::find_root;
use crate::{EXIT_USAGE, TrustAction, TrustArgs};

/// Apply `args` and print its outcome: exit 0 on success, 3 with `error: ...` on any failure.
pub fn run(args: &TrustArgs) -> ExitCode {
    // Scripts never load the hosts file and print as they go, since they ask on stdin.
    let outcome = match &args.action {
        TrustAction::Scripts { yes } => scripts(args, *yes),
        _ => apply(args).map(|lines| {
            for line in lines {
                outln!("{}", shown(&line));
            }
        }),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {}", shown(&format!("{e:#}")));
            ExitCode::from(EXIT_USAGE)
        }
    }
}

// Each change goes through `TrustStore::update`, so any error (bad host, missing collection,
// unreadable, malformed or busy file) leaves the file as it was. Listing takes no lock.
fn apply(args: &TrustArgs) -> anyhow::Result<Vec<String>> {
    let root = collection_arg::with_hint(
        collection_root(args.collection.as_deref()),
        "pass the collection with --collection <DIR>",
    )?;
    let file = match &args.trust_file {
        Some(file) => file.clone(),
        None => TrustStore::default_path().ok_or(TrustError::NoDirectory)?,
    };
    let shown_root = root.display();
    let line = match &args.action {
        TrustAction::Add { host } => {
            let host = bare_host(host)?;
            TrustStore::update(file, |store| store.trust(&root, &host))?;
            format!("trusted {host} for {shown_root}")
        }
        TrustAction::Deny { host } => {
            let host = bare_host(host)?;
            TrustStore::update(file, |store| store.deny(&root, &host))?;
            format!("denied {host} for {shown_root}")
        }
        // A refused host changes nothing in the store, so its error passes through `update` as
        // a value and nothing is saved.
        TrustAction::Remove { host } => {
            TrustStore::update(file, |store| Ok(remove(store, &root, host)))??
        }
        TrustAction::List => {
            let store = TrustStore::load(file)?;
            let trusted = store
                .trusted(&root)
                .into_iter()
                .map(|h| format!("trusted {h}"));
            let unreadable = store.unreadable_denied(&root);
            let denied = store
                .denied(&root)
                .into_iter()
                .chain(unreadable.iter().cloned())
                .map(|h| format!("denied {h}"));
            let lines = trusted.chain(denied).collect();
            if !crate::query_notice::quiet() {
                let key = json_key(&store.stored_key(&root))?;
                let path = shown(&store.path().display().to_string());
                eprintln!("stored under {key} in {path}");
            }
            for raw in &unreadable {
                let warning = format!(
                    "warning: the denied entry \"{raw}\" names no host, so trusted hosts are \
                     paused for this collection; remove it with \"apinata trust remove\""
                );
                eprintln!("{}", shown(&warning));
            }
            return Ok(lines);
        }
        TrustAction::Scripts { .. } => unreachable!("`run` handles scripts"),
    };
    Ok(vec![line])
}

/// Takes the host `typed` names off both of `root`'s lists in `store`, and returns the line that
/// says so, or that it was not listed.
fn remove(store: &mut TrustStore, root: &Path, typed: &str) -> anyhow::Result<String> {
    // A denied entry that names no host can only be removed by its exact text.
    let host = if store.unreadable_denied(root).iter().any(|raw| raw == typed) {
        typed.to_owned()
    } else {
        bare_host(typed)?
    };
    let root_shown = root.display();
    Ok(if store.remove(root, &host) {
        format!("removed {host} for {root_shown}")
    } else {
        format!("{host} was not listed for {root_shown}")
    })
}

// Plan the whole collection as a fresh run would, gRPC and MCP items included (stdio ones too,
// since planning only reads files), list each text the trust file does not approve, and on
// confirmation allow scripts and approve exactly those hashes.
fn scripts(args: &TrustArgs, yes: bool) -> anyhow::Result<()> {
    let root = collection_arg::with_hint(
        collection_root(args.collection.as_deref()),
        "pass the collection with --collection <DIR>",
    )?;
    let file = match &args.script_trust_file {
        Some(file) => file.clone(),
        None => ScriptTrust::default_path().ok_or(TrustError::NoDirectory)?,
    };
    let trust = ScriptTrust::load(&file)?;
    let collection = Collection::open(&root)?;
    let ctx = VarContext::new(&collection, ContextOptions::new())?;
    let plan = collection.plan_with(
        collection.root(),
        &PlanOptions::new()
            .grpc(true)
            .mcp(McpPlan::new().stdio(true)),
    )?;
    let pending: Vec<_> = plan_script_texts(&plan, &ctx)
        .into_iter()
        .filter(|(_, t)| !trust.is_approved(&root, &t.hash))
        .collect();
    let shown_root = shown(&root.display().to_string());
    if pending.is_empty() {
        outln!("no scripts need approval for {shown_root}");
        return Ok(());
    }
    for (item, text) in &pending {
        let label = match &text.kind {
            ScriptTextKind::Script { phase, level } => {
                format!("{} script ({level})", phase.as_str())
            }
            ScriptTextKind::Variable { name } => format!("variable {name}"),
            ScriptTextKind::AssertionLeft => "assertion left side".to_owned(),
            ScriptTextKind::AssertionRight => "assertion right side".to_owned(),
            _ => "script text".to_owned(),
        };
        outln!("{}", shown(&format!("{item}: {label}")));
        for line in text.shown.split('\n') {
            outln!("    {}", shown_keeping_tabs(line));
        }
    }
    let n = pending.len();
    let count = if n == 1 {
        "1 script".to_owned()
    } else {
        format!("{n} scripts")
    };
    let question = format!("Approve {count} and allow scripts for {shown_root}? [y/N] ");
    if !yes && !confirm(&question) {
        outln!("nothing was approved");
        return Ok(());
    }
    // Updated under the trust file's lock after the question, so a change the app saved
    // meanwhile is kept; the hashes approved are still exactly those shown.
    ScriptTrust::update(&file, |trust| {
        trust.set_decision(&root, Some(ScriptDecision::Allowed));
        trust.approve(&root, pending.iter().map(|(_, t)| &t.hash));
    })?;
    outln!("approved {count} for {shown_root}");
    Ok(())
}

/// Asks `question` on stdout; only `y` or `yes`, in any case, agrees, and end of input declines.
pub(crate) fn confirm(question: &str) -> bool {
    out!("{question}");
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    let answer = answer.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

/// The canonical collection root containing `--collection`, or the working directory, found
/// as `apinata mcp` finds it, so the key matches the one the app and server use.
pub(crate) fn collection_root(collection: Option<&Path>) -> anyhow::Result<PathBuf> {
    let start = match collection {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir().context("cannot read the working directory")?,
    };
    let start = std::fs::canonicalize(&start)
        .with_context(|| format!("cannot open {}", start.display()))?;
    Ok(find_root(&start)?.to_path_buf())
}

/// [`collection_root`] for the listing commands, which refuse a `--collection` that is a file
/// rather than quietly listing the collection around it.
pub(crate) fn directory_root(collection: Option<&Path>) -> anyhow::Result<PathBuf> {
    if let Some(path) = collection
        && !path.is_dir()
    {
        bail!("{} is not a directory", path.display());
    }
    collection_root(collection)
}

/// `typed` as a normalised host: a bare host, or a pasted http or https URL's host. A URL
/// with a user name or a bare authority is refused, so no list gains a host the user did not read.
fn bare_host(typed: &str) -> anyhow::Result<String> {
    typed_host(typed).map_err(|message| anyhow!(message))
}

/// `text` with each [`is_hidden_char`] written as a `\u{..}` escape and variation selectors
/// dropped, so echoed hosts and paths cannot drive or disguise the terminal.
pub(crate) fn shown(text: &str) -> String {
    text.chars()
        .filter(|&c| !is_variation_selector(c))
        .map(|c| {
            if is_hidden_char(c) {
                c.escape_unicode().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// `key` as a JSON string, quotes included, that reads back as the same text. Each character
/// that [`shown`] escapes or drops is written as JSON's own `\uXXXX`, so the key can be pasted.
fn json_key(key: &str) -> anyhow::Result<String> {
    let mut json = String::new();
    for c in serde_json::to_string(key)?.chars() {
        if is_hidden_char(c) || is_variation_selector(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                json.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            json.push(c);
        }
    }
    Ok(json)
}

/// One line of script text as [`shown`] writes it, but with tabs kept for indentation.
fn shown_keeping_tabs(line: &str) -> String {
    line.split('\t').map(shown).collect::<Vec<_>>().join("\t")
}
