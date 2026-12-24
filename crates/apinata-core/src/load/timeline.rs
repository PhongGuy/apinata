//! A load run's figures in fixed-width buckets of time, and the rules that place a bucket.

use std::collections::VecDeque;
use std::time::Duration;

use super::aggregate::{Sample, bump};
use super::latency::{Latency, Percentiles};
use super::profile::{ProfileKind, stage_total};
use super::report::LoadCounts;
use super::schedule::{Change, ChangeKind, LoadStage, schedule};

/// One bucket of a load run's timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadPoint {
    /// When the bucket starts, after the run began.
    pub start: Duration,
    /// How much time the point covers: the timeline's bucket, less when the run ended inside it,
    /// or up to a tenth more when the last point took in the short remainder after it.
    pub width: Duration,
    /// The users the schedule wants at the bucket's end; a remainder the point took in does not
    /// move that instant.
    pub target_users: usize,
    /// The users running at the bucket's end, before any remainder the point took in.
    pub active_users: usize,
    /// Requests that completed in the bucket.
    pub counts: LoadCounts,
    /// Latency of the replies in the bucket; `None` when there were none.
    pub latency: Option<Percentiles>,
}

/// A load run's figures in fixed-width buckets of time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadTimeline {
    /// The width of every bucket; only the last point's own width may differ.
    pub bucket: Duration,
    /// Whether the run outlasted the buckets kept, so the later ones were dropped.
    pub truncated: bool,
    /// Samples that arrived after their bucket closed; they count in the totals and stage rows, not in any point.
    pub late: u64,
    /// The buckets, oldest first.
    pub points: Vec<LoadPoint>,
}

/// One stage's figures, or the tail's after the last stage.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StageStats {
    /// The 0-based index into the resolved stages; `None` for the tail.
    pub stage: Option<usize>,
    /// When the stage starts, after the run began.
    pub start: Duration,
    /// When the stage ends.
    pub end: Duration,
    /// The users the stage ends at.
    pub target_users: usize,
    /// Requests that completed in the stage.
    pub counts: LoadCounts,
    /// Latency of the replies in the stage.
    pub latency: Percentiles,
}

/// Buckets kept open behind the current one, so a sample delivered that much after it completed still lands in its own bucket.
pub(crate) const SETTLE_BUCKETS: u32 = 1;

/// The narrowest bucket, a whole number of ticks, that keeps the bound and the grace within
/// `points` buckets; one tick when the run has no bound.
pub(crate) fn bucket_width(
    bound: Option<Duration>,
    grace: Duration,
    tick: Duration,
    points: usize,
) -> Duration {
    let Some(bound) = bound else { return tick };
    let span = bound.saturating_add(grace).as_nanos();
    let per_bucket = (tick.as_nanos().saturating_mul(points as u128)).max(1);
    let ticks = span.div_ceil(per_bucket).max(1);
    let nanos = tick.as_nanos().saturating_mul(ticks);
    let secs = u64::try_from(nanos / 1_000_000_000).unwrap_or(u64::MAX);
    Duration::new(secs, (nanos % 1_000_000_000) as u32)
}

/// Whether what lies past the last whole bucket before `end` is too short for its own point.
pub(crate) fn joins_previous(width: Duration, end: Duration) -> bool {
    let (width, end) = (width.as_nanos().max(1), end.as_nanos());
    end >= width && (end % width) * 10 < width
}

/// The users the schedule wants at `t`: starts minus retires strictly before it.
pub(crate) fn target_at(changes: &[Change], t: Duration) -> usize {
    let (mut starts, mut retires) = (0usize, 0usize);
    for change in changes.iter().take_while(|c| c.at < t) {
        match change.kind {
            ChangeKind::Start => starts += 1,
            ChangeKind::Retire => retires += 1,
        }
    }
    starts.saturating_sub(retires)
}

/// The stage with a non-zero duration that holds `t`; `None` from the stage total on.
pub(crate) fn stage_at(stages: &[LoadStage], t: Duration) -> Option<usize> {
    let mut begin = Duration::ZERO;
    for (index, stage) in stages.iter().enumerate() {
        let end = begin.saturating_add(stage.duration());
        if !stage.duration().is_zero() && t >= begin && t < end {
            return Some(index);
        }
        begin = end;
    }
    None
}

/// What a run's timeline is laid against: its profile, its schedule and the bucket grid.
pub(crate) struct Frame {
    kind: ProfileKind,
    stages: Vec<LoadStage>,
    changes: Vec<Change>,
    width: Duration,
    points: usize,
    duration: Option<Duration>,
}

impl Frame {
    /// A frame of `points` buckets `width` wide over `stages`; a zero width counts as 1 ns.
    pub(crate) fn new(
        kind: ProfileKind,
        stages: Vec<LoadStage>,
        width: Duration,
        points: usize,
        duration: Option<Duration>,
    ) -> Frame {
        let changes = schedule(&stages);
        Frame {
            kind,
            stages,
            changes,
            width: width.max(Duration::from_nanos(1)),
            points: points.max(1),
            duration,
        }
    }

    fn index(&self, at: Duration) -> usize {
        usize::try_from(at.as_nanos() / self.width.as_nanos()).unwrap_or(usize::MAX)
    }

    fn start_of(&self, index: usize) -> Duration {
        nanos(self.width.as_nanos().saturating_mul(index as u128))
    }
}

fn nanos(n: u128) -> Duration {
    let secs = u64::try_from(n / 1_000_000_000).unwrap_or(u64::MAX);
    Duration::new(secs, (n % 1_000_000_000) as u32)
}

/// The running figures of one open bucket or one stage row.
struct Tally {
    counts: LoadCounts,
    latency: Latency,
    /// The users active at the first snapshot at or after the bucket's end.
    active: Option<usize>,
}

impl Tally {
    fn new() -> Tally {
        Tally {
            counts: LoadCounts::default(),
            latency: Latency::new(),
            active: None,
        }
    }

    fn add(&mut self, sample: &Sample) {
        bump(&mut self.counts, &sample.class);
        if let Some(latency) = sample.latency {
            self.latency.record(latency);
        }
    }

    /// Adds the figures of `other`; the active users stay those at this bucket's own end.
    fn merge(&mut self, other: &Tally) {
        self.counts.sent += other.counts.sent;
        self.counts.passed += other.counts.passed;
        self.counts.failed += other.counts.failed;
        self.counts.errored += other.counts.errored;
        self.counts.interrupted += other.counts.interrupted;
        self.latency.merge(&other.latency);
    }
}

/// One stage's span and figures; `stage` is `None` for the tail.
struct Row {
    stage: Option<usize>,
    start: Duration,
    end: Duration,
    users: usize,
    tally: Tally,
}

impl Row {
    fn stats(&self) -> StageStats {
        StageStats {
            stage: self.stage,
            start: self.start,
            end: self.end,
            target_users: self.users,
            counts: self.tally.counts,
            latency: self.tally.latency.percentiles(),
        }
    }
}

/// What the timeline adds to a finished report.
pub(crate) struct TimelineReport {
    pub(crate) profile: ProfileKind,
    pub(crate) stages: Vec<LoadStage>,
    pub(crate) timeline: LoadTimeline,
    pub(crate) by_stage: Vec<StageStats>,
}

/// Files samples into buckets by completion time and into stage rows. Only buckets from the
/// next one to close keep a histogram; a closed point keeps its quantiles alone.
pub(crate) struct Timeline {
    frame: Frame,
    closed: Vec<LoadPoint>,
    open: VecDeque<Tally>,
    /// One row per stage with a length, then the tail; empty for fixed and ramp-up runs.
    rows: Vec<Row>,
    truncated: bool,
    late: u64,
    active: usize,
}

impl Timeline {
    pub(crate) fn new(frame: Frame) -> Timeline {
        let mut rows = Vec::new();
        if matches!(
            frame.kind,
            ProfileKind::Spike | ProfileKind::Peak | ProfileKind::Stages
        ) {
            let mut begin = Duration::ZERO;
            for (index, stage) in frame.stages.iter().enumerate() {
                let end = begin.saturating_add(stage.duration());
                if !stage.duration().is_zero() {
                    rows.push(Row {
                        stage: Some(index),
                        start: begin,
                        end,
                        users: stage.users(),
                        tally: Tally::new(),
                    });
                }
                begin = end;
            }
            rows.push(Row {
                stage: None,
                start: stage_total(&frame.stages),
                end: Duration::ZERO,
                users: frame.stages.last().map_or(0, LoadStage::users),
                tally: Tally::new(),
            });
        }
        Timeline {
            frame,
            closed: Vec::new(),
            open: VecDeque::new(),
            rows,
            truncated: false,
            late: 0,
            active: 0,
        }
    }

    pub(crate) fn record(&mut self, sample: &Sample) {
        let index = self.frame.index(sample.at);
        let base = self.closed.len();
        if index < base {
            self.late += 1;
        } else if index >= self.frame.points {
            self.truncated = true;
        } else {
            let slot = index - base;
            while self.open.len() <= slot {
                self.open.push_back(Tally::new());
            }
            self.open[slot].add(sample);
        }
        // The tail row is last, so a sample past every stage falls through to it.
        let stage = stage_at(&self.frame.stages, sample.at);
        if let Some(row) = (self.rows.iter_mut()).find(|r| r.stage == stage || r.stage.is_none()) {
            row.tally.add(sample);
        }
    }

    /// The target and stage at `elapsed`, and the points this call closed: every bucket but
    /// the settle buckets behind `elapsed`.
    pub(crate) fn snapshot(
        &mut self,
        elapsed: Duration,
        active: usize,
    ) -> (usize, Option<usize>, Vec<LoadPoint>) {
        self.active = active;
        let from = self.closed.len();
        let width = self.frame.width.as_nanos();
        while self.closed.len() < self.frame.points {
            let ends = (self.closed.len() as u128).saturating_add(1 + u128::from(SETTLE_BUCKETS));
            if ends.saturating_mul(width) > elapsed.as_nanos() {
                break;
            }
            self.close_next(None);
        }
        // The settle buckets that ended by now take this count; they close a snapshot later.
        let ended = usize::try_from(elapsed.as_nanos() / width).unwrap_or(usize::MAX);
        let ended = ended
            .min(self.frame.points)
            .saturating_sub(self.closed.len());
        while self.open.len() < ended {
            self.open.push_back(Tally::new());
        }
        for tally in self.open.iter_mut().take(ended) {
            tally.active.get_or_insert(active);
        }
        let target = target_at(&self.frame.changes, elapsed);
        let stage = stage_at(&self.frame.stages, elapsed);
        (target, stage, self.closed[from..].to_vec())
    }

    /// Closes the next bucket with the users active at its end, or the last snapshot's count
    /// when no snapshot reached its end; a bucket that holds `cut` ends there.
    fn close_next(&mut self, cut: Option<Duration>) {
        let start = self.frame.start_of(self.closed.len());
        let full = self.frame.width;
        let width = match cut {
            Some(end) if start < end && start.saturating_add(full) > end => end - start,
            _ => full,
        };
        let tally = self.open.pop_front();
        let counts = tally
            .as_ref()
            .map_or_else(LoadCounts::default, |t| t.counts);
        let latency = (tally.as_ref())
            .filter(|t| t.latency.count() > 0)
            .map(|t| t.latency.percentiles());
        self.closed.push(LoadPoint {
            start,
            width,
            target_users: target_at(&self.frame.changes, start.saturating_add(width)),
            active_users: tally.as_ref().and_then(|t| t.active).unwrap_or(self.active),
            counts,
            latency,
        });
    }

    /// Moves the figures from bucket `full` on into the one before it, which must still be open.
    fn fold_into_previous(&mut self, full: usize) {
        // Buckets open only as far as the samples and snapshots reached, so there may be no tail.
        let keep = (full - self.closed.len()).min(self.open.len());
        let tail = self.open.split_off(keep);
        if let Some(last) = self.open.back_mut() {
            tail.iter().for_each(|tally| last.merge(tally));
        }
    }

    /// Closes every bucket up to `elapsed` and any later one a sample opened, within the cap.
    /// A remainder too short for its own point joins the last whole bucket.
    pub(crate) fn finish(mut self, elapsed: Duration) -> TimelineReport {
        let span = elapsed.as_nanos().div_ceil(self.frame.width.as_nanos());
        let span = usize::try_from(span).unwrap_or(usize::MAX);
        if span > self.frame.points {
            self.truncated = true;
        }
        let full = self.frame.index(elapsed);
        let joins = joins_previous(self.frame.width, elapsed)
            && full < self.frame.points
            && self.closed.len() < full;
        let want = if joins {
            self.fold_into_previous(full);
            full
        } else {
            let opened = self.closed.len() + self.open.len();
            span.max(opened).min(self.frame.points)
        };
        while self.closed.len() < want {
            self.close_next(Some(elapsed));
        }
        // Widened only once closed, so its target stays that of the bucket's regular end.
        if joins && let Some(last) = self.closed.last_mut() {
            last.width = elapsed - last.start;
        }
        // A run cut short ends its rows at `elapsed`: a stage it never reached has no row, and
        // the tail has one only once the run passed every stage. A row holding a sample stays,
        // so the rows always add up to the totals.
        let total = stage_total(&self.frame.stages);
        let lasts = self.frame.duration.is_some_and(|d| d > total);
        let by_stage = (self.rows.iter_mut())
            .filter_map(|row| {
                let held = row.tally.counts.sent > 0;
                let reached = if row.stage.is_some() {
                    row.end = row.end.min(elapsed);
                    row.start < elapsed
                } else {
                    row.end = elapsed;
                    elapsed > total && lasts
                };
                row.end = row.end.max(row.start);
                (reached || held).then(|| row.stats())
            })
            .collect();
        TimelineReport {
            profile: self.frame.kind,
            stages: self.frame.stages,
            timeline: LoadTimeline {
                bucket: self.frame.width,
                truncated: self.truncated,
                late: self.late,
                points: self.closed,
            },
            by_stage,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::aggregate::SampleClass;
    use super::super::options::DEFAULT_GRACE;
    use super::super::tally::LoadErrorKind;
    use super::*;

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn example_one() -> Vec<LoadStage> {
        let z = Duration::ZERO;
        vec![
            LoadStage::new(z, 5),
            LoadStage::new(s(30), 5),
            LoadStage::new(z, 50),
            LoadStage::new(s(10), 50),
            LoadStage::new(z, 5),
        ]
    }

    #[test]
    fn the_bucket_is_the_fewest_ticks_that_fit_the_bound_and_grace() {
        assert_eq!(bucket_width(Some(s(60)), DEFAULT_GRACE, s(1), 3600), s(1));
        assert_eq!(bucket_width(Some(s(3590)), DEFAULT_GRACE, s(1), 3600), s(1));
        assert_eq!(bucket_width(Some(s(300)), DEFAULT_GRACE, s(1), 60), s(6));
        assert_eq!(
            bucket_width(Some(s(36_000)), DEFAULT_GRACE, s(1), 3600),
            s(11)
        );
        assert_eq!(
            bucket_width(Some(s(50)), DEFAULT_GRACE, Duration::from_millis(50), 60),
            s(1)
        );
        assert_eq!(bucket_width(None, DEFAULT_GRACE, s(1), 3600), s(1));
        assert!(
            bucket_width(
                Some(Duration::from_secs(u64::MAX)),
                DEFAULT_GRACE,
                s(1),
                3600
            ) > s(1)
        );
    }

    #[test]
    fn the_target_counts_the_changes_before_an_instant() {
        let changes = schedule(&example_one());
        let at = |t| target_at(&changes, t);
        assert_eq!((at(Duration::ZERO), at(Duration::from_millis(1))), (0, 5));
        assert_eq!((at(s(30)), at(s(31)), at(s(40)), at(s(41))), (5, 50, 50, 5));
    }

    #[test]
    fn the_stage_at_an_instant_skips_instant_stages_and_is_none_in_the_tail() {
        let stages = example_one();
        assert_eq!(
            (stage_at(&stages, Duration::ZERO), stage_at(&stages, s(29))),
            (Some(1), Some(1))
        );
        assert_eq!(
            (stage_at(&stages, s(30)), stage_at(&stages, s(39))),
            (Some(3), Some(3))
        );
        assert_eq!(stage_at(&stages, s(40)), None);
        assert_eq!(
            stage_at(&[LoadStage::new(Duration::ZERO, 4)], Duration::ZERO),
            None
        );
    }

    #[test]
    fn a_run_cancelled_mid_stage_ends_its_rows_at_the_elapsed_time() {
        let spans = |elapsed| {
            let frame = Frame::new(ProfileKind::Spike, example_one(), s(1), 100, Some(s(90)));
            let report = Timeline::new(frame).finish(elapsed);
            (report.by_stage.iter())
                .map(|row| (row.stage, row.start, row.end))
                .collect::<Vec<_>>()
        };
        let (first, spike) = ((Some(1), s(0), s(30)), (Some(3), s(30), s(40)));
        assert_eq!(spans(s(35)), [first, (Some(3), s(30), s(35))]);
        assert_eq!(spans(s(20)), [(Some(1), s(0), s(20))]);
        assert_eq!(spans(s(40)), [first, spike]);
        assert_eq!(spans(s(50)), [first, spike, (None, s(40), s(50))]);
    }

    #[test]
    fn a_point_counts_the_users_active_at_its_end_not_when_it_closes() {
        let stages = vec![LoadStage::new(Duration::ZERO, 2)];
        let frame = Frame::new(ProfileKind::Fixed, stages, s(1), 100, None);
        let mut timeline = Timeline::new(frame);
        let ms = Duration::from_millis;
        for (at, active) in [(1000, 2), (2000, 20), (3000, 5), (3200, 7)] {
            timeline.snapshot(ms(at), active);
        }
        let points = timeline.finish(ms(3500)).timeline.points;
        let active: Vec<usize> = points.iter().map(|p| p.active_users).collect();
        assert_eq!(active, [2, 20, 5, 7]);
    }

    #[test]
    fn a_sample_completing_at_the_finish_on_a_stage_start_keeps_its_row() {
        let rows = |at, elapsed| {
            let frame = Frame::new(ProfileKind::Spike, example_one(), s(1), 100, None);
            let mut timeline = Timeline::new(frame);
            timeline.record(&Sample {
                item: 0,
                class: SampleClass::Passed,
                latency: Some(Duration::from_millis(5)),
                status: Some(200),
                at,
            });
            (timeline.finish(elapsed).by_stage.iter())
                .map(|row| (row.stage, row.start, row.end, row.counts.sent))
                .collect::<Vec<_>>()
        };
        let first = (Some(1), s(0), s(30), 0);
        assert_eq!(rows(s(30), s(30)), [first, (Some(3), s(30), s(30), 1)]);
        let spike = (Some(3), s(30), s(40), 0);
        assert_eq!(rows(s(40), s(40)), [first, spike, (None, s(40), s(40), 1)]);
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Ticks once a second as the engine does, then finishes: the points streamed, and the timeline.
    fn ran(
        mut timeline: Timeline,
        samples: &[(u64, u64)],
        end: u64,
    ) -> (Vec<LoadPoint>, LoadTimeline) {
        let mut streamed = Vec::new();
        let mut left = samples.iter().peekable();
        let mut record = |timeline: &mut Timeline, until: u64| {
            while let Some((at, latency)) = left.next_if(|(at, _)| *at < until) {
                timeline.record(&Sample {
                    item: 0,
                    class: SampleClass::Passed,
                    latency: Some(ms(*latency)),
                    status: Some(200),
                    at: ms(*at),
                });
            }
        };
        for second in 1..=end / 1000 {
            record(&mut timeline, second * 1000);
            streamed.extend(timeline.snapshot(s(second), 4).2);
        }
        record(&mut timeline, u64::MAX);
        (streamed, timeline.finish(ms(end)).timeline)
    }

    fn fixed(points: usize) -> Timeline {
        let stages = vec![LoadStage::new(Duration::ZERO, 4)];
        Timeline::new(Frame::new(
            ProfileKind::Fixed,
            stages,
            s(1),
            points,
            Some(s(60)),
        ))
    }

    fn ends(points: &[LoadPoint]) -> Vec<u128> {
        points
            .iter()
            .map(|p| (p.start + p.width).as_millis())
            .collect()
    }

    #[test]
    fn a_short_remainder_joins_the_last_point_and_a_longer_one_stays() {
        // The frame lasts 60 s, so each of these is also a run cancelled at that time.
        let cases: [(u64, &[u128]); 9] = [
            (0, &[]),
            (40, &[40]),
            (1003, &[1003]),
            (3000, &[1000, 2000, 3000]),
            (3003, &[1000, 2000, 3003]),
            (3099, &[1000, 2000, 3099]),
            (3100, &[1000, 2000, 3000, 3100]),
            (3500, &[1000, 2000, 3000, 3500]),
            (3950, &[1000, 2000, 3000, 3950]),
        ];
        for (end, want) in cases {
            let (streamed, timeline) = ran(fixed(100), &[], end);
            assert_eq!(ends(&timeline.points), want, "{end} ms");
            assert!(timeline.points.starts_with(&streamed), "{end} ms");
        }
    }

    #[test]
    fn a_joined_point_counts_and_measures_both_parts() {
        // Two slow replies in the remainder must not become the p95 of a hundred fast ones.
        let mut samples: Vec<(u64, u64)> = (0..100).map(|n| (2000 + n * 10, 10)).collect();
        samples.insert(0, (500, 7));
        samples.extend([(3001, 500), (3002, 500)]);
        let (streamed, timeline) = ran(fixed(100), &samples, 3003);
        let sent: Vec<u64> = timeline.points.iter().map(|p| p.counts.sent).collect();
        assert_eq!((sent, timeline.late), (vec![1, 0, 102], 0));
        assert_eq!(streamed.len(), 2, "the joined point was never sent before");
        assert!(timeline.points.starts_with(&streamed));
        let mut both = Latency::new();
        (samples[1..].iter()).for_each(|(_, latency)| both.record(ms(*latency)));
        assert_eq!(timeline.points[2].latency, Some(both.percentiles()));
        assert!(both.percentiles().p95 < ms(20));
    }

    #[test]
    fn a_joined_point_counts_every_outcome_of_both_parts() {
        let mut timeline = fixed(100);
        // Each outcome its own number of times, so one filed under another shows.
        let mut add = |at: u64, class: SampleClass, times: usize| {
            for _ in 0..times {
                timeline.record(&Sample {
                    item: 0,
                    class: class.clone(),
                    latency: None,
                    status: None,
                    at: ms(at),
                });
            }
        };
        let errored = SampleClass::Errored {
            kind: LoadErrorKind::Transport,
            message: "timed out".to_owned(),
        };
        for (at, more) in [(2500, 0), (3001, 1)] {
            add(at, SampleClass::Passed, 1 + more);
            add(at, SampleClass::Failed, 3 + more);
            add(at, errored.clone(), 5 + more);
            add(at, SampleClass::Interrupted, 7 + more);
        }
        let points = timeline.finish(ms(3003)).timeline.points;
        let c = points[2].counts;
        assert_eq!(
            (c.sent, c.passed, c.failed, c.errored, c.interrupted),
            (36, 3, 7, 11, 15)
        );
    }

    #[test]
    fn a_joined_point_keeps_the_active_users_of_its_own_bucket() {
        let mut timeline = fixed(100);
        for (at, active) in [(1000, 1), (2000, 2), (3000, 4), (3002, 0)] {
            timeline.snapshot(ms(at), active);
        }
        let points = timeline.finish(ms(3003)).timeline.points;
        let active: Vec<usize> = points.iter().map(|p| p.active_users).collect();
        assert_eq!(active, [1, 2, 4], "the users left after 3 s, not before");
    }

    #[test]
    fn a_reply_at_the_exact_end_joins_the_last_point() {
        let (_, timeline) = ran(fixed(100), &[(2500, 10), (3000, 20)], 3000);
        assert_eq!(ends(&timeline.points), [1000, 2000, 3000]);
        assert_eq!(timeline.points[2].counts.sent, 2);
    }

    #[test]
    fn a_joined_point_keeps_the_target_of_its_own_bucket() {
        let z = Duration::ZERO;
        let stages = [(z, 1), (s(2), 1), (z, 4), (s(1), 4), (z, 1)];
        let stages = stages.map(|(d, n)| LoadStage::new(d, n)).to_vec();
        let frame = Frame::new(ProfileKind::Spike, stages, s(1), 100, Some(s(3)));
        let (_, timeline) = ran(Timeline::new(frame), &[], 3003);
        let targets: Vec<usize> = timeline.points.iter().map(|p| p.target_users).collect();
        assert_eq!(
            targets,
            [1, 1, 4],
            "the burst is not lost to the drop at 3 s"
        );
    }

    #[test]
    fn a_remainder_past_the_cap_is_dropped_as_before() {
        let (_, timeline) = ran(fixed(3), &[(3001, 10)], 3003);
        assert_eq!(
            (ends(&timeline.points), timeline.truncated),
            (vec![1000, 2000, 3000], true)
        );
        assert_eq!(timeline.points[2].counts.sent, 0);
    }
}
