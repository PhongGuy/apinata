//! The plan-making steps a runner tab shares between a normal run and a load run: asking
//! the actor for the saved plan, narrowing it, and gathering its prompts.

use std::collections::HashSet;
use std::path::Path;

use apinata_core::{ItemPath, PlanOptions, RunPlan, TagFilter};
use gpui_kit::{App, Entity};

use crate::command::{Command, PlanError, Planned};
use crate::runner_model::RunTarget;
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
