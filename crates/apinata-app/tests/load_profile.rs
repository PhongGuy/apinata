//! The load panel's profiles: what they ask core for, how they read, and a real run of one.

use crate::load_model::{load, start};
use crate::support;

use apinata_app::load_chart::ChartPoint;
use apinata_app::load_model::{LoadBound, LoadModel, LoadState, event_relay, profile_text};
use apinata_core::{LoadEvent, LoadOptions, LoadProfile, LoadStage, ProfileKind};
use gpui_kit::{Entity, TestAppContext};
use std::time::Duration;
use support::*;
use wiremock::{MockServer, ResponseTemplate};

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn stages(list: &[(u64, usize)]) -> Vec<LoadStage> {
    list.iter().map(|&(d, n)| LoadStage::new(s(d), n)).collect()
}

/// A model over a local server that answers 200; the server and files live with the guard.
fn model(cx: &mut TestAppContext) -> (Entity<LoadModel>, MockServer, impl Sized + use<>) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let (state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    (m, server, (state, ws, col))
}

#[gpui_kit::test]
fn only_the_picked_profiles_fields_reach_the_run(cx: &mut TestAppContext) {
    let (m, _server, _keep) = model(cx);
    m.update(cx, |m, cx| {
        m.set_users(50, cx);
        m.set_bound(LoadBound::Duration(s(90)), cx);
        m.set_ramp_up(s(7), cx);
        m.edit_profile(
            |f| {
                f.base_users = Some(5);
                f.spike_at = Some(s(30));
                f.spike_for = Some(s(10));
                f.rise = Some(s(20));
                f.hold = Some(s(40));
                f.fall = Some(s(15));
            },
            cx,
        );
    });
    let base = LoadOptions::new(50).duration(s(90));
    let cases = [
        (ProfileKind::Fixed, base.clone()),
        (ProfileKind::RampUp, base.clone().ramp_up(s(7))),
        (
            ProfileKind::Spike,
            base.clone()
                .profile(LoadProfile::spike().base(5).at(s(30)).hold(s(10))),
        ),
        (
            ProfileKind::Peak,
            base.profile(
                LoadProfile::peak()
                    .base(5)
                    .rise(s(20))
                    .hold(s(40))
                    .fall(s(15)),
            ),
        ),
    ];
    assert_eq!(m.read_with(cx, |m, _| m.profile()), ProfileKind::Fixed);
    for (kind, want) in cases {
        m.update(cx, |m, cx| m.set_profile(kind, cx));
        assert_eq!(m.read_with(cx, |m, _| m.options()), want, "{kind:?}");
    }
}

#[test]
fn a_profile_reads_as_one_sentence() {
    let thirty = LoadBound::Duration(s(30));
    for (list, bound, want) in [
        (vec![(0, 10)], &thirty, "10 users until 30s"),
        (
            vec![(5, 10)],
            &thirty,
            "Rise from 0 to 10 users over 5s, then 10 users until 30s",
        ),
        (
            vec![(0, 1), (10, 1), (0, 10), (5, 10), (0, 1)],
            &thirty,
            "1 user for 10s, then 10 users for 5s, then 1 user until 30s",
        ),
        (
            vec![(0, 2), (10, 2), (5, 20)],
            &thirty,
            "2 users for 10s, then rise from 2 to 20 users over 5s, then 20 users until 30s",
        ),
        (
            vec![(0, 1), (8, 10), (14, 10), (8, 1)],
            &thirty,
            "Rise from 1 to 10 users over 8s, then 10 users for 14s, then fall from 10 to 1 users over 8s",
        ),
        (
            vec![(0, 3)],
            &LoadBound::Iterations(12),
            "3 users until 12 iterations are done",
        ),
    ] {
        assert_eq!(profile_text(&stages(&list), bound), want);
    }
}

#[test]
fn a_profile_that_ends_without_users_ends_the_run() {
    let spike = stages(&[(0, 0), (1, 0), (0, 1), (1, 1), (0, 0)]);
    let ends = "0 users for 1s, then 1 user for 1s, then the run ends";
    assert_eq!(profile_text(&spike, &LoadBound::Duration(s(30))), ends);
    // The iterations can run out while the profile still has users, so they stay named.
    for (n, sooner) in [
        (5, "or sooner once 5 iterations are done"),
        (1, "or sooner once 1 iteration is done"),
    ] {
        let text = profile_text(&spike, &LoadBound::Iterations(n));
        assert_eq!(text, format!("{ends}, {sooner}"));
    }
}

#[test]
fn one_user_and_one_iteration_read_as_singular() {
    assert_eq!(
        profile_text(&stages(&[(5, 1)]), &LoadBound::Iterations(1)),
        "Rise from 0 to 1 user over 5s, then 1 user until 1 iteration is done"
    );
}

#[gpui_kit::test]
fn a_kind_the_panel_does_not_offer_is_refused(cx: &mut TestAppContext) {
    let (m, _server, _keep) = model(cx);
    m.update(cx, |m, cx| m.set_profile(ProfileKind::Stages, cx));
    assert_eq!(
        m.read_with(cx, |m, _| m.preview()),
        Err("a load profile takes 1 to 32 stages, not 0".into())
    );
}

#[gpui_kit::test]
fn the_preview_uses_cores_defaults_and_the_panels_words(cx: &mut TestAppContext) {
    let (m, _server, _keep) = model(cx);
    let preview = |cx: &mut TestAppContext| m.read_with(cx, |m, _| m.preview());
    m.update(cx, |m, cx| m.set_profile(ProfileKind::Spike, cx));
    assert_eq!(
        preview(cx).as_deref(),
        Ok("1 user for 10s, then 10 users for 5s, then 1 user until 30s")
    );
    m.update(cx, |m, cx| m.set_bound(LoadBound::Iterations(100), cx));
    assert_eq!(
        preview(cx),
        Err("the spike profile needs Spike at (s) when the run has no duration".into())
    );
    m.update(cx, |m, cx| m.edit_profile(|f| f.spike_at = Some(s(1)), cx));
    assert_eq!(
        preview(cx),
        Err("the spike profile needs Spike for (s) when the run has no duration".into())
    );
    m.update(cx, |m, cx| m.set_profile(ProfileKind::Peak, cx));
    assert_eq!(
        preview(cx),
        Err("the peak profile needs Ramp-up (s) when the run has no duration".into())
    );
    m.update(cx, |m, cx| m.edit_profile(|f| f.rise = Some(s(1)), cx));
    assert_eq!(
        preview(cx),
        Err("the peak profile needs Hold (s) when the run has no duration".into())
    );
    m.update(cx, |m, cx| {
        m.set_bound(LoadBound::Duration(s(30)), cx);
        m.edit_profile(|f| f.base_users = Some(10), cx);
    });
    assert_eq!(
        preview(cx),
        Err("the base load must be below the peak of 10 users".into())
    );
}

#[gpui_kit::test]
fn a_refused_profile_fails_at_once_and_sends_nothing(cx: &mut TestAppContext) {
    let (m, server, _keep) = model(cx);
    m.update(cx, |m, cx| {
        m.set_profile(ProfileKind::Spike, cx);
        m.edit_profile(|f| f.spike_for = Some(s(60)), cx);
        // Consent would be asked for this host, so a refusal has to come first.
        m.set_remote_hosts("api.example.com".into(), cx);
    });
    start(cx, &m);
    m.read_with(cx, |m, _| match m.state() {
        LoadState::Failed(why) => {
            assert_eq!(why, "the profile lasts 70s, longer than the duration 30s");
        }
        other => panic!("{other:?}"),
    });
    assert!(
        cx.update(|cx| LoadModel::slot_free(cx)),
        "the refusal frees the slot"
    );
    assert!(served(cx, &server).is_empty());
}

fn wait_points(cx: &mut TestAppContext, m: &Entity<LoadModel>) {
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.points().is_empty()));
}

fn finished(cx: &mut TestAppContext, m: &Entity<LoadModel>) -> Box<apinata_core::LoadReport> {
    match crate::load_model::finished(cx, m) {
        LoadState::Finished(report) => report,
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn a_spike_shows_its_plan_then_what_it_measured(cx: &mut TestAppContext) {
    let (m, _server, _keep) = model(cx);
    m.update(cx, |m, cx| {
        m.set_users(3, cx);
        m.set_bound(LoadBound::Duration(s(5)), cx);
        m.set_delay_ms(20, cx);
        m.set_profile(ProfileKind::Spike, cx);
        m.edit_profile(
            |f| {
                f.base_users = Some(1);
                f.spike_at = Some(s(1));
                f.spike_for = Some(s(2));
            },
            cx,
        );
    });
    let plan = m.read_with(cx, |m, _| m.figures());
    let targets = |points: &[ChartPoint]| points.iter().map(|p| p.target).collect::<Vec<_>>();
    assert_eq!(targets(&plan), [1, 3, 3, 1, 1]);
    assert!(plan.iter().all(|p| p.seen.is_none()));
    start(cx, &m);
    wait_points(cx, &m);
    m.read_with(cx, |m, _| {
        assert!(m.is_running());
        let live = m.figures();
        assert_eq!(
            targets(&live),
            targets(&plan),
            "the plan stays drawn to the duration"
        );
        assert!(live[0].seen.is_some() && live[4].seen.is_none());
    });
    let report = finished(cx, &m);
    assert_eq!(report.profile, ProfileKind::Spike);
    m.read_with(cx, |m, _| {
        let points = &report.timeline.points;
        assert!(
            points.starts_with(m.points()),
            "a closed point never changes"
        );
        let shown = m.figures();
        let drawn = |p: &ChartPoint| (p.end, p.target, p.seen.as_ref().map(|s| s.active));
        assert_eq!(
            shown.iter().map(drawn).collect::<Vec<_>>(),
            (points.iter())
                .map(|p| (p.start + p.width, p.target_users, Some(p.active_users)))
                .collect::<Vec<_>>(),
            "the finished chart shows exactly the report's points"
        );
        let p95s = shown.iter().map(|p| p.seen.as_ref().and_then(|s| s.p95_ms));
        assert_eq!(
            p95s.collect::<Vec<_>>(),
            (points.iter())
                .map(|p| (p.latency.as_ref()).map(|l| l.p95.as_micros() as f64 / 1000.0))
                .collect::<Vec<_>>(),
            "the p95 is the one the headline and the report round"
        );
        assert!(!m.figures_cut());
    });
}

#[gpui_kit::test]
fn the_running_chart_keeps_the_runs_own_settings(cx: &mut TestAppContext) {
    let (m, _server, _keep) = model(cx);
    m.update(cx, |m, cx| {
        m.set_users(2, cx);
        m.set_bound(LoadBound::Duration(s(60)), cx);
        m.set_delay_ms(20, cx);
        m.set_profile(ProfileKind::Peak, cx);
    });
    start(cx, &m);
    wait_points(cx, &m);
    m.update(cx, |m, cx| {
        m.set_users(200, cx);
        m.set_bound(LoadBound::Iterations(1), cx);
        m.set_profile(ProfileKind::Fixed, cx);
    });
    let peak = |m: &LoadModel| {
        let all = m.figures();
        (all.len(), all.iter().map(|p| p.target).max())
    };
    assert_eq!(m.read_with(cx, |m, _| peak(m)), (60, Some(2)));
    m.update(cx, |m, cx| {
        m.cancel(cx);
        assert_eq!(peak(m), (60, Some(2)), "stopping keeps the chart");
    });
    let report = finished(cx, &m);
    assert!(matches!(report.stop, apinata_core::LoadStop::Cancelled));
    assert!(m.read_with(cx, |m, _| m.figures().iter().all(|p| p.seen.is_some())));
}

#[gpui_kit::test]
fn an_iteration_run_draws_only_what_it_has(cx: &mut TestAppContext) {
    let (m, _server, _keep) = model(cx);
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Iterations(100_000), cx);
        m.set_delay_ms(20, cx);
    });
    start(cx, &m);
    wait_points(cx, &m);
    m.read_with(cx, |m, _| {
        assert_eq!(m.figures().len(), m.points().len());
    });
    m.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &m);
    m.update(cx, |m, cx| m.set_bound(LoadBound::Iterations(1), cx));
    start(cx, &m);
    assert!(
        m.read_with(cx, |m, _| m.points().is_empty()),
        "a new run starts empty"
    );
    finished(cx, &m);
}

#[gpui_kit::test]
fn a_reader_that_stalls_gets_every_point_once_and_in_order(cx: &mut TestAppContext) {
    let (m, _server, _keep) = model(cx);
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Duration(s(60)), cx);
        m.set_delay_ms(20, cx);
    });
    start(cx, &m);
    wait_points(cx, &m);
    // Only core can make these values, so a real run lends one of each.
    let (tick, point) = m.read_with(cx, |m, _| match m.state() {
        LoadState::Running {
            snapshot: Some(now),
            ..
        } => (now.clone(), m.points()[0].clone()),
        other => panic!("{other:?}"),
    });
    m.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &m);

    let (mut send, events) = event_relay();
    let mut at = |second: u64| {
        let (mut now, mut p) = (tick.clone(), point.clone());
        p.start = s(second);
        now.elapsed = s(second);
        now.points = vec![p];
        send(LoadEvent::Tick(now));
    };
    (0..50).for_each(&mut at);
    let mut got = Vec::new();
    let mut read = || {
        let mut ticks = 0;
        while let Ok(event) = events.try_recv() {
            if let LoadEvent::Tick(now) = event {
                ticks += 1;
                got.extend(now.points.iter().map(|p| p.start.as_secs()));
            }
        }
        ticks
    };
    assert_eq!(read(), 16, "the channel stays bounded");
    at(50);
    assert_eq!(read(), 1);
    at(51);
    assert_eq!(read(), 1);
    assert_eq!(got, (0..52).collect::<Vec<u64>>());
}
