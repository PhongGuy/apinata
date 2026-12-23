//! Load schedules: the starts and retires that move a run's user count through its stages.
use std::time::Duration;

/// One step of a load profile: move to `users` over `duration`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadStage {
    duration: Duration,
    users: usize,
}

impl LoadStage {
    /// A stage that reaches `users` after `duration`; a zero duration is an instant step.
    pub fn new(duration: Duration, users: usize) -> LoadStage {
        LoadStage { duration, users }
    }

    /// How long the stage takes to reach its user count.
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// The user count the stage ends at.
    pub fn users(&self) -> usize {
        self.users
    }
}

/// What a schedule change does to the user pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChangeKind {
    Start,
    Retire,
}

/// One user started or retired, `at` after the run began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) at: Duration,
    pub(crate) kind: ChangeKind,
}

const NANOS: u128 = 1_000_000_000;

fn instant(nanos: u128) -> Duration {
    // Whole seconds fit a u64 unless huge stages sum past it; those saturate.
    let secs = u64::try_from(nanos / NANOS).unwrap_or(u64::MAX);
    Duration::new(secs, (nanos % NANOS) as u32)
}

/// The starts and retires that move the user count through `stages`, sorted by time.
///
/// Each stage moves the target linearly from the previous one (0 at first); the sort is
/// stable, so a fall's last retire precedes the next stage's first start at one instant.
pub(crate) fn schedule(stages: &[LoadStage]) -> Vec<Change> {
    let mut changes = Vec::new();
    let (mut begin, mut from) = (0u128, 0usize);
    for stage in stages {
        let span = stage.duration.as_nanos();
        let to = stage.users;
        if to > from {
            let steps = (to - from) as u128;
            for j in from..to {
                let at = begin + (j - from) as u128 * span / steps;
                changes.push(Change {
                    at: instant(at),
                    kind: ChangeKind::Start,
                });
            }
        } else if to < from {
            let steps = (from - to) as u128;
            for j in (to..from).rev() {
                let at = begin + (from - j) as u128 * span / steps;
                changes.push(Change {
                    at: instant(at),
                    kind: ChangeKind::Retire,
                });
            }
        }
        begin += span;
        from = to;
    }
    changes.sort_by_key(|c| c.at);
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    const Z: Duration = Duration::ZERO;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn at(changes: &[Change], kind: ChangeKind) -> Vec<Duration> {
        changes
            .iter()
            .filter(|c| c.kind == kind)
            .map(|c| c.at)
            .collect()
    }

    #[test]
    fn a_ramp_starts_users_where_start_offsets_did() {
        let starts = |d, n| at(&schedule(&[LoadStage::new(d, n)]), ChangeKind::Start);
        assert_eq!(starts(ms(2000), 4), [ms(0), ms(500), ms(1000), ms(1500)]);
        assert_eq!(starts(Z, 3), [Z; 3]);
        assert_eq!(starts(ms(5000), 1), [Z]);
        assert!(schedule(&[LoadStage::new(ms(5000), 0)]).is_empty());
    }

    #[test]
    fn a_huge_ramp_spreads_starts_without_overflow() {
        let starts = at(
            &schedule(&[LoadStage::new(Duration::MAX, 4)]),
            ChangeKind::Start,
        );
        assert_eq!(starts[0], Z);
        assert!(starts.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(starts[2], Duration::MAX / 2);
    }

    #[test]
    fn a_rise_from_a_base_starts_only_the_new_users() {
        let stages = [
            LoadStage::new(Z, 2),
            LoadStage::new(ms(1000), 2),
            LoadStage::new(ms(2000), 6),
        ];
        let changes = schedule(&stages);
        assert_eq!(
            at(&changes, ChangeKind::Start),
            [ms(0), ms(0), ms(1000), ms(1500), ms(2000), ms(2500)]
        );
        assert!(at(&changes, ChangeKind::Retire).is_empty());
    }

    #[test]
    fn a_fall_retires_one_user_per_step_and_the_last_at_the_stage_end() {
        let changes = schedule(&[LoadStage::new(Z, 4), LoadStage::new(ms(2000), 0)]);
        assert_eq!(at(&changes, ChangeKind::Start), [Z; 4]);
        assert_eq!(
            at(&changes, ChangeKind::Retire),
            [ms(500), ms(1000), ms(1500), ms(2000)]
        );
    }

    #[test]
    fn instant_steps_put_every_change_at_the_stage_start() {
        let spike = [
            LoadStage::new(Z, 1),
            LoadStage::new(ms(1000), 1),
            LoadStage::new(Z, 3),
            LoadStage::new(ms(1000), 3),
            LoadStage::new(Z, 1),
        ];
        let got: Vec<(Duration, ChangeKind)> =
            schedule(&spike).iter().map(|c| (c.at, c.kind)).collect();
        use ChangeKind::{Retire, Start};
        assert_eq!(
            got,
            [
                (Z, Start),
                (ms(1000), Start),
                (ms(1000), Start),
                (ms(2000), Retire),
                (ms(2000), Retire)
            ]
        );
    }

    #[test]
    fn a_fall_meets_the_next_rise_in_order() {
        let stages = [
            LoadStage::new(ms(1000), 2),
            LoadStage::new(ms(1000), 0),
            LoadStage::new(ms(1000), 1),
        ];
        let got: Vec<(Duration, ChangeKind)> =
            schedule(&stages).iter().map(|c| (c.at, c.kind)).collect();
        use ChangeKind::{Retire, Start};
        assert_eq!(
            got,
            [
                (Z, Start),
                (ms(500), Start),
                (ms(1500), Retire),
                (ms(2000), Retire),
                (ms(2000), Start)
            ]
        );
    }

    #[test]
    fn a_stage_reads_back_what_it_was_given() {
        let stage = LoadStage::new(ms(30), 5);
        assert_eq!((stage.duration(), stage.users()), (ms(30), 5));
    }
}
