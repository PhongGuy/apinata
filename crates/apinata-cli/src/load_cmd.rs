//! Load mode of `apinata run`: its value parsers and the load run itself.

use std::sync::Arc;
use std::time::Duration;

use apinata_core::{
    Executor, LoadError, LoadEvent, LoadLimits, LoadOptions, LoadProfile, LoadStage, PlanOptions,
};

use crate::interrupt::Interrupt;
use crate::run::{NothingToRun, base_exec, base_options, data_file, note_untested, tag_filter};
use crate::{EXIT_USAGE, Format, RunArgs, plural, stdout_claims, write_report};

/// The placeholder core puts where a secret value would appear.
const REDACTED: &str = "[redacted]";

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
    load = with_profile(load, args)?;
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
    // first Ctrl+C cancels the run so core still returns the partial report, a second exits.
    let interrupt = Interrupt::install()?;
    let report = apinata_core::run_load(
        target.plan,
        target.ctx,
        exec,
        options,
        load,
        interrupt.cancel_handle(),
        on_event,
    )
    .await;
    // Core names its own option; the shell names the flag that sets it.
    match report {
        Err(LoadError::ProfileTiming {
            option, profile, ..
        }) => Err(anyhow::anyhow!(
            "the {profile} profile needs {} when the run has no duration",
            timing_flag(profile, option)
        )),
        other => Ok(other?),
    }
}

/// A load profile's shape on the command line.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ProfileArg {
    /// Every user starts at once.
    Fixed,
    /// Users start evenly over --ramp-up.
    RampUp,
    /// A base load with a short burst of every user.
    Spike,
    /// A rise to every user, a hold and a fall back to the base.
    Peak,
}

/// The stages `--stages` lists, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageList(pub Vec<LoadStage>);

/// The flag that sets core's profile `option`, for its own error message.
fn timing_flag(profile: &str, option: &str) -> &'static str {
    match (profile, option) {
        ("spike", "at") => "--spike-at",
        ("spike", "hold") => "--spike-for",
        ("peak", "rise") => "--ramp-up",
        ("peak", "hold") => "--hold",
        _ => "a timing",
    }
}

/// Map the profile flags onto core's profile. The shell refuses only a flag the chosen profile
/// does not take; every range and timing check is core's.
fn with_profile(load: LoadOptions, args: &RunArgs) -> anyhow::Result<LoadOptions> {
    if let Some(stages) = &args.stages {
        return Ok(load.profile(LoadProfile::stages(stages.0.clone())));
    }
    let given = [
        ("--ramp-up", args.ramp_up.is_some()),
        ("--base-users", args.base_users.is_some()),
        ("--spike-at", args.spike_at.is_some()),
        ("--spike-for", args.spike_for.is_some()),
        ("--hold", args.hold.is_some()),
        ("--ramp-down", args.ramp_down.is_some()),
    ];
    let (kind, takes): (&str, &[&str]) = match args.profile {
        None if args.ramp_up.is_some() => ("ramp-up", &["--ramp-up"]),
        None | Some(ProfileArg::Fixed) => ("fixed", &[]),
        Some(ProfileArg::RampUp) => ("ramp-up", &["--ramp-up"]),
        Some(ProfileArg::Spike) => ("spike", &["--base-users", "--spike-at", "--spike-for"]),
        Some(ProfileArg::Peak) => (
            "peak",
            &["--base-users", "--ramp-up", "--hold", "--ramp-down"],
        ),
    };
    if let Some((flag, _)) = given.iter().find(|(f, set)| *set && !takes.contains(f)) {
        anyhow::bail!("{flag} cannot be used with the {kind} profile");
    }
    let base = |p: LoadProfile| match args.base_users {
        Some(n) => p.base(n as usize),
        None => p,
    };
    let set = |p: LoadProfile, d: Option<Duration>, f: fn(LoadProfile, Duration) -> LoadProfile| {
        match d {
            Some(d) => f(p, d),
            None => p,
        }
    };
    Ok(match args.profile {
        // A zero ramp stays the fixed profile, as core's own ramp-up option keeps it.
        None | Some(ProfileArg::RampUp) => match args.ramp_up {
            Some(d) => load.ramp_up(d),
            None if args.profile.is_some() => anyhow::bail!("--profile ramp-up needs --ramp-up"),
            None => load,
        },
        Some(ProfileArg::Fixed) => load.profile(LoadProfile::fixed()),
        Some(ProfileArg::Spike) => {
            let p = set(base(LoadProfile::spike()), args.spike_at, LoadProfile::at);
            load.profile(set(p, args.spike_for, LoadProfile::hold))
        }
        Some(ProfileArg::Peak) => {
            let p = set(base(LoadProfile::peak()), args.ramp_up, LoadProfile::rise);
            let p = set(p, args.hold, LoadProfile::hold);
            load.profile(set(p, args.ramp_down, LoadProfile::fall))
        }
    })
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

/// Parse `--stages`: comma-separated `T:N` pairs, each a time as `parse_duration` takes it and
/// a whole user count. Every refusal carries the expected form.
pub(crate) fn parse_stages(s: &str) -> Result<StageList, String> {
    let refuse = |why: String| {
        format!("invalid stages `{s}`: {why}; expected T:N,... such as 0s:5,30s:5,0s:50")
    };
    let stage = |part: &str| {
        let (time, users) = part
            .split_once(':')
            .ok_or_else(|| format!("`{part}` is not a T:N pair"))?;
        let duration = parse_duration(time)?;
        // usize::from_str accepts a leading `+`, so require plain digits first.
        let users = Some(users)
            .filter(|u| !u.is_empty() && u.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|u| u.parse::<usize>().ok())
            .ok_or_else(|| format!("`{users}` is not a whole user count"))?;
        Ok(LoadStage::new(duration, users))
    };
    s.split(',')
        .map(stage)
        .collect::<Result<Vec<_>, String>>()
        .map(StageList)
        .map_err(refuse)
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
    use super::{parse_duration, parse_percent, parse_rps, parse_stages};
    use apinata_core::LoadStage;
    use std::time::Duration;

    #[test]
    fn stages_take_time_and_user_pairs() {
        let z = Duration::ZERO;
        assert_eq!(
            parse_stages("0s:5,30s:5,0s:50").map(|s| s.0),
            Ok(vec![
                LoadStage::new(z, 5),
                LoadStage::new(Duration::from_secs(30), 5),
                LoadStage::new(z, 50)
            ])
        );
        assert_eq!(
            parse_stages("2m:10").map(|s| s.0),
            Ok(vec![LoadStage::new(Duration::from_secs(120), 10)])
        );
        for bad in [
            "", "5", "5s", "5s:", ":5", "5s:x", "5x:3", "5s:3,", "5s:-1", "1s:2:3",
        ] {
            let err = parse_stages(bad).expect_err(bad);
            assert!(err.contains("T:N"), "{bad}: {err}");
        }
    }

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
