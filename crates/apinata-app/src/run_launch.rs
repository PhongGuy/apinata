//! The stdio launches a run would start.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use apinata_core::{
    ItemPath, IterationData, LaunchConsent, McpAnswer, McpAsk, McpTarget, McpTransport,
    RequestFile, RunPlan, ScriptPhase, ScriptTrust, VarContext, iteration_total, prepare_mcp,
};

use crate::confirm::{Ask, Choice};
use crate::mcp_launch::{LaunchAnswer, LaunchRow, launch_rows, warned};
use crate::mcp_launch_dialog::LaunchGroup;

/// The most command lines the run question lists.
pub const MAX_LISTED: usize = 20;

/// What resolving a run's stdio launches found.
#[derive(Debug, Default)]
pub struct Launches {
    /// At most `MAX_LISTED` lines not stored as Always, in plan order.
    pub ask: Vec<PendingLaunch>,
    /// A line past the cap was found, and resolution stopped there.
    pub more: bool,
    /// Stdio items not yet shown fully stored when resolution stopped.
    pub hidden: Vec<ItemPath>,
    /// The distinct stored lines met.
    pub stored: Vec<LaunchConsent>,
    /// Items with an iteration that did not resolve.
    pub unresolved: Vec<ItemPath>,
}

/// One command line the run would start, with every item that starts it.
#[derive(Debug, Clone)]
pub struct PendingLaunch {
    /// The items that resolve to this line, in plan order.
    pub items: Vec<ItemPath>,
    /// The line as rows, secret env values masked.
    pub rows: Vec<LaunchRow>,
    /// The resolved target, kept to approve and connect.
    pub target: McpTarget,
    /// The consent a yes gives for exactly this line.
    pub consent: LaunchConsent,
    /// Another line has the same masked rows, so the lines differ in a secret.
    pub secret_differs: bool,
    /// An item on the line runs a before-connect script first, which may change the line.
    pub scripted: bool,
}

/// The stdio launches `plan` would start over its iterations, deduped, stored ones apart.
pub fn pending_launches(
    plan: &RunPlan,
    ctx: &VarContext,
    data: Option<&IterationData>,
    count: Option<usize>,
    root: &Path,
    trust: Option<&Path>,
    scripts_enabled: bool,
) -> Launches {
    let total = iteration_total(data, count);
    // The trust file is read once; unreadable means nothing counts as stored.
    let stored_in = trust.and_then(|path| ScriptTrust::load(path).ok());

    // Each stdio item once, in plan order: members repeat per saved call.
    let mut items: Vec<(&ItemPath, &RequestFile)> = Vec::new();
    for ((path, request), call) in plan.items().zip(plan.requests()).zip(plan.calls()) {
        let stdio = call.is_some() && request.mcp_transport() == Some(McpTransport::Stdio);
        if stdio && !items.iter().any(|(seen, _)| *seen == path) {
            items.push((path, request));
        }
    }

    let mut out = Launches::default();
    'items: for (at, (path, request)) in items.iter().enumerate() {
        let mut item_unresolved = false;
        let scripted =
            scripts_enabled && !request.script(ScriptPhase::BeforeConnect).trim().is_empty();
        for index in 0..total {
            let iteration = ctx.for_iteration(data, index, total);
            #[expect(clippy::disallowed_methods, reason = "runs on a background thread")]
            let resolved = prepare_mcp(request, &iteration, root)
                .ok()
                .and_then(|target| {
                    let stored = stored_in
                        .as_ref()
                        .and_then(|t| t.launch_consent(root, &target));
                    let consent = stored
                        .clone()
                        .or_else(|| LaunchConsent::for_collection(root, &target))?;
                    Some((target, consent, stored.is_some()))
                });
            let Some((target, consent, stored)) = resolved else {
                item_unresolved = true;
                continue;
            };
            if stored {
                if !out.stored.contains(&consent) {
                    out.stored.push(consent);
                }
                continue;
            }
            if let Some(line) = out.ask.iter_mut().find(|l| l.consent == consent) {
                if !line.items.contains(path) {
                    line.items.push((*path).clone());
                }
                line.scripted |= scripted;
                continue;
            }
            if out.ask.len() == MAX_LISTED {
                // Resolving the rest would only cost time: this item and every later one
                // is named instead, so the person still sees what was left unlisted.
                out.more = true;
                out.hidden = items[at..].iter().map(|(p, _)| (*p).clone()).collect();
                if item_unresolved {
                    out.unresolved.push((*path).clone());
                }
                break 'items;
            }
            let Some(launch) = target.launch() else {
                continue;
            };
            out.ask.push(PendingLaunch {
                items: vec![(*path).clone()],
                rows: launch_rows(launch),
                target,
                consent,
                secret_differs: false,
                scripted,
            });
        }
        if item_unresolved {
            out.unresolved.push((*path).clone());
        }
    }

    // Lines whose masked rows match can differ only in a secret the rows hide.
    let shown: Vec<Vec<LaunchRow>> = out.ask.iter().map(|l| l.rows.clone()).collect();
    for (i, line) in out.ask.iter_mut().enumerate() {
        line.secret_differs = shown
            .iter()
            .enumerate()
            .any(|(j, rows)| j != i && *rows == line.rows);
    }
    out
}

/// Element id of the Always allow button.
pub const RUN_ALWAYS: &str = "run-launch-always";
/// Element id of the Allow for this run button.
pub const RUN_ONCE: &str = "run-launch-once";
/// Element id of the Run without them button.
pub const RUN_WITHOUT: &str = "run-launch-without";
/// Element id of the Cancel run button.
pub const RUN_CANCEL: &str = "run-launch-cancel";

/// The run question's explanation under its title.
pub const RUN_DETAIL: &str = "This run starts the programs below on your computer, with your \
    user's access. Approve them only if you trust where this collection came from. Approval \
    covers exactly these command lines. The files they read, and which program PATH finds, can \
    still change.";

/// The skip reason of an item whose command line was not allowed.
pub const SKIP_NOTE: &str = "it runs a local command you did not allow";

/// What the person chose in the run question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunLaunchAnswer {
    /// Store every listed line, then run.
    Always,
    /// Run the listed lines this time only.
    ThisRun,
    /// Run, skipping every item that starts an unstored line.
    Without,
    /// Run nothing.
    Cancel,
}

/// The run question about `launches`. Always is offered only when `always`; past the cap some
/// lines are not shown, so neither allow is offered. A warned listed row styles the allows as
/// danger. Cancel run is last, default and cancel.
pub fn run_ask(always: bool, launches: &Launches) -> Ask {
    let danger = launches.ask.iter().any(|l| warned(&l.rows));
    let choice = |id: &'static str, label: &'static str, allow: bool| Choice {
        id,
        label: label.into(),
        danger: allow && danger,
    };
    let mut choices = Vec::new();
    if !launches.more {
        if always {
            choices.push(choice(RUN_ALWAYS, "Always allow", true));
        }
        choices.push(choice(RUN_ONCE, "Allow for this run", true));
    }
    // Skipping the lines is not an allow, so it never takes the danger style.
    choices.push(choice(RUN_WITHOUT, "Run without them", false));
    choices.push(choice(RUN_CANCEL, "Cancel run", false));
    let last = choices.len() - 1;
    Ask {
        title: "Run local commands?".into(),
        detail: Some(RUN_DETAIL.into()),
        choices,
        default: last,
        cancel: last,
    }
}

/// The answer chosen index `index` of `ask` means; anything unknown is Cancel.
pub fn run_answer_of(ask: &Ask, index: usize) -> RunLaunchAnswer {
    match ask.choices.get(index).map(|c| c.id) {
        Some(RUN_ALWAYS) => RunLaunchAnswer::Always,
        Some(RUN_ONCE) => RunLaunchAnswer::ThisRun,
        Some(RUN_WITHOUT) => RunLaunchAnswer::Without,
        _ => RunLaunchAnswer::Cancel,
    }
}

/// The notes under the list: unresolved items counted, then whether lines went unshown.
pub fn launch_notes(launches: &Launches) -> Vec<String> {
    let mut notes = Vec::new();
    match launches.unresolved.len() {
        0 => {}
        1 => notes.push(
            "1 request builds its command line during the run, so it is not listed. The run \
             asks about it then."
                .to_owned(),
        ),
        n => notes.push(format!(
            "{n} requests build their command lines during the run, so they are not listed. \
             The run asks about them then."
        )),
    }
    if launches.more {
        notes.push(
            "More command lines are not shown, so they cannot be allowed here. Run without them \
             skips them."
                .to_owned(),
        );
    }
    notes
}

/// One group per `ask` entry, headed by its items' names joined with ", ".
pub fn launch_groups(launches: &Launches, name: impl Fn(&ItemPath) -> String) -> Vec<LaunchGroup> {
    (launches.ask.iter())
        .map(|line| LaunchGroup {
            heading: line.items.iter().map(&name).collect::<Vec<_>>().join(", "),
            note: {
                let parts = [
                    line.secret_differs.then_some("differs in a secret value"),
                    (line.scripted)
                        .then_some("a before-connect script runs first and may change this line"),
                ];
                let parts: Vec<&str> = parts.into_iter().flatten().collect();
                (!parts.is_empty()).then(|| parts.join(", "))
            },
            rows: line.rows.clone(),
        })
        .collect()
}

/// The items "Run without them" skips: those of every `ask` entry, then `hidden`, each once.
pub fn declined_items(launches: &Launches) -> Vec<ItemPath> {
    let mut out: Vec<ItemPath> = Vec::new();
    let asked = launches.ask.iter().flat_map(|line| line.items.iter());
    for item in asked.chain(&launches.hidden) {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    out
}

/// What an answer approves: Always and ThisRun give `stored` plus each `ask` consent,
/// Without gives `stored` only, Cancel nothing.
pub fn approved_for(answer: RunLaunchAnswer, launches: &Launches) -> Vec<LaunchConsent> {
    let asked = launches.ask.iter().map(|line| line.consent.clone());
    match answer {
        RunLaunchAnswer::Always | RunLaunchAnswer::ThisRun => {
            launches.stored.iter().cloned().chain(asked).collect()
        }
        RunLaunchAnswer::Without => launches.stored.clone(),
        RunLaunchAnswer::Cancel => Vec::new(),
    }
}

/// The callback a run asks before it starts a stdio command line.
pub type RunConsent = Arc<dyn Fn(&McpTarget) -> Option<LaunchConsent> + Send + Sync>;

/// The lines approved for one run, shared by its consent and its mid-run question.
pub type Approved = Arc<Mutex<Vec<LaunchConsent>>>;

/// The run's consent: an approved line, else one stored as Always (read at connect), else none.
pub fn run_consent(approved: Approved, root: PathBuf, trust: Option<PathBuf>) -> RunConsent {
    // The approved set answers without file IO; only a miss reads the trust file, so a line
    // stored as Always during the run (or one that resolved only at run time) still runs.
    Arc::new(move |target: &McpTarget| {
        let line = LaunchConsent::for_collection(&root, target);
        let known = |c: &LaunchConsent| {
            let set = approved.lock().unwrap_or_else(PoisonError::into_inner);
            set.contains(c)
        };
        line.filter(known)
            .or_else(|| crate::mcp_launch::approved(trust.as_deref(), &root, target))
    })
}

/// One mid-run question: the line, its rows, and where the answer goes.
#[derive(Debug)]
pub struct MidRunAsk {
    /// The line built during the run.
    pub target: McpTarget,
    /// The line as rows, secret env values masked.
    pub rows: Vec<LaunchRow>,
    /// Where the consent for the line goes; `None` or a drop refuses it.
    pub reply: tokio::sync::oneshot::Sender<Option<LaunchConsent>>,
}

/// The run's `McpAsk`: sends each question over `asks`; a closed channel or a dropped reply
/// answers `None`.
pub fn run_mid_ask(asks: async_channel::Sender<MidRunAsk>) -> McpAsk {
    // The send happens before the future is built, so the future owns only the reply end
    // and outlives the borrowed target.
    Arc::new(move |target: &McpTarget| -> McpAnswer {
        let Some(launch) = target.launch() else {
            return Box::pin(async { None });
        };
        let (reply, answer) = tokio::sync::oneshot::channel();
        let ask = MidRunAsk {
            target: target.clone(),
            rows: launch_rows(launch),
            reply,
        };
        if asks.try_send(ask).is_err() {
            return Box::pin(async { None });
        }
        Box::pin(async move { answer.await.ok().flatten() })
    })
}

/// Element id of the mid-run Always allow button.
pub const MID_ALWAYS: &str = "run-mid-always";
/// Element id of the mid-run Allow for this run button.
pub const MID_ONCE: &str = "run-mid-once";
/// Element id of the mid-run Don't start it button.
pub const MID_DENY: &str = "run-mid-deny";

/// The mid-run question's explanation under its title.
pub const MID_DETAIL: &str = "This command line was built during the run, so the question \
    before the run could not show it. It starts on your computer with your user's access. \
    Approve it only if you trust where this collection came from.";

/// The mid-run question about `rows`. Always is offered only when `always`, and a warned row
/// styles the allows as danger. Don't start it is last, default and cancel.
pub fn mid_run_ask(always: bool, rows: &[LaunchRow]) -> Ask {
    let danger = warned(rows);
    let choice = |id: &'static str, label: &'static str, allow: bool| Choice {
        id,
        label: label.into(),
        danger: allow && danger,
    };
    let mut choices = Vec::new();
    if always {
        choices.push(choice(MID_ALWAYS, "Always allow", true));
    }
    choices.push(choice(MID_ONCE, "Allow for this run", true));
    choices.push(choice(MID_DENY, "Don't start it", false));
    let last = choices.len() - 1;
    Ask {
        title: "Run this local command?".into(),
        detail: Some(MID_DETAIL.into()),
        choices,
        default: last,
        cancel: last,
    }
}

/// The answer index `index` of `ask` means; anything unknown is `LaunchAnswer::Cancel`.
pub fn mid_answer_of(ask: &Ask, index: usize) -> LaunchAnswer {
    match ask.choices.get(index).map(|c| c.id) {
        Some(MID_ALWAYS) => LaunchAnswer::Always,
        Some(MID_ONCE) => LaunchAnswer::Once,
        _ => LaunchAnswer::Cancel,
    }
}
