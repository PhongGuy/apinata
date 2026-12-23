//! Folds each request's redacted sample into a load run's running figures and report.
use std::collections::BTreeMap;
use std::time::Duration;

use super::latency::{Latency, Percentiles};
use super::limits::LoadLimits;
use super::options::{DEFAULT_POINTS, DEFAULT_TICK, LoadShape};
use super::profile::ProfileKind;
use super::report::{LoadCounts, LoadReport, LoadStop, RequestStats};
use super::tally::{LoadErrorKind, Tallies, classify, tally_text};
use super::timeline::{Frame, LoadPoint, Timeline};
use crate::{FileError, ItemPath, Outcome, RequestResult};

/// How one request of a load run ended, with an error already classified and redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SampleClass {
    Passed,
    Failed,
    Errored {
        kind: LoadErrorKind,
        message: String,
    },
    Interrupted,
}

/// One request's result reduced to what the statistics keep, already redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sample {
    pub(crate) item: usize,
    pub(crate) class: SampleClass,
    pub(crate) latency: Option<Duration>,
    pub(crate) status: Option<u16>,
    /// When the request completed, since the run started; the sink sets it.
    pub(crate) at: Duration,
}

impl Sample {
    /// `None` for a skipped request, which a load run never counts.
    pub(crate) fn of(item: usize, result: &RequestResult) -> Option<Sample> {
        // The message is redacted here, inside the user's task, so no secret ever reaches
        // the aggregator or a report.
        let class = match result.outcome {
            Outcome::Passed => SampleClass::Passed,
            Outcome::Failed => SampleClass::Failed,
            Outcome::Cancelled => SampleClass::Interrupted,
            Outcome::Skipped => return None,
            Outcome::Errored => match &result.error {
                Some(error) => SampleClass::Errored {
                    kind: classify(error),
                    message: result.redact(&tally_text(error)),
                },
                None => SampleClass::Errored {
                    kind: LoadErrorKind::Transport,
                    message: "the request errored".to_owned(),
                },
            },
        };
        let response = result.response.as_ref();
        Some(Sample {
            item,
            class,
            latency: response.map(|r| r.response_time()),
            status: response.map(|r| r.status()),
            at: Duration::ZERO,
        })
    }
}

/// A load run's figures so far, sent about once a second.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadSnapshot {
    /// Time since the run started.
    pub elapsed: Duration,
    /// Users running an iteration right now.
    pub active_users: usize,
    /// Requests so far and how they ended.
    pub counts: LoadCounts,
    /// Reply latencies so far, across every request.
    pub latency: Percentiles,
    /// The users the schedule wants right now.
    pub target_users: usize,
    /// The 0-based index of the stage running now; `None` in the tail.
    pub stage: Option<usize>,
    /// Every timeline point closed since the previous snapshot, oldest first.
    pub points: Vec<LoadPoint>,
}

/// What the engine knows at the end of a run and the aggregator does not.
pub(crate) struct Finish {
    pub(crate) shape: LoadShape,
    pub(crate) elapsed: Duration,
    pub(crate) peak_users: usize,
    pub(crate) iterations: u64,
    pub(crate) stop: LoadStop,
    pub(crate) load_errors: Vec<FileError>,
    pub(crate) skipped_files: Vec<FileError>,
    pub(crate) limits: LoadLimits,
}

/// One plan item's running figures.
struct Slot {
    item: ItemPath,
    counts: LoadCounts,
    latency: Latency,
}

/// Running totals of a load run; it counts samples as they arrive and keeps none.
pub(crate) struct Aggregator {
    slots: Vec<Slot>,
    counts: LoadCounts,
    latency: Latency,
    statuses: BTreeMap<u16, u64>,
    tallies: Tallies,
    timeline: Timeline,
}

impl Aggregator {
    /// One slot per plan item, in plan order, on a fixed frame of one-second buckets.
    pub(crate) fn new(items: Vec<ItemPath>) -> Aggregator {
        let slots = (items.into_iter())
            .map(|item| Slot {
                item,
                counts: LoadCounts::default(),
                latency: Latency::new(),
            })
            .collect();
        Aggregator {
            slots,
            counts: LoadCounts::default(),
            latency: Latency::new(),
            statuses: BTreeMap::new(),
            tallies: Tallies::default(),
            timeline: Timeline::new(Frame::new(
                ProfileKind::Fixed,
                Vec::new(),
                DEFAULT_TICK,
                DEFAULT_POINTS,
                None,
            )),
        }
    }

    /// Lays the timeline against `frame` in place of the default one.
    pub(crate) fn framed(mut self, frame: Frame) -> Aggregator {
        self.timeline = Timeline::new(frame);
        self
    }

    pub(crate) fn record(&mut self, sample: Sample) {
        self.timeline.record(&sample);
        bump(&mut self.counts, &sample.class);
        if let Some(latency) = sample.latency {
            self.latency.record(latency);
        }
        if let Some(status) = sample.status {
            *self.statuses.entry(status).or_default() += 1;
        }
        // A sample naming no plan item has no slot and no path to tally an error under.
        let Some(slot) = self.slots.get_mut(sample.item) else {
            return;
        };
        bump(&mut slot.counts, &sample.class);
        if let Some(latency) = sample.latency {
            slot.latency.record(latency);
        }
        if let SampleClass::Errored { kind, message } = &sample.class {
            self.tallies.add(*kind, message, &slot.item);
        }
    }

    /// The figures so far; it closes the timeline's settled buckets and carries them.
    pub(crate) fn snapshot(&mut self, elapsed: Duration, active_users: usize) -> LoadSnapshot {
        let (target_users, stage, points) = self.timeline.snapshot(elapsed, active_users);
        LoadSnapshot {
            elapsed,
            active_users,
            counts: self.counts,
            latency: self.latency.percentiles(),
            target_users,
            stage,
            points,
        }
    }

    pub(crate) fn finish(self, finish: Finish) -> LoadReport {
        let by_request = (self.slots.iter())
            .map(|slot| RequestStats {
                item: slot.item.clone(),
                counts: slot.counts,
                latency: slot.latency.percentiles(),
            })
            .collect();
        let latency = self.latency.percentiles();
        let replies = self.latency.count();
        let limits = (finish.limits).judge(&self.counts, &latency, replies, finish.elapsed);
        let timeline = self.timeline.finish(finish.elapsed);
        LoadReport {
            shape: finish.shape,
            elapsed: finish.elapsed,
            peak_users: finish.peak_users,
            iterations: finish.iterations,
            counts: self.counts,
            latency,
            by_request,
            statuses: self.statuses,
            errors: self.tallies.to_vec(),
            stop: finish.stop,
            load_errors: finish.load_errors,
            skipped_files: finish.skipped_files,
            limits,
            profile: timeline.profile,
            stages: timeline.stages,
            timeline: timeline.timeline,
            by_stage: timeline.by_stage,
        }
    }
}

/// Counts one more request sent, under the way it ended.
pub(super) fn bump(counts: &mut LoadCounts, class: &SampleClass) {
    counts.sent += 1;
    match class {
        SampleClass::Passed => counts.passed += 1,
        SampleClass::Failed => counts.failed += 1,
        SampleClass::Errored { .. } => counts.errored += 1,
        SampleClass::Interrupted => counts.interrupted += 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::limits::LoadLimits;
    use crate::load::options::LoadOptions;
    use crate::load::timeline::{Frame, SETTLE_BUCKETS};
    use crate::load::{LoadStage, ProfileKind};
    use crate::{ExecError, Outcome, Response, RunError, ScriptPhase};

    const SECRET: &str = "s3cr3t-value";

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn path(rel: &str) -> ItemPath {
        ItemPath::new(rel).unwrap()
    }

    fn reply(item: &str, outcome: Outcome, status: u16, millis: u64) -> RequestResult {
        let response = Response::new(status).with_response_time(ms(millis));
        RequestResult::from_parts(path(item), item, outcome, Some(response), Vec::new())
    }

    fn failure(item: &str, outcome: Outcome, error: Option<RunError>) -> RequestResult {
        let mut result = RequestResult::from_parts(path(item), item, outcome, None, Vec::new());
        result.error = error;
        result
    }

    fn transport() -> RunError {
        RunError::Exec(ExecError::Transport {
            url: "http://127.0.0.1/".into(),
            message: "reset".into(),
        })
    }

    fn finish() -> Finish {
        Finish {
            shape: LoadOptions::new(2).iterations(5).shape(),
            elapsed: ms(2000),
            peak_users: 2,
            iterations: 5,
            stop: LoadStop::Completed,
            load_errors: Vec::new(),
            skipped_files: Vec::new(),
            limits: LoadLimits::new(),
        }
    }

    #[test]
    fn samples_classify_each_outcome() {
        let passed = Sample::of(0, &reply("a.yml", Outcome::Passed, 200, 12)).unwrap();
        assert_eq!(
            passed,
            Sample {
                item: 0,
                class: SampleClass::Passed,
                latency: Some(ms(12)),
                status: Some(200),
                at: Duration::ZERO,
            }
        );
        let failed = Sample::of(1, &reply("b.yml", Outcome::Failed, 500, 7)).unwrap();
        assert_eq!(
            (failed.class, failed.status),
            (SampleClass::Failed, Some(500))
        );
        let errored =
            Sample::of(1, &failure("b.yml", Outcome::Errored, Some(transport()))).unwrap();
        assert_eq!(
            errored,
            Sample {
                item: 1,
                class: SampleClass::Errored {
                    kind: LoadErrorKind::Transport,
                    message: "reset".into()
                },
                latency: None,
                status: None,
                at: Duration::ZERO,
            }
        );
        let unknown = Sample::of(0, &failure("a.yml", Outcome::Errored, None)).unwrap();
        assert_eq!(
            unknown.class,
            SampleClass::Errored {
                kind: LoadErrorKind::Transport,
                message: "the request errored".into()
            }
        );
        let cancelled = Sample::of(0, &failure("a.yml", Outcome::Cancelled, None)).unwrap();
        assert_eq!(cancelled.class, SampleClass::Interrupted);
        assert_eq!(
            Sample::of(0, &failure("a.yml", Outcome::Skipped, None)),
            None
        );
    }

    #[test]
    fn an_error_message_is_redacted_with_the_results_secrets() {
        let error = RunError::Script {
            phase: ScriptPhase::PreRequest,
            message: format!("token {SECRET} rejected"),
        };
        let result = failure("a.yml", Outcome::Errored, Some(error)).hiding(&[SECRET]);
        let SampleClass::Errored { kind, message } = Sample::of(0, &result).unwrap().class else {
            panic!("not errored");
        };
        assert_eq!(kind, LoadErrorKind::Script);
        assert!(!message.contains(SECRET), "{message}");
        assert!(message.contains("[redacted]"), "{message}");
    }

    #[test]
    fn the_aggregator_folds_samples_into_run_and_per_request_figures() {
        let mut aggregator = Aggregator::new(vec![path("a.yml"), path("b.yml")]);
        let results = [
            (0, reply("a.yml", Outcome::Passed, 200, 10)),
            (0, reply("a.yml", Outcome::Passed, 200, 20)),
            (1, reply("b.yml", Outcome::Failed, 500, 30)),
            (1, failure("b.yml", Outcome::Errored, Some(transport()))),
            (1, failure("b.yml", Outcome::Cancelled, None)),
            (1, failure("b.yml", Outcome::Skipped, None)),
        ];
        for (item, result) in &results {
            if let Some(sample) = Sample::of(*item, result) {
                aggregator.record(sample);
            }
        }
        let snapshot = aggregator.snapshot(ms(1000), 2);
        assert_eq!((snapshot.elapsed, snapshot.active_users), (ms(1000), 2));
        assert_eq!(snapshot.counts.sent, 5);
        assert_eq!(snapshot.latency.max, ms(30));

        let report = aggregator.finish(finish());
        let counts = |sent, passed, failed, errored, interrupted| LoadCounts {
            sent,
            passed,
            failed,
            errored,
            interrupted,
        };
        assert_eq!(report.counts, counts(5, 2, 1, 1, 1));
        assert_eq!(report.by_request[0].item, path("a.yml"));
        assert_eq!(report.by_request[0].counts, counts(2, 2, 0, 0, 0));
        assert_eq!(report.by_request[1].counts, counts(3, 0, 1, 1, 1));
        assert_eq!(
            (report.latency.min, report.latency.mean, report.latency.max),
            (ms(10), ms(20), ms(30))
        );
        assert_eq!(
            (
                report.by_request[1].latency.min,
                report.by_request[1].latency.max
            ),
            (ms(30), ms(30))
        );
        assert_eq!(report.statuses, BTreeMap::from([(200, 2), (500, 1)]));
        assert_eq!(report.errors.len(), 1);
        assert_eq!(
            (report.errors[0].kind, report.errors[0].count),
            (Some(LoadErrorKind::Transport), 1)
        );
        assert_eq!(report.errors[0].first_item, path("b.yml"));
        assert_eq!(report.requests_per_second(), 2.0);
        assert_eq!(
            (report.peak_users, report.iterations, report.stop.clone()),
            (2, 5, LoadStop::Completed)
        );
    }

    #[test]
    fn a_secret_in_a_failing_request_never_reaches_either_report() {
        let mut aggregator = Aggregator::new(vec![path("a.yml")]);
        let error = RunError::Exec(ExecError::Transport {
            url: format!("http://127.0.0.1/?key={SECRET}"),
            message: "reset".into(),
        });
        let result = failure("a.yml", Outcome::Errored, Some(error)).hiding(&[SECRET]);
        aggregator.record(Sample::of(0, &result).unwrap());
        let report = aggregator.finish(finish());
        let (text, json) = (report.to_text(), report.to_json());
        assert!(!text.contains(SECRET), "{text}");
        assert!(!json.contains(SECRET), "{json}");
    }

    #[test]
    fn an_out_of_range_item_counts_in_the_totals_only() {
        let mut aggregator = Aggregator::new(vec![path("a.yml")]);
        aggregator.record(Sample::of(7, &reply("a.yml", Outcome::Passed, 200, 5)).unwrap());
        let report = aggregator.finish(finish());
        assert_eq!(report.counts.passed, 1);
        assert_eq!(report.by_request[0].counts, LoadCounts::default());
    }

    #[test]
    fn connect_errors_on_different_paths_fold_into_one_tally() {
        let mut aggregator = Aggregator::new(vec![path("a.yml")]);
        for id in [7, 8] {
            let error = RunError::Exec(ExecError::Connect {
                url: format!("http://127.0.0.1:9/users/{id}"),
                message: "connection refused".into(),
                cause: crate::ConnectCause::Refused,
            });
            let result = failure("a.yml", Outcome::Errored, Some(error));
            aggregator.record(Sample::of(0, &result).unwrap());
        }
        let report = aggregator.finish(finish());
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert_eq!(report.errors[0].count, 2);
        assert_eq!(
            report.errors[0].message,
            "could not connect: connection refused"
        );
    }

    #[test]
    fn a_secret_left_after_the_url_is_redacted() {
        let error = RunError::Exec(ExecError::Transport {
            url: "http://127.0.0.1/".into(),
            message: format!("reset by {SECRET}"),
        });
        let result = failure("a.yml", Outcome::Errored, Some(error)).hiding(&[SECRET]);
        let SampleClass::Errored { message, .. } = Sample::of(0, &result).unwrap().class else {
            panic!("not errored");
        };
        assert!(message.starts_with("reset by "), "{message}");
        assert!(
            !message.contains(SECRET) && !message.contains("127.0.0.1"),
            "{message}"
        );
    }

    #[test]
    fn finish_judges_the_limits_against_the_replies() {
        let mut agg = Aggregator::new(vec![path("a.yml")]);
        agg.record(Sample::of(0, &reply("a.yml", Outcome::Passed, 200, 400)).unwrap());
        agg.record(Sample::of(0, &failure("a.yml", Outcome::Errored, Some(transport()))).unwrap());
        let mut f = finish();
        f.limits = LoadLimits::new().max_p95(ms(300)).max_error_rate(0.5);
        let report = agg.finish(f);
        assert_eq!(report.limits.len(), 2);
        assert_eq!(
            (report.limits[0].actual, report.limits[0].passed),
            (Some(400.0), false)
        );
        assert_eq!(
            (report.limits[1].actual, report.limits[1].passed),
            (Some(0.5), true)
        );
    }

    #[test]
    fn finish_without_replies_judges_latency_as_no_data() {
        let agg = Aggregator::new(vec![path("a.yml")]);
        let mut f = finish();
        f.limits = LoadLimits::new().max_mean(ms(100));
        let report = agg.finish(f);
        assert_eq!(report.limits[0].actual, None);
        assert!(!report.limits[0].passed);
    }

    fn passed(at: u64, latency: u64) -> Sample {
        Sample {
            item: 0,
            class: SampleClass::Passed,
            latency: Some(ms(latency)),
            status: Some(200),
            at: ms(at),
        }
    }

    fn errored(at: u64) -> Sample {
        let class = SampleClass::Errored {
            kind: LoadErrorKind::Transport,
            message: "reset".into(),
        };
        Sample {
            item: 0,
            class,
            latency: None,
            status: None,
            at: ms(at),
        }
    }

    fn framed(
        kind: ProfileKind,
        stages: Vec<LoadStage>,
        points: usize,
        duration: Option<u64>,
    ) -> Aggregator {
        let frame = Frame::new(kind, stages, ms(1000), points, duration.map(ms));
        Aggregator::new(vec![path("a.yml")]).framed(frame)
    }

    fn fixed(users: usize, points: usize) -> Aggregator {
        framed(
            ProfileKind::Fixed,
            vec![LoadStage::new(Duration::ZERO, users)],
            points,
            Some(10_000),
        )
    }

    /// A spike from 1 to 4 users for 2 s, starting at 2.5 s: stages 1 and 3 have a length.
    fn short_spike(duration: Option<u64>) -> Aggregator {
        let st = |d, n| LoadStage::new(ms(d), n);
        framed(
            ProfileKind::Spike,
            vec![st(0, 1), st(2500, 1), st(0, 4), st(2000, 4), st(0, 1)],
            3600,
            duration,
        )
    }

    fn finish_at(elapsed: u64) -> Finish {
        let mut f = finish();
        f.elapsed = ms(elapsed);
        f
    }

    #[test]
    fn samples_fall_in_the_bucket_of_their_completion_time() {
        let mut agg = fixed(2, 3600);
        for sample in [
            passed(0, 10),
            passed(999, 20),
            passed(1000, 30),
            errored(2500),
        ] {
            agg.record(sample);
        }
        let report = agg.finish(finish_at(2500));
        let t = &report.timeline;
        let got: Vec<(Duration, Duration, u64)> = t
            .points
            .iter()
            .map(|p| (p.start, p.width, p.counts.sent))
            .collect();
        assert_eq!(
            got,
            [
                (ms(0), ms(1000), 2),
                (ms(1000), ms(1000), 1),
                (ms(2000), ms(500), 1)
            ]
        );
        assert_eq!(t.points[0].latency.map(|l| l.max), Some(ms(20)));
        assert_eq!((t.points[2].latency, t.points[2].counts.errored), (None, 1));
        assert_eq!(t.points[0].target_users, 2);
        assert_eq!((t.bucket, t.truncated, t.late), (ms(1000), false, 0));
        assert_eq!(
            (report.profile, report.by_stage.len()),
            (ProfileKind::Fixed, 0)
        );
    }

    #[test]
    fn a_snapshot_closes_all_but_the_settle_buckets_and_a_late_sample_counts_in_totals_only() {
        let mut agg = fixed(1, 3600);
        agg.record(passed(500, 10));
        let edge = (u64::from(SETTLE_BUCKETS) + 2) * 1000;
        let snap = agg.snapshot(ms(edge), 1);
        assert_eq!(snap.points.len(), 2);
        assert_eq!(
            (snap.points[0].counts.sent, snap.points[0].active_users),
            (1, 1)
        );
        assert!(agg.snapshot(ms(edge + 10), 1).points.is_empty());
        agg.record(passed(200, 10));
        let report = agg.finish(finish_at(edge + 10));
        assert_eq!(report.timeline.late, 1);
        assert_eq!(report.timeline.points[0].counts.sent, 1);
        assert_eq!(report.counts.sent, 2);
    }

    #[test]
    fn an_iteration_only_run_stops_adding_points_at_the_cap_and_keeps_counting() {
        let mut agg = framed(
            ProfileKind::Fixed,
            vec![LoadStage::new(Duration::ZERO, 1)],
            3,
            None,
        );
        for at in [100, 1100, 2100, 3100, 4100] {
            agg.record(passed(at, 10));
        }
        let report = agg.finish(finish_at(5000));
        assert_eq!(
            (report.timeline.points.len(), report.timeline.truncated),
            (3, true)
        );
        assert_eq!(report.counts.sent, 5);
    }

    #[test]
    fn stage_rows_are_exact_and_a_short_spike_covers_an_aligned_bucket() {
        let mut agg = short_spike(Some(6000));
        for at in [100, 2400, 2500, 3000, 4499, 4500, 5900] {
            agg.record(passed(at, 10));
        }
        agg.record(errored(4000));
        let report = agg.finish(finish_at(6000));
        let rows: Vec<(Option<usize>, Duration, Duration, usize, u64, u64)> = report
            .by_stage
            .iter()
            .map(|r| {
                (
                    r.stage,
                    r.start,
                    r.end,
                    r.target_users,
                    r.counts.sent,
                    r.counts.errored,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (Some(1), ms(0), ms(2500), 1, 2, 0),
                (Some(3), ms(2500), ms(4500), 4, 4, 1),
                (None, ms(4500), ms(6000), 1, 2, 0),
            ]
        );
        assert_eq!(report.by_stage[1].latency.max, ms(10));
        assert_eq!(report.timeline.points[3].target_users, 4);
        assert_eq!(
            (report.profile, report.stages.len()),
            (ProfileKind::Spike, 5)
        );
    }

    #[test]
    fn the_tail_row_appears_only_when_the_run_outlasts_its_stages() {
        let mut agg = short_spike(Some(4500));
        agg.record(passed(100, 10));
        let report = agg.finish(finish_at(4500));
        assert_eq!(
            report.by_stage.iter().map(|r| r.stage).collect::<Vec<_>>(),
            [Some(1), Some(3)]
        );
        let mut agg = short_spike(None);
        agg.record(passed(4600, 10));
        let report = agg.finish(finish_at(4700));
        assert_eq!(
            report.by_stage.last().map(|r| (r.stage, r.counts.sent)),
            Some((None, 1))
        );
    }

    #[test]
    fn a_snapshot_names_the_target_and_the_stage_at_its_time() {
        let mut agg = short_spike(Some(6000));
        let snap = agg.snapshot(ms(3000), 4);
        assert_eq!(
            (snap.target_users, snap.stage, snap.active_users),
            (4, Some(3), 4)
        );
        let snap = agg.snapshot(ms(5000), 1);
        assert_eq!((snap.target_users, snap.stage), (1, None));
    }
}
