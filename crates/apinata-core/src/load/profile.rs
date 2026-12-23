//! Load profiles: how a run's users rise and fall, resolved into stages.
use std::time::Duration;

use super::options::LoadError;
use super::schedule::LoadStage;

pub(crate) const MAX_STAGES: usize = 32;

/// Which shape a load profile has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProfileKind {
    /// Every user starts at once.
    #[default]
    Fixed,
    /// Users start evenly over a ramp.
    RampUp,
    /// A base load with a short burst of every user.
    Spike,
    /// A rise to every user, a hold, and a fall back to the base.
    Peak,
    /// Stages given one by one.
    Stages,
}

impl ProfileKind {
    /// The kind's name as the shells print it.
    pub fn as_str(self) -> &'static str {
        match self {
            ProfileKind::Fixed => "fixed",
            ProfileKind::RampUp => "ramp-up",
            ProfileKind::Spike => "spike",
            ProfileKind::Peak => "peak",
            ProfileKind::Stages => "stages",
        }
    }
}

/// How a load run's users rise and fall over time; resolves to stages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadProfile {
    kind: ProfileKind,
    ramp: Duration,
    stages: Vec<LoadStage>,
    base: Option<usize>,
    at: Option<Duration>,
    hold: Option<Duration>,
    rise: Option<Duration>,
    fall: Option<Duration>,
}

impl LoadProfile {
    fn of(kind: ProfileKind) -> Self {
        LoadProfile {
            kind,
            ..LoadProfile::default()
        }
    }

    /// Every user starts at once.
    pub fn fixed() -> Self {
        Self::of(ProfileKind::Fixed)
    }

    /// Users start evenly over `d`.
    pub fn ramp_up(d: Duration) -> Self {
        LoadProfile {
            ramp: d,
            ..Self::of(ProfileKind::RampUp)
        }
    }

    /// A base load with a burst of every user.
    pub fn spike() -> Self {
        Self::of(ProfileKind::Spike)
    }

    /// A rise to every user, a hold, and a fall back to the base.
    pub fn peak() -> Self {
        Self::of(ProfileKind::Peak)
    }

    /// Exactly the given stages.
    pub fn stages(stages: Vec<LoadStage>) -> Self {
        LoadProfile {
            stages,
            ..Self::of(ProfileKind::Stages)
        }
    }

    /// The users held outside the burst or peak (spike and peak).
    pub fn base(mut self, n: usize) -> Self {
        self.base = Some(n);
        self
    }

    /// When the spike starts (spike).
    pub fn at(mut self, d: Duration) -> Self {
        self.at = Some(d);
        self
    }

    /// How long the burst or peak holds (spike and peak).
    pub fn hold(mut self, d: Duration) -> Self {
        self.hold = Some(d);
        self
    }

    /// How long the rise to the peak takes (peak).
    pub fn rise(mut self, d: Duration) -> Self {
        self.rise = Some(d);
        self
    }

    /// How long the fall from the peak takes; the rise by default (peak).
    pub fn fall(mut self, d: Duration) -> Self {
        self.fall = Some(d);
        self
    }

    /// The profile's shape.
    pub fn kind(&self) -> ProfileKind {
        self.kind
    }

    /// The ramp of the ramp-up kind, zero under any other kind.
    pub(crate) fn ramp(&self) -> Duration {
        match self.kind {
            ProfileKind::RampUp => self.ramp,
            _ => Duration::ZERO,
        }
    }

    /// The stages for `users` over a run of `duration`, or the first thing wrong.
    pub(crate) fn resolve(
        &self,
        users: usize,
        duration: Option<Duration>,
    ) -> Result<Vec<LoadStage>, LoadError> {
        let name = self.kind.as_str();
        let (n, d) = (users, duration);
        // A timing is the given value, else a share of the duration, else missing.
        let timing = |given: Option<Duration>, option: &'static str, share: u32| {
            given
                .or(d.map(|d| d / share))
                .ok_or(LoadError::ProfileTiming {
                    option,
                    profile: name,
                })
        };
        let at_hold = |s: &Self| Ok((timing(s.at, "at", 3)?, timing(s.hold, "hold", 6)?));
        let rise_hold = |s: &Self| Ok((timing(s.rise, "rise", 4)?, timing(s.hold, "hold", 2)?));
        let times = match self.kind {
            ProfileKind::Spike => at_hold(self)?,
            ProfileKind::Peak => rise_hold(self)?,
            _ => (Duration::ZERO, Duration::ZERO),
        };

        let allowed: &[&str] = match self.kind {
            ProfileKind::Spike => &["base", "at", "hold"],
            ProfileKind::Peak => &["base", "rise", "hold", "fall"],
            _ => &[],
        };
        let given = [
            ("base", self.base.is_some()),
            ("at", self.at.is_some()),
            ("hold", self.hold.is_some()),
            ("rise", self.rise.is_some()),
            ("fall", self.fall.is_some()),
        ];
        if let Some((option, _)) = given
            .iter()
            .find(|(option, set)| *set && !allowed.contains(option))
        {
            return Err(LoadError::ProfileOption {
                option,
                profile: name,
            });
        }

        let base = self
            .base
            .unwrap_or(if n >= 2 { (n / 10).max(1) } else { 0 });
        let stage = LoadStage::new;
        let z = Duration::ZERO;
        let stages = match self.kind {
            ProfileKind::Fixed => vec![stage(z, n)],
            ProfileKind::RampUp => vec![stage(self.ramp, n)],
            ProfileKind::Spike => vec![
                stage(z, base),
                stage(times.0, base),
                stage(z, n),
                stage(times.1, n),
                stage(z, base),
            ],
            ProfileKind::Peak => vec![
                stage(z, base),
                stage(times.0, n),
                stage(times.1, n),
                stage(self.fall.unwrap_or(times.0), base),
            ],
            ProfileKind::Stages => self.stages.clone(),
        };

        if !(1..=MAX_STAGES).contains(&stages.len()) {
            return Err(LoadError::Stages { n: stages.len() });
        }
        // Only given stages can overshoot; a generated profile's too-high base is the
        // base's own error below.
        let over = stages.iter().enumerate().find(|(_, s)| s.users() > n);
        if let (ProfileKind::Stages, Some((i, s))) = (self.kind, over) {
            return Err(LoadError::StageUsers {
                stage: i + 1,
                n: s.users(),
                users: n,
            });
        }
        if self.base.is_some_and(|b| b >= n) {
            return Err(LoadError::BaseNotBelow { users: n });
        }
        if stages.iter().all(|s| s.users() == 0) {
            return Err(LoadError::ProfileIdle);
        }
        Ok(stages)
    }
}

/// The sum of every stage's duration, saturating at `Duration::MAX`.
pub(crate) fn stage_total(stages: &[LoadStage]) -> Duration {
    stages
        .iter()
        .fold(Duration::ZERO, |sum, s| sum.saturating_add(s.duration()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const Z: Duration = Duration::ZERO;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn st(d: Duration, n: usize) -> LoadStage {
        LoadStage::new(d, n)
    }

    #[test]
    fn fixed_and_ramp_up_are_one_stage_to_every_user() {
        assert_eq!(LoadProfile::fixed().resolve(8, None), Ok(vec![st(Z, 8)]));
        assert_eq!(
            LoadProfile::ramp_up(secs(5)).resolve(8, Some(secs(60))),
            Ok(vec![st(secs(5), 8)])
        );
        assert_eq!(LoadProfile::default(), LoadProfile::fixed());
    }

    #[test]
    fn the_spike_examples_resolve_to_their_stages() {
        let given = LoadProfile::spike().base(5).at(secs(30)).hold(secs(10));
        assert_eq!(
            given.resolve(50, Some(secs(90))),
            Ok(vec![
                st(Z, 5),
                st(secs(30), 5),
                st(Z, 50),
                st(secs(10), 50),
                st(Z, 5)
            ])
        );
        assert_eq!(
            LoadProfile::spike().resolve(200, Some(secs(60))),
            Ok(vec![
                st(Z, 20),
                st(secs(20), 20),
                st(Z, 200),
                st(secs(10), 200),
                st(Z, 20)
            ])
        );
    }

    #[test]
    fn the_peak_examples_resolve_to_their_stages() {
        let given = LoadProfile::peak()
            .base(10)
            .rise(secs(120))
            .hold(secs(300))
            .fall(secs(120));
        assert_eq!(
            given.resolve(100, Some(secs(600))),
            Ok(vec![
                st(Z, 10),
                st(secs(120), 100),
                st(secs(300), 100),
                st(secs(120), 10)
            ])
        );
        assert_eq!(
            LoadProfile::peak().resolve(40, Some(secs(60))),
            Ok(vec![
                st(Z, 4),
                st(secs(15), 40),
                st(secs(30), 40),
                st(secs(15), 4)
            ])
        );
        assert_eq!(
            LoadProfile::peak()
                .rise(secs(5))
                .hold(secs(1))
                .resolve(40, None),
            Ok(vec![
                st(Z, 4),
                st(secs(5), 40),
                st(secs(1), 40),
                st(secs(5), 4)
            ])
        );
    }

    #[test]
    fn the_base_defaults_to_a_tenth_and_at_least_one_user() {
        let base = |users| {
            LoadProfile::spike()
                .resolve(users, Some(secs(60)))
                .map(|s| s[0].users())
        };
        assert_eq!(base(1), Ok(0));
        assert_eq!(base(2), Ok(1));
        assert_eq!(base(19), Ok(1));
        assert_eq!(base(25), Ok(2));
        assert_eq!(base(256), Ok(25));
    }

    #[test]
    fn custom_stages_resolve_as_given_and_each_kind_names_itself() {
        let stages = vec![st(Z, 5), st(secs(30), 5), st(Z, 50)];
        assert_eq!(
            LoadProfile::stages(stages.clone()).resolve(50, None),
            Ok(stages)
        );
        let kinds = [
            (LoadProfile::fixed(), ProfileKind::Fixed, "fixed"),
            (
                LoadProfile::ramp_up(secs(1)),
                ProfileKind::RampUp,
                "ramp-up",
            ),
            (LoadProfile::spike(), ProfileKind::Spike, "spike"),
            (LoadProfile::peak(), ProfileKind::Peak, "peak"),
            (
                LoadProfile::stages(Vec::new()),
                ProfileKind::Stages,
                "stages",
            ),
        ];
        for (profile, kind, name) in kinds {
            assert_eq!((profile.kind(), kind.as_str()), (kind, name));
        }
        assert_eq!(ProfileKind::default(), ProfileKind::Fixed);
    }

    #[test]
    fn the_stage_total_sums_every_duration_and_saturates() {
        assert_eq!(
            stage_total(&[st(secs(1), 1), st(Z, 4), st(secs(3), 4)]),
            secs(4)
        );
        assert_eq!(
            stage_total(&[st(Duration::MAX, 1), st(Duration::MAX, 1)]),
            Duration::MAX
        );
    }

    #[test]
    fn a_resolution_error_names_what_is_wrong() {
        use LoadError::{
            BaseNotBelow, ProfileIdle, ProfileOption, ProfileTiming, StageUsers, Stages,
        };
        let d = Some(secs(60));
        let cases: Vec<(LoadProfile, Option<Duration>, LoadError)> = vec![
            (
                LoadProfile::spike(),
                None,
                ProfileTiming {
                    option: "at",
                    profile: "spike",
                },
            ),
            (
                LoadProfile::spike().at(secs(5)),
                None,
                ProfileTiming {
                    option: "hold",
                    profile: "spike",
                },
            ),
            (
                LoadProfile::spike().rise(secs(1)),
                None,
                ProfileTiming {
                    option: "at",
                    profile: "spike",
                },
            ),
            (
                LoadProfile::peak().hold(secs(5)),
                None,
                ProfileTiming {
                    option: "rise",
                    profile: "peak",
                },
            ),
            (
                LoadProfile::peak().rise(secs(5)),
                None,
                ProfileTiming {
                    option: "hold",
                    profile: "peak",
                },
            ),
            (
                LoadProfile::spike().rise(secs(1)),
                d,
                ProfileOption {
                    option: "rise",
                    profile: "spike",
                },
            ),
            (
                LoadProfile::peak().at(secs(1)),
                d,
                ProfileOption {
                    option: "at",
                    profile: "peak",
                },
            ),
            (
                LoadProfile::fixed().base(1),
                d,
                ProfileOption {
                    option: "base",
                    profile: "fixed",
                },
            ),
            (
                LoadProfile::ramp_up(secs(1)).hold(secs(1)),
                d,
                ProfileOption {
                    option: "hold",
                    profile: "ramp-up",
                },
            ),
            (
                LoadProfile::stages(vec![st(Z, 1)]).fall(secs(1)),
                d,
                ProfileOption {
                    option: "fall",
                    profile: "stages",
                },
            ),
            (LoadProfile::stages(Vec::new()), None, Stages { n: 0 }),
            (
                LoadProfile::stages(vec![st(secs(1), 1); 33]),
                None,
                Stages { n: 33 },
            ),
            (
                LoadProfile::stages(vec![st(Z, 5), st(secs(1), 11)]),
                None,
                StageUsers {
                    stage: 2,
                    n: 11,
                    users: 10,
                },
            ),
            (LoadProfile::spike().base(10), d, BaseNotBelow { users: 10 }),
            (LoadProfile::peak().base(12), d, BaseNotBelow { users: 10 }),
            (
                LoadProfile::stages(vec![st(Z, 0), st(secs(5), 0)]),
                None,
                ProfileIdle,
            ),
        ];
        for (profile, duration, want) in cases {
            assert_eq!(profile.resolve(10, duration), Err(want), "{profile:?}");
        }
    }
}
