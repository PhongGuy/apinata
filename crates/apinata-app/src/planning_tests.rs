//! Reading a request's certificate domains can take most of a second, so a send, a download, a
//! run and a load test each do it in background jobs that stop as soon as nobody waits.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::{Duration, Instant};

use apinata_core::{ItemPath, OverlayLayer, TagFilter};
use gpui_kit::{App, AppContext as _, Context, Entity, TestAppContext, WeakEntity};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::download_model::{DownloadModel, DownloadState};
use crate::last_response::{self, ResponseStore};
use crate::load_model::{LoadBound, LoadModel, LoadState};
use crate::run_prep::probe;
use crate::run_prep_tests::{
    Fixture, NAMES, open, open_with, plan, read, request, three, until_read,
};
use crate::runner_model::{RunState, RunnerModel};
use crate::send_model::{SendModel, SendState};
use crate::tokio_bridge;

fn serve(cx: &mut TestAppContext) -> MockServer {
    serve_after(cx, Duration::ZERO)
}

/// A server that answers every request with 200 once `delay` has passed.
fn serve_after(cx: &mut TestAppContext, delay: Duration) -> MockServer {
    cx.update(tokio_bridge::init);
    let handle = cx.update(|cx| tokio_bridge::handle(cx));
    let server = handle.block_on(MockServer::builder().start());
    let mock = Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_delay(delay));
    handle.block_on(mock.mount(&server));
    server
}

fn served(cx: &mut TestAppContext, server: &MockServer) -> usize {
    let handle = cx.update(|cx| tokio_bridge::handle(cx));
    let requests = handle.block_on(server.received_requests());
    requests.unwrap_or_default().len()
}

/// Runs everything there is to run, and long enough past it for a stray request to arrive.
fn settle(cx: &mut TestAppContext) {
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(30));
    cx.run_until_parked();
}

/// How many requests the plans hold that a test stops halfway.
const MANY: usize = 40;

fn many(uri: &str) -> Vec<(String, String)> {
    (1..=MANY)
        .map(|i| match i {
            1 => ("a.yml".into(), request("a", i, uri, "")),
            _ => (format!("r{i}.yml"), request(&format!("r{i}"), i, uri, "")),
        })
        .collect()
}

/// Checks that the job which had read `before` stopped, and that no other followed it. The test
/// scheduler picks tasks at random, so a stopped job may get a few turns before it is dropped;
/// one that went on would read every request.
fn assert_stopped(before: &[(&'static str, String)], at: &str) {
    let extra = probe::seen().split_off(before.len());
    assert!(extra.len() < MANY / 2, "{at}: read {} more", extra.len());
    let job = before.last().map(|(job, _)| *job);
    assert!(extra.iter().all(|(j, _)| Some(*j) == job), "{at}: went on");
}

/// One started send, download, run or load test. Dropping it drops its model.
struct Work {
    state: Box<dyn Fn(&mut TestAppContext) -> &'static str>,
    cancel: Box<dyn Fn(&mut TestAppContext)>,
    /// Starts it again; whether that was accepted.
    again: Box<dyn Fn(&mut TestAppContext) -> bool>,
    /// Whether the model is still there.
    alive: Box<dyn Fn() -> bool>,
}

fn work<M: 'static>(
    cx: &mut TestAppContext,
    model: Entity<M>,
    start: impl Fn(&mut M, &mut Context<M>) -> bool + 'static,
    cancel: fn(&mut M, &mut Context<M>),
    state: fn(&M) -> &'static str,
) -> Work {
    assert!(model.update(cx, |m, cx| start(m, cx)));
    let gone: WeakEntity<M> = model.downgrade();
    let (shown, stopped) = (model.clone(), model.clone());
    Work {
        state: Box::new(move |cx| shown.read_with(cx, |m, _| state(m))),
        cancel: Box::new(move |cx| stopped.update(cx, cancel)),
        again: Box::new(move |cx| model.update(cx, |m, cx| start(m, cx))),
        alive: Box::new(move || gone.upgrade().is_some()),
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Send,
    Download,
    Run,
    Load,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::Send, Kind::Download, Kind::Run, Kind::Load];

    /// Its jobs in order, each with how many requests it reads.
    fn jobs(self) -> &'static [(&'static str, usize)] {
        match self {
            Kind::Send | Kind::Download => &[("labels", 1)],
            Kind::Run => &[("labels", 3), ("secrets", 3)],
            Kind::Load => &[("labels", 3), ("hosts", 3)],
        }
    }

    /// The state a Cancel while planning leaves.
    fn cancelled(self) -> &'static str {
        match self {
            Kind::Send | Kind::Download | Kind::Run => "cancelled",
            Kind::Load => "idle",
        }
    }

    /// Every point where one of its jobs has just read a request.
    fn stops(self) -> impl Iterator<Item = (&'static str, usize)> {
        let jobs = self.jobs().iter();
        jobs.flat_map(|&(job, reads)| (1..=reads).map(move |n| (job, n)))
    }

    fn start(self, cx: &mut TestAppContext, f: &Fixture) -> Work {
        let (ws, root, a) = (
            f.ws.clone(),
            f.root.clone(),
            ItemPath::new("a.yml").unwrap(),
        );
        match self {
            Kind::Send => {
                let model = cx.new(|_| SendModel::new(ws));
                let start = move |m: &mut SendModel, cx: &mut Context<SendModel>| {
                    m.send(&root, a.clone(), cx)
                };
                work(cx, model, start, SendModel::cancel, |m| match m.state() {
                    SendState::Sending if m.elapsed().is_none() => "planning",
                    SendState::Cancelled => "cancelled",
                    SendState::Done(_) => "ended",
                    _ => "other",
                })
            }
            Kind::Download => {
                let model = cx.new(|_| DownloadModel::new(ws));
                let to = f.root.join("saved.bin");
                let start = move |m: &mut DownloadModel, cx: &mut Context<DownloadModel>| {
                    m.start(&root, a.clone(), to.clone(), cx)
                };
                work(cx, model, start, DownloadModel::cancel, |m| {
                    match m.state() {
                        _ if m.is_planning() => "planning",
                        DownloadState::Cancelled => "cancelled",
                        DownloadState::Done { .. } | DownloadState::Failed(_) => "ended",
                        _ => "other",
                    }
                })
            }
            Kind::Run => {
                let model = cx.new(|_| RunnerModel::new(ws, root, ItemPath::root()));
                work(
                    cx,
                    model,
                    RunnerModel::start,
                    RunnerModel::cancel,
                    run_state,
                )
            }
            Kind::Load => {
                let model = cx.new(|_| LoadModel::new(ws, root, ItemPath::root()));
                model.update(cx, |m, cx| {
                    m.set_users(1, cx);
                    m.set_bound(LoadBound::Iterations(1), cx);
                });
                let start = |m: &mut LoadModel, cx: &mut Context<LoadModel>| {
                    m.start(TagFilter::default(), false, cx)
                };
                work(cx, model, start, LoadModel::cancel, |m| match m.state() {
                    LoadState::Planning => "planning",
                    LoadState::Idle => "idle",
                    LoadState::Finished(_) => "ended",
                    _ => "other",
                })
            }
        }
    }
}

// Each model waits for all of its jobs and runs them once. The only secret scans are the job's:
// none beside it while planning, and none once a result with a response is in.
#[gpui_kit::test]
fn each_kind_plans_until_its_jobs_are_done_and_reads_nothing_later(cx: &mut TestAppContext) {
    let server = serve(cx);
    let f = open(cx, &three(&server.uri()));
    for kind in Kind::ALL {
        probe::clear();
        let work = kind.start(cx, &f);
        while (work.state)(cx) == "planning" {
            assert!(cx.executor().tick(), "{kind:?} is stuck");
        }
        let want: Vec<(&str, String)> = (kind.jobs().iter())
            .flat_map(|&(job, reads)| {
                NAMES[..reads]
                    .iter()
                    .map(move |n| (job, format!("{n}.yml")))
            })
            .collect();
        assert_eq!(probe::seen(), want, "{kind:?}");
        let scans = read("secrets");
        assert_eq!(
            probe::secret_scans(),
            scans,
            "{kind:?} scans beside its job"
        );

        let deadline = Instant::now() + Duration::from_secs(30);
        while (work.state)(cx) != "ended" {
            assert!(Instant::now() < deadline, "{kind:?} did not end");
            settle(cx);
        }
        assert_eq!(probe::seen(), want, "{kind:?} read again after its results");
        assert_eq!(probe::secret_scans(), scans, "{kind:?} scans its results");
    }
}

#[gpui_kit::test]
fn cancel_stops_each_job_of_each_kind_and_sends_nothing(cx: &mut TestAppContext) {
    let server = serve(cx);
    let f = open(cx, &many(&server.uri()));
    for kind in Kind::ALL {
        for (job, reads) in kind.stops() {
            let at = format!("{kind:?}, {job} {reads}");
            probe::clear();
            let work = kind.start(cx, &f);
            until_read(cx, job, reads);
            assert_eq!((work.state)(cx), "planning", "{at}");
            assert!(!(work.again)(cx), "{at}: a second start is refused");
            let before = probe::seen();
            (work.cancel)(cx);
            assert_eq!((work.state)(cx), kind.cancelled(), "{at}: at once");
            settle(cx);
            assert_eq!((work.state)(cx), kind.cancelled(), "{at}: for good");
            assert_stopped(&before, &at);
            assert_eq!(served(cx, &server), 0, "{at}");
        }
    }
}

#[gpui_kit::test]
fn dropping_the_model_during_a_job_sends_nothing(cx: &mut TestAppContext) {
    let server = serve(cx);
    let f = open(cx, &many(&server.uri()));
    for kind in Kind::ALL {
        for (job, reads) in kind.stops() {
            let at = format!("{kind:?}, {job} {reads}");
            probe::clear();
            let Work { alive, state, .. } = kind.start(cx, &f);
            until_read(cx, job, reads);
            assert_eq!(state(cx), "planning", "{at}");
            let before = probe::seen();
            cx.update(|_: &mut App| drop(state));
            settle(cx);
            assert!(!alive(), "{at}: something holds the model");
            assert_stopped(&before, &at);
            assert_eq!(served(cx, &server), 0, "{at}");
            assert!(cx.update(|cx| LoadModel::slot_free(cx)), "{at}");
        }
    }
}

/// How many letters the slow match runs over.
const COSTLY_RUN: usize = 21;
/// An address where nothing listens, behind a certificate domain that is slow to match.
const COSTLY: &str = "https://127.0.0.1:1/";
const COSTLY_ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\nconfig:\n  clientCertificates:\n    - domain: 127.0.0.1:1/(a+)+$\n      type: pem\n      certificateFilePath: c.pem\n      privateKeyFilePath: k.pem\n";

/// Runs `work` to its end and returns the longest step the main thread took.
fn longest_main_step(cx: &mut TestAppContext, work: &Work) -> Duration {
    let mut longest = Duration::ZERO;
    let deadline = Instant::now() + Duration::from_secs(120);
    let executor = cx.executor();
    let scheduler = executor.dispatcher().as_test().expect("a test scheduler");
    while (work.state)(cx) != "ended" {
        assert!(Instant::now() < deadline, "stuck: {}", (work.state)(cx));
        // With no background task left to run, the next step is the main thread's.
        while scheduler.tick(true) {}
        let step = Instant::now();
        if executor.tick() {
            longest = longest.max(step.elapsed());
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    longest
}

#[gpui_kit::test]
fn no_step_on_the_main_thread_is_as_long_as_one_match(cx: &mut TestAppContext) {
    // The work doubles with each letter, and the limit refuses this request at a few more.
    let url = format!("{COSTLY}{}!", "a".repeat(COSTLY_RUN));
    let f = open_with(
        cx,
        COSTLY_ROOT,
        &[("a.yml".into(), request("a", 1, &url, ""))],
    );
    let planned = plan(cx, &f);
    let file = planned.plan.requests().next().unwrap();
    let started = Instant::now();
    #[expect(
        clippy::disallowed_methods,
        reason = "times one match to compare the steps with"
    )]
    let resolved = apinata_core::resolve(file, &planned.context);
    let one_match = started.elapsed();
    assert!(resolved.is_ok(), "over the limit, so nothing after it runs");
    assert!(one_match > Duration::from_millis(40), "{one_match:?}");

    for kind in Kind::ALL {
        // A match on the main thread is slow every time, a busy machine only now and then.
        let longest = (0..3)
            .map(|_| {
                let work = kind.start(cx, &f);
                longest_main_step(cx, &work)
            })
            .find(|step| *step < one_match / 2);
        assert!(longest.is_some(), "{kind:?} blocks the main thread");
    }
}

fn run_state(m: &RunnerModel) -> &'static str {
    match m.state() {
        RunState::Planning => "planning",
        RunState::Cancelled => "cancelled",
        RunState::Finished(_) => "ended",
        _ => "other",
    }
}

#[gpui_kit::test]
fn cancelling_a_planning_rerun_returns_to_the_earlier_results(cx: &mut TestAppContext) {
    // Nothing listens on port 1, so every request of the first run fails.
    let f = open(cx, &three("http://127.0.0.1:1"));
    let (ws, root) = (f.ws.clone(), f.root.clone());
    let model = cx.new(|_| RunnerModel::new(ws, root, ItemPath::root()));
    assert!(model.update(cx, |m, cx| m.start(cx)));
    let deadline = Instant::now() + Duration::from_secs(30);
    while model.read_with(cx, |m, _| m.is_running()) {
        assert!(Instant::now() < deadline, "the run did not end");
        settle(cx);
    }
    let failed = model.read_with(cx, |m, _| m.failed_items());
    assert_eq!(failed.len(), 3);
    for (job, reads) in Kind::Run.stops() {
        probe::clear();
        assert!(model.update(cx, |m, cx| m.rerun_failed(cx)));
        until_read(cx, job, reads);
        assert_eq!(model.read_with(cx, |m, _| run_state(m)), "planning");
        model.update(cx, |m, cx| m.cancel(cx));
        assert_eq!(model.read_with(cx, |m, _| run_state(m)), "ended");
        settle(cx);
        assert_eq!(model.read_with(cx, |m, _| run_state(m)), "ended");
        assert_eq!(model.read_with(cx, |m, _| m.failed_items()), failed);
    }
}

/// An open collection of `files` whose selected environment declares the secret `vault`.
fn open_with_vault(cx: &mut TestAppContext, files: &[(String, String)]) -> Fixture {
    let dev = "name: dev\nvariables:\n  - name: vault\n    secret: true\n";
    let mut all = vec![("environments/dev.yml".to_owned(), dev.to_owned())];
    all.extend(files.iter().cloned());
    let f = open(cx, &all);
    f.ws.update(cx, |w, cx| {
        w.select_environment(&f.root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    f
}

/// Gives the secret `vault` another value, as a script run from another tab does.
fn set_vault(cx: &mut TestAppContext, f: &Fixture, value: &str) {
    let overlay = f.ws.read_with(cx, |w, cx| w.env_overlay(&f.root, cx));
    overlay
        .unwrap()
        .set_text(OverlayLayer::Environment, "vault", value);
}

#[gpui_kit::test]
fn a_host_from_a_secret_replaced_during_the_scan_is_never_shown(cx: &mut TestAppContext) {
    let f = open_with_vault(
        cx,
        &[(
            "a.yml".into(),
            request("a", 1, "http://{{vault}}.example/", ""),
        )],
    );
    set_vault(cx, &f, "old-vault");
    let (ws, root) = (f.ws.clone(), f.root.clone());
    let model = cx.new(|_| LoadModel::new(ws, root, ItemPath::root()));
    assert!(model.update(cx, |m, cx| m.start(TagFilter::default(), false, cx)));
    until_read(cx, "hosts", 1);
    set_vault(cx, &f, "new-vault");
    settle(cx);
    // Without a window, a run that gets as far as the question fails for want of one.
    let why = model.read_with(cx, |m, _| match m.state() {
        LoadState::Failed(why) => why.clone(),
        other => panic!("{other:?}"),
    });
    assert!(why.contains("secret variable"), "{why}");
}

#[gpui_kit::test]
fn a_run_hides_a_secret_set_during_its_scan_and_gone_by_the_send(cx: &mut TestAppContext) {
    let server = serve_after(cx, Duration::from_millis(500));
    // The second request writes both values out and knows them for no secrets. Nothing listens
    // there, so it lands in the failures.
    let url = "http://127.0.0.1:1/ok/Fresh-env-7/Fresh-run-7";
    let f = open_with_vault(
        cx,
        &[
            ("a.yml".into(), request("a", 1, &server.uri(), "")),
            ("b.yml".into(), request("b", 2, url, "")),
        ],
    );
    let kept = tempfile::tempdir().unwrap();
    let store = ResponseStore::new(kept.path().to_path_buf());
    cx.update(|cx| last_response::install(store.clone(), cx));
    let runtime = f.ws.read_with(cx, |w, cx| w.runtime_vars(&f.root, cx));
    let runtime = runtime.unwrap();
    let (ws, root) = (f.ws.clone(), f.root.clone());
    let model = cx.new(|_| RunnerModel::new(ws, root, ItemPath::root()));
    assert!(model.update(cx, |m, cx| m.start(cx)));
    until_read(cx, "secrets", 2);
    set_vault(cx, &f, "Fresh-env-7");
    runtime.set_text("session", "Fresh-run-7");
    runtime.mark_sensitive("session");
    while model.read_with(cx, |m, _| run_state(m)) == "planning" {
        assert!(cx.executor().tick(), "the run is stuck");
    }
    // The first request is still waiting, so the second one's own result carries neither value.
    set_vault(cx, &f, "later-env-7");
    runtime.unset("session");
    let deadline = Instant::now() + Duration::from_secs(30);
    let roots = [f.root.clone()];
    while store.failures(&roots).is_empty() {
        assert!(Instant::now() < deadline, "the run kept no failure");
        settle(cx);
    }
    let failures = store.failures(&roots);
    assert_eq!(failures.len(), 1, "only the refused request failed");
    let url = &failures[0].url;
    assert!(url.contains("/ok/"), "{url}");
    assert!(!url.contains("Fresh-env-7"), "{url}");
    assert!(!url.contains("Fresh-run-7"), "{url}");
}
