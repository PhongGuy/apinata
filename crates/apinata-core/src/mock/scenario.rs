//! Fault scenarios: named profiles under `extensions.apinata.mockScenarios` that make the mock
//! slow, flaky or rate limited or drop the connection, and the pure decision each request runs through.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use rand::Rng;
use rand::rngs::StdRng;
use yaml_serde::Value;

use super::MockError;
use crate::document::Document;

const PATH: [&str; 3] = ["extensions", "apinata", "mockScenarios"];

/// The longest latency a scenario may add, in milliseconds.
const MAX_LATENCY_MS: u64 = 300_000;
/// The longest rate-limit window, in seconds (one day).
const MAX_WINDOW_SECS: u64 = 86_400;

/// One validated scenario.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Scenario {
    pub name: String,
    pub latency: Option<Latency>,
    pub errors: Option<Errors>,
    pub rate_limit: Option<RateLimit>,
    pub disconnect: Option<Disconnect>,
    /// `(METHOD, /template)` pairs; `None` applies the scenario to every route.
    pub routes: Option<Vec<(String, String)>>,
}

/// A uniform latency range in milliseconds; `min == max` is a fixed delay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Latency {
    pub min: u64,
    pub max: u64,
}

/// Answer `status` instead of the example for `percent` of requests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Errors {
    pub status: u16,
    pub percent: f64,
}

/// At most `limit` requests per fixed `window`; later ones get 429.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RateLimit {
    pub limit: u64,
    pub window: Duration,
}

/// End the connection instead of answering for `percent` of requests: closed, or reset when
/// `reset`. With `after_bytes` the head and that much of the body go out first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Disconnect {
    pub percent: f64,
    pub reset: bool,
    pub after_bytes: Option<u64>,
}

/// A declared scenario: valid, or invalid with the reason.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Declared {
    Valid(Scenario),
    Invalid { name: String, reason: String },
}

impl Declared {
    pub fn name(&self) -> &str {
        match self {
            Declared::Valid(s) => &s.name,
            Declared::Invalid { name, .. } => name,
        }
    }
}

/// The rate-limit counter for one scenario: a fixed window opened by its first request.
#[derive(Clone, Debug, Default)]
pub(crate) struct Window {
    start: Option<Instant>,
    count: u64,
}

/// What a request gets under a scenario.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plan {
    pub fault: Option<Fault>,
    /// Milliseconds added to the server's own delay.
    pub delay_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Fault {
    Error(u16),
    RateLimited {
        retry_after_secs: u64,
    },
    Disconnect {
        reset: bool,
        after_bytes: Option<u64>,
    },
}

impl Scenario {
    /// Whether the scenario covers the route `method path`.
    pub fn covers(&self, method: &str, path: &str) -> bool {
        self.routes.as_ref().is_none_or(|routes| {
            routes
                .iter()
                .any(|(m, p)| m.eq_ignore_ascii_case(method) && p == path)
        })
    }
}

/// Runs a request through the scenario: the rate limit first, then one draw shared by the error
/// and the disconnect, then the latency draw. A request refused by the rate limit draws neither
/// but still gets latency.
pub(crate) fn decide(
    scenario: &Scenario,
    window: &mut Window,
    now: Instant,
    rng: &mut StdRng,
) -> Plan {
    let mut fault = None;
    if let Some(limit) = scenario.rate_limit {
        let start = match window.start {
            Some(start) if now.saturating_duration_since(start) < limit.window => start,
            _ => {
                *window = Window {
                    start: Some(now),
                    count: 0,
                };
                now
            }
        };
        window.count += 1;
        if window.count > limit.limit {
            let left = limit
                .window
                .saturating_sub(now.saturating_duration_since(start));
            let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
            fault = Some(Fault::RateLimited {
                retry_after_secs: secs.max(1),
            });
        }
    }
    // One number places the request: the error's share comes first and the disconnect's
    // after it, so a scenario with only errors draws exactly what it always drew.
    if fault.is_none() && (scenario.errors.is_some() || scenario.disconnect.is_some()) {
        let drawn = rng.random::<f64>() * 100.0;
        let error_share = scenario.errors.map_or(0.0, |e| e.percent);
        fault = match (scenario.errors, scenario.disconnect) {
            (Some(errors), _) if drawn < errors.percent => Some(Fault::Error(errors.status)),
            (_, Some(d)) if drawn < error_share + d.percent => Some(Fault::Disconnect {
                reset: d.reset,
                after_bytes: d.after_bytes,
            }),
            _ => None,
        };
    }
    let delay_ms = scenario
        .latency
        .map_or(0, |l| rng.random_range(l.min..=l.max));
    Plan { fault, delay_ms }
}

/// The server's scenario state: what the collection declares, the default selection, one
/// rate-limit window per scenario name and the one RNG every draw comes from.
pub(crate) struct Faults {
    declared: Vec<Declared>,
    selected: Option<String>,
    windows: HashMap<String, Window>,
    rng: StdRng,
}

impl Faults {
    pub fn new(declared: Vec<Declared>, rng: StdRng) -> Faults {
        Faults {
            declared,
            selected: None,
            windows: HashMap::new(),
            rng,
        }
    }

    /// The valid scenario named `name`, or why it cannot be used.
    fn find(&self, name: &str) -> Result<&Scenario, MockError> {
        match self.declared.iter().find(|d| d.name() == name) {
            Some(Declared::Valid(s)) => Ok(s),
            Some(Declared::Invalid { name, reason }) => Err(MockError::InvalidScenario {
                name: name.clone(),
                reason: reason.clone(),
            }),
            None => Err(MockError::UnknownScenario(name.to_string())),
        }
    }

    /// Makes `name` the default for requests that name no scenario; `None` clears it.
    pub fn select(&mut self, name: Option<&str>) -> Result<(), MockError> {
        if let Some(name) = name {
            self.find(name)?;
        }
        self.selected = name.map(str::to_string);
        Ok(())
    }

    /// The valid scenarios' names, in file order.
    pub fn names(&self) -> Vec<String> {
        valid_names(&self.declared)
    }

    /// Swaps in a reloaded declaration. A scenario whose definition is unchanged keeps its
    /// counter; a selection that is gone or no longer valid is cleared with a warning.
    pub fn replace(&mut self, declared: Vec<Declared>) -> Option<String> {
        let old = std::mem::replace(&mut self.declared, declared);
        let declared = &self.declared;
        self.windows.retain(|name, _| {
            let same = |list: &[Declared]| list.iter().find(|d| d.name() == name).cloned();
            same(&old).is_some_and(|o| Some(o) == same(declared))
        });
        let selected = self.selected.clone()?;
        match self.find(&selected) {
            Ok(_) => None,
            Err(e) => {
                self.selected = None;
                Some(format!("{e}, so no mock scenario is selected now"))
            }
        }
    }

    /// The plan for one request to the route `method template`: the scenario named by the
    /// request, else the selected one. `Ok(None)` when no scenario applies to the route; an
    /// error when the request names a scenario that cannot be used.
    pub fn plan(
        &mut self,
        named: Option<&str>,
        route: Option<(&str, &str)>,
        now: Instant,
    ) -> Result<Option<(String, Plan)>, MockError> {
        let Some(name) = named.map(str::to_string).or_else(|| self.selected.clone()) else {
            return Ok(None);
        };
        let scenario = self.find(&name)?.clone();
        if !route.is_some_and(|(m, t)| scenario.covers(m, t)) {
            return Ok(None);
        }
        let window = self.windows.entry(name.clone()).or_default();
        Ok(Some((name, decide(&scenario, window, now, &mut self.rng))))
    }
}

/// The names of the valid scenarios in `declared`, in order.
pub(crate) fn valid_names(declared: &[Declared]) -> Vec<String> {
    declared
        .iter()
        .filter_map(|d| match d {
            Declared::Valid(s) => Some(s.name.clone()),
            Declared::Invalid { .. } => None,
        })
        .collect()
}

/// Every entry under `extensions.apinata.mockScenarios`, in file order. An entry without a
/// name is left out with a warning; a later entry reusing a name is invalid.
pub(crate) fn read(doc: &Document) -> (Vec<Declared>, Vec<String>) {
    let mut list: Vec<Declared> = Vec::new();
    let mut warnings = Vec::new();
    let Some(value) = doc.get(&PATH) else {
        return (list, warnings);
    };
    let Some(entries) = value.as_sequence() else {
        warnings.push("mockScenarios is not a list, so no mock scenario is offered".to_string());
        return (list, warnings);
    };
    for (index, entry) in entries.iter().enumerate() {
        let Some(name) = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty())
        else {
            warnings.push(format!(
                "mock scenario {} has no name and was left out",
                index + 1
            ));
            continue;
        };
        let parsed = if list.iter().any(|d| d.name() == name) {
            Err("the name is used more than once".to_string())
        } else {
            parse_scenario(name, entry)
        };
        list.push(match parsed {
            Ok(s) => Declared::Valid(s),
            Err(reason) => Declared::Invalid {
                name: name.to_string(),
                reason,
            },
        });
    }
    (list, warnings)
}

const KEYS: [&str; 6] = [
    "name",
    "latency",
    "errors",
    "rateLimit",
    "disconnect",
    "routes",
];

fn parse_scenario(name: &str, entry: &Value) -> Result<Scenario, String> {
    let map = entry.as_mapping().ok_or("the entry is not a mapping")?;
    for key in map.keys() {
        let key = key.as_str().unwrap_or("?");
        if !KEYS.contains(&key) {
            return Err(format!("unknown key `{key}`"));
        }
    }
    let scenario = Scenario {
        name: name.to_string(),
        latency: entry.get("latency").map(parse_latency).transpose()?,
        errors: entry.get("errors").map(parse_errors).transpose()?,
        rate_limit: entry.get("rateLimit").map(parse_rate_limit).transpose()?,
        disconnect: entry.get("disconnect").map(parse_disconnect).transpose()?,
        routes: entry.get("routes").map(parse_routes).transpose()?,
    };
    // Both faults are placed by one draw, so their shares cannot overlap.
    let shares =
        scenario.errors.map_or(0.0, |e| e.percent) + scenario.disconnect.map_or(0.0, |d| d.percent);
    if shares > 100.0 {
        return Err("errors.percent and disconnect.percent must add up to at most 100".into());
    }
    Ok(scenario)
}

/// A whole number at `key` in `map`.
fn whole(map: &Value, section: &str, key: &str) -> Result<u64, String> {
    map.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{section}.{key} must be a whole number of at least 0"))
}

fn parse_latency(v: &Value) -> Result<Latency, String> {
    let min = whole(v, "latency", "min")?;
    // A missing max means a fixed delay of `min`.
    let max = match v.get("max") {
        Some(_) => whole(v, "latency", "max")?,
        None => min,
    };
    if min > max || max > MAX_LATENCY_MS {
        return Err(format!(
            "latency must have min <= max <= {MAX_LATENCY_MS} ms"
        ));
    }
    Ok(Latency { min, max })
}

fn parse_errors(v: &Value) -> Result<Errors, String> {
    let status = u16::try_from(whole(v, "errors", "status")?)
        .ok()
        .filter(|s| (400..=599).contains(s))
        .ok_or("errors.status must be from 400 to 599")?;
    let percent = percent(v, "errors")?;
    Ok(Errors { status, percent })
}

/// The share of requests a fault takes, at `percent` in `map`.
fn percent(map: &Value, section: &str) -> Result<f64, String> {
    map.get("percent")
        .and_then(Value::as_f64)
        .filter(|p| (0.0..=100.0).contains(p))
        .ok_or_else(|| format!("{section}.percent must be a number from 0 to 100"))
}

fn parse_disconnect(v: &Value) -> Result<Disconnect, String> {
    let map = v.as_mapping().ok_or("disconnect must be a mapping")?;
    for key in map.keys() {
        let key = key.as_str().unwrap_or("?");
        if !["percent", "mode", "afterBytes"].contains(&key) {
            return Err(format!("unknown key `disconnect.{key}`"));
        }
    }
    let percent = percent(v, "disconnect")?;
    let reset = match v.get("mode").and_then(Value::as_str) {
        Some("close") => false,
        Some("reset") => true,
        _ => return Err("disconnect.mode must be `close` or `reset`".into()),
    };
    let after_bytes = match v.get("afterBytes") {
        Some(_) => Some(whole(v, "disconnect", "afterBytes")?),
        None => None,
    };
    Ok(Disconnect {
        percent,
        reset,
        after_bytes,
    })
}

fn parse_rate_limit(v: &Value) -> Result<RateLimit, String> {
    let limit = whole(v, "rateLimit", "limit")?;
    let window = whole(v, "rateLimit", "window")?;
    if !(1..=MAX_WINDOW_SECS).contains(&window) {
        return Err(format!(
            "rateLimit.window must be from 1 to {MAX_WINDOW_SECS} seconds"
        ));
    }
    Ok(RateLimit {
        limit,
        window: Duration::from_secs(window),
    })
}

/// Each entry is `METHOD /template`, the shape the route list shows.
fn parse_routes(v: &Value) -> Result<Vec<(String, String)>, String> {
    let bad = |e: &str| format!("routes entry `{e}` is not `METHOD /path`");
    v.as_sequence()
        .ok_or("routes must be a list of `METHOD /path`")?
        .iter()
        .map(|e| {
            let text = e.as_str().ok_or_else(|| bad("?"))?;
            match text.trim().split_once(' ') {
                Some((m, p)) if !m.is_empty() && p.trim().starts_with('/') => {
                    Ok((m.to_ascii_uppercase(), p.trim().to_string()))
                }
                _ => Err(bad(text)),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    fn scenario() -> Scenario {
        Scenario {
            name: "flaky".into(),
            latency: None,
            errors: None,
            rate_limit: None,
            disconnect: None,
            routes: None,
        }
    }

    #[test]
    fn the_error_share_over_2000_draws_is_near_the_percent() {
        let s = Scenario {
            errors: Some(Errors {
                status: 503,
                percent: 20.0,
            }),
            ..scenario()
        };
        let mut rng = StdRng::seed_from_u64(7);
        let mut w = Window::default();
        let now = Instant::now();
        let errors = (0..2000)
            .filter(|_| decide(&s, &mut w, now, &mut rng).fault == Some(Fault::Error(503)))
            .count();
        let share = errors as f64 / 20.0;
        assert!((15.0..=25.0).contains(&share), "{share}%");
    }

    #[test]
    fn zero_and_hundred_percent_are_never_and_always() {
        let mut rng = StdRng::seed_from_u64(1);
        let now = Instant::now();
        for (percent, want) in [(0.0, None), (100.0, Some(Fault::Error(500)))] {
            let s = Scenario {
                errors: Some(Errors {
                    status: 500,
                    percent,
                }),
                ..scenario()
            };
            for _ in 0..200 {
                let plan = decide(&s, &mut Window::default(), now, &mut rng);
                assert_eq!(plan.fault, want);
            }
        }
    }

    #[test]
    fn every_latency_falls_in_the_range() {
        let s = Scenario {
            latency: Some(Latency { min: 100, max: 800 }),
            ..scenario()
        };
        let mut rng = StdRng::seed_from_u64(3);
        let mut w = Window::default();
        let now = Instant::now();
        let draws: Vec<u64> = (0..2000)
            .map(|_| decide(&s, &mut w, now, &mut rng).delay_ms)
            .collect();
        assert!(draws.iter().all(|d| (100..=800).contains(d)));
        assert!(draws.iter().any(|d| *d != draws[0]), "the draws vary");
        let fixed = Scenario {
            latency: Some(Latency { min: 50, max: 50 }),
            ..scenario()
        };
        assert_eq!(decide(&fixed, &mut w, now, &mut rng).delay_ms, 50);
    }

    #[test]
    fn the_hit_after_the_limit_is_rate_limited_and_retry_after_counts_down() {
        let s = Scenario {
            rate_limit: Some(RateLimit {
                limit: 3,
                window: Duration::from_secs(60),
            }),
            ..scenario()
        };
        let mut rng = StdRng::seed_from_u64(0);
        let mut w = Window::default();
        let t0 = Instant::now();
        for _ in 0..3 {
            assert_eq!(decide(&s, &mut w, t0, &mut rng).fault, None);
        }
        let limited =
            |at: Duration, w: &mut Window, rng: &mut StdRng| decide(&s, w, t0 + at, rng).fault;
        assert_eq!(
            limited(Duration::ZERO, &mut w, &mut rng),
            Some(Fault::RateLimited {
                retry_after_secs: 60
            })
        );
        // Part of a second left rounds up to a whole one.
        assert_eq!(
            limited(Duration::from_millis(20_500), &mut w, &mut rng),
            Some(Fault::RateLimited {
                retry_after_secs: 40
            })
        );
        assert_eq!(
            limited(Duration::from_millis(59_999), &mut w, &mut rng),
            Some(Fault::RateLimited {
                retry_after_secs: 1
            })
        );
        // The window runs out and a new one opens with this request.
        assert_eq!(limited(Duration::from_secs(60), &mut w, &mut rng), None);
    }

    #[test]
    fn a_fixed_seed_repeats_the_same_decisions() {
        let s = Scenario {
            latency: Some(Latency { min: 0, max: 1000 }),
            errors: Some(Errors {
                status: 502,
                percent: 50.0,
            }),
            ..scenario()
        };
        let now = Instant::now();
        let run = |seed| {
            let mut rng = StdRng::seed_from_u64(seed);
            let mut w = Window::default();
            (0..50)
                .map(|_| decide(&s, &mut w, now, &mut rng))
                .collect::<Vec<_>>()
        };
        assert_eq!(run(9), run(9));
    }

    /// The faults and delays an errors-and-latency scenario draws from seed 11, as a string.
    fn drawn(s: &Scenario) -> String {
        let mut rng = StdRng::seed_from_u64(11);
        let mut w = Window::default();
        let now = Instant::now();
        (0..24)
            .map(|_| {
                let plan = decide(s, &mut w, now, &mut rng);
                let mark = if plan.fault.is_some() { 'E' } else { '.' };
                format!("{mark}{} ", plan.delay_ms)
            })
            .collect()
    }

    #[test]
    fn an_errors_only_seed_draws_what_it_drew_before_disconnects_existed() {
        let s = Scenario {
            latency: Some(Latency { min: 0, max: 1000 }),
            errors: Some(Errors {
                status: 502,
                percent: 30.0,
            }),
            ..scenario()
        };
        assert_eq!(
            drawn(&s),
            "E762 .191 .842 .916 .897 E886 .941 .796 .793 .459 E743 .963 E801 .166 .453 .969 \
             E773 .551 .516 .162 E548 E435 .624 E945 "
        );
    }

    #[test]
    fn a_routes_list_limits_the_scenario_to_those_routes() {
        let s = Scenario {
            routes: Some(vec![("GET".into(), "/users/:id".into())]),
            ..scenario()
        };
        assert!(s.covers("GET", "/users/:id"));
        assert!(!s.covers("POST", "/users/:id"));
        assert!(!s.covers("GET", "/users"));
        assert!(scenario().covers("DELETE", "/anything"));
    }

    fn parse(yaml: &str) -> (Vec<Declared>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencollection.yml");
        std::fs::write(
            &path,
            format!(
                "opencollection: \"1.0.0\"\ninfo:\n  name: t\nextensions:\n  apinata:\n    mockScenarios:\n{yaml}"
            ),
        )
        .unwrap();
        let c = crate::Collection::open(dir.path()).unwrap();
        read(c.root_document())
    }

    fn reason(d: &Declared) -> &str {
        match d {
            Declared::Invalid { reason, .. } => reason,
            Declared::Valid(s) => panic!("{} is valid", s.name),
        }
    }

    #[test]
    fn a_full_scenario_parses_with_decimal_percent_and_routes() {
        let (list, warnings) = parse(
            "      - name: flaky\n        latency: {min: 100, max: 800}\n        errors: {status: 503, percent: 12.5}\n        rateLimit: {limit: 10, window: 60}\n        routes: [\"GET /users/:id\", \"post /users\"]\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            list,
            [Declared::Valid(Scenario {
                name: "flaky".into(),
                latency: Some(Latency { min: 100, max: 800 }),
                errors: Some(Errors {
                    status: 503,
                    percent: 12.5
                }),
                rate_limit: Some(RateLimit {
                    limit: 10,
                    window: Duration::from_secs(60)
                }),
                disconnect: None,
                routes: Some(vec![
                    ("GET".into(), "/users/:id".into()),
                    ("POST".into(), "/users".into())
                ]),
            })]
        );
    }

    #[test]
    fn a_name_alone_is_a_valid_scenario_that_changes_nothing() {
        let (list, _) = parse("      - name: calm\n");
        assert_eq!(
            list,
            [Declared::Valid(Scenario {
                name: "calm".into(),
                ..scenario()
            })]
        );
    }

    #[test]
    fn values_outside_the_caps_make_the_scenario_invalid() {
        let cases = [
            ("latency: {min: 0, max: 300001}", "latency"),
            ("latency: {min: 900, max: 100}", "latency"),
            ("errors: {status: 399, percent: 5}", "status"),
            ("errors: {status: 600, percent: 5}", "status"),
            ("errors: {status: 500, percent: 100.5}", "percent"),
            ("errors: {status: 500, percent: -1}", "percent"),
            ("rateLimit: {limit: 5, window: 0}", "window"),
            ("rateLimit: {limit: 5, window: 86401}", "window"),
            ("routes: [\"/users\"]", "routes"),
            ("latancy: {min: 1, max: 2}", "latancy"),
        ];
        for (body, word) in cases {
            let (list, _) = parse(&format!("      - name: bad\n        {body}\n"));
            assert_eq!(list.len(), 1, "{body}");
            assert_eq!(list[0].name(), "bad");
            assert!(
                reason(&list[0]).contains(word),
                "{body}: {}",
                reason(&list[0])
            );
        }
        let (list, _) = parse(
            "      - name: edge\n        latency: {min: 300000, max: 300000}\n        errors: {status: 599, percent: 100}\n        rateLimit: {limit: 0, window: 86400}\n",
        );
        assert!(matches!(list[0], Declared::Valid(_)), "{list:?}");
    }

    #[test]
    fn a_nameless_entry_is_skipped_with_a_warning_and_a_repeated_name_is_invalid() {
        let (list, warnings) =
            parse("      - latency: {min: 1, max: 2}\n      - name: a\n      - name: a\n");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(list.len(), 2);
        assert!(matches!(list[0], Declared::Valid(_)));
        assert!(reason(&list[1]).contains("more than once"));
    }

    fn dropping(percent: f64, reset: bool, after_bytes: Option<u64>) -> Option<Disconnect> {
        Some(Disconnect {
            percent,
            reset,
            after_bytes,
        })
    }

    #[test]
    fn a_disconnect_parses_with_its_mode_and_optional_byte_count() {
        let (list, warnings) = parse(
            "      - name: cut\n        disconnect: {percent: 12.5, mode: reset, afterBytes: 10}\n      - name: drop\n        disconnect: {percent: 100, mode: close}\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            list,
            [
                Declared::Valid(Scenario {
                    name: "cut".into(),
                    disconnect: dropping(12.5, true, Some(10)),
                    ..scenario()
                }),
                Declared::Valid(Scenario {
                    name: "drop".into(),
                    disconnect: dropping(100.0, false, None),
                    ..scenario()
                }),
            ]
        );
    }

    #[test]
    fn a_disconnect_that_breaks_a_rule_makes_the_scenario_invalid() {
        let cases = [
            (
                "disconnect: {percent: 101, mode: close}",
                "disconnect.percent",
            ),
            (
                "disconnect: {percent: -1, mode: close}",
                "disconnect.percent",
            ),
            ("disconnect: {mode: close}", "disconnect.percent"),
            ("disconnect: {percent: 5, mode: drop}", "disconnect.mode"),
            ("disconnect: {percent: 5, mode: RESET}", "disconnect.mode"),
            ("disconnect: {percent: 5}", "disconnect.mode"),
            (
                "disconnect: {percent: 5, mode: close, afterBytes: -1}",
                "disconnect.afterBytes",
            ),
            (
                "disconnect: {percent: 5, mode: close, afterBytes: 1.5}",
                "disconnect.afterBytes",
            ),
            (
                "disconnect: {percent: 5, mode: close, afterBytes: ten}",
                "disconnect.afterBytes",
            ),
            (
                "disconnect: {percent: 5, mode: close, after: 3}",
                "unknown key `disconnect.after`",
            ),
            ("disconnect: reset", "disconnect must be a mapping"),
        ];
        for (body, word) in cases {
            let (list, _) = parse(&format!("      - name: bad\n        {body}\n"));
            assert_eq!(list.len(), 1, "{body}");
            assert!(
                reason(&list[0]).contains(word),
                "{body}: {}",
                reason(&list[0])
            );
        }
    }

    #[test]
    fn errors_and_disconnects_may_share_at_most_all_requests() {
        let both = |errors: &str, drops: &str| {
            parse(&format!(
                "      - name: both\n        errors: {{status: 500, percent: {errors}}}\n        disconnect: {{percent: {drops}, mode: close}}\n"
            ))
            .0
        };
        let over = both("60", "40.5");
        assert!(
            reason(&over[0]).contains("at most 100"),
            "{}",
            reason(&over[0])
        );
        assert!(matches!(both("60", "40")[0], Declared::Valid(_)));
        assert!(matches!(both("0", "100")[0], Declared::Valid(_)));
    }

    #[test]
    fn a_disconnect_shares_the_error_draw_and_takes_the_share_after_it() {
        // The pinned errors-only run with a disconnect filling the rest: the same requests
        // get the error, and every other one is dropped.
        let s = Scenario {
            latency: Some(Latency { min: 0, max: 1000 }),
            errors: Some(Errors {
                status: 502,
                percent: 30.0,
            }),
            disconnect: dropping(70.0, true, Some(4)),
            ..scenario()
        };
        let mut rng = StdRng::seed_from_u64(11);
        let mut w = Window::default();
        let now = Instant::now();
        let marks: String = (0..24)
            .map(|_| match decide(&s, &mut w, now, &mut rng).fault {
                Some(Fault::Error(502)) => 'E',
                Some(Fault::Disconnect {
                    reset: true,
                    after_bytes: Some(4),
                }) => 'D',
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(marks, "EDDDDEDDDDEDEDDDEDDDEEDE");
    }

    #[test]
    fn a_disconnect_alone_drops_near_its_percent_and_all_or_none_at_the_ends() {
        let now = Instant::now();
        let count = |percent: f64| {
            let s = Scenario {
                disconnect: dropping(percent, false, None),
                ..scenario()
            };
            let mut rng = StdRng::seed_from_u64(5);
            let mut w = Window::default();
            let drop = Some(Fault::Disconnect {
                reset: false,
                after_bytes: None,
            });
            (0..2000)
                .filter(|_| decide(&s, &mut w, now, &mut rng).fault == drop)
                .count()
        };
        assert_eq!(count(0.0), 0);
        assert_eq!(count(100.0), 2000);
        let share = count(20.0) as f64 / 20.0;
        assert!((15.0..=25.0).contains(&share), "{share}%");
    }

    #[test]
    fn a_rate_limited_request_gets_the_429_and_not_the_drop() {
        let s = Scenario {
            rate_limit: Some(RateLimit {
                limit: 1,
                window: Duration::from_secs(60),
            }),
            disconnect: dropping(100.0, false, None),
            ..scenario()
        };
        let mut rng = StdRng::seed_from_u64(0);
        let mut w = Window::default();
        let now = Instant::now();
        assert!(matches!(
            decide(&s, &mut w, now, &mut rng).fault,
            Some(Fault::Disconnect { .. })
        ));
        assert!(matches!(
            decide(&s, &mut w, now, &mut rng).fault,
            Some(Fault::RateLimited { .. })
        ));
    }

    #[test]
    fn no_extension_means_no_scenarios() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("opencollection.yml"),
            "opencollection: \"1.0.0\"\ninfo:\n  name: t\n",
        )
        .unwrap();
        let c = crate::Collection::open(dir.path()).unwrap();
        assert_eq!(read(c.root_document()), (Vec::new(), Vec::new()));
    }
}
