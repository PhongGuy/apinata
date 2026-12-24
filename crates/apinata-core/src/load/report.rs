//! The finished report of a load run and its text and JSON renderings.
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use serde_json::{Value, json};

use super::latency::Percentiles;
use super::limits::{LimitVerdict, LoadMetric};
use super::options::LoadShape;
use super::profile::ProfileKind;
use super::schedule::LoadStage;
use super::tally::ErrorTally;
use super::timeline::{LoadTimeline, StageStats};
use crate::{FileError, ItemPath};

/// How many requests a load run, or one of its requests, sent and how they ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadCounts {
    /// Requests started.
    pub sent: u64,
    /// Requests whose assertions and tests all passed.
    pub passed: u64,
    /// Requests that got a response but failed an assertion or test.
    pub failed: u64,
    /// Requests that ended in an error.
    pub errored: u64,
    /// Requests cut short when the run stopped; they have no verdict.
    pub interrupted: u64,
}

impl LoadCounts {
    /// passed + failed + errored: the requests that reached a verdict.
    pub fn completed(&self) -> u64 {
        self.passed + self.failed + self.errored
    }

    /// (failed + errored) / completed; 0 when none completed.
    pub fn error_rate(&self) -> f64 {
        share(self.failed + self.errored, self.completed())
    }
}

/// One request's figures, in plan order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestStats {
    /// The request file.
    pub item: ItemPath,
    /// How its sends ended.
    pub counts: LoadCounts,
    /// Its response times.
    pub latency: Percentiles,
}

/// Why a load run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoadStop {
    /// Every bound was reached.
    Completed,
    /// The run was cancelled.
    Cancelled,
    /// A request was headed for a host not confirmed for the run.
    HostRefused {
        /// The refused host, redacted.
        host: String,
    },
    /// A request was aimed at a capture listener running in this process.
    CaptureListener {
        /// The listener's port.
        port: u16,
    },
}

/// What a load run measured. Holds no header, body or secret value; error messages carry no
/// request URL, and the refused host arrives redacted.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct LoadReport {
    /// The settings the run used.
    pub shape: LoadShape,
    /// Wall time from start to stop.
    pub elapsed: Duration,
    /// The most users running at once.
    pub peak_users: usize,
    /// Iterations started.
    pub iterations: u64,
    /// Totals across every request.
    pub counts: LoadCounts,
    /// Response times across every request.
    pub latency: Percentiles,
    /// Figures per request, in plan order.
    pub by_request: Vec<RequestStats>,
    /// How many responses carried each status code.
    pub statuses: BTreeMap<u16, u64>,
    /// Errors grouped by kind and message.
    pub errors: Vec<ErrorTally>,
    /// Why the run ended.
    pub stop: LoadStop,
    /// Files that could not be loaded.
    pub load_errors: Vec<FileError>,
    /// Selected files the runner skips, each with a note; they never change the exit code.
    pub skipped_files: Vec<FileError>,
    /// One verdict per limit set for the run, p95, p99, mean, error rate, rps; empty without limits.
    pub limits: Vec<LimitVerdict>,
    /// The profile's kind.
    pub profile: ProfileKind,
    /// The stages the profile resolved to.
    pub stages: Vec<LoadStage>,
    /// The run's figures in buckets of time.
    pub timeline: LoadTimeline,
    /// One row per stage with a length, then the tail; empty for fixed and ramp-up runs.
    pub by_stage: Vec<StageStats>,
}

impl LoadReport {
    /// Completed requests per second of elapsed time; 0 when no time elapsed.
    pub fn requests_per_second(&self) -> f64 {
        let secs = self.elapsed.as_secs_f64();
        if secs == 0.0 {
            0.0
        } else {
            self.counts.completed() as f64 / secs
        }
    }

    /// The report as plain text for a terminal, one fact per line.
    pub fn to_text(&self) -> String {
        let c = &self.counts;
        let done = c.completed();
        let mut lines = vec![format!("Load test: {}, closed model", self.settings())];
        for error in &self.load_errors {
            lines.push(format!("Could not load: {error}"));
        }
        for skip in &self.skipped_files {
            lines.push(format!("Skipped: {skip}"));
        }
        lines.push(format!(
            "Requests: {} sent over {} in {:.1}s, {:.1}/s",
            c.sent,
            iterations(self.iterations),
            self.elapsed.as_secs_f64(),
            self.requests_per_second()
        ));
        lines.push(format!(
            "Passed: {} ({:.1}%)  Failed: {} ({:.1}%)  Errored: {} ({:.1}%)  Interrupted: {}",
            c.passed,
            percent(c.passed, done),
            c.failed,
            percent(c.failed, done),
            c.errored,
            percent(c.errored, done),
            c.interrupted
        ));
        lines.push(format!("Latency ms: {}", quantiles_text(&self.latency)));
        if !self.statuses.is_empty() {
            let statuses: Vec<String> = self
                .statuses
                .iter()
                .map(|(code, n)| format!("{code} x{n}"))
                .collect();
            lines.push(format!("Statuses: {}", statuses.join(", ")));
        }
        if !self.errors.is_empty() {
            lines.push("Errors:".into());
            for tally in &self.errors {
                lines.push(format!(
                    "  {} x{}: {} (first in {})",
                    kind_name(tally),
                    tally.count,
                    tally.message,
                    tally.first_item
                ));
            }
        }
        if !self.by_request.is_empty() {
            lines.push("Per request:".into());
            for stats in &self.by_request {
                let c = &stats.counts;
                lines.push(format!(
                    "  {}  sent {}  passed {}  failed {}  errored {}  {}",
                    stats.item,
                    c.sent,
                    c.passed,
                    c.failed,
                    c.errored,
                    quantiles_text(&stats.latency)
                ));
            }
        }
        if !self.by_stage.is_empty() {
            lines.push("Per stage:".into());
            lines.extend(stage_lines(&self.by_stage));
        }
        if !self.limits.is_empty() {
            lines.push("Limits:".into());
            lines.extend(self.limits.iter().map(limit_line));
        }
        match &self.stop {
            LoadStop::Completed => {}
            LoadStop::Cancelled => lines.push("Stopped: cancelled".into()),
            LoadStop::HostRefused { host } => lines.push(format!(
                "Stopped: host `{host}` is not confirmed for this load run"
            )),
            LoadStop::CaptureListener { port } => lines.push(format!(
                "Stopped: a request was aimed at the capture listener on port {port}"
            )),
        }
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    /// Pretty-printed with a trailing newline.
    pub fn to_json(&self) -> String {
        let stop = match &self.stop {
            LoadStop::Completed => json!({"reason": "completed"}),
            LoadStop::Cancelled => json!({"reason": "cancelled"}),
            LoadStop::HostRefused { host } => json!({"reason": "host_refused", "host": host}),
            LoadStop::CaptureListener { port } => {
                json!({"reason": "capture_listener", "port": port})
            }
        };
        let statuses: serde_json::Map<String, Value> = self
            .statuses
            .iter()
            .map(|(code, n)| (code.to_string(), json!(n)))
            .collect();
        let mut value = json!({
            "model": "closed",
            "users": self.shape.users,
            "ramp_up_ms": whole_ms(self.shape.ramp_up),
            "duration_ms": self.shape.duration.map(whole_ms),
            "iteration_limit": self.shape.iterations,
            "profile": {
                "kind": self.profile.as_str(),
                "stages": self.stages.iter().map(|s| json!({
                    "duration_ms": whole_ms(s.duration()),
                    "users": s.users(),
                })).collect::<Vec<_>>(),
            },
            "elapsed_ms": ms(self.elapsed),
            "peak_users": self.peak_users,
            "iterations": self.iterations,
            "requests_per_second": self.requests_per_second(),
            "error_rate": self.counts.error_rate(),
            "counts": counts_json(&self.counts),
            "latency_ms": latency_json(&self.latency),
            "by_request": self.by_request.iter().map(|s| json!({
                "item": s.item.as_str(),
                "counts": counts_json(&s.counts),
                "latency_ms": latency_json(&s.latency),
            })).collect::<Vec<_>>(),
            "timeline": timeline_json(&self.timeline),
            "statuses": statuses,
            "errors": self.errors.iter().map(|t| json!({
                "kind": kind_name(t),
                "message": t.message,
                "count": t.count,
                "first_item": t.first_item.as_str(),
            })).collect::<Vec<_>>(),
            "stop": stop,
            "load_errors": self.load_errors.iter().map(|e| json!({
                "path": e.path().display().to_string(),
                "message": e.message(),
            })).collect::<Vec<_>>(),
        });
        // Stage rows exist only for spike, peak and stages runs; the rest print none.
        if !self.by_stage.is_empty() {
            value["by_stage"] = self.by_stage.iter().map(stage_json).collect();
        }
        // Skipped files are a note, present only when there is one.
        if !self.skipped_files.is_empty() {
            value["skipped_files"] = self
                .skipped_files
                .iter()
                .map(|e| json!({"path": e.path().display().to_string(), "message": e.message()}))
                .collect();
        }
        // Limits, like skipped files, appear only when the run set some.
        if !self.limits.is_empty() {
            value["limits"] = self
                .limits
                .iter()
                .map(|v| {
                    json!({
                        "metric": v.metric.as_str(),
                        "limit": v.limit,
                        "actual": v.actual,
                        "passed": v.passed,
                    })
                })
                .collect();
        }
        // Serializing a `Value` cannot fail; the rate guards only keep empty-run rates at 0
        // rather than null.
        let mut text = serde_json::to_string_pretty(&value).unwrap_or_default();
        text.push('\n');
        text
    }

    /// 130 when cancelled; else 1 for a refused host or capture listener, a load error, a failed
    /// limit, or a failed or errored request when no error-rate limit is set; else 0.
    pub fn exit_code(&self) -> u8 {
        // An error-rate limit takes over judging failed requests; without one, any failure fails.
        let rate_limited = self
            .limits
            .iter()
            .any(|v| v.metric == LoadMetric::ErrorRate);
        let failed = !rate_limited && self.counts.failed + self.counts.errored > 0;
        let breached = self.limits.iter().any(|v| !v.passed);
        match self.stop {
            LoadStop::Cancelled => 130,
            LoadStop::HostRefused { .. } | LoadStop::CaptureListener { .. } => 1,
            LoadStop::Completed if failed || breached || !self.load_errors.is_empty() => 1,
            LoadStop::Completed => 0,
        }
    }

    /// The header's settings phrase: users, an optional ramp-up and the bounds.
    fn settings(&self) -> String {
        let shape = &self.shape;
        let mut out = match shape.users {
            1 => "1 user".to_string(),
            n => format!("{n} users"),
        };
        if !shape.ramp_up.is_zero() {
            let _ = write!(out, ", ramp-up {}", load_secs(shape.ramp_up));
        }
        if matches!(
            self.profile,
            ProfileKind::Spike | ProfileKind::Peak | ProfileKind::Stages
        ) {
            let _ = write!(out, ", {} profile", self.profile.as_str());
        }
        match (shape.duration, shape.iterations) {
            (Some(d), Some(n)) => {
                let _ = write!(out, ", for {} or up to {}", load_secs(d), iterations(n));
            }
            (Some(d), None) => {
                let _ = write!(out, ", for {}", load_secs(d));
            }
            (None, Some(n)) => {
                let _ = write!(out, ", up to {}", iterations(n));
            }
            (None, None) => {}
        }
        out
    }
}

/// `part / whole`, or 0 when the whole is empty, so no NaN reaches a rendering.
fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64
    }
}

fn percent(part: u64, whole: u64) -> f64 {
    share(part, whole) * 100.0
}

/// A load run's time as its report prints it: "3s", or "7.5s" when a tenth is left to show.
pub fn load_secs(d: Duration) -> String {
    // Whole seconds skip the float, which cannot hold the largest of them exactly.
    if d.subsec_nanos() == 0 {
        return format!("{}s", d.as_secs());
    }
    let text = format!("{:.1}", d.as_secs_f64());
    format!("{}s", text.strip_suffix(".0").unwrap_or(&text))
}

/// Milliseconds via whole microseconds, which stays exact where seconds times 1000 can drift.
fn ms(d: Duration) -> f64 {
    d.as_micros() as f64 / 1000.0
}

fn whole_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// A tally folded past the cap has no kind and reads as `other`.
fn kind_name(tally: &ErrorTally) -> &'static str {
    tally.kind.map_or("other", |kind| kind.as_str())
}

fn quantiles_text(p: &Percentiles) -> String {
    format!(
        "p50 {:.2}  p95 {:.2}  p99 {:.2}  max {:.2}",
        ms(p.p50),
        ms(p.p95),
        ms(p.p99),
        ms(p.max)
    )
}

fn counts_json(c: &LoadCounts) -> Value {
    json!({
        "sent": c.sent,
        "passed": c.passed,
        "failed": c.failed,
        "errored": c.errored,
        "interrupted": c.interrupted,
    })
}

fn latency_json(p: &Percentiles) -> Value {
    json!({
        "min": ms(p.min),
        "mean": ms(p.mean),
        "p50": ms(p.p50),
        "p95": ms(p.p95),
        "p99": ms(p.p99),
        "max": ms(p.max),
    })
}

/// The quantiles a timeline point carries: `latency_json` without min and mean.
fn point_latency_json(p: &Percentiles) -> Value {
    json!({"p50": ms(p.p50), "p95": ms(p.p95), "p99": ms(p.p99), "max": ms(p.max)})
}

fn timeline_json(t: &LoadTimeline) -> Value {
    json!({
        "bucket_ms": whole_ms(t.bucket),
        "truncated": t.truncated,
        "late": t.late,
        "points": t.points.iter().map(|p| json!({
            "start_ms": whole_ms(p.start),
            "width_ms": whole_ms(p.width),
            "target_users": p.target_users,
            "active_users": p.active_users,
            "counts": counts_json(&p.counts),
            "latency_ms": p.latency.as_ref().map(point_latency_json),
        })).collect::<Vec<_>>(),
    })
}

/// A stage row names its stage 1-based, or `"tail"` past the last stage.
fn stage_json(row: &StageStats) -> Value {
    json!({
        "stage": row.stage.map_or_else(|| json!("tail"), |i| json!(i + 1)),
        "start_ms": whole_ms(row.start),
        "end_ms": whole_ms(row.end),
        "target_users": row.target_users,
        "counts": counts_json(&row.counts),
        "error_rate": row.counts.error_rate(),
        "p95_ms": ms(row.latency.p95),
    })
}

/// The `Per stage:` rows, with the label, range and users columns padded to line up.
fn stage_lines(rows: &[StageStats]) -> Vec<String> {
    let cells: Vec<(String, String, String)> = rows
        .iter()
        .map(|row| {
            let label = row
                .stage
                .map_or_else(|| "tail".into(), |i| (i + 1).to_string());
            let range = format!("{}-{}", load_secs(row.start), load_secs(row.end));
            let users = match row.target_users {
                1 => "1 user".to_string(),
                n => format!("{n} users"),
            };
            (label, range, users)
        })
        .collect();
    let width = |pick: fn(&(String, String, String)) -> &String| {
        cells.iter().map(|c| pick(c).len()).max().unwrap_or(0)
    };
    let (lw, rw, uw) = (width(|c| &c.0), width(|c| &c.1), width(|c| &c.2));
    (rows.iter().zip(&cells))
        .map(|(row, (label, range, users))| {
            format!(
                "  {label:<lw$} {range:>rw$}  {users:<uw$}  sent {}  errors {:.1}%  p95 {:.1}",
                row.counts.sent,
                row.counts.error_rate() * 100.0,
                ms(row.latency.p95)
            )
        })
        .collect()
}

/// One indented verdict line: the figure, the limit, and met, failed by the overshoot, or no data.
fn limit_line(v: &LimitVerdict) -> String {
    // Error rates are fractions shown as percentages; latency and rps print as they are.
    let (scale, unit) = match v.metric {
        LoadMetric::ErrorRate => (100.0, "%"),
        LoadMetric::RequestsPerSecond => (1.0, "/s"),
        _ => (1.0, " ms"),
    };
    let limit = v.limit * scale;
    let Some(actual) = v.actual.map(|a| a * scale) else {
        return format!(
            "  {} no data, limit {limit:.1}{unit}: failed, no data",
            v.metric.label()
        );
    };
    let outcome = if v.passed {
        "met".to_string()
    } else {
        // Throughput is a floor, so its shortfall is the limit minus the figure.
        let by = match v.metric {
            LoadMetric::RequestsPerSecond => limit - actual,
            _ => actual - limit,
        };
        format!("failed by {by:.1}{unit}")
    };
    format!(
        "  {} {actual:.1}{unit}, limit {limit:.1}{unit}: {outcome}",
        v.metric.label()
    )
}

/// "1 iteration" or "N iterations".
fn iterations(n: u64) -> String {
    if n == 1 {
        "1 iteration".into()
    } else {
        format!("{n} iterations")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::tally::LoadErrorKind;
    use crate::load::{LoadPoint, LoadStage, LoadTimeline, ProfileKind, StageStats};
    use serde_json::{Value, json};
    use std::path::Path;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn path(rel: &str) -> ItemPath {
        ItemPath::new(rel).unwrap()
    }

    fn pct(base: u64) -> Percentiles {
        Percentiles {
            min: ms(base),
            mean: ms(base * 2),
            p50: ms(base * 2),
            p95: ms(base * 4),
            p99: ms(base * 5),
            max: ms(base * 6),
        }
    }

    fn counts(passed: u64, failed: u64, errored: u64, interrupted: u64) -> LoadCounts {
        LoadCounts {
            sent: passed + failed + errored + interrupted,
            passed,
            failed,
            errored,
            interrupted,
        }
    }

    #[test]
    fn one_iteration_is_singular_in_the_text_report() {
        let mut report = fixture();
        report.iterations = 1;
        report.shape = LoadShape {
            users: 1,
            ramp_up: Duration::ZERO,
            duration: None,
            iterations: Some(1),
        };
        let text = report.to_text();
        assert!(
            text.starts_with("Load test: 1 user, up to 1 iteration, closed model\n"),
            "{text}"
        );
        assert!(text.contains("sent over 1 iteration in "), "{text}");
        report.iterations = 2;
        report.shape.iterations = Some(2);
        let text = report.to_text();
        assert!(text.contains("up to 2 iterations, closed model"), "{text}");
        assert!(text.contains("sent over 2 iterations in "), "{text}");
    }

    fn fixture() -> LoadReport {
        LoadReport {
            shape: LoadShape {
                users: 4,
                ramp_up: ms(2000),
                duration: Some(ms(10_000)),
                iterations: None,
            },
            elapsed: ms(10_000),
            peak_users: 4,
            iterations: 30,
            counts: counts(50, 6, 4, 1),
            latency: pct(10),
            by_request: vec![
                RequestStats {
                    item: path("users/list.yml"),
                    counts: counts(30, 0, 0, 1),
                    latency: pct(10),
                },
                RequestStats {
                    item: path("users/create.yml"),
                    counts: counts(20, 6, 4, 0),
                    latency: pct(20),
                },
            ],
            statuses: BTreeMap::from([(200, 50), (500, 6)]),
            errors: vec![ErrorTally {
                kind: Some(LoadErrorKind::Transport),
                message: "connection refused".into(),
                count: 4,
                first_item: path("users/create.yml"),
            }],
            stop: LoadStop::Completed,
            load_errors: Vec::new(),
            skipped_files: Vec::new(),
            limits: Vec::new(),
            profile: ProfileKind::RampUp,
            stages: vec![LoadStage::new(ms(2000), 4)],
            timeline: LoadTimeline {
                bucket: ms(1000),
                ..LoadTimeline::default()
            },
            by_stage: Vec::new(),
        }
    }

    #[test]
    fn a_skipped_file_is_a_note_and_keeps_a_clean_exit() {
        let mut report = fixture();
        report.counts = counts(10, 0, 0, 0);
        report.skipped_files = vec![FileError::new(Path::new("ws.yml"), "not run")];
        assert_eq!(report.exit_code(), 0);
        assert!(report.to_text().contains("\nSkipped: ws.yml: not run\n"));
        let json: Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(
            json["skipped_files"],
            json!([{"path": "ws.yml", "message": "not run"}])
        );
        assert!(!fixture().to_json().contains("skipped_files"));
    }

    #[test]
    fn rates_are_shares_of_completed_requests() {
        let report = fixture();
        assert_eq!(report.counts.completed(), 60);
        assert_eq!(report.requests_per_second(), 6.0);
        assert_eq!(report.counts.error_rate(), 10.0 / 60.0);
    }

    #[test]
    fn rates_are_zero_when_nothing_completed_or_no_time_passed() {
        let mut report = fixture();
        report.counts = counts(0, 0, 0, 3);
        report.elapsed = Duration::ZERO;
        assert_eq!(report.counts.error_rate(), 0.0);
        assert_eq!(report.requests_per_second(), 0.0);
        let json: Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(json["error_rate"], json!(0.0));
        assert_eq!(json["requests_per_second"], json!(0.0));
    }

    #[test]
    fn the_text_report_reads_top_down() {
        let expected = "\
Load test: 4 users, ramp-up 2s, for 10s, closed model
Requests: 61 sent over 30 iterations in 10.0s, 6.0/s
Passed: 50 (83.3%)  Failed: 6 (10.0%)  Errored: 4 (6.7%)  Interrupted: 1
Latency ms: p50 20.00  p95 40.00  p99 50.00  max 60.00
Statuses: 200 x50, 500 x6
Errors:
  transport x4: connection refused (first in users/create.yml)
Per request:
  users/list.yml  sent 31  passed 30  failed 0  errored 0  p50 20.00  p95 40.00  p99 50.00  max 60.00
  users/create.yml  sent 30  passed 20  failed 6  errored 4  p50 40.00  p95 80.00  p99 100.00  max 120.00
";
        assert_eq!(fixture().to_text(), expected);
    }

    #[test]
    fn the_text_header_names_each_bound_and_the_stop() {
        let mut report = fixture();
        report.shape = LoadShape {
            users: 1,
            ramp_up: Duration::ZERO,
            duration: None,
            iterations: Some(100),
        };
        report.stop = LoadStop::HostRefused {
            host: "remote.test".into(),
        };
        report.statuses.clear();
        report.errors.clear();
        report.load_errors = vec![FileError::new(Path::new("bad.yml"), "not YAML")];
        let text = report.to_text();
        assert!(text.starts_with("Load test: 1 user, up to 100 iterations, closed model\nCould not load: bad.yml: not YAML\n"), "{text}");
        assert!(
            text.ends_with("Stopped: host `remote.test` is not confirmed for this load run\n"),
            "{text}"
        );
        assert!(
            !text.contains("Statuses:") && !text.contains("Errors:"),
            "{text}"
        );
        report.shape = LoadShape {
            users: 2,
            ramp_up: ms(1500),
            duration: Some(ms(90_000)),
            iterations: Some(5),
        };
        report.stop = LoadStop::Cancelled;
        let text = report.to_text();
        assert!(
            text.starts_with(
                "Load test: 2 users, ramp-up 1.5s, for 90s or up to 5 iterations, closed model\n"
            ),
            "{text}"
        );
        assert!(text.ends_with("Stopped: cancelled\n"), "{text}");
    }

    #[test]
    fn the_json_report_has_every_field_in_snake_case() {
        let latency = |b: f64| json!({"min": b, "mean": b * 2.0, "p50": b * 2.0, "p95": b * 4.0, "p99": b * 5.0, "max": b * 6.0});
        let counts = |p: u64, f: u64, e: u64, i: u64| json!({"sent": p + f + e + i, "passed": p, "failed": f, "errored": e, "interrupted": i});
        let expected = json!({
            "model": "closed",
            "users": 4,
            "ramp_up_ms": 2000,
            "duration_ms": 10000,
            "iteration_limit": null,
            "profile": {"kind": "ramp-up", "stages": [{"duration_ms": 2000, "users": 4}]},
            "elapsed_ms": 10000.0,
            "peak_users": 4,
            "iterations": 30,
            "requests_per_second": 6.0,
            "error_rate": 10.0 / 60.0,
            "counts": counts(50, 6, 4, 1),
            "latency_ms": latency(10.0),
            "by_request": [
                {"item": "users/list.yml", "counts": counts(30, 0, 0, 1), "latency_ms": latency(10.0)},
                {"item": "users/create.yml", "counts": counts(20, 6, 4, 0), "latency_ms": latency(20.0)},
            ],
            "timeline": {"bucket_ms": 1000, "truncated": false, "late": 0, "points": []},
            "statuses": {"200": 50, "500": 6},
            "errors": [{"kind": "transport", "message": "connection refused", "count": 4, "first_item": "users/create.yml"}],
            "stop": {"reason": "completed"},
            "load_errors": [],
        });
        let text = fixture().to_json();
        assert!(text.ends_with("}\n"), "{text}");
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
    }

    #[test]
    fn the_json_stop_names_the_reason_and_folded_errors_are_other() {
        let mut report = fixture();
        report.stop = LoadStop::HostRefused {
            host: "remote.test".into(),
        };
        report.errors[0].kind = None;
        report.load_errors = vec![FileError::new(Path::new("bad.yml"), "not YAML")];
        let json: Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(
            json["stop"],
            json!({"reason": "host_refused", "host": "remote.test"})
        );
        assert_eq!(json["errors"][0]["kind"], json!("other"));
        assert_eq!(
            json["load_errors"],
            json!([{"path": "bad.yml", "message": "not YAML"}])
        );
        report.stop = LoadStop::Cancelled;
        let json: Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(json["stop"], json!({"reason": "cancelled"}));
        report.stop = LoadStop::CaptureListener { port: 47_840 };
        let json: Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(
            json["stop"],
            json!({"reason": "capture_listener", "port": 47_840})
        );
    }

    #[test]
    fn a_capture_listener_stop_names_the_port_not_a_host() {
        let mut report = fixture();
        report.stop = LoadStop::CaptureListener { port: 47_840 };
        let text = report.to_text();
        assert!(
            text.ends_with("Stopped: a request was aimed at the capture listener on port 47840\n"),
            "{text}"
        );
        assert!(!text.contains("host"), "{text}");
        assert_eq!(report.exit_code(), 1);
    }

    #[test]
    fn the_exit_code_is_clean_only_without_failures() {
        let mut report = fixture();
        assert_eq!(report.exit_code(), 1);
        report.counts = counts(10, 0, 0, 2);
        assert_eq!(report.exit_code(), 0);
        report.stop = LoadStop::HostRefused {
            host: "remote.test".into(),
        };
        assert_eq!(report.exit_code(), 1);
        report.stop = LoadStop::Cancelled;
        report.counts = counts(10, 3, 0, 0);
        assert_eq!(report.exit_code(), 130);
        report.stop = LoadStop::Completed;
        report.counts = counts(10, 0, 0, 0);
        report.load_errors = vec![FileError::new(Path::new("bad.yml"), "not YAML")];
        assert_eq!(report.exit_code(), 1);
    }

    fn verdict(metric: LoadMetric, passed: bool) -> LimitVerdict {
        LimitVerdict {
            metric,
            limit: 1.0,
            actual: Some(1.0),
            passed,
        }
    }

    #[test]
    fn a_failed_limit_exits_1_and_an_error_rate_limit_replaces_the_failure_rule() {
        let mut report = fixture();
        report.counts = counts(10, 0, 0, 0);
        report.limits = vec![verdict(LoadMetric::P95, true)];
        assert_eq!(report.exit_code(), 0);
        report.limits = vec![verdict(LoadMetric::P95, false)];
        assert_eq!(report.exit_code(), 1);
        report.counts = counts(10, 1, 1, 0);
        report.limits = vec![verdict(LoadMetric::P95, true)];
        assert_eq!(report.exit_code(), 1);
        report.limits = vec![
            verdict(LoadMetric::P95, true),
            verdict(LoadMetric::ErrorRate, true),
        ];
        assert_eq!(report.exit_code(), 0);
        report.limits[1].passed = false;
        assert_eq!(report.exit_code(), 1);
        report.limits[1].passed = true;
        report.load_errors = vec![FileError::new(Path::new("bad.yml"), "not YAML")];
        assert_eq!(report.exit_code(), 1);
        report.load_errors.clear();
        report.stop = LoadStop::HostRefused {
            host: "remote.test".into(),
        };
        assert_eq!(report.exit_code(), 1);
        report.stop = LoadStop::Cancelled;
        report.limits[0].passed = false;
        assert_eq!(report.exit_code(), 130);
    }

    fn limit(metric: LoadMetric, limit: f64, actual: Option<f64>, passed: bool) -> LimitVerdict {
        LimitVerdict {
            metric,
            limit,
            actual,
            passed,
        }
    }

    #[test]
    fn the_text_report_lists_each_limit_before_the_stop() {
        let mut report = fixture();
        report.stop = LoadStop::Cancelled;
        report.limits = vec![
            limit(LoadMetric::P95, 300.0, Some(412.0), false),
            limit(LoadMetric::P99, 500.0, None, false),
            limit(LoadMetric::Mean, 100.0, Some(80.0), true),
            limit(LoadMetric::ErrorRate, 0.05, Some(10.0 / 60.0), false),
            limit(LoadMetric::RequestsPerSecond, 10.0, Some(6.0), false),
        ];
        let text = report.to_text();
        let tail = "\
  users/create.yml  sent 30  passed 20  failed 6  errored 4  p50 40.00  p95 80.00  p99 100.00  max 120.00
Limits:
  p95 412.0 ms, limit 300.0 ms: failed by 112.0 ms
  p99 no data, limit 500.0 ms: failed, no data
  mean 80.0 ms, limit 100.0 ms: met
  error rate 16.7%, limit 5.0%: failed by 11.7%
  rps 6.0/s, limit 10.0/s: failed by 4.0/s
Stopped: cancelled
";
        assert!(text.ends_with(tail), "{text}");
        assert!(!fixture().to_text().contains("Limits:"));
    }

    #[test]
    fn the_json_report_lists_each_limit_only_when_set() {
        assert!(!fixture().to_json().contains("\"limits\""));
        let mut report = fixture();
        report.limits = vec![
            limit(LoadMetric::P95, 300.0, Some(412.0), false),
            limit(LoadMetric::ErrorRate, 0.05, None, false),
        ];
        let json: Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(
            json["limits"],
            json!([
                {"metric": "p95_ms", "limit": 300.0, "actual": 412.0, "passed": false},
                {"metric": "error_rate", "limit": 0.05, "actual": null, "passed": false},
            ])
        );
    }

    fn row(
        stage: Option<usize>,
        start: u64,
        end: u64,
        users: usize,
        counts: LoadCounts,
        p95_us: u64,
    ) -> StageStats {
        let latency = Percentiles {
            p95: Duration::from_micros(p95_us),
            ..Percentiles::default()
        };
        StageStats {
            stage,
            start: ms(start),
            end: ms(end),
            target_users: users,
            counts,
            latency,
        }
    }

    fn point(
        start: u64,
        active: usize,
        counts: LoadCounts,
        latency: Option<Percentiles>,
    ) -> LoadPoint {
        LoadPoint {
            start: ms(start),
            width: ms(1000),
            target_users: 5,
            active_users: active,
            counts,
            latency,
        }
    }

    /// The spec's first example: 5 users for 30 s, 50 for 10 s, then 5 for 50 s.
    fn spike_report() -> LoadReport {
        let mut r = fixture();
        r.shape = LoadShape {
            users: 50,
            ramp_up: Duration::ZERO,
            duration: Some(ms(90_000)),
            iterations: None,
        };
        r.profile = ProfileKind::Spike;
        let st = |d, n| LoadStage::new(ms(d), n);
        r.stages = vec![st(0, 5), st(30_000, 5), st(0, 50), st(10_000, 50), st(0, 5)];
        r.by_stage = vec![
            row(Some(1), 0, 30_000, 5, counts(150, 0, 0, 0), 12_100),
            row(Some(3), 30_000, 40_000, 50, counts(809, 0, 3, 0), 18_200),
            row(None, 40_000, 90_000, 5, counts(251, 0, 0, 0), 11_800),
        ];
        let points = vec![
            point(0, 5, counts(3, 0, 0, 0), Some(pct(10))),
            point(1000, 4, counts(0, 0, 1, 0), None),
        ];
        r.timeline = LoadTimeline {
            bucket: ms(1000),
            truncated: false,
            late: 2,
            points,
        };
        r
    }

    #[test]
    fn a_shaped_run_names_its_profile_and_prints_a_row_per_stage() {
        let mut report = spike_report();
        let text = report.to_text();
        assert!(
            text.starts_with("Load test: 50 users, spike profile, for 90s, closed model\n"),
            "{text}"
        );
        let table = "\nPer stage:\n  2     0s-30s  5 users   sent 150  errors 0.0%  p95 12.1\n  4    30s-40s  50 users  sent 812  errors 0.4%  p95 18.2\n  tail 40s-90s  5 users   sent 251  errors 0.0%  p95 11.8\n";
        assert!(text.contains(table), "{text}");
        report.limits = vec![limit(LoadMetric::P95, 300.0, Some(18.2), true)];
        let text = report.to_text();
        let at = |s: &str| text.find(s).unwrap();
        assert!(
            at("Per request:") < at("Per stage:") && at("Per stage:") < at("Limits:"),
            "{text}"
        );
    }

    #[test]
    fn fixed_and_ramp_up_text_is_unchanged_and_names_no_profile() {
        let mut fixed = fixture();
        fixed.shape.ramp_up = Duration::ZERO;
        fixed.profile = ProfileKind::Fixed;
        fixed.stages = vec![LoadStage::new(Duration::ZERO, 4)];
        assert!(
            fixed
                .to_text()
                .starts_with("Load test: 4 users, for 10s, closed model\n")
        );
        for report in [fixed, fixture()] {
            let text = report.to_text();
            assert!(
                !text.contains("profile") && !text.contains("Per stage:"),
                "{text}"
            );
            let json: Value = serde_json::from_str(&report.to_json()).unwrap();
            assert!(json.get("by_stage").is_none(), "{json}");
        }
    }

    #[test]
    fn the_json_report_carries_the_profile_timeline_and_stage_rows() {
        let json: Value = serde_json::from_str(&spike_report().to_json()).unwrap();
        let stage = |d: u64, n: u64| json!({"duration_ms": d, "users": n});
        assert_eq!(
            json["profile"],
            json!({"kind": "spike", "stages": [stage(0, 5), stage(30000, 5), stage(0, 50), stage(10000, 50), stage(0, 5)]})
        );
        let c = |p: u64, e: u64| json!({"sent": p + e, "passed": p, "failed": 0, "errored": e, "interrupted": 0});
        assert_eq!(
            json["timeline"],
            json!({"bucket_ms": 1000, "truncated": false, "late": 2, "points": [
                {"start_ms": 0, "width_ms": 1000, "target_users": 5, "active_users": 5, "counts": c(3, 0),
                 "latency_ms": {"p50": 20.0, "p95": 40.0, "p99": 50.0, "max": 60.0}},
                {"start_ms": 1000, "width_ms": 1000, "target_users": 5, "active_users": 4, "counts": c(0, 1), "latency_ms": null},
            ]})
        );
        assert_eq!(
            json["by_stage"][0],
            json!({"stage": 2, "start_ms": 0, "end_ms": 30000, "target_users": 5,
            "counts": c(150, 0), "error_rate": 0.0, "p95_ms": 12.1})
        );
        assert_eq!(json["by_stage"][1]["error_rate"], json!(3.0 / 812.0));
        assert_eq!(json["by_stage"][2]["stage"], json!("tail"));
        assert_eq!(json["ramp_up_ms"], json!(0));
    }

    #[test]
    fn a_whole_second_has_one_label() {
        for (millis, want) in [
            (3000, "3s"),
            (3003, "3s"),
            (2999, "3s"),
            (7500, "7.5s"),
            (3, "0s"),
        ] {
            assert_eq!(load_secs(ms(millis)), want, "{millis} ms");
        }
    }
}
