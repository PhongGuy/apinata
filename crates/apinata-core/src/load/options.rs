//! Load run settings: users, ramp-up, bounds and confirmed hosts, and why they can be refused.
use std::time::Duration;

use super::limits::{LoadLimits, LoadMetric};
use super::profile::{LoadProfile, ProfileKind, stage_total};
use super::report::load_secs;
use super::schedule::{LoadStage, schedule};
use super::timeline::{bucket_width, joins_previous, target_at};
use crate::ItemPath;

/// The most virtual users one load run may start.
pub const MAX_USERS: usize = 256;

pub(crate) const DEFAULT_GRACE: Duration = Duration::from_secs(10);

/// How often a running load reports its figures so far.
pub(crate) const DEFAULT_TICK: Duration = Duration::from_secs(1);

/// The most points a run's timeline holds unless the options say otherwise.
pub(crate) const DEFAULT_POINTS: usize = 3600;

/// How many virtual users a load run starts, how they ramp up and when it ends.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LoadOptions {
    pub(crate) users: usize,
    pub(crate) profile: LoadProfile,
    pub(crate) duration: Option<Duration>,
    pub(crate) iterations: Option<u64>,
    pub(crate) confirmed: Vec<String>,
    pub(crate) grace: Duration,
    pub(crate) tick: Duration,
    pub(crate) limits: LoadLimits,
    pub(crate) timeline_points: usize,
}

impl LoadOptions {
    /// Options for `users` virtual users: no ramp-up, no bound, no confirmed hosts.
    pub fn new(users: usize) -> LoadOptions {
        LoadOptions {
            users,
            profile: LoadProfile::fixed(),
            duration: None,
            iterations: None,
            confirmed: Vec::new(),
            grace: DEFAULT_GRACE,
            tick: DEFAULT_TICK,
            limits: LoadLimits::new(),
            timeline_points: DEFAULT_POINTS,
        }
    }

    /// Ends the run after this long.
    pub fn duration(mut self, d: Duration) -> LoadOptions {
        self.duration = Some(d);
        self
    }

    /// Ends the run after this many iterations in total across all users.
    pub fn iterations(mut self, n: u64) -> LoadOptions {
        self.iterations = Some(n);
        self
    }

    /// Spreads the start of the users evenly over this long; zero keeps every user starting at once.
    pub fn ramp_up(self, d: Duration) -> LoadOptions {
        if d.is_zero() {
            return self.profile(LoadProfile::fixed());
        }
        self.profile(LoadProfile::ramp_up(d))
    }

    /// Runs the users on this profile in place of the fixed one.
    pub fn profile(mut self, p: LoadProfile) -> LoadOptions {
        self.profile = p;
        self
    }

    /// Judges the run against these limits once it ends.
    pub fn limits(mut self, limits: LoadLimits) -> LoadOptions {
        self.limits = limits;
        self
    }

    /// Keeps at most `n` timeline points, at least 1; the bucket widens to fit the bound.
    pub fn timeline_points(mut self, n: usize) -> LoadOptions {
        self.timeline_points = n.max(1);
        self
    }

    /// Appends hosts, in the order given, to those already confirmed.
    pub fn confirm_hosts(mut self, hosts: impl IntoIterator<Item = String>) -> LoadOptions {
        self.confirmed.extend(hosts);
        self
    }

    /// How long requests in flight may finish once the run has halted.
    #[cfg(test)]
    pub(crate) fn grace(mut self, d: Duration) -> LoadOptions {
        self.grace = d;
        self
    }

    /// How often the run reports its figures so far.
    #[cfg(test)]
    pub(crate) fn tick(mut self, d: Duration) -> LoadOptions {
        self.tick = d;
        self
    }

    /// The settings a report names.
    pub fn shape(&self) -> LoadShape {
        LoadShape {
            users: self.users,
            ramp_up: self.profile.ramp(),
            duration: self.duration,
            iterations: self.iterations,
        }
    }

    /// The duration, else the stage total when no iteration count ends the run either.
    pub(crate) fn bound(&self, stages: &[LoadStage]) -> Option<Duration> {
        self.duration
            .or_else(|| self.iterations.is_none().then(|| stage_total(stages)))
    }

    /// Checks users first, then the profile, the bounds and the ramp, then the limits.
    pub(crate) fn validate(&self) -> Result<(), LoadError> {
        self.resolved_stages().map(drop)
    }

    /// The stages the run follows, after every check of the options.
    pub fn resolved_stages(&self) -> Result<Vec<LoadStage>, LoadError> {
        if !(1..=MAX_USERS).contains(&self.users) {
            return Err(LoadError::Users { n: self.users });
        }
        let stages = self.profile.resolve(self.users, self.duration)?;
        let total = stage_total(&stages);
        // A bound that is given must be above zero, so a zero beside a real one is refused too.
        let zero_given = self.duration.is_some_and(|d| d.is_zero()) || self.iterations == Some(0);
        let self_bounded = matches!(
            self.profile.kind(),
            ProfileKind::Spike | ProfileKind::Peak | ProfileKind::Stages
        ) && !total.is_zero();
        if zero_given || (self.duration.is_none() && self.iterations.is_none() && !self_bounded) {
            return Err(LoadError::NoBound);
        }
        if let Some(duration) = self.duration {
            if self.profile.kind() == ProfileKind::RampUp {
                if self.profile.ramp() >= duration {
                    return Err(LoadError::RampNotShorter);
                }
            } else if total > duration {
                return Err(LoadError::ProfileTooLong {
                    profile: total,
                    duration,
                });
            }
        }
        self.limits.check()?;
        Ok(stages)
    }

    /// The timeline buckets the run will have up to its bound, after every check of the
    /// options; empty when only an iteration count ends the run.
    pub fn planned_points(&self) -> Result<Vec<PlannedPoint>, LoadError> {
        let stages = self.resolved_stages()?;
        let Some(bound) = self.bound(&stages) else {
            return Ok(Vec::new());
        };
        let width = bucket_width(Some(bound), self.grace, self.tick, self.timeline_points);
        let changes = schedule(&stages);
        let joins = joins_previous(width, bound);
        let mut points = Vec::new();
        let mut end = Duration::ZERO;
        while end < bound {
            let regular = end.saturating_add(width).min(bound);
            // A short remainder stretches the last whole bucket to the bound, but its target
            // stays that of the regular end, as in the report.
            end = if joins && bound - regular < width {
                bound
            } else {
                regular
            };
            points.push(PlannedPoint {
                end,
                target_users: target_at(&changes, regular),
            });
        }
        Ok(points)
    }
}

/// One bucket of a run's timeline before the run: when it ends and the users wanted then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlannedPoint {
    /// When the bucket ends, after the run begins.
    pub end: Duration,
    /// The users the schedule wants at the bucket's end.
    pub target_users: usize,
}

/// The settings a load run ran with, as its report names them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadShape {
    /// Virtual users started.
    pub users: usize,
    /// How long the users took to all start.
    pub ramp_up: Duration,
    /// The time limit, if any.
    pub duration: Option<Duration>,
    /// The iteration limit across all users.
    pub iterations: Option<u64>,
}

/// Why a load run was refused before it sent anything.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LoadError {
    /// The user count is outside the allowed range.
    #[error("a load run takes 1 to {MAX_USERS} users, not {n}")]
    Users {
        /// The count asked for.
        n: usize,
    },
    /// Neither a duration nor an iteration count was given, or one was zero.
    #[error("a load run needs a duration or an iteration count above zero")]
    NoBound,
    /// The ramp-up takes as long as the whole run.
    #[error("the ramp-up must be shorter than the duration")]
    RampNotShorter,
    /// A run option that makes no sense under load.
    #[error("{option} cannot be used in a load run")]
    Conflict {
        /// The refused option.
        option: &'static str,
    },
    /// Hosts that are neither local nor confirmed.
    #[error("a load run reaches only local hosts and the hosts confirmed for it; not confirmed: {}", hosts.join(", "))]
    UnconfirmedHosts {
        /// The hosts still to confirm.
        hosts: Vec<String>,
    },
    /// A request calls something a load run refuses.
    #[error("{request} calls {call}, which a load run refuses")]
    Blocked {
        /// The request that makes the call.
        request: ItemPath,
        /// The refused call.
        call: String,
    },
    /// A request that cannot be measured as a load.
    #[error("{request} cannot run under load: {reason}")]
    Unsupported {
        /// The request that cannot run.
        request: ItemPath,
        /// Why it cannot.
        reason: String,
    },
    /// A limit outside the range its metric allows.
    #[error("the {} limit must be {}", .metric.label(), .metric.range_text())]
    Limit {
        /// The metric the limit bounds.
        metric: LoadMetric,
    },
    /// A profile has no stages, or more than the allowed number.
    #[error("a load profile takes 1 to 32 stages, not {n}")]
    Stages {
        /// The stage count given.
        n: usize,
    },
    /// A stage targets more users than the run has.
    #[error("stage {stage} targets {n} users, more than the run's {users} users")]
    StageUsers {
        /// The offending stage, counted from 1.
        stage: usize,
        /// The users the stage targets.
        n: usize,
        /// The run's user count.
        users: usize,
    },
    /// A profile never reaches a user.
    #[error("a load profile must reach at least 1 user")]
    ProfileIdle,
    /// An explicit base load is not below the run's user count.
    #[error("the base load must be below the peak of {users} users")]
    BaseNotBelow {
        /// The run's user count.
        users: usize,
    },
    /// The profile's stages outlast the run's duration.
    #[error("{}", too_long_text(*.profile, *.duration))]
    ProfileTooLong {
        /// The sum of the stage durations.
        profile: Duration,
        /// The run's duration.
        duration: Duration,
    },
    /// A profile option the chosen profile does not take.
    #[error("{option} cannot be used with the {profile} profile")]
    ProfileOption {
        /// The refused option.
        option: &'static str,
        /// The profile that refuses it.
        profile: &'static str,
    },
    /// A timing the profile needs, absent when the run has no duration to derive it from.
    #[error("the {profile} profile needs {option} when the run has no duration")]
    ProfileTiming {
        /// The missing option.
        option: &'static str,
        /// The profile that needs it.
        profile: &'static str,
    },
    /// There is nothing to run.
    #[error("{message}")]
    Empty {
        /// What is missing.
        message: String,
    },
}

/// The refusal of a profile that outlasts its run. Both times read as the report prints them,
/// unless rounding makes them the same: then each shows every digit it has.
fn too_long_text(profile: Duration, duration: Duration) -> String {
    let (mut lasts, mut limit) = (load_secs(profile), load_secs(duration));
    if lasts == limit {
        (lasts, limit) = (exact_secs(profile), exact_secs(duration));
    }
    format!("the profile lasts {lasts}, longer than the duration {limit}")
}

/// A duration in seconds without rounding: "10.03s", or "10s" for a whole number.
fn exact_secs(d: Duration) -> String {
    let text = format!("{}.{:09}", d.as_secs(), d.subsec_nanos());
    format!("{}s", text.trim_end_matches('0').trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::limits::{LoadLimits, LoadMetric};

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn the_stage_count_message_names_the_profile_limit() {
        let message = LoadError::Stages { n: 0 }.to_string();
        assert!(
            message.contains(&format!("1 to {}", crate::load::profile::MAX_STAGES)),
            "{message}"
        );
    }

    #[test]
    fn the_bound_is_the_duration_else_the_stages_when_nothing_else_ends_the_run() {
        let stages = [LoadStage::new(secs(3), 2), LoadStage::new(secs(4), 2)];
        assert_eq!(
            LoadOptions::new(2).duration(secs(10)).bound(&stages),
            Some(secs(10))
        );
        assert_eq!(LoadOptions::new(2).iterations(5).bound(&stages), None);
        assert_eq!(LoadOptions::new(2).bound(&stages), Some(secs(7)));
    }

    #[test]
    fn profile_errors_name_what_was_refused() {
        let cases = [
            (
                LoadError::ProfileTiming {
                    option: "at",
                    profile: "spike",
                },
                "the spike profile needs at when the run has no duration",
            ),
            (
                LoadError::ProfileOption {
                    option: "rise",
                    profile: "spike",
                },
                "rise cannot be used with the spike profile",
            ),
            (
                LoadError::Stages { n: 33 },
                "a load profile takes 1 to 32 stages, not 33",
            ),
            (
                LoadError::StageUsers {
                    stage: 2,
                    n: 11,
                    users: 10,
                },
                "stage 2 targets 11 users, more than the run's 10 users",
            ),
            (
                LoadError::ProfileIdle,
                "a load profile must reach at least 1 user",
            ),
            (
                LoadError::BaseNotBelow { users: 10 },
                "the base load must be below the peak of 10 users",
            ),
            (
                LoadError::ProfileTooLong {
                    profile: secs(100),
                    duration: Duration::from_millis(1500),
                },
                "the profile lasts 100s, longer than the duration 1.5s",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn a_profile_just_over_the_duration_reads_as_longer() {
        let ms = Duration::from_millis;
        for (profile, duration, text) in [
            (ms(10_030), secs(10), "10.03s, longer than the duration 10s"),
            (
                ms(10_049),
                ms(10_020),
                "10.049s, longer than the duration 10.02s",
            ),
            (
                secs(10) + Duration::from_nanos(1),
                secs(10),
                "10.000000001s, longer than the duration 10s",
            ),
            // Two labels that already differ stay as short as elsewhere.
            (ms(10_060), secs(10), "10.1s, longer than the duration 10s"),
            (secs(35), secs(30), "35s, longer than the duration 30s"),
        ] {
            let error = LoadError::ProfileTooLong { profile, duration };
            assert_eq!(error.to_string(), format!("the profile lasts {text}"));
        }
    }

    #[test]
    fn users_must_be_between_one_and_the_cap() {
        let bounded = |n| LoadOptions::new(n).duration(secs(1)).validate();
        assert_eq!(bounded(0), Err(LoadError::Users { n: 0 }));
        assert_eq!(
            bounded(MAX_USERS + 1),
            Err(LoadError::Users { n: MAX_USERS + 1 })
        );
        assert_eq!(bounded(MAX_USERS), Ok(()));
        assert_eq!(LoadOptions::new(1).iterations(1).validate(), Ok(()));
    }

    #[test]
    fn a_run_needs_a_bound_and_every_bound_is_above_zero() {
        assert_eq!(LoadOptions::new(2).validate(), Err(LoadError::NoBound));
        assert_eq!(
            LoadOptions::new(2).duration(Duration::ZERO).validate(),
            Err(LoadError::NoBound)
        );
        assert_eq!(
            LoadOptions::new(2).iterations(0).validate(),
            Err(LoadError::NoBound)
        );
        assert_eq!(
            LoadOptions::new(2)
                .duration(Duration::ZERO)
                .iterations(5)
                .validate(),
            Err(LoadError::NoBound)
        );
        assert_eq!(
            LoadOptions::new(2)
                .duration(secs(1))
                .iterations(5)
                .validate(),
            Ok(())
        );
    }

    #[test]
    fn the_ramp_must_be_shorter_than_the_duration() {
        let ramped = |ramp| {
            LoadOptions::new(4)
                .duration(secs(10))
                .ramp_up(ramp)
                .validate()
        };
        assert_eq!(ramped(secs(10)), Err(LoadError::RampNotShorter));
        assert_eq!(ramped(secs(11)), Err(LoadError::RampNotShorter));
        assert_eq!(ramped(secs(9)), Ok(()));
        assert_eq!(
            LoadOptions::new(4)
                .iterations(5)
                .ramp_up(secs(30))
                .validate(),
            Ok(())
        );
    }

    #[test]
    fn a_huge_ramp_with_only_iterations_spreads_starts_without_overflow() {
        let options = LoadOptions::new(4).iterations(5).ramp_up(Duration::MAX);
        assert_eq!(options.validate(), Ok(()));
    }

    #[test]
    fn the_shape_and_hosts_echo_the_options() {
        let options = LoadOptions::new(5)
            .duration(secs(60))
            .iterations(100)
            .ramp_up(secs(10))
            .confirm_hosts(["a.test".to_owned()])
            .confirm_hosts(vec!["b.test".to_owned()]);
        let shape = options.shape();
        assert_eq!(
            (shape.users, shape.ramp_up, shape.duration, shape.iterations),
            (5, secs(10), Some(secs(60)), Some(100))
        );
        assert_eq!(options.confirmed, ["a.test", "b.test"]);
        assert_eq!(options.grace, DEFAULT_GRACE);
    }

    #[test]
    fn limits_out_of_range_are_refused_after_the_other_checks() {
        let with = |limits| LoadOptions::new(2).iterations(1).limits(limits).validate();
        for rate in [-0.01, 1.01, f64::NAN, f64::INFINITY] {
            assert_eq!(
                with(LoadLimits::new().max_error_rate(rate)),
                Err(LoadError::Limit {
                    metric: LoadMetric::ErrorRate
                }),
                "{rate}"
            );
        }
        for rps in [-1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                with(LoadLimits::new().min_rps(rps)),
                Err(LoadError::Limit {
                    metric: LoadMetric::RequestsPerSecond
                }),
                "{rps}"
            );
        }
        assert_eq!(
            with(LoadLimits::new().max_error_rate(0.0).min_rps(0.0)),
            Ok(())
        );
        assert_eq!(with(LoadLimits::new().max_error_rate(1.0)), Ok(()));
        assert_eq!(
            LoadOptions::new(0)
                .iterations(1)
                .limits(LoadLimits::new().min_rps(-1.0))
                .validate(),
            Err(LoadError::Users { n: 0 })
        );
    }

    #[test]
    fn limit_errors_name_the_limit_and_its_range() {
        let rate = LoadError::Limit {
            metric: LoadMetric::ErrorRate,
        };
        let rps = LoadError::Limit {
            metric: LoadMetric::RequestsPerSecond,
        };
        assert_eq!(
            rate.to_string(),
            "the error rate limit must be from 0% to 100%"
        );
        assert_eq!(
            rps.to_string(),
            "the rps limit must be a number of zero or more"
        );
    }

    #[test]
    fn load_errors_name_what_was_refused() {
        let item = ItemPath::new("users/create.yml").unwrap();
        let cases = [
            (
                LoadError::Users { n: 0 },
                "a load run takes 1 to 256 users, not 0",
            ),
            (
                LoadError::NoBound,
                "a load run needs a duration or an iteration count above zero",
            ),
            (
                LoadError::RampNotShorter,
                "the ramp-up must be shorter than the duration",
            ),
            (
                LoadError::Conflict { option: "retries" },
                "retries cannot be used in a load run",
            ),
            (
                LoadError::UnconfirmedHosts {
                    hosts: vec!["a.test".into(), "b.test".into()],
                },
                "a load run reaches only local hosts and the hosts confirmed for it; not confirmed: a.test, b.test",
            ),
            (
                LoadError::Blocked {
                    request: item.clone(),
                    call: "resetOauth2Credential".into(),
                },
                "users/create.yml calls resetOauth2Credential, which a load run refuses",
            ),
            (
                LoadError::Unsupported {
                    request: item,
                    reason: "a subscription has no latency".into(),
                },
                "users/create.yml cannot run under load: a subscription has no latency",
            ),
            (
                LoadError::Empty {
                    message: "nothing to run".into(),
                },
                "nothing to run",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn a_profile_is_checked_after_users_and_before_the_bounds() {
        assert_eq!(
            LoadOptions::new(0).profile(LoadProfile::spike()).validate(),
            Err(LoadError::Users { n: 0 })
        );
        assert_eq!(
            LoadOptions::new(10)
                .profile(LoadProfile::spike())
                .validate(),
            Err(LoadError::ProfileTiming {
                option: "at",
                profile: "spike"
            })
        );
        assert_eq!(
            LoadOptions::new(10)
                .profile(LoadProfile::stages(Vec::new()))
                .duration(Duration::ZERO)
                .validate(),
            Err(LoadError::Stages { n: 0 })
        );
    }

    #[test]
    fn stages_bound_a_run_that_has_no_other_bound() {
        let shaped = |p| LoadOptions::new(10).profile(p).validate();
        assert_eq!(
            shaped(LoadProfile::stages(vec![LoadStage::new(secs(5), 10)])),
            Ok(())
        );
        assert_eq!(
            shaped(LoadProfile::spike().at(secs(5)).hold(secs(1))),
            Ok(())
        );
        assert_eq!(
            shaped(LoadProfile::stages(vec![LoadStage::new(
                Duration::ZERO,
                10
            )])),
            Err(LoadError::NoBound)
        );
        assert_eq!(
            shaped(LoadProfile::ramp_up(secs(5))),
            Err(LoadError::NoBound)
        );
        assert_eq!(shaped(LoadProfile::fixed()), Err(LoadError::NoBound));
    }

    #[test]
    fn a_profile_must_fit_the_duration_and_only_the_ramp_keeps_its_own_error() {
        let within = |p, d| LoadOptions::new(10).profile(p).duration(d).validate();
        let spike = LoadProfile::spike().at(secs(60)).hold(secs(40));
        let too_long = LoadError::ProfileTooLong {
            profile: secs(100),
            duration: secs(90),
        };
        assert_eq!(within(spike.clone(), secs(90)), Err(too_long.clone()));
        assert_eq!(within(spike.clone(), secs(100)), Ok(()));
        let peak = LoadProfile::peak().rise(secs(10)).hold(secs(10));
        assert_eq!(
            within(peak, secs(29)),
            Err(LoadError::ProfileTooLong {
                profile: secs(30),
                duration: secs(29)
            })
        );
        assert_eq!(
            within(LoadProfile::ramp_up(secs(10)), secs(10)),
            Err(LoadError::RampNotShorter)
        );
        let bad_limit = LoadOptions::new(10)
            .profile(spike)
            .duration(secs(90))
            .limits(LoadLimits::new().min_rps(-1.0));
        assert_eq!(bad_limit.validate(), Err(too_long));
    }

    #[test]
    fn the_shape_names_the_ramp_only_under_the_ramp_up_kind() {
        assert_eq!(
            LoadOptions::new(4).ramp_up(secs(3)).shape().ramp_up,
            secs(3)
        );
        let peak = LoadProfile::peak().rise(secs(3)).hold(secs(1));
        assert_eq!(
            LoadOptions::new(4).profile(peak).shape().ramp_up,
            Duration::ZERO
        );
        assert_eq!(
            LoadOptions::new(4).ramp_up(Duration::ZERO).profile.kind(),
            ProfileKind::Fixed
        );
        assert_eq!(
            LoadOptions::new(40)
                .duration(secs(60))
                .profile(LoadProfile::peak())
                .resolved_stages(),
            Ok(vec![
                LoadStage::new(Duration::ZERO, 4),
                LoadStage::new(secs(15), 40),
                LoadStage::new(secs(30), 40),
                LoadStage::new(secs(15), 4),
            ])
        );
    }

    fn pairs(points: &[PlannedPoint]) -> Vec<(Duration, usize)> {
        points.iter().map(|p| (p.end, p.target_users)).collect()
    }

    #[test]
    fn planned_points_give_the_target_at_each_buckets_end() {
        let spike = LoadOptions::new(10)
            .duration(secs(30))
            .profile(LoadProfile::spike());
        let plan = pairs(&spike.planned_points().expect("a plan"));
        assert_eq!(plan.len(), 30);
        // The burst runs from 10 s to 15 s; a change at a bucket's very end is not in it yet.
        for (second, users) in [(1, 1), (10, 1), (11, 10), (15, 10), (16, 1), (30, 1)] {
            assert_eq!(plan[second - 1], (secs(second as u64), users));
        }
        let self_bounded =
            LoadOptions::new(4).profile(LoadProfile::spike().base(1).at(secs(2)).hold(secs(1)));
        assert_eq!(
            pairs(&self_bounded.planned_points().expect("a plan")),
            [(secs(1), 1), (secs(2), 1), (secs(3), 4)]
        );
    }

    #[test]
    fn planned_points_follow_the_timelines_buckets_and_end_at_the_bound() {
        let short = LoadOptions::new(2).duration(Duration::from_millis(2500));
        assert_eq!(
            pairs(&short.planned_points().expect("a plan")),
            [(secs(1), 2), (secs(2), 2), (Duration::from_millis(2500), 2)]
        );
        // A remainder too short for a point of its own joins the last one, as in the report.
        let over = LoadOptions::new(2).duration(Duration::from_millis(2050));
        assert_eq!(
            pairs(&over.planned_points().expect("a plan")),
            [(secs(1), 2), (Duration::from_millis(2050), 2)]
        );
        // The burst ends at 2 s; the joined point keeps it, not the drop just after.
        let burst = LoadOptions::new(4)
            .duration(Duration::from_millis(2050))
            .profile(LoadProfile::spike().base(1).at(secs(1)).hold(secs(1)));
        assert_eq!(
            pairs(&burst.planned_points().expect("a plan")),
            [(secs(1), 1), (Duration::from_millis(2050), 4)]
        );
        // 30 s and the 10 s grace fit 10 buckets only when each is 4 s wide.
        let wide = LoadOptions::new(2).duration(secs(30)).timeline_points(10);
        let plan = pairs(&wide.planned_points().expect("a plan"));
        assert_eq!(
            (plan.len(), plan[0], plan[7]),
            (8, (secs(4), 2), (secs(30), 2))
        );
        let endless = LoadOptions::new(1).duration(Duration::from_secs(u64::MAX));
        assert!(endless.planned_points().expect("a plan").len() <= DEFAULT_POINTS);
    }

    #[test]
    fn planned_points_need_a_time_bound_and_valid_options() {
        assert_eq!(
            LoadOptions::new(2).iterations(5).planned_points(),
            Ok(Vec::new())
        );
        assert_eq!(
            LoadOptions::new(0).duration(secs(1)).planned_points(),
            Err(LoadError::Users { n: 0 })
        );
    }
}
