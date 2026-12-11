//! Pass/fail limits on a load run's figures, and the verdict on each.
use std::time::Duration;

use super::latency::Percentiles;
use super::options::LoadError;
use super::report::LoadCounts;

/// Optional limits a load run must stay within; an empty set judges nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct LoadLimits {
    pub(crate) max_p95: Option<Duration>,
    pub(crate) max_p99: Option<Duration>,
    pub(crate) max_mean: Option<Duration>,
    pub(crate) max_error_rate: Option<f64>,
    pub(crate) min_rps: Option<f64>,
}

impl LoadLimits {
    /// No limits.
    pub fn new() -> LoadLimits {
        LoadLimits::default()
    }

    /// Fails the run when the 95th percentile latency is above `d`.
    pub fn max_p95(mut self, d: Duration) -> LoadLimits {
        self.max_p95 = Some(d);
        self
    }

    /// Fails the run when the 99th percentile latency is above `d`.
    pub fn max_p99(mut self, d: Duration) -> LoadLimits {
        self.max_p99 = Some(d);
        self
    }

    /// Fails the run when the mean latency is above `d`.
    pub fn max_mean(mut self, d: Duration) -> LoadLimits {
        self.max_mean = Some(d);
        self
    }

    /// Fails the run when the error rate, a fraction from 0 to 1, is above `fraction`.
    pub fn max_error_rate(mut self, fraction: f64) -> LoadLimits {
        self.max_error_rate = Some(fraction);
        self
    }

    /// Fails the run when fewer than `per_second` requests completed per second.
    pub fn min_rps(mut self, per_second: f64) -> LoadLimits {
        self.min_rps = Some(per_second);
        self
    }

    /// Whether no limit is set.
    pub fn is_empty(&self) -> bool {
        *self == LoadLimits::default()
    }

    /// One verdict per set limit, in the order p95, p99, mean, error rate, rps.
    /// `replies` is how many replies carried a latency.
    pub(crate) fn judge(
        &self,
        counts: &LoadCounts,
        latency: &Percentiles,
        replies: u64,
        elapsed: Duration,
    ) -> Vec<LimitVerdict> {
        // Latency limits need a reply to measure; the rate limits need a completed request.
        let latency_limits = [
            (LoadMetric::P95, self.max_p95, latency.p95),
            (LoadMetric::P99, self.max_p99, latency.p99),
            (LoadMetric::Mean, self.max_mean, latency.mean),
        ];
        let mut verdicts: Vec<LimitVerdict> = latency_limits
            .into_iter()
            .filter_map(|(metric, limit, actual)| {
                let limit = limit?;
                let seen = (replies > 0).then_some(actual);
                Some(LimitVerdict {
                    metric,
                    limit: millis(limit),
                    actual: seen.map(millis),
                    passed: seen.is_some_and(|a| a <= limit),
                })
            })
            .collect();

        let completed = counts.completed();
        let secs = elapsed.as_secs_f64();
        let rps = if secs == 0.0 {
            0.0
        } else {
            completed as f64 / secs
        };
        let rate_limits = [
            (
                LoadMetric::ErrorRate,
                self.max_error_rate,
                counts.error_rate(),
            ),
            (LoadMetric::RequestsPerSecond, self.min_rps, rps),
        ];
        verdicts.extend(
            rate_limits
                .into_iter()
                .filter_map(|(metric, limit, actual)| {
                    let limit = limit?;
                    let seen = (completed > 0).then_some(actual);
                    let within = |a: f64| match metric {
                        LoadMetric::RequestsPerSecond => a >= limit,
                        _ => a <= limit,
                    };
                    Some(LimitVerdict {
                        metric,
                        limit,
                        actual: seen,
                        passed: seen.is_some_and(within),
                    })
                }),
        );
        verdicts
    }

    /// Refuses an error rate outside 0 to 1 and a negative or non-finite rps.
    pub(crate) fn check(&self) -> Result<(), LoadError> {
        if self
            .max_error_rate
            .is_some_and(|r| !(0.0..=1.0).contains(&r))
        {
            return Err(LoadError::Limit {
                metric: LoadMetric::ErrorRate,
            });
        }
        if self.min_rps.is_some_and(|r| !(r.is_finite() && r >= 0.0)) {
            return Err(LoadError::Limit {
                metric: LoadMetric::RequestsPerSecond,
            });
        }
        Ok(())
    }
}

/// A duration in milliseconds, keeping the sub-millisecond part.
fn millis(d: Duration) -> f64 {
    d.as_micros() as f64 / 1000.0
}

/// A figure of a load run that a limit can bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoadMetric {
    /// 95th percentile latency.
    P95,
    /// 99th percentile latency.
    P99,
    /// Mean latency.
    Mean,
    /// Share of completed requests that failed or errored.
    ErrorRate,
    /// Completed requests per second.
    RequestsPerSecond,
}

impl LoadMetric {
    /// The metric's key in a JSON report.
    pub fn as_str(self) -> &'static str {
        match self {
            LoadMetric::P95 => "p95_ms",
            LoadMetric::P99 => "p99_ms",
            LoadMetric::Mean => "mean_ms",
            LoadMetric::ErrorRate => "error_rate",
            LoadMetric::RequestsPerSecond => "requests_per_second",
        }
    }

    /// The metric's name in text.
    pub fn label(self) -> &'static str {
        match self {
            LoadMetric::P95 => "p95",
            LoadMetric::P99 => "p99",
            LoadMetric::Mean => "mean",
            LoadMetric::ErrorRate => "error rate",
            LoadMetric::RequestsPerSecond => "rps",
        }
    }

    /// The values a limit on this metric may take, as an error message names them.
    pub(crate) fn range_text(self) -> &'static str {
        match self {
            LoadMetric::ErrorRate => "from 0% to 100%",
            _ => "a number of zero or more",
        }
    }
}

/// How one figure of a run compared with its limit.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct LimitVerdict {
    /// The figure judged.
    pub metric: LoadMetric,
    /// The limit, in report units: milliseconds, a fraction, or requests per second.
    pub limit: f64,
    /// The figure in the same units; none when the run measured nothing to judge.
    pub actual: Option<f64>,
    /// Whether the figure stayed within its limit; a figure with no data fails.
    pub passed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use LoadMetric::{ErrorRate, Mean, P95, P99, RequestsPerSecond};

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn latency(p95: u64, p99: u64, mean: u64) -> Percentiles {
        Percentiles {
            mean: ms(mean),
            p95: ms(p95),
            p99: ms(p99),
            ..Percentiles::default()
        }
    }

    fn counts(passed: u64, failed: u64) -> LoadCounts {
        LoadCounts {
            sent: passed + failed,
            passed,
            failed,
            ..LoadCounts::default()
        }
    }

    #[test]
    fn no_limits_judge_nothing() {
        let none = LoadLimits::new();
        assert!(none.is_empty());
        assert!(
            none.judge(&counts(10, 0), &latency(1, 1, 1), 10, secs(1))
                .is_empty()
        );
        assert!(!LoadLimits::new().min_rps(1.0).is_empty());
    }

    #[test]
    fn verdicts_come_in_a_fixed_order_in_report_units() {
        let limits = LoadLimits::new()
            .min_rps(5.0)
            .max_error_rate(0.05)
            .max_mean(ms(100))
            .max_p99(ms(500))
            .max_p95(ms(300));
        // 20 completed over 2 s is 10/s; 1 failed of 20 is 5%.
        let v = limits.judge(&counts(19, 1), &latency(412, 450, 80), 20, secs(2));
        let metrics: Vec<LoadMetric> = v.iter().map(|v| v.metric).collect();
        assert_eq!(metrics, [P95, P99, Mean, ErrorRate, RequestsPerSecond]);
        let verdict = |metric, limit, actual, passed| LimitVerdict {
            metric,
            limit,
            actual: Some(actual),
            passed,
        };
        assert_eq!(v[0], verdict(P95, 300.0, 412.0, false));
        assert_eq!(v[1], verdict(P99, 500.0, 450.0, true));
        assert_eq!(v[2], verdict(Mean, 100.0, 80.0, true));
        assert_eq!(v[3], verdict(ErrorRate, 0.05, 0.05, true));
        assert_eq!(v[4], verdict(RequestsPerSecond, 5.0, 10.0, true));
    }

    #[test]
    fn a_value_equal_to_its_limit_passes() {
        let limits = LoadLimits::new()
            .max_p95(ms(300))
            .max_error_rate(0.1)
            .min_rps(10.0);
        let v = limits.judge(&counts(9, 1), &latency(300, 0, 0), 10, secs(1));
        assert!(v.iter().all(|v| v.passed), "{v:?}");
    }

    #[test]
    fn a_microsecond_over_or_a_rate_under_fails() {
        let limits = LoadLimits::new().max_p95(ms(300)).min_rps(10.0);
        let mut l = latency(300, 0, 0);
        l.p95 += Duration::from_micros(1);
        let v = limits.judge(&counts(10, 0), &l, 10, secs(1));
        assert!(!v[0].passed && v[1].passed, "{v:?}");
        let v = limits.judge(&counts(9, 0), &latency(300, 0, 0), 9, secs(1));
        assert!(v[0].passed && !v[1].passed, "{v:?}");
    }

    #[test]
    fn a_run_that_completed_nothing_fails_every_limit_without_an_actual() {
        let limits = LoadLimits::new()
            .max_p95(ms(300))
            .max_error_rate(0.5)
            .min_rps(0.0);
        let none = LoadCounts {
            sent: 3,
            interrupted: 3,
            ..LoadCounts::default()
        };
        let v = limits.judge(&none, &Percentiles::default(), 0, secs(1));
        assert_eq!(v.len(), 3);
        assert!(v.iter().all(|v| !v.passed && v.actual.is_none()), "{v:?}");
    }

    #[test]
    fn errors_without_replies_leave_latency_without_data() {
        let limits = LoadLimits::new().max_mean(ms(100)).max_error_rate(1.0);
        let errored = LoadCounts {
            sent: 4,
            errored: 4,
            ..LoadCounts::default()
        };
        let v = limits.judge(&errored, &Percentiles::default(), 0, secs(1));
        assert_eq!((v[0].actual, v[0].passed), (None, false));
        assert_eq!((v[1].actual, v[1].passed), (Some(1.0), true));
    }

    #[test]
    fn metrics_name_their_json_key_and_label() {
        let cases = [
            (P95, "p95_ms", "p95"),
            (P99, "p99_ms", "p99"),
            (Mean, "mean_ms", "mean"),
            (ErrorRate, "error_rate", "error rate"),
            (RequestsPerSecond, "requests_per_second", "rps"),
        ];
        for (m, key, label) in cases {
            assert_eq!((m.as_str(), m.label()), (key, label));
        }
    }
}
