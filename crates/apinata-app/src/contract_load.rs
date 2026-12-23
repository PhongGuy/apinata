//! Loading the description a send is checked against: the gate in front of a link (whether
//! it may be fetched without asking, the question asked otherwise, how it is shown) and the
//! one detached load the collection actor hands out.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use apinata_core::contract::{Contract, ContractError};
use apinata_core::import::{SourceFetch, SpecLocation, fetch_source};
use apinata_core::{DescriptionOrigin, FileAccess, ScriptTrust, display_host, normalize_bare_host};
use gpui_kit::{AppContext as _, AsyncApp, Entity, WeakEntity};
use url::Url;

use crate::app::AppState;
use crate::command::Command;
use crate::confirm::{self, Ask, Choice};
use crate::contract_cache::{ContractLoad, ContractPlan};
use crate::executor;
use crate::script_gate;
use crate::tokio_bridge;
use crate::workspace::Workspace;

/// The description fetch gives up after this long, redirects included.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// What to do with a description link before fetching it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkGate {
    /// Fetch without asking.
    Fetch,
    /// Ask the person first.
    Ask,
    /// The person said never for this host.
    Refused,
}

/// Loopback or `typed`: Fetch. Allowed before: Fetch. Refused before: Refused, unless the
/// person asked for this load (`by_person`), then Ask. Never answered: Ask.
pub fn link_gate(host: &str, answer: Option<bool>, typed: bool, by_person: bool) -> LinkGate {
    if typed || is_loopback_host(host) {
        return LinkGate::Fetch;
    }
    match answer {
        Some(true) => LinkGate::Fetch,
        Some(false) if !by_person => LinkGate::Refused,
        Some(false) | None => LinkGate::Ask,
    }
}

/// Whether `host`, as the URL parser writes it, is `localhost` or a loopback address. The
/// address is parsed, never matched by prefix, so a name such as `127.0.0.1.example.com` and
/// anything that does not parse count as another host.
pub(crate) fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" {
        return true;
    }
    let bracketed = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    match bracketed {
        Some(v6) => v6
            .parse::<Ipv6Addr>()
            .is_ok_and(|ip| apinata_core::is_loopback(ip.into())),
        None => host
            .parse::<Ipv4Addr>()
            .is_ok_and(|ip| apinata_core::is_loopback(ip.into())),
    }
}

/// The link's host in lower case; `None` when the link has none.
pub fn link_host(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    url.host_str().map(str::to_ascii_lowercase)
}

/// The link as shown and logged: scheme, host, port and path, without user info, query or
/// fragment. A link that does not parse is shown as `the link`.
pub fn shown_link(link: &str) -> String {
    let Ok(url) = Url::parse(link) else {
        return "the link".to_owned();
    };
    let Some(host) = url.host_str() else {
        return "the link".to_owned();
    };
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!("{}://{host}{port}{}", url.scheme(), url.path())
}

/// The question asked before the first fetch from an address.
pub fn fetch_question(link: &str) -> Ask {
    // The link gets its own line, so a long one wraps after the host and never between the
    // scheme and the host.
    let mut detail = format!(
        "This collection checks responses against:\n{}\nFetch it only if you trust where this \
         collection came from.",
        shown_link(link)
    );
    // Fetch covers the address, Never the whole host; a link with no origin never gets here.
    if let Some(origin) = DescriptionOrigin::of(link) {
        detail.push_str(&format!(
            " Fetch also allows other links on {}; choosing Never refuses every link on {}.",
            origin.shown(),
            display_host(origin.host())
        ));
    }
    Ask {
        title: "Fetch this collection's OpenAPI description?".into(),
        detail: Some(detail.into()),
        // The safe default is the primary, so it sits last, at the footer's right edge.
        choices: vec![
            Choice {
                id: "contract-fetch-allow",
                label: "Fetch".into(),
                danger: false,
            },
            Choice {
                id: "contract-fetch-never",
                label: "Never from this host".into(),
                danger: false,
            },
            Choice {
                id: "contract-fetch-skip",
                label: "Not now".into(),
                danger: false,
            },
        ],
        default: 2,
        cancel: 2,
    }
}

/// Why a link the person did not allow was not fetched.
pub fn refusal(host: &str) -> String {
    format!("fetching the OpenAPI description from {host} is not allowed")
}

/// The contract to check a send or run in `root` against, and the note to show when there is
/// none though checking is switched on. The whole exchange with the actor (ask, carry out a
/// load when handed one, ask again) runs in one detached task that always finishes; the
/// caller only waits for its answer, so a cancelled send drops its wait and nothing else.
/// `by_person` marks a load the person asked for by name (Retry, Fetch again).
pub async fn resolve_contract(
    workspace: &Entity<Workspace>,
    root: &Path,
    by_person: bool,
    cx: &mut AsyncApp,
) -> (Option<Contract>, Option<String>) {
    let (answer, wait) = async_channel::bounded(1);
    let (workspace, root) = (workspace.downgrade(), root.to_path_buf());
    cx.spawn(async move |cx| {
        let resolved = exchange(&workspace, &root, by_person, cx).await;
        let _ = answer.try_send(resolved);
    })
    .detach();
    wait.recv().await.unwrap_or((None, None))
}

/// Drops what the collection keeps and loads its description again now, asking as the person:
/// `None` when it loaded or checking is off, else the "Not checked: ..." note. The load passes
/// the same gate as a send's, so a link nobody allowed is asked about before any fetch.
pub async fn refetch(
    workspace: &Entity<Workspace>,
    root: &Path,
    cx: &mut AsyncApp,
) -> Option<String> {
    let sent = workspace.update(cx, |w, cx| w.send(root, Command::ContractRetry, cx));
    sent?;
    resolve_contract(workspace, root, true, cx).await.1
}

// Asks the actor until it answers with something kept. A load ticket is carried out here and
// always reported, since every other send of the collection waits on that report.
async fn exchange(
    workspace: &WeakEntity<Workspace>,
    root: &Path,
    by_person: bool,
    cx: &mut AsyncApp,
) -> (Option<Contract>, Option<String>) {
    loop {
        let (reply, answer) = async_channel::bounded(1);
        let asked = workspace.update(cx, |w, cx| w.send(root, Command::Contract { reply }, cx));
        if !matches!(asked, Ok(Some(_))) {
            return (None, None);
        }
        let load = match answer.recv().await {
            Ok(ContractPlan::Ready(contract)) => return (Some(contract), None),
            Ok(ContractPlan::Failed(reason)) => {
                return (None, Some(format!("Not checked: {reason}")));
            }
            Ok(ContractPlan::Load(load)) => load,
            Ok(ContractPlan::Off) | Err(_) => return (None, None),
        };
        let ticket = load.ticket;
        let outcome = run_load(load, root, by_person, cx).await;
        let report = Command::ContractLoaded { ticket, outcome };
        let reported = workspace.update(cx, |w, cx| w.send(root, report, cx));
        if !matches!(reported, Ok(Some(_))) {
            return (None, None);
        }
    }
}

// Reads the file, or fetches the link when the gate lets it through, and parses the result.
// Every path ends: the read is capped, the fetch times out, and a stopped task is a failure.
async fn run_load(
    load: ContractLoad,
    root: &Path,
    by_person: bool,
    cx: &mut AsyncApp,
) -> Result<Contract, String> {
    let ContractLoad {
        location,
        context,
        typed,
        ..
    } = load;
    let link = match location {
        SpecLocation::File(path) => {
            let read = move || Contract::read_in(&context, &path, FileAccess::Anywhere);
            return off_thread(cx, read).await;
        }
        SpecLocation::Link(link) => link,
        // A kind of source this build cannot load is not loaded.
        _ => return Err(ContractError::NoSource.to_string()),
    };
    let fetch_error = |text: &str| ContractError::Fetch(text.to_owned()).to_string();
    // The gate, the kept answer and the write all go by the link's normalised address, so a
    // Never on the host also covers its spellings with a trailing dot or a default port.
    let Some(origin) = DescriptionOrigin::of(&link) else {
        return Err(fetch_error("not a valid URL"));
    };
    let host = origin.host().to_owned();
    let trust = trust_path(cx);
    let answer = match trust.clone() {
        Some(path) => {
            let (root, origin) = (root.to_path_buf(), origin.clone());
            let read = move || {
                ScriptTrust::load(path)
                    .ok()?
                    .contract_fetch_origin(&root, &origin)
            };
            cx.background_spawn(async move { read() }).await
        }
        None => None,
    };
    match link_gate(&host, answer, typed, by_person) {
        LinkGate::Fetch => {}
        LinkGate::Refused => return Err(refusal(&host)),
        // Only an explicit Fetch goes on. The answer is written before the fetch starts, and
        // a session with nowhere to keep it or nobody to ask refuses without asking.
        LinkGate::Ask => {
            let Some(path) = trust.clone() else {
                return Err(refusal(&host));
            };
            let allow = match ask_fetch(&link, cx).await {
                Some("contract-fetch-allow") => true,
                Some("contract-fetch-never") => false,
                _ => return Err(refusal(&host)),
            };
            let (root, kept) = (root.to_path_buf(), origin.clone());
            let written = cx
                .background_spawn(async move {
                    ScriptTrust::update(path, |t| {
                        t.set_contract_fetch_origin(&root, &kept, Some(allow))
                    })
                })
                .await;
            // An answer that could not be kept still holds for this load.
            if written.is_ok() {
                cx.update(|cx| {
                    let Some(state) = cx.try_global::<AppState>() else {
                        return;
                    };
                    let approvals = state.approvals.clone();
                    approvals.update(cx, |a, cx| a.note_contract_answers(cx));
                });
            }
            if !allow {
                return Err(refusal(&host));
            }
        }
    }
    let ready = cx.update(|cx| {
        let fetch = executor::shared(cx)?.source_fetch();
        tokio_bridge::is_running(cx).then_some(fetch)
    });
    let Some(fetch) = ready else {
        return Err(fetch_error("the app's network is not ready"));
    };
    // A typed link allows its address for later sessions only once a save writes it.
    let fetch = description_fetch(fetch, &link);
    let fetched = tokio_bridge::spawn(cx, async move { fetch_source(&link, &fetch).await }).await;
    let bytes = match fetched {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => return Err(fetch_error(&e.to_string())),
        Err(_) => return Err(fetch_error("the fetch stopped unexpectedly")),
    };
    off_thread(cx, move || Contract::parse_in(&context, &bytes)).await
}

// Asks the first-use question in the window a send's dialogs open in, and waits. The chosen
// button's id; `None` without a window or when the dialog goes away unanswered.
async fn ask_fetch(link: &str, cx: &mut AsyncApp) -> Option<&'static str> {
    let window = cx.update(|cx| script_gate::dialog_window(cx))?;
    let question = fetch_question(link);
    let ids: Vec<&'static str> = question.choices.iter().map(|c| c.id).collect();
    let answer = window
        .update(cx, |_, window, cx| confirm::ask(question, window, cx))
        .ok()?;
    let index = answer.recv().await.ok()?;
    ids.get(index).copied()
}

/// `fetch` as a description is fetched with it: given up after `FETCH_TIMEOUT`, and admitting
/// no host but `link`'s own, so a redirect elsewhere fails. A remote link's fetch is held to
/// its address (scheme, host and port), with one http to https upgrade on default ports; the
/// proxy the person configured may still carry it. A link whose host cannot be named the
/// way the policy names hosts admits none.
pub fn description_fetch(mut fetch: SourceFetch, link: &str) -> SourceFetch {
    fetch.timeout = FETCH_TIMEOUT;
    let allowed = link_host(link).and_then(|host| normalize_bare_host(&host));
    fetch
        .same_origin()
        .host_policy(move |host| allowed.as_deref() == Some(host))
        .admit_configured_proxy()
}

// Runs the read or parse off the main thread. A panic in it becomes a failure, so the load
// still reports.
async fn off_thread(
    cx: &AsyncApp,
    work: impl FnOnce() -> Result<Contract, ContractError> + Send + 'static,
) -> Result<Contract, String> {
    let done = cx
        .background_spawn(async move { catch_unwind(AssertUnwindSafe(work)) })
        .await;
    match done {
        Ok(outcome) => outcome.map_err(|e| e.to_string()),
        Err(_) => Err("the OpenAPI description could not be loaded".to_owned()),
    }
}

// Where the kept fetch answers live; `None` in a session without app state or a trust file.
fn trust_path(cx: &AsyncApp) -> Option<PathBuf> {
    cx.update(|cx| {
        let state = cx.try_global::<AppState>()?;
        let path = state.approvals.read(cx).script_trust()?;
        Some(path.to_path_buf())
    })
}
