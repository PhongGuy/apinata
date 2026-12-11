//! Load run settings: users, ramp-up, bounds and confirmed hosts, and why they can be refused.
use std::time::Duration;

use super::limits::{LoadLimits, LoadMetric};
use crate::ItemPath;

/// The most virtual users one load run may start.
pub const MAX_USERS: usize = 256;

pub(crate) const DEFAULT_GRACE: Duration = Duration::from_secs(10);

/// How often a running load reports its figures so far.
pub(crate) const DEFAULT_TICK: Duration = Duration::from_secs(1);

/// How many virtual users a load run starts, how they ramp up and when it ends.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LoadOptions {
    pub(crate) users: usize,
    pub(crate) ramp_up: Duration,
    pub(crate) duration: Option<Duration>,
    pub(crate) iterations: Option<u64>,
    pub(crate) confirmed: Vec<String>,
    pub(crate) grace: Duration,
    pub(crate) tick: Duration,
    pub(crate) limits: LoadLimits,
}

impl LoadOptions {
    /// Options for `users` virtual users: no ramp-up, no bound, no confirmed hosts.
    pub fn new(users: usize) -> LoadOptions {
        LoadOptions {
            users,
            ramp_up: Duration::ZERO,
            duration: None,
            iterations: None,
            confirmed: Vec::new(),
            grace: DEFAULT_GRACE,
            tick: DEFAULT_TICK,
            limits: LoadLimits::new(),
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

    /// Spreads the start of the users evenly over this long.
    pub fn ramp_up(mut self, d: Duration) -> LoadOptions {
        self.ramp_up = d;
        self
    }

    /// Judges the run against these limits once it ends.
    pub fn limits(mut self, limits: LoadLimits) -> LoadOptions {
        self.limits = limits;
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
            ramp_up: self.ramp_up,
            duration: self.duration,
            iterations: self.iterations,
        }
    }

    /// Checks users first, then the bounds, then the ramp, then the limits.
    pub(crate) fn validate(&self) -> Result<(), LoadError> {
        if !(1..=MAX_USERS).contains(&self.users) {
            return Err(LoadError::Users { n: self.users });
        }
        // A bound that is given must be above zero, so a zero beside a real one is refused too.
        let zero_given = self.duration.is_some_and(|d| d.is_zero()) || self.iterations == Some(0);
        if zero_given || (self.duration.is_none() && self.iterations.is_none()) {
            return Err(LoadError::NoBound);
        }
        if self.duration.is_some_and(|d| self.ramp_up >= d) {
            return Err(LoadError::RampNotShorter);
        }
        self.limits.check()
    }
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

/// When each of `users` users starts: user k at k * ramp_up / users.
pub(crate) fn start_offsets(users: usize, ramp_up: Duration) -> Vec<Duration> {
    // Work in u128 nanoseconds: a ramp given beside only an iteration count is unbounded, and
    // each offset is at most the ramp itself, so its whole seconds always fit back into a u64.
    const NANOS: u128 = 1_000_000_000;
    let total = users as u128;
    (0..total)
        .map(|k| {
            let nanos = ramp_up.as_nanos() * k / total;
            let secs = u64::try_from(nanos / NANOS).unwrap_or(u64::MAX);
            Duration::new(secs, (nanos % NANOS) as u32)
        })
        .collect()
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
    /// There is nothing to run.
    #[error("{message}")]
    Empty {
        /// What is missing.
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::limits::{LoadLimits, LoadMetric};

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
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
    fn users_start_evenly_across_the_ramp() {
        let ms = Duration::from_millis;
        assert_eq!(
            start_offsets(4, secs(2)),
            [ms(0), ms(500), ms(1000), ms(1500)]
        );
        assert_eq!(start_offsets(3, Duration::ZERO), [Duration::ZERO; 3]);
        assert_eq!(start_offsets(1, secs(5)), [Duration::ZERO]);
        assert!(start_offsets(0, secs(5)).is_empty());
    }

    #[test]
    fn a_huge_ramp_with_only_iterations_spreads_starts_without_overflow() {
        let options = LoadOptions::new(4).iterations(5).ramp_up(Duration::MAX);
        assert_eq!(options.validate(), Ok(()));
        let offsets = start_offsets(4, Duration::MAX);
        assert_eq!(offsets[0], Duration::ZERO);
        assert!(offsets.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(offsets[2], Duration::MAX / 2);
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
}
