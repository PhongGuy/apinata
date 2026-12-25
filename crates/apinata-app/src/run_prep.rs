//! The plan-making steps a runner tab shares between a normal run and a load run: asking
//! the actor for the saved plan, narrowing it, and scanning its requests in the background.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::task::Poll;

use apinata_core::{Executor, ItemPath, PlanOptions, RequestFile, RunPlan, TagFilter, VarContext};
use gpui_kit::{App, AppContext as _, Entity, Task};

use crate::command::{Command, PlanError, Planned};
use crate::runner_model::RunTarget;
use crate::send_model::{extend_unique, secret_values};
use crate::workspace::Workspace;

/// The actor's reply to a plan request; a channel that closes unanswered means it is gone.
pub(crate) type PlanAnswer = async_channel::Receiver<Result<Planned, PlanError>>;

/// Asks the workspace actor for the saved plan of `target` under `root`; `None` means the
/// collection is gone. `options` decide which session kinds the plan keeps and why others skip.
pub(crate) fn send_plan(
    workspace: &Entity<Workspace>,
    root: &Path,
    target: &RunTarget,
    options: PlanOptions,
    cx: &mut App,
) -> (Option<u64>, PlanAnswer) {
    let (reply, answer) = async_channel::bounded(1);
    let command = match target {
        RunTarget::Scope(item) => Command::PlanSaved {
            item: item.clone(),
            options,
            reply,
        },
        RunTarget::Items(items) => Command::PlanSavedItems {
            items: items.clone(),
            options,
            reply,
        },
    };
    let sent = workspace.update(cx, |w, cx| w.send(root, command, cx));
    (sent, answer)
}

/// The plan narrowed to the tag filter, then to tested requests when `tests_only`, then to the
/// checked items; the message when the checked items rule everything out.
pub(crate) fn narrow(
    plan: RunPlan,
    filter: &TagFilter,
    tests_only: bool,
    unchecked: &HashSet<ItemPath>,
) -> Result<RunPlan, String> {
    let plan = plan.filter_tags(filter);
    let plan = if tests_only {
        plan.retain_tested()
    } else {
        plan
    };
    choose_checked(plan, unchecked).map_err(|e| e.to_string())
}

// The plan narrowed to the requests the runner's checkboxes leave in, in plan order.
fn choose_checked(
    plan: RunPlan,
    unchecked: &HashSet<ItemPath>,
) -> Result<RunPlan, apinata_core::SelectError> {
    let chosen: Vec<ItemPath> = (plan.items())
        .filter(|item| !unchecked.contains(*item))
        .cloned()
        .collect();
    plan.choose(&chosen)
}

/// The union of the plan's prompt labels, in plan order.
pub(crate) fn prompt_labels_of(planned: &Planned) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for request in planned.plan.requests() {
        for label in apinata_core::prompt_labels(request, &planned.context) {
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
    }
    labels
}

/// The union of the plan's prompt labels, in plan order, with the plan handed back.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used once the models wait for it")
)]
pub(crate) fn scan_labels(planned: Planned, cx: &App) -> Task<(Planned, Vec<String>)> {
    scan(
        "labels",
        planned,
        Vec::new(),
        cx,
        |labels, file, context| {
            extend_unique(labels, apinata_core::prompt_labels(file, context));
        },
    )
}

/// Every secret value the plan's requests know, in plan order, with the plan handed back.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used once the models wait for it")
)]
pub(crate) fn scan_secrets(planned: Planned, cx: &App) -> Task<(Planned, Vec<String>)> {
    scan(
        "secrets",
        planned,
        Vec::new(),
        cx,
        |secrets, file, context| {
            extend_unique(secrets, secret_values(file, context));
        },
    )
}

/// Every non-local host the plan can reach through `exec`, proxies included, with the plan handed
/// back.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used once the models wait for it")
)]
pub(crate) fn scan_hosts(
    planned: Planned,
    exec: &Executor,
    cx: &App,
) -> Task<(Planned, BTreeSet<String>)> {
    let proxies = apinata_core::network_hosts(exec.network());
    scan("hosts", planned, proxies, cx, |hosts, file, context| {
        hosts.extend(apinata_core::request_hosts(file, context));
    })
}

// Reads each request file of `planned` into `found` on a background thread. One read can take
// most of a second and cannot be interrupted, so the loop yields after every request: dropping
// the task stops it there.
fn scan<T: Send + 'static>(
    job: &'static str,
    planned: Planned,
    mut found: T,
    cx: &App,
    read: impl Fn(&mut T, &RequestFile, &VarContext) + Send + 'static,
) -> Task<(Planned, T)> {
    let executor = cx.background_executor().clone();
    cx.background_spawn(async move {
        {
            // An MCP item is planned once per saved call, and every call reads the same file.
            let mut seen = HashSet::new();
            for (item, request) in planned.plan.items().zip(planned.plan.requests()) {
                if !seen.insert(item) {
                    continue;
                }
                debug_assert!(
                    !executor.is_main_thread(),
                    "scanning {job} would block the UI thread"
                );
                #[cfg(test)]
                probe::note(job, item);
                read(&mut found, request, &planned.context);
                yield_now().await;
            }
        }
        (planned, found)
    })
}

// Gives the thread back once, so a dropped task ends here instead of at its next request.
async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// What the jobs of the running test have read, and how often anything scanned for secrets. The
/// test scheduler runs every task on the test's own thread, so parallel tests never mix.
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::{Cell, RefCell};

    use apinata_core::ItemPath;

    thread_local! {
        static SEEN: RefCell<Vec<(&'static str, String)>> = const { RefCell::new(Vec::new()) };
        static SECRET_SCANS: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn note(job: &'static str, item: &ItemPath) {
        SEEN.with_borrow_mut(|seen| seen.push((job, item.as_str().to_owned())));
    }

    /// Counts one call of `secret_values`, whoever makes it.
    pub(crate) fn note_secret_scan() {
        SECRET_SCANS.set(SECRET_SCANS.get() + 1);
    }

    /// How often `secret_values` ran.
    pub(crate) fn secret_scans() -> usize {
        SECRET_SCANS.get()
    }

    /// Each request read so far, with the job that read it.
    pub(crate) fn seen() -> Vec<(&'static str, String)> {
        SEEN.with_borrow(Clone::clone)
    }

    /// Forgets what was read and counted.
    pub(crate) fn clear() {
        SECRET_SCANS.set(0);
        SEEN.with_borrow_mut(Vec::clear);
    }
}
