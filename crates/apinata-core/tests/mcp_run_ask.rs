//! A stdio command line no consent covers at connect: the run asks its `mcp_ask` about it,
//! connects on a matching consent, and refuses or cancels otherwise.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use apinata_core::{
    CancelHandle, Collection, ContextOptions, LaunchConsent, McpAnswer, McpAsk, McpPlan, McpTarget,
    PlanOptions, RunOptions, RunReport, RuntimeVars, VarContext, prepare_mcp, run,
};
use tempfile::TempDir;

use crate::common::mcp::{mcp_exec, mcp_yaml};
use crate::common::mcp_stdio::{STARTS, starts, stdio_block};
use crate::common::{ROOT, bounded, request, write_tree};
use crate::script_support::{on, script};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);
const CHANGED: &str = ": its before-connect script changed the command line";

/// `s.yml`, a stdio item with env rows `STARTS`, `EXTRA={{extra}}`, then `env`, whose
/// before-connect script is `code`; the runtime value `extra` starts as `before`, as a value
/// kept from an earlier run would.
struct Item {
    _spot: TempDir,
    dir: TempDir,
    log: PathBuf,
    c: Collection,
    ctx: VarContext,
}

fn item(code: &str, env: &[(&str, &str)]) -> Item {
    let spot = TempDir::new().expect("tempdir");
    let log = spot.path().join("starts");
    let log_text = log.to_string_lossy().into_owned();
    let mut rows = vec![(STARTS, log_text.as_str()), ("EXTRA", "{{extra}}")];
    rows.extend_from_slice(env);
    let block = stdio_block("serve", &rows);
    let top = format!(
        "runtime:\n  scripts:\n{}",
        script("mcp:before-connect", code)
    );
    let s = mcp_yaml("s", 1, &block, &[SUM], &top);
    let dir = write_tree(&[("opencollection.yml", ROOT), ("s.yml", &s)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = context(&c, "before");
    Item {
        _spot: spot,
        dir,
        log,
        c,
        ctx,
    }
}

fn context(c: &Collection, extra: &str) -> VarContext {
    let vars = RuntimeVars::new();
    vars.set_text("extra", extra);
    VarContext::new(c, ContextOptions::new().runtime_vars(vars)).expect("context")
}

impl Item {
    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// The consent for this item's line with `extra` set to `value`.
    fn consent_for(&self, value: &str) -> LaunchConsent {
        let ctx = context(&self.c, value);
        let target = prepare_mcp(request(&self.c, "s.yml"), &ctx, self.root()).expect("resolves");
        LaunchConsent::for_collection(self.root(), &target).expect("consent")
    }

    async fn run(&self, opts: RunOptions, cancel: CancelHandle) -> RunReport {
        let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
        let plan = self.c.plan_with(self.root(), &plan).expect("plans");
        let exec = Arc::new(mcp_exec());
        bounded(run(
            plan,
            self.ctx.clone(),
            exec,
            opts,
            cancel,
            Box::new(|_| {}),
        ))
        .await
    }

    fn started(&self) -> usize {
        starts(&self.log)
    }
}

/// An ask that counts its calls and answers with `answer(target)`.
fn counted(
    calls: &Arc<AtomicUsize>,
    answer: impl Fn(&McpTarget) -> Option<LaunchConsent> + Send + Sync + 'static,
) -> McpAsk {
    let calls = Arc::clone(calls);
    Arc::new(move |target: &McpTarget| -> McpAnswer {
        calls.fetch_add(1, Ordering::SeqCst);
        let consent = answer(target);
        Box::pin(async move { consent })
    })
}

fn outcome(report: &RunReport) -> String {
    format!("{:?}", report.results[0].outcome)
}

fn first_error(report: &RunReport) -> String {
    (report.results[0].error.as_ref())
        .map(ToString::to_string)
        .unwrap_or_default()
}

#[tokio::test]
async fn the_ask_approves_the_line_the_script_built_and_it_connects() {
    let it = item("bru.setVar('extra', 'after')", &[]);
    let calls = Arc::new(AtomicUsize::new(0));
    let root = it.root().to_path_buf();
    let ask = counted(&calls, move |t| LaunchConsent::for_collection(&root, t));
    let report = it.run(on().mcp_ask(ask), CancelHandle::new()).await;
    assert_eq!(outcome(&report), "Passed", "{}", first_error(&report));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(it.started(), 1);
}

#[tokio::test]
async fn a_refused_ask_keeps_the_changed_line_refusal() {
    let it = item("bru.setVar('extra', 'after')", &[]);
    let calls = Arc::new(AtomicUsize::new(0));
    let report = it
        .run(on().mcp_ask(counted(&calls, |_| None)), CancelHandle::new())
        .await;
    assert_eq!(outcome(&report), "Errored");
    let text = first_error(&report);
    assert!(text.contains("has not been approved to run"), "{text}");
    assert!(text.ends_with(CHANGED), "{text}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(it.started(), 0);
}

#[tokio::test]
async fn a_consent_the_ask_gives_for_another_line_is_refused_at_connect() {
    let it = item("bru.setVar('extra', 'after')", &[]);
    let other = it.consent_for("elsewhere");
    let calls = Arc::new(AtomicUsize::new(0));
    let ask = counted(&calls, move |_| Some(other.clone()));
    let report = it.run(on().mcp_ask(ask), CancelHandle::new()).await;
    assert_eq!(outcome(&report), "Errored");
    assert!(
        first_error(&report).ends_with(CHANGED),
        "{}",
        first_error(&report)
    );
    assert_eq!(it.started(), 0);
}

#[tokio::test]
async fn the_ask_is_skipped_when_the_sync_consent_covers_the_line() {
    let calls = Arc::new(AtomicUsize::new(0));
    let never = || counted(&calls, |_| panic!("asked"));
    // Unchanged: the sync consent for the line as it stands covers it.
    let it = item("bru.setVar('extra', 'before')", &[]);
    let kept = it.consent_for("before");
    let sync = on()
        .mcp_consent(Arc::new(move |_: &McpTarget| Some(kept.clone())))
        .mcp_ask(never());
    let report = it.run(sync, CancelHandle::new()).await;
    assert_eq!(outcome(&report), "Passed", "{}", first_error(&report));
    // Changed, but the sync consent already covers the new line.
    let it = item("bru.setVar('extra', 'after')", &[]);
    let new = it.consent_for("after");
    let sync = on()
        .mcp_consent(Arc::new(move |_: &McpTarget| Some(new.clone())))
        .mcp_ask(never());
    let report = it.run(sync, CancelHandle::new()).await;
    assert_eq!(outcome(&report), "Passed", "{}", first_error(&report));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_cancel_while_asking_cancels_the_row_and_starts_nothing() {
    let it = item("bru.setVar('extra', 'after')", &[]);
    let cancel = CancelHandle::new();
    let during = cancel.clone();
    let ask: McpAsk = Arc::new(move |_: &McpTarget| -> McpAnswer {
        during.cancel();
        Box::pin(std::future::pending())
    });
    let report = it.run(on().mcp_ask(ask), cancel).await;
    assert_eq!(outcome(&report), "Cancelled");
    assert_eq!(it.started(), 0);
}

// The sync consent is called right before the ask, so a cancel there lands after the script
// and before the question.
#[tokio::test]
async fn a_run_cancelled_before_the_question_never_asks() {
    let it = item("bru.setVar('extra', 'after')", &[]);
    let cancel = CancelHandle::new();
    let during = cancel.clone();
    let sync = on().mcp_consent(Arc::new(move |_: &McpTarget| {
        during.cancel();
        None
    }));
    let calls = Arc::new(AtomicUsize::new(0));
    let report = it
        .run(sync.mcp_ask(counted(&calls, |_| None)), cancel)
        .await;
    assert_eq!(outcome(&report), "Cancelled");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(it.started(), 0);
}

/// The issue's item: `LATE={{late}}` resolves only after its script sets `late`.
fn unresolved() -> Item {
    item("bru.setVar('late', 'x')", &[("LATE", "{{late}}")])
}

#[tokio::test]
async fn a_line_that_resolves_only_after_its_script_is_asked_and_connects() {
    let it = unresolved();
    let calls = Arc::new(AtomicUsize::new(0));
    let root = it.root().to_path_buf();
    let ask = counted(&calls, move |t| LaunchConsent::for_collection(&root, t));
    let report = it.run(on().mcp_ask(ask), CancelHandle::new()).await;
    assert_eq!(outcome(&report), "Passed", "{}", first_error(&report));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(it.started(), 1);
}

#[tokio::test]
async fn a_refused_ask_for_a_line_unresolved_before_its_script_names_the_script() {
    let it = unresolved();
    let calls = Arc::new(AtomicUsize::new(0));
    let report = it
        .run(on().mcp_ask(counted(&calls, |_| None)), CancelHandle::new())
        .await;
    assert_eq!(outcome(&report), "Errored");
    let text = first_error(&report);
    assert!(text.contains("has not been approved to run"), "{text}");
    assert!(text.ends_with(CHANGED), "{text}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(it.started(), 0);
}

#[tokio::test]
async fn without_an_ask_a_line_unresolved_before_its_script_is_refused() {
    let it = unresolved();
    let report = it.run(on(), CancelHandle::new()).await;
    assert_eq!(outcome(&report), "Errored");
    assert!(
        first_error(&report).ends_with(CHANGED),
        "{}",
        first_error(&report)
    );
    assert_eq!(it.started(), 0);
}

// `a.yml` has a fixed line and sets `late` after its call; `b.yml` has no script, so its
// `LATE={{late}}` line is first known at its own connect. Both append to one start log.
#[tokio::test]
async fn an_unscripted_line_an_earlier_item_set_is_asked_and_connects() {
    let spot = TempDir::new().expect("tempdir");
    let log = spot.path().join("starts");
    let log_text = log.to_string_lossy().into_owned();
    let top = format!(
        "runtime:\n  scripts:\n{}",
        script("after-response", "bru.setVar('late', 'x')")
    );
    let a = mcp_yaml(
        "a",
        1,
        &stdio_block("serve", &[(STARTS, log_text.as_str())]),
        &[SUM],
        &top,
    );
    let b_block = stdio_block(
        "serve",
        &[(STARTS, log_text.as_str()), ("LATE", "{{late}}")],
    );
    let b = mcp_yaml("b", 2, &b_block, &[SUM], "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a), ("b.yml", &b)]);
    let root = dir.path().to_path_buf();
    let c = Collection::open(&root).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let first = prepare_mcp(request(&c, "a.yml"), &ctx, &root).expect("resolves");
    let first = LaunchConsent::for_collection(&root, &first).expect("consent");
    let calls = Arc::new(AtomicUsize::new(0));
    let asked_root = root.clone();
    let opts = on()
        .mcp_consent(Arc::new(move |t: &McpTarget| {
            LaunchConsent::for_collection(&asked_root, t).filter(|c| *c == first)
        }))
        .mcp_ask(counted(&calls, {
            let root = root.clone();
            move |t| LaunchConsent::for_collection(&root, t)
        }));
    let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    let plan = c.plan_with(&root, &plan).expect("plans");
    let exec = Arc::new(mcp_exec());
    let report = bounded(run(
        plan,
        ctx,
        exec,
        opts,
        CancelHandle::new(),
        Box::new(|_| {}),
    ))
    .await;
    let outcomes: Vec<String> = (report.results.iter())
        .map(|r| format!("{:?}", r.outcome))
        .collect();
    assert_eq!(outcomes, ["Passed", "Passed"], "{:?}", report.results);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "only b's line is asked");
    assert_eq!(starts(&log), 2);
}
