//! Load mode of `apinata run`: its value parsers and the load run itself.

use std::sync::Arc;
use std::time::Duration;

use apinata_core::{
    CancelHandle, Executor, LoadError, LoadEvent, LoadLimits, LoadOptions, PlanOptions,
};

use crate::run::{NothingToRun, base_exec, base_options, data_file, note_untested, tag_filter};
use crate::{EXIT_USAGE, Format, RunArgs, plural, stdout_claims, write_report};

/// The placeholder core puts where a secret value would appear.
const REDACTED: &str = "[redacted]";

/// SIGINT, registered before the first run so an early signal is not lost.
struct Interrupt {
    #[cfg(unix)]
    signal: Option<tokio::signal::unix::Signal>,
}

impl Interrupt {
    fn new() -> Interrupt {
        Interrupt {
            #[cfg(unix)]
            signal: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok(),
        }
    }

    async fn recv(&mut self) {
        #[cfg(unix)]
        if let Some(signal) = self.signal.as_mut() {
            signal.recv().await;
            return;
        }
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Run the collection as `--users` virtual users, print the load report as the plain path prints
/// its report, and return the exit code: the report's own, or 3 for a refusal or a failed write.
pub(crate) async fn run(args: &RunArgs) -> u8 {
    match load(args).await {
        Ok(report) => {
            let json = report.to_json();
            match args.format {
                Format::Text if stdout_claims(args) > 0 => eprint!("{}", report.to_text()),
                Format::Text => out!("{}", report.to_text()),
                Format::Json => out!("{json}"),
            }
            match &args.reporter_json {
                Some(path) if !write_report(path, &json) => EXIT_USAGE,
                _ => report.exit_code(),
            }
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            // Name the exact flags that would confirm the refused hosts. A host spelled by a secret
            // comes back redacted, which is no usable flag, so it only gets a word on how.
            if let Some(LoadError::UnconfirmedHosts { hosts }) = e.downcast_ref::<LoadError>() {
                let (secret, named): (Vec<&String>, Vec<&String>) =
                    hosts.iter().partition(|h| h.contains(REDACTED));
                if !named.is_empty() {
                    let flags: Vec<String> =
                        named.iter().map(|h| format!("--load-host {h}")).collect();
                    eprintln!("hint: confirm with {}", flags.join(" "));
                }
                if !secret.is_empty() {
                    eprintln!(
                        "hint: a host from a secret value must be confirmed by passing that value to --load-host"
                    );
                }
            }
            EXIT_USAGE
        }
    }
}

/// Build the executor and options from the same builders a plain run uses, so every user gets
/// a plain send's settings and pre-checks, then hand the run to core.
async fn load(args: &RunArgs) -> anyhow::Result<apinata_core::LoadReport> {
    let plan = PlanOptions::new().load_test(true);
    let target = crate::run::open_for(args, crate::import::default_keychain(), &plan)?;
    // The same empty-plan refusal and notice as a plain run, so a mistyped tag reads the same.
    if let Some(message) = target.plan.empty_message(&tag_filter(args)) {
        return Err(NothingToRun(message).into());
    }
    note_untested(&target.plan);
    let exec = Arc::new(Executor::new(base_exec(args))?);
    let options = base_options(args, data_file(args)?, target.collection.root())?;
    // Core refuses every script write under load, so a granted folder would only mislead.
    if args.scripts.allow_fs_write.is_some() {
        eprintln!(
            "warning: --allow-fs-write has no effect in a load run; scripts cannot write files \
             under load"
        );
    }
    let users = args
        .users
        .expect("main dispatches here only when --users is given") as usize;
    let mut load = LoadOptions::new(users).confirm_hosts(args.load_host.clone());
    if let Some(d) = args.duration {
        load = load.duration(d);
    }
    if let Some(d) = args.ramp_up {
        load = load.ramp_up(d);
    }
    // The count is a total across users, so it never reaches the per-run iteration count.
    if let Some(n) = args.iterations {
        load = load.iterations(u64::from(n));
    }
    // The shell takes whole milliseconds and a percentage; core takes durations and a fraction.
    let mut limits = LoadLimits::new();
    if let Some(ms) = args.max_p95 {
        limits = limits.max_p95(Duration::from_millis(ms));
    }
    if let Some(ms) = args.max_p99 {
        limits = limits.max_p99(Duration::from_millis(ms));
    }
    if let Some(ms) = args.max_avg {
        limits = limits.max_mean(Duration::from_millis(ms));
    }
    if let Some(pct) = args.max_error_rate {
        limits = limits.max_error_rate(pct / 100.0);
    }
    if let Some(n) = args.min_rps {
        limits = limits.min_rps(n);
    }
    load = load.limits(limits);
    let on_event: Box<dyn FnMut(LoadEvent) + Send> = Box::new(|event| {
        if let LoadEvent::Started { users } = event {
            eprintln!(
                "Load test running: {}; Ctrl+C stops it and prints the report",
                plural(users, "user")
            );
        }
    });
    // Catch SIGINT before the run starts, since the start line prints from inside it; the
    // first Ctrl+C cancels the run so core still returns the partial report.
    let cancel = CancelHandle::new();
    let mut interrupt = Interrupt::new();
    let on_interrupt = cancel.clone();
    let watcher = tokio::spawn(async move {
        interrupt.recv().await;
        on_interrupt.cancel();
    });
    let report = apinata_core::run_load(
        target.plan,
        target.ctx,
        exec,
        options,
        load,
        cancel,
        on_event,
    )
    .await;
    watcher.abort();
    Ok(report?)
}

/// Parse a load-test time: a whole number followed by `s`, `m` or `h`, or bare seconds.
pub(crate) fn parse_duration(s: &str) -> Result<Duration, String> {
    let refuse =
        || format!("invalid time `{s}`: expected 30s, 5m, 1h or a whole number of seconds");
    let (digits, scale) = match s.char_indices().last() {
        Some((i, 's')) => (&s[..i], 1),
        Some((i, 'm')) => (&s[..i], 60),
        Some((i, 'h')) => (&s[..i], 3600),
        _ => (s, 1),
    };
    // u64::from_str accepts a leading `+`, so require plain digits first.
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refuse());
    }
    let secs = digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .ok_or_else(refuse)?;
    Ok(Duration::from_secs(secs))
}

/// Parse a load-test percentage: a finite number from 0 to 100.
pub(crate) fn parse_percent(s: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .ok()
        .filter(|p| p.is_finite() && (0.0..=100.0).contains(p))
        .ok_or_else(|| format!("invalid percentage `{s}`: expected a number from 0 to 100"))
}

/// Parse a load-test rate in requests per second: a finite number above 0.
pub(crate) fn parse_rps(s: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .ok()
        .filter(|r| r.is_finite() && *r > 0.0)
        .ok_or_else(|| format!("invalid rate `{s}`: expected a number above 0"))
}

#[cfg(test)]
mod tests {
    use super::{parse_duration, parse_percent, parse_rps};
    use std::time::Duration;

    #[test]
    fn durations_take_seconds_minutes_hours_or_bare_seconds() {
        assert_eq!(parse_duration("30s"), Ok(Duration::from_secs(30)));
        assert_eq!(parse_duration("5m"), Ok(Duration::from_secs(300)));
        assert_eq!(parse_duration("1h"), Ok(Duration::from_secs(3600)));
        assert_eq!(parse_duration("45"), Ok(Duration::from_secs(45)));
        assert_eq!(parse_duration("0"), Ok(Duration::ZERO));
    }

    #[test]
    fn malformed_durations_are_refused() {
        for bad in [
            "",
            "s",
            "5x",
            "1.5m",
            "-3s",
            "5 m",
            "m5",
            "99999999999999999999h",
        ] {
            let err = parse_duration(bad).expect_err(bad);
            assert!(err.contains("30s, 5m, 1h"), "{bad}: {err}");
        }
    }

    #[test]
    fn percentages_take_0_to_100_and_rates_must_be_above_0() {
        assert_eq!(parse_percent("5"), Ok(5.0));
        assert_eq!(parse_percent("0"), Ok(0.0));
        assert_eq!(parse_percent("100"), Ok(100.0));
        assert_eq!(parse_percent("2.5"), Ok(2.5));
        for bad in ["", "-1", "100.1", "NaN", "inf", "5%"] {
            let err = parse_percent(bad).expect_err(bad);
            assert!(err.contains("0 to 100"), "{bad}: {err}");
        }
        assert_eq!(parse_rps("0.5"), Ok(0.5));
        for bad in ["", "0", "-2", "NaN", "inf", "fast"] {
            let err = parse_rps(bad).expect_err(bad);
            assert!(err.contains("above 0"), "{bad}: {err}");
        }
    }
}
