//! `run_load`'s arguments, their caps, and the texts the tool answers with.

use std::time::Duration;

use apinata_core::{LoadLimits, LoadOptions, LoadProfile, LoadStage, StatusRule, TagFilter};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The most virtual users one `run_load` call may start.
pub(crate) const MCP_MAX_USERS: usize = 64;

/// The longest one `run_load` call may run, in seconds.
pub(crate) const MCP_MAX_DURATION_SECS: u64 = 300;

/// The most timeline points a `run_load` report carries.
const TIMELINE_POINTS: usize = 60;

/// The most iterations one `run_load` call may make across all users.
pub(crate) const MCP_MAX_LOAD_ITERATIONS: u64 = 100_000;

/// `run_load`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoadArgs {
    /// A folder or request item path; `""` loads the whole collection.
    pub path: String,
    /// The environment to resolve against; the server's default when absent.
    pub environment: Option<String>,
    /// Virtual users, each running the requests in turn, 1 to 64.
    #[schemars(range(min = 1, max = 64))]
    pub users: usize,
    /// How long the run lasts in seconds, 1 to 300.
    #[schemars(range(min = 1, max = 300))]
    pub duration_secs: u64,
    /// End sooner, after this many iterations across all users, 1 to 100000.
    #[schemars(range(min = 1, max = 100000))]
    pub iterations: Option<u64>,
    /// Seconds over which the users start evenly; shorter than `duration_secs`. 0 starts all at once.
    #[serde(default)]
    pub ramp_up_secs: u64,
    /// Milliseconds each user pauses between requests.
    #[serde(default)]
    pub delay_ms: u64,
    /// Run without scripts; script tests are reported as skipped.
    #[serde(default)]
    pub skip_scripts: bool,
    /// Count a request whose reply status is in range as failed even with no assertions:
    /// `error` (400 and above), `4xx` or `5xx`. Off when omitted.
    #[serde(default)]
    pub fail_on_status: Option<String>,
    /// Load only requests with one of these tags (own or inherited from folders).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Skip requests with one of these tags.
    #[serde(default)]
    pub exclude_tags: Vec<String>,
    /// Load only requests that check something: an enabled assertion of their own, or a
    /// `test(...)` call in one of their own scripts. Folder and collection checks do not count.
    #[serde(default)]
    pub tests_only: bool,
    /// Cap every request's timeout at this many seconds, 1 to 86400. The lower of a request's own
    /// timeout and this value applies; a request with none gets the cap.
    #[schemars(range(min = 1, max = 86400))]
    pub timeout_secs: Option<u64>,
    /// Fail the run when the 95th percentile latency is above this many milliseconds, 1 or more.
    #[schemars(range(min = 1))]
    pub max_p95_ms: Option<u64>,
    /// Fail the run when the 99th percentile latency is above this many milliseconds, 1 or more.
    #[schemars(range(min = 1))]
    pub max_p99_ms: Option<u64>,
    /// Fail the run when the mean latency is above this many milliseconds, 1 or more.
    #[schemars(range(min = 1))]
    pub max_avg_ms: Option<u64>,
    /// Fail the run when more than this percent of completed requests fail or error, 0 to 100.
    /// When set, failed requests within it no longer fail the run on their own.
    #[schemars(range(min = 0, max = 100))]
    pub max_error_rate_pct: Option<f64>,
    /// Fail the run when fewer requests per second complete, ramp-up included; above 0.
    pub min_rps: Option<f64>,
    /// How the users rise and fall over the run: `spike`, `peak` or `stages`, fitting within
    /// `duration_secs`. Every user starts at once when omitted, unless `ramp_up_secs` is set;
    /// not with a non-zero `ramp_up_secs`.
    #[serde(default)]
    pub profile: Option<ProfileDoc>,
    /// Add the report's `timeline`: users, counts and latency over time, at most 60 points.
    #[serde(default)]
    pub timeline: bool,
}

/// A load profile, by its `kind`. Omitted fields take the core defaults.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ProfileDoc {
    /// A base load, then every user at once for a while, then the base again.
    Spike {
        /// Users held outside the spike.
        base_users: Option<usize>,
        /// Seconds into the run when the spike starts.
        at_secs: Option<u64>,
        /// Seconds the spike lasts.
        for_secs: Option<u64>,
    },
    /// A rise from the base to every user, a hold, and a fall back.
    Peak {
        /// Users at the start and the end.
        base_users: Option<usize>,
        /// Seconds the rise takes.
        rise_secs: Option<u64>,
        /// Seconds the peak holds.
        hold_secs: Option<u64>,
        /// Seconds the fall takes; the rise when omitted.
        fall_secs: Option<u64>,
    },
    /// Exactly these stages, each moving to its users over its seconds.
    Stages {
        /// The stages in order.
        stages: Vec<StageDoc>,
    },
}

/// One stage: reach `users` over `secs` seconds (0 jumps at once).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StageDoc {
    /// Seconds the move takes.
    pub secs: u64,
    /// Users at the stage's end.
    pub users: usize,
}

impl ProfileDoc {
    /// Core's profile; the core defaults fill what was left out.
    fn profile(&self) -> LoadProfile {
        let secs = Duration::from_secs;
        match self {
            ProfileDoc::Spike {
                base_users,
                at_secs,
                for_secs,
            } => {
                let mut p = LoadProfile::spike();
                if let Some(n) = base_users {
                    p = p.base(*n);
                }
                if let Some(s) = at_secs {
                    p = p.at(secs(*s));
                }
                if let Some(s) = for_secs {
                    p = p.hold(secs(*s));
                }
                p
            }
            ProfileDoc::Peak {
                base_users,
                rise_secs,
                hold_secs,
                fall_secs,
            } => {
                let mut p = LoadProfile::peak();
                if let Some(n) = base_users {
                    p = p.base(*n);
                }
                let timings = [
                    (
                        rise_secs,
                        LoadProfile::rise as fn(LoadProfile, Duration) -> LoadProfile,
                    ),
                    (hold_secs, LoadProfile::hold),
                    (fall_secs, LoadProfile::fall),
                ];
                for (value, set) in timings {
                    if let Some(s) = value {
                        p = set(p, secs(*s));
                    }
                }
                p
            }
            ProfileDoc::Stages { stages } => LoadProfile::stages(
                stages
                    .iter()
                    .map(|s| LoadStage::new(secs(s.secs), s.users))
                    .collect(),
            ),
        }
    }
}

impl LoadArgs {
    /// Core's load options, or the message naming the field out of range.
    pub(crate) fn options(&self) -> Result<LoadOptions, String> {
        if !(1..=MCP_MAX_USERS).contains(&self.users) {
            return Err(format!("`users` must be 1 to {MCP_MAX_USERS}"));
        }
        if !(1..=MCP_MAX_DURATION_SECS).contains(&self.duration_secs) {
            return Err(format!(
                "`duration_secs` must be 1 to {MCP_MAX_DURATION_SECS}"
            ));
        }
        if self.profile.is_some() && self.ramp_up_secs > 0 {
            return Err(
                "`ramp_up_secs` cannot be used with `profile`; use `rise_secs` under peak"
                    .to_owned(),
            );
        }
        // Core refuses this too, but only after the script gate has filed its approval.
        if self.ramp_up_secs >= self.duration_secs {
            return Err("`ramp_up_secs` must be shorter than `duration_secs`".to_owned());
        }
        let mut options =
            LoadOptions::new(self.users).duration(Duration::from_secs(self.duration_secs));
        if self.ramp_up_secs > 0 {
            options = options.ramp_up(Duration::from_secs(self.ramp_up_secs));
        }
        if let Some(profile) = &self.profile {
            options = options.profile(profile.profile());
        }
        if self.timeline {
            options = options.timeline_points(TIMELINE_POINTS);
        }
        if let Some(n) = self.iterations {
            if !(1..=MCP_MAX_LOAD_ITERATIONS).contains(&n) {
                return Err(format!(
                    "`iterations` must be 1 to {MCP_MAX_LOAD_ITERATIONS}"
                ));
            }
            options = options.iterations(n);
        }
        let options = options.limits(self.limits()?);
        // Resolved here so a bad profile is refused before the script gate files an approval.
        options.resolved_stages().map_err(|e| e.to_string())?;
        Ok(options)
    }

    /// The tool's result from the report object: `timeline` only when asked for.
    pub(crate) fn reply(
        &self,
        mut report: serde_json::Map<String, serde_json::Value>,
    ) -> LoadResult {
        if !self.timeline {
            report.remove("timeline");
        }
        LoadResult(report)
    }

    /// The pass/fail limits, or the message naming the field out of range. Percent becomes a
    /// fraction here, so core sees only fractions.
    fn limits(&self) -> Result<LoadLimits, String> {
        let mut limits = LoadLimits::new();
        let latency = [
            (
                "max_p95_ms",
                self.max_p95_ms,
                LoadLimits::max_p95 as fn(LoadLimits, Duration) -> LoadLimits,
            ),
            ("max_p99_ms", self.max_p99_ms, LoadLimits::max_p99),
            ("max_avg_ms", self.max_avg_ms, LoadLimits::max_mean),
        ];
        for (field, ms, set) in latency {
            if let Some(ms) = ms {
                if ms == 0 {
                    return Err(format!("`{field}` must be 1 or more"));
                }
                limits = set(limits, Duration::from_millis(ms));
            }
        }
        if let Some(pct) = self.max_error_rate_pct {
            if !(0.0..=100.0).contains(&pct) {
                return Err("`max_error_rate_pct` must be 0 to 100".to_owned());
            }
            limits = limits.max_error_rate(pct / 100.0);
        }
        if let Some(rps) = self.min_rps {
            if !(rps.is_finite() && rps > 0.0) {
                return Err("`min_rps` must be above 0".to_owned());
            }
            limits = limits.min_rps(rps);
        }
        Ok(limits)
    }

    /// The include and exclude tags as core's filter, each entry split as a tag list.
    pub(crate) fn tag_filter(&self) -> TagFilter {
        let clean = |tags: &[String]| tags.iter().flat_map(|t| TagFilter::parse_list(t)).collect();
        TagFilter::new(clean(&self.tags), clean(&self.exclude_tags))
    }

    /// The `fail_on_status` rule, or the message naming the bad value.
    pub(crate) fn status_rule(&self) -> Result<Option<StatusRule>, String> {
        let Some(text) = &self.fail_on_status else {
            return Ok(None);
        };
        text.parse()
            .map(Some)
            .map_err(|e| format!("`fail_on_status`: {e}"))
    }
}

/// The tool's result: the CLI's JSON report object at top level.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(transparent)]
pub(crate) struct LoadResult(pub serde_json::Map<String, serde_json::Value>);

/// The refusal for a plan reaching non-local hosts.
pub(crate) fn local_only(hosts: &[String]) -> String {
    format!(
        "run_load reaches only local hosts; not local: {}. Nothing was sent and no approval was \
         filed. Run it from the Apinata app or the apinata CLI with --load-host.",
        hosts.join(", ")
    )
}

/// The refusal for non-local hosts found only once tokens are fetched, when local requests such
/// as the token fetch may already have gone out.
pub(crate) fn local_only_after_fetch(hosts: &[String]) -> String {
    format!(
        "run_load reaches only local hosts; not local: {}. The run stopped before any load \
         request reached them, though requests to local hosts such as a token fetch may have \
         been sent. No approval was filed. Run it from the Apinata app or the apinata CLI with \
         --load-host.",
        hosts.join(", ")
    )
}

/// One tick as a progress message (`LoadSnapshot` is non-exhaustive, so the caller passes its parts).
pub(crate) fn tick_message(
    active: usize,
    users: usize,
    sent: u64,
    errored: u64,
    elapsed: Duration,
    p95: Duration,
) -> String {
    let secs = elapsed.as_secs_f64();
    let rps = if secs > 0.0 {
        (sent as f64 / secs).round() as u64
    } else {
        0
    };
    let p95_ms = p95.as_millis();
    format!("{active}/{users} users, {sent} sent, {rps}/s, {errored} errored, p95 {p95_ms} ms")
}

#[cfg(test)]
mod tests {
    use super::*;
    use apinata_core::LoadStage;
    use serde_json::json;
    use std::time::Duration;

    fn args(value: serde_json::Value) -> LoadArgs {
        serde_json::from_value(value).expect("args")
    }

    #[test]
    fn a_profile_maps_to_the_core_stages() {
        let stages = |v| {
            args(v)
                .options()
                .expect("options")
                .resolved_stages()
                .expect("stages")
        };
        let (z, s) = (Duration::ZERO, Duration::from_secs);
        assert_eq!(
            stages(json!({"path": "", "users": 50, "duration_secs": 90,
                "profile": {"kind": "spike", "base_users": 5, "at_secs": 30, "for_secs": 10}})),
            [
                LoadStage::new(z, 5),
                LoadStage::new(s(30), 5),
                LoadStage::new(z, 50),
                LoadStage::new(s(10), 50),
                LoadStage::new(z, 5)
            ]
        );
        let peak = [
            LoadStage::new(z, 4),
            LoadStage::new(s(15), 40),
            LoadStage::new(s(30), 40),
            LoadStage::new(s(15), 4),
        ];
        assert_eq!(
            stages(
                json!({"path": "", "users": 40, "duration_secs": 60, "profile": {"kind": "peak"}})
            ),
            peak
        );
        assert_eq!(
            stages(
                json!({"path": "", "users": 40, "duration_secs": 60, "profile": {"kind": "peak",
                "base_users": 4, "rise_secs": 15, "hold_secs": 30, "fall_secs": 15}})
            ),
            peak
        );
        assert_eq!(
            stages(
                json!({"path": "", "users": 5, "duration_secs": 60, "profile": {"kind": "stages",
                "stages": [{"secs": 0, "users": 5}, {"secs": 30, "users": 5}]}})
            ),
            [LoadStage::new(z, 5), LoadStage::new(s(30), 5)]
        );
        assert_eq!(
            stages(json!({"path": "", "users": 5, "duration_secs": 60})),
            [LoadStage::new(z, 5)]
        );
        assert_eq!(
            stages(json!({"path": "", "users": 5, "duration_secs": 60, "ramp_up_secs": 10})),
            [LoadStage::new(s(10), 5)]
        );
    }

    #[test]
    fn a_bad_profile_is_refused_with_its_reason() {
        let cases = [
            (
                json!({"path": "", "users": 4, "duration_secs": 60, "ramp_up_secs": 5, "profile": {"kind": "peak"}}),
                "`ramp_up_secs` cannot be used with `profile`; use `rise_secs` under peak",
            ),
            (
                json!({"path": "", "users": 64, "duration_secs": 60, "profile": {"kind": "stages", "stages": [{"secs": 0, "users": 65}]}}),
                "stage 1 targets 65 users, more than the run's 64 users",
            ),
            (
                json!({"path": "", "users": 4, "duration_secs": 10, "profile": {"kind": "spike", "at_secs": 8, "for_secs": 5}}),
                "the profile lasts 13s, longer than the duration 10s",
            ),
        ];
        for (value, message) in cases {
            assert_eq!(
                args(value.clone()).options().expect_err("refused"),
                message,
                "{value}"
            );
        }
        args(json!({"path": "", "users": 4, "duration_secs": 60, "ramp_up_secs": 0, "profile": {"kind": "peak"}}))
            .options()
            .expect("a zero ramp beside a profile is no ramp");
        for profile in [
            json!({"kind": "spike", "rise_secs": 3}),
            json!({"kind": "fixed"}),
        ] {
            let value = json!({"path": "", "users": 4, "duration_secs": 60, "profile": profile});
            assert!(
                serde_json::from_value::<LoadArgs>(value).is_err(),
                "{profile}"
            );
        }
    }

    #[test]
    fn the_reply_drops_the_timeline_unless_asked() {
        let report = json!({"users": 1, "timeline": {"points": []}, "by_stage": []});
        let report = report.as_object().expect("object").clone();
        let plain = args(json!({"path": "", "users": 1, "duration_secs": 5})).reply(report.clone());
        assert!(!plain.0.contains_key("timeline") && plain.0.contains_key("by_stage"));
        let asked = args(json!({"path": "", "users": 1, "duration_secs": 5, "timeline": true}))
            .reply(report);
        assert!(asked.0.contains_key("timeline"));
    }

    #[test]
    fn options_carry_users_bounds_and_ramp() {
        let shape = args(json!({"path": "", "users": 5, "duration_secs": 60, "iterations": 40, "ramp_up_secs": 10}))
            .options()
            .expect("options")
            .shape();
        assert_eq!(shape.users, 5);
        assert_eq!(shape.duration, Some(Duration::from_secs(60)));
        assert_eq!(shape.iterations, Some(40));
        assert_eq!(shape.ramp_up, Duration::from_secs(10));
    }

    #[test]
    fn iterations_are_optional() {
        let shape = args(json!({"path": "", "users": 1, "duration_secs": 1}))
            .options()
            .expect("options")
            .shape();
        assert_eq!(shape.iterations, None);
        assert_eq!(shape.duration, Some(Duration::from_secs(1)));
    }

    #[test]
    fn each_cap_names_its_field() {
        let cases = [
            (
                json!({"path": "", "users": 0, "duration_secs": 5}),
                "`users` must be 1 to 64",
            ),
            (
                json!({"path": "", "users": 65, "duration_secs": 5}),
                "`users` must be 1 to 64",
            ),
            (
                json!({"path": "", "users": 1, "duration_secs": 0}),
                "`duration_secs` must be 1 to 300",
            ),
            (
                json!({"path": "", "users": 1, "duration_secs": 301}),
                "`duration_secs` must be 1 to 300",
            ),
            (
                json!({"path": "", "users": 1, "duration_secs": 5, "ramp_up_secs": 5}),
                "`ramp_up_secs` must be shorter than `duration_secs`",
            ),
            (
                json!({"path": "", "users": 1, "duration_secs": 5, "iterations": 0}),
                "`iterations` must be 1 to 100000",
            ),
            (
                json!({"path": "", "users": 1, "duration_secs": 5, "iterations": 100_001}),
                "`iterations` must be 1 to 100000",
            ),
        ];
        for (value, message) in cases {
            let err = args(value.clone()).options().expect_err("refused");
            assert_eq!(err, message, "{value}");
        }
    }

    #[test]
    fn each_limit_out_of_range_names_its_field() {
        let base = |extra: serde_json::Value| {
            let mut v = json!({"path": "", "users": 1, "duration_secs": 5});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            v
        };
        let cases = [
            (json!({"max_p95_ms": 0}), "`max_p95_ms` must be 1 or more"),
            (json!({"max_p99_ms": 0}), "`max_p99_ms` must be 1 or more"),
            (json!({"max_avg_ms": 0}), "`max_avg_ms` must be 1 or more"),
            (
                json!({"max_error_rate_pct": 100.5}),
                "`max_error_rate_pct` must be 0 to 100",
            ),
            (
                json!({"max_error_rate_pct": -1}),
                "`max_error_rate_pct` must be 0 to 100",
            ),
            (json!({"min_rps": 0}), "`min_rps` must be above 0"),
            (json!({"min_rps": -3.5}), "`min_rps` must be above 0"),
        ];
        for (extra, message) in cases {
            let value = base(extra);
            let err = args(value.clone()).options().expect_err("refused");
            assert_eq!(err, message, "{value}");
        }
    }

    #[test]
    fn limits_in_range_are_accepted() {
        let value = json!({"path": "", "users": 1, "duration_secs": 5, "max_p95_ms": 1,
            "max_p99_ms": 1, "max_avg_ms": 1, "max_error_rate_pct": 0, "min_rps": 0.01});
        args(value).options().expect("accepted");
        let value = json!({"path": "", "users": 1, "duration_secs": 5, "max_error_rate_pct": 100});
        args(value).options().expect("accepted");
    }

    #[test]
    fn duration_is_required() {
        let err = serde_json::from_value::<LoadArgs>(json!({"path": "", "users": 1}))
            .expect_err("missing");
        assert!(err.to_string().contains("duration_secs"), "{err}");
    }

    #[test]
    fn a_tick_reads_as_users_requests_rate_errors_and_p95() {
        assert_eq!(
            tick_message(
                3,
                4,
                250,
                2,
                Duration::from_millis(2000),
                Duration::from_micros(41_900)
            ),
            "3/4 users, 250 sent, 125/s, 2 errored, p95 41 ms"
        );
        assert_eq!(
            tick_message(0, 4, 0, 0, Duration::ZERO, Duration::ZERO),
            "0/4 users, 0 sent, 0/s, 0 errored, p95 0 ms"
        );
    }

    #[test]
    fn the_refusal_names_every_host_and_files_nothing() {
        assert_eq!(
            local_only(&["a.example".to_owned(), "b.example".to_owned()]),
            "run_load reaches only local hosts; not local: a.example, b.example. Nothing was sent \
             and no approval was filed. Run it from the Apinata app or the apinata CLI with \
             --load-host."
        );
    }
}
