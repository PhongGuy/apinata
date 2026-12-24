//! Latency histograms of a load run's replies and the percentiles read from them.
use std::time::Duration;

use hdrhistogram::Histogram;

/// Latency figures of a set of replies; all zero when there were none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Percentiles {
    /// Fastest reply.
    pub min: Duration,
    /// Mean latency.
    pub mean: Duration,
    /// Median latency.
    pub p50: Duration,
    /// 95th percentile.
    pub p95: Duration,
    /// 99th percentile.
    pub p99: Duration,
    /// Slowest reply.
    pub max: Duration,
}

/// Longest latency the histogram tracks; anything slower is clamped to it.
pub(crate) const LATENCY_LIMIT: Duration = Duration::from_secs(3600);

const LIMIT_MICROS: u64 = 3_600_000_000;

/// Histogram of reply latencies in microseconds, with exact min, max and sum
/// kept beside it so only the quantiles carry the histogram's rounding.
pub(crate) struct Latency {
    histogram: Histogram<u64>,
    count: u64,
    sum_micros: u128,
    min: u64,
    max: u64,
}

impl Latency {
    pub(crate) fn new() -> Latency {
        let histogram = Histogram::new_with_bounds(1, LIMIT_MICROS, 2)
            .unwrap_or_else(|_| unreachable!("constant bounds are valid"));
        Latency {
            histogram,
            count: 0,
            sum_micros: 0,
            min: u64::MAX,
            max: 0,
        }
    }

    pub(crate) fn record(&mut self, latency: Duration) {
        let micros = u64::try_from(latency.min(LATENCY_LIMIT).as_micros()).unwrap_or(LIMIT_MICROS);
        self.histogram.saturating_record(micros);
        self.count += 1;
        self.sum_micros += u128::from(micros);
        self.min = self.min.min(micros);
        self.max = self.max.max(micros);
    }

    /// Adds every reply `other` holds.
    pub(crate) fn merge(&mut self, other: &Latency) {
        self.histogram
            .add(&other.histogram)
            .unwrap_or_else(|_| unreachable!("every histogram has the same bounds"));
        self.count += other.count;
        self.sum_micros += other.sum_micros;
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    pub(crate) fn count(&self) -> u64 {
        self.count
    }

    pub(crate) fn percentiles(&self) -> Percentiles {
        if self.count == 0 {
            return Percentiles::default();
        }
        // A bucket reports its highest equivalent value, which can pass the exact max.
        let quantile =
            |q: f64| Duration::from_micros(self.histogram.value_at_quantile(q).min(self.max));
        let mean = u64::try_from(self.sum_micros / u128::from(self.count)).unwrap_or(LIMIT_MICROS);
        Percentiles {
            min: Duration::from_micros(self.min),
            mean: Duration::from_micros(mean),
            p50: quantile(0.50),
            p95: quantile(0.95),
            p99: quantile(0.99),
            max: Duration::from_micros(self.max),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn within_one_percent(got: Duration, want: Duration) -> bool {
        let (got, want) = (got.as_secs_f64(), want.as_secs_f64());
        (got - want).abs() <= want * 0.01
    }

    #[test]
    fn an_empty_histogram_reports_zeros() {
        let latency = Latency::new();
        assert_eq!(latency.count(), 0);
        assert_eq!(latency.percentiles(), Percentiles::default());
    }

    #[test]
    fn percentiles_of_known_samples_are_within_one_percent() {
        let mut latency = Latency::new();
        for ms in 1..=1000u64 {
            latency.record(Duration::from_millis(ms));
        }
        let p = latency.percentiles();
        assert_eq!(latency.count(), 1000);
        assert_eq!(p.min, Duration::from_millis(1));
        assert_eq!(p.max, Duration::from_millis(1000));
        assert_eq!(p.mean, Duration::from_micros(500_500));
        assert!(
            within_one_percent(p.p50, Duration::from_millis(500)),
            "p50 {:?}",
            p.p50
        );
        assert!(
            within_one_percent(p.p95, Duration::from_millis(950)),
            "p95 {:?}",
            p.p95
        );
        assert!(
            within_one_percent(p.p99, Duration::from_millis(990)),
            "p99 {:?}",
            p.p99
        );
    }

    #[test]
    fn a_zero_latency_is_recorded() {
        let mut latency = Latency::new();
        latency.record(Duration::from_nanos(400));
        assert_eq!(latency.count(), 1);
        assert_eq!(latency.percentiles(), Percentiles::default());
    }

    #[test]
    fn a_latency_above_the_limit_is_clamped_not_dropped() {
        let mut latency = Latency::new();
        latency.record(Duration::from_secs(7200));
        let p = latency.percentiles();
        assert_eq!(latency.count(), 1);
        assert_eq!(p.max, LATENCY_LIMIT);
        assert_eq!(p.mean, LATENCY_LIMIT);
        assert!(within_one_percent(p.p99, LATENCY_LIMIT), "p99 {:?}", p.p99);
        assert!(p.p99 <= p.max, "p99 {:?} max {:?}", p.p99, p.max);
    }
}
