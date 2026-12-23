//! The load engine: virtual users looping over a plan, folded into one report.

use std::collections::HashMap;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::{Id, JoinSet};
use tokio::time::Instant;
use tokio_util::sync::DropGuard;

use super::aggregate::{Aggregator, Finish, LoadSnapshot, Sample};
use super::checks::{precheck, resolved_checks};
use super::gate::{GateRefusal, LoadGate, gate_refusal};
use super::options::{LoadError, LoadOptions};
use super::report::{LoadCounts, LoadReport, LoadStop};
use super::roster::Roster;
use super::schedule::{ChangeKind, schedule};
use super::timeline::{Frame, bucket_width};
use crate::runner::{RunStop, Walk};
use crate::{
    CancelHandle, Executor, ItemPath, IterationData, RequestResult, RunEvent, RunOptions, RunPlan,
    VarContext,
};

/// How many samples may wait for the aggregator before users pause sending.
const SAMPLE_BUFFER: usize = 1024;

/// Stands in for a deadline that never comes; a year keeps `Instant` addition from overflowing.
const FAR: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// What a load run reports while it runs.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum LoadEvent {
    /// The run passed its checks and is starting this many users.
    Started {
        /// How many users the run starts, ramp-up included.
        users: usize,
    },
    /// The figures so far.
    Tick(LoadSnapshot),
    /// The run ended; the report carries the same figures in full.
    Finished(LoadSummary),
}

/// The headline figures of a finished load run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadSummary {
    /// How long the run took.
    pub elapsed: Duration,
    /// Requests sent and how they ended.
    pub counts: LoadCounts,
    /// Why the run ended.
    pub stop: LoadStop,
}

/// What every user of one run shares.
struct Shared {
    plan: RunPlan,
    names: Vec<String>,
    run: RunOptions,
    data: Option<IterationData>,
    limit: Option<u64>,
    /// The next global iteration index; a user draws one per iteration.
    draws: AtomicU64,
    iterations: AtomicU64,
    active: AtomicUsize,
    peak: AtomicUsize,
    /// Why the first gate refusal stops the run, its host redacted.
    refused: OnceLock<LoadStop>,
    /// When the run started; samples are stamped relative to it.
    start: Instant,
    inner: CancelHandle,
    /// Stops every user before its next request, without cutting one in flight.
    halt: CancelHandle,
}

/// Runs `plan` as `load.users` virtual users on `exec`'s settings until the bound in `load`,
/// reporting progress to `on_event`. Refuses before sending anything when the run cannot run
/// safely. Dropping the future stops every user.
pub async fn run_load(
    plan: RunPlan,
    ctx: VarContext,
    exec: Arc<Executor>,
    run: RunOptions,
    load: LoadOptions,
    cancel: CancelHandle,
    mut on_event: Box<dyn FnMut(LoadEvent) + Send>,
) -> Result<LoadReport, LoadError> {
    let gate = LoadGate::new(&load.confirmed, exec.host_policy());
    precheck(&plan, &ctx, exec.network(), &run, &load, &gate)?;
    let stages = load.resolved_stages()?;
    let changes = schedule(&stages);
    // Dropping this future drops the guard, which cancels every user's sends.
    let (inner, _guard) = cancel.child_until_dropped();
    // Tokens are fetched once, through the gate, before any user starts; the fetcher then goes,
    // so its pooled connections are not held for the whole run.
    let fetcher = exec.load_user(Arc::new(exec.cookies().detached()), gate.clone());
    for request in plan.requests() {
        let _ = fetcher
            .prepare_auth(request, &ctx, run.authorize_options(), &inner)
            .await;
    }
    drop(fetcher);
    let items: Vec<ItemPath> = plan.items().cloned().collect();
    let load_errors = plan.load_errors().to_vec();
    let skipped_files = plan.skipped_files().to_vec();
    let bound = load.bound(&stages);
    let frame = Frame::new(
        load.profile.kind(),
        stages.clone(),
        bucket_width(bound, load.grace, load.tick, load.timeline_points),
        load.timeline_points,
        load.duration,
    );
    // A cancel during the fetch ends the run here, with no user started.
    if cancel.is_cancelled() {
        let report = Aggregator::new(items).framed(frame).finish(Finish {
            shape: load.shape(),
            elapsed: Duration::ZERO,
            peak_users: 0,
            iterations: 0,
            stop: LoadStop::Cancelled,
            load_errors,
            skipped_files,
            limits: load.limits,
        });
        on_event(LoadEvent::Finished(LoadSummary {
            elapsed: report.elapsed,
            counts: report.counts,
            stop: report.stop.clone(),
        }));
        return Ok(report);
    }
    // A request that needed a token resolves only now, so its subscription and hosts are
    // judged again.
    resolved_checks(&plan, &ctx, exec.network(), &gate)?;
    let start_jar = exec.cookies().detached();
    let shared = Arc::new(Shared {
        names: plan.requests().map(|r| r.name().to_owned()).collect(),
        data: run.data().cloned(),
        run: run.under_load(),
        plan,
        limit: load.iterations,
        draws: AtomicU64::new(0),
        iterations: AtomicU64::new(0),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        refused: OnceLock::new(),
        start: Instant::now(),
        inner: inner.clone(),
        halt: CancelHandle::new(),
    });
    let (tx, mut rx) = mpsc::channel::<Sample>(SAMPLE_BUFFER);
    let mut tx = Some(tx);
    on_event(LoadEvent::Started { users: load.users });
    let start = shared.start;
    let mut users = JoinSet::new();
    // Only reaches each live user's cancel handle; the roster owns the counts.
    let mut halts: HashMap<Id, CancelHandle> = HashMap::new();
    let mut roster = Roster::new(load.users);
    // Each user gets its own child of the run's halt, so a retire stops that user alone.
    let spawn = |users: &mut JoinSet<()>,
                 halts: &mut HashMap<Id, CancelHandle>,
                 tx: &mpsc::Sender<Sample>| {
        let exec = Arc::new(exec.load_user(Arc::new(start_jar.detached()), gate.clone()));
        let (halt, guard) = shared.halt.child_until_dropped();
        let id = users
            .spawn(user(
                Arc::clone(&shared),
                halt.clone(),
                guard,
                ctx.fork_variables(),
                exec,
                tx.clone(),
            ))
            .id();
        halts.insert(id, halt);
        id
    };
    let mut aggregator = Aggregator::new(items).framed(frame);
    // A bound past what the clock can schedule is as good as none, so it waits out FAR.
    let deadline = bound
        .and_then(|d| start.checked_add(d))
        .unwrap_or(start + FAR);
    let instant = |i: usize| {
        changes.get(i).map_or(start + FAR, |c| {
            start.checked_add(c.at).unwrap_or(start + FAR)
        })
    };
    let mut next = 0;
    let last_start = changes.iter().rposition(|c| c.kind == ChangeKind::Start);
    let mut ticks = tokio::time::interval_at(start + load.tick, load.tick);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let deadline_sleep = tokio::time::sleep_until(deadline);
    let grace_sleep = tokio::time::sleep_until(start + FAR);
    let change_sleep = tokio::time::sleep_until(instant(next));
    tokio::pin!(deadline_sleep, grace_sleep, change_sleep);
    let (mut cancelled, mut grace_armed) = (false, false);
    loop {
        // Once no start can come or is owed, only the users hold the channel, and its close
        // when the last one exits ends the loop.
        if last_start.is_none_or(|i| next > i) && roster.owed() == 0 {
            tx = None;
        }
        tokio::select! {
            sample = rx.recv() => match sample {
                Some(sample) => {
                    #[cfg(test)]
                    super::testkit::note_skew(sample.at, start.elapsed());
                    aggregator.record(sample)
                }
                None => break,
            },
            _ = &mut change_sleep, if next < changes.len() => {
                let now = Instant::now();
                while next < changes.len() && instant(next) <= now {
                    match changes[next].kind {
                        ChangeKind::Start => {
                            if let Some(tx) = &tx {
                                roster.start(|| spawn(&mut users, &mut halts, tx));
                            }
                        }
                        ChangeKind::Retire => {
                            if let Some(halt) = roster.retire().and_then(|id| halts.get(&id)) {
                                halt.cancel();
                            }
                        }
                    }
                    next += 1;
                }
                change_sleep.as_mut().reset(instant(next));
            }
            Some(joined) = users.join_next_with_id() => {
                let id = match joined {
                    Ok((id, ())) => id,
                    Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
                    Err(e) => e.id(),
                };
                halts.remove(&id);
                roster.exited(id);
                if let Some(tx) = &tx {
                    roster.refill(|| spawn(&mut users, &mut halts, tx));
                }
            }
            _ = ticks.tick() => {
                let active = shared.active.load(SeqCst);
                on_event(LoadEvent::Tick(aggregator.snapshot(start.elapsed(), active)));
            }
            _ = &mut deadline_sleep, if bound.is_some() && !shared.halt.is_cancelled() => shared.halt.cancel(),
            // Whatever halted the run, requests in flight get the grace before they are cut,
            // and no scheduled or owed start comes any more.
            _ = shared.halt.run(std::future::pending::<()>()), if !grace_armed => {
                grace_armed = true;
                grace_sleep.as_mut().reset(Instant::now() + load.grace);
                next = changes.len();
                roster.halt();
            }
            _ = &mut grace_sleep, if grace_armed && !inner.is_cancelled() => inner.cancel(),
            _ = cancel.run(std::future::pending::<()>()), if !cancelled => {
                cancelled = true;
                shared.halt.cancel();
            }
        }
    }
    // A cancel also ends every user, so the channel can close before the select ever picks
    // the cancel branch; the handle itself says whether the run was cancelled.
    cancelled |= cancel.is_cancelled();
    while let Some(joined) = users.join_next().await {
        if let Err(e) = joined
            && e.is_panic()
        {
            std::panic::resume_unwind(e.into_panic());
        }
    }
    let stop = match shared.refused.get() {
        _ if cancelled => LoadStop::Cancelled,
        Some(stop) => stop.clone(),
        None => LoadStop::Completed,
    };
    let report = aggregator.finish(Finish {
        shape: load.shape(),
        elapsed: start.elapsed(),
        peak_users: shared.peak.load(SeqCst),
        iterations: shared.iterations.load(SeqCst),
        stop,
        load_errors,
        skipped_files,
        limits: load.limits,
    });
    on_event(LoadEvent::Finished(LoadSummary {
        elapsed: report.elapsed,
        counts: report.counts,
        stop: report.stop.clone(),
    }));
    Ok(report)
}

/// One virtual user: draws iterations until the bound, a halt of the run or its own retire.
/// `guard` keeps `halt`, the user's own child of the run's halt, alive as long as the user.
async fn user(
    shared: Arc<Shared>,
    halt: CancelHandle,
    guard: DropGuard,
    ctx: VarContext,
    exec: Arc<Executor>,
    tx: mpsc::Sender<Sample>,
) {
    let _guard = guard;
    if halt.is_cancelled() {
        return;
    }
    let now = shared.active.fetch_add(1, SeqCst) + 1;
    shared.peak.fetch_max(now, SeqCst);
    let buffer: Arc<Mutex<Vec<Sample>>> = Arc::default();
    let sink = {
        let (buffer, shared, tx) = (Arc::clone(&buffer), Arc::clone(&shared), tx.clone());
        move |index: usize, result: &RequestResult| {
            // The first refusal names the stop; every user then stops starting requests.
            if let Some(refusal) = gate_refusal(result) {
                let stop = match refusal {
                    GateRefusal::Host(host) => LoadStop::HostRefused {
                        host: result.redact(&host),
                    },
                    GateRefusal::Listener(port) => LoadStop::CaptureListener { port },
                };
                let _ = shared.refused.set(stop);
                shared.halt.cancel();
            }
            if let Some(mut sample) = Sample::of(index, result) {
                sample.at = shared.start.elapsed();
                // Send at once so the figures follow each request; a full channel parks the
                // sample until the iteration ends, when the user waits for room.
                match tx.try_send(sample) {
                    Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
                    Err(mpsc::error::TrySendError::Full(sample)) => buffer
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(sample),
                }
            }
        }
    };
    let mut walk = Walk::for_load(Box::new(sink), halt.clone());
    let total = shared
        .limit
        .map_or(0, |l| usize::try_from(l).unwrap_or(usize::MAX));
    'iterations: while !halt.is_cancelled() {
        let i = shared.draws.fetch_add(1, SeqCst);
        if shared.limit.is_some_and(|limit| i >= limit) {
            break;
        }
        shared.iterations.fetch_add(1, SeqCst);
        let index = usize::try_from(i).unwrap_or(usize::MAX);
        let ctx = match &shared.data {
            Some(data) if !data.is_empty() => {
                ctx.for_iteration(Some(data), index % data.len(), data.len())
            }
            _ => ctx.for_iteration(None, index, total),
        };
        walk.reset_iteration();
        walk.pass(
            &shared.plan,
            &shared.names,
            &ctx,
            None,
            &exec,
            &shared.run,
            &shared.inner,
            &mut |_: RunEvent| {},
        )
        .await;
        let samples = std::mem::take(&mut *buffer.lock().unwrap_or_else(PoisonError::into_inner));
        for sample in samples {
            if tx.send(sample).await.is_err() {
                break 'iterations;
            }
        }
        if walk.stopped() == Some(RunStop::Cancelled) {
            break;
        }
        // A safety net: an iteration that awaited nothing still lets the other tasks run.
        tokio::task::yield_now().await;
    }
    shared.active.fetch_sub(1, SeqCst);
}

#[cfg(test)]
mod tests;
