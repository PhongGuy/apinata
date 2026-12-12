//! The stdio launches a run would start.

use std::path::Path;

use apinata_core::{
    ItemPath, IterationData, LaunchConsent, McpLaunch, McpTarget, McpTransport, RequestFile,
    RunPlan, ScriptTrust, VarContext, iteration_total, prepare_mcp,
};

use crate::mcp_launch::{LaunchRow, launch_rows};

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
}

/// `launch_rows`, with each secret env value shown as `****`.
pub fn masked_launch_rows(launch: &McpLaunch) -> Vec<LaunchRow> {
    let mut rows = launch_rows(launch);
    // The env rows close the list, one per variable in order, so they line up from the end.
    let first_env = rows.len() - launch.env().len();
    for (row, var) in rows[first_env..].iter_mut().zip(launch.env()) {
        if var.secret {
            row.value = "****".to_owned();
        }
    }
    rows
}

/// The stdio launches `plan` would start over its iterations, deduped, stored ones apart.
pub fn pending_launches(
    plan: &RunPlan,
    ctx: &VarContext,
    data: Option<&IterationData>,
    count: Option<usize>,
    root: &Path,
    trust: Option<&Path>,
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
        for index in 0..total {
            let iteration = ctx.for_iteration(data, index, total);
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
                rows: masked_launch_rows(launch),
                target,
                consent,
                secret_differs: false,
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
