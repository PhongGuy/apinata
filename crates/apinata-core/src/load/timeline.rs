//! A load run's figures in fixed-width buckets of time, and the rules that place a bucket.

use std::time::Duration;

use super::latency::Percentiles;
use super::options::DEFAULT_GRACE;
use super::report::LoadCounts;
use super::schedule::{Change, ChangeKind, LoadStage};

/// One bucket of a load run's timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadPoint {
    /// When the bucket starts, after the run began.
    pub start: Duration,
    /// How wide the bucket is.
    pub width: Duration,
    /// The users the schedule wants at the bucket's end.
    pub target_users: usize,
    /// The users running when the bucket closed.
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
    /// The width of every bucket.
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
#[allow(dead_code)] // first called in Task 8
pub(crate) const SETTLE_BUCKETS: u32 = 1;

/// The narrowest bucket, a whole number of ticks, that keeps the bound and the grace within
/// `points` buckets; one tick when the run has no bound.
#[cfg_attr(not(test), allow(dead_code))] // first called in Task 8
pub(crate) fn bucket_width(bound: Option<Duration>, tick: Duration, points: usize) -> Duration {
    let Some(bound) = bound else { return tick };
    let span = bound.saturating_add(DEFAULT_GRACE).as_nanos();
    let per_bucket = (tick.as_nanos().saturating_mul(points as u128)).max(1);
    let ticks = span.div_ceil(per_bucket).max(1);
    let nanos = tick.as_nanos().saturating_mul(ticks);
    let secs = u64::try_from(nanos / 1_000_000_000).unwrap_or(u64::MAX);
    Duration::new(secs, (nanos % 1_000_000_000) as u32)
}

/// The users the schedule wants at `t`: starts minus retires strictly before it.
#[cfg_attr(not(test), allow(dead_code))] // first called in Task 8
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
#[cfg_attr(not(test), allow(dead_code))] // first called in Task 8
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::schedule::schedule;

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
        assert_eq!(bucket_width(Some(s(60)), s(1), 3600), s(1));
        assert_eq!(bucket_width(Some(s(3590)), s(1), 3600), s(1));
        assert_eq!(bucket_width(Some(s(300)), s(1), 60), s(6));
        assert_eq!(bucket_width(Some(s(36_000)), s(1), 3600), s(11));
        assert_eq!(
            bucket_width(Some(s(50)), Duration::from_millis(50), 60),
            s(1)
        );
        assert_eq!(bucket_width(None, s(1), 3600), s(1));
        assert!(bucket_width(Some(Duration::from_secs(u64::MAX)), s(1), 3600) > s(1));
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
}
