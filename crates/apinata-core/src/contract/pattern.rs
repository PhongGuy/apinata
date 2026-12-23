//! One body's `pattern` checks: each distinct pattern compiled once into a PikeVM.
//!
//! The compile is charged in visits before it runs, and a body's patterns share caps on their
//! count and their total NFA size, so a hostile schema cannot make one body slow to check.

use super::ecma::{self, Limits, Refusal};
use super::validate::{BUDGET, EvalBounds};
use regex_automata::Input;
use regex_automata::nfa::thompson::{
    self,
    pikevm::{self, PikeVM},
};
use std::collections::HashMap;

/// Visits charged for a pattern's first sight, plus a share per byte of its text.
const COMPILE_VISITS: u64 = 32;
const COMPILE_VISITS_PER_BYTE: u64 = 5;
/// The largest NFA one pattern may build, and the most all of a body's patterns may use.
const NFA_SIZE_LIMIT: usize = 1 << 20;
const NFA_BYTES_MAX: usize = 2 << 20;
/// The most distinct patterns one body compiles.
const PATTERNS_MAX: usize = 16;
const TOO_MANY: &str = "the body uses too many different patterns to check";
/// Hashing the pattern text to find its entry costs about a visit per KiB.
const LOOKUP_BYTES_PER_VISIT: u64 = 1024;
/// A match's work in weight x (subject bytes + 1), and the visits each call costs on top.
const UNITS_PER_VISIT: u64 = 58;
const CALL_VISITS: u64 = 4;
const WORK: &str = "`pattern` needs too much work to check against this string";

/// What checking one string against one pattern found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PatternOutcome {
    Match,
    NoMatch,
    Skipped(&'static str),
}

/// A pattern's first-sight outcome, kept so it is never compiled again.
enum Entry {
    Built { vm: PikeVM, weight: u64 },
    Refused(&'static str),
}

/// One body's compiled patterns, never evicted, and the PikeVM cache they share.
#[derive(Default)]
pub(super) struct Patterns {
    table: HashMap<String, Entry>,
    nfa_bytes: usize,
    cache: Option<pikevm::Cache>,
}

impl Patterns {
    /// Checks `subject` against `pattern`, compiling it on first sight under `bounds`.
    pub(super) fn test(
        &mut self,
        pattern: &str,
        subject: &str,
        bounds: &EvalBounds,
        visits: &mut u64,
    ) -> PatternOutcome {
        // Too long is an O(1) check that keeps no entry, so a huge pattern never takes a slot.
        if pattern.len() > bounds.pattern_bytes_max {
            return PatternOutcome::Skipped(Refusal::TooLong.reason());
        }
        *visits = visits.saturating_add(pattern.len() as u64 / LOOKUP_BYTES_PER_VISIT);
        if *visits > bounds.visits {
            return PatternOutcome::Skipped(BUDGET);
        }
        let Patterns {
            table,
            nfa_bytes,
            cache,
        } = self;
        let entry = match table.get(pattern) {
            Some(entry) => entry,
            None if table.len() >= PATTERNS_MAX => return PatternOutcome::Skipped(TOO_MANY),
            None => {
                let entry = first_sight(nfa_bytes, pattern, bounds, visits);
                table.entry(pattern.to_owned()).or_insert(entry)
            }
        };
        match entry {
            Entry::Refused(reason) => PatternOutcome::Skipped(reason),
            Entry::Built { vm, weight } => {
                let cache = cache.get_or_insert_with(|| vm.create_cache());
                vm.reset_cache(cache);
                search(vm, cache, *weight, subject, bounds, visits)
            }
        }
    }
}

/// Runs full leftmost searches until a match lies on a code point boundary. A leftmost empty
/// match inside a code point is no position in the string, so the search goes on one byte
/// later; each search's work is charged before it runs and the call's total is held under the cap.
fn search(
    vm: &PikeVM,
    cache: &mut pikevm::Cache,
    weight: u64,
    subject: &str,
    bounds: &EvalBounds,
    visits: &mut u64,
) -> PatternOutcome {
    let (mut start, mut total) = (0, 0u64);
    loop {
        let work = weight.saturating_mul((subject.len() - start) as u64 + 1);
        total = total.saturating_add(work);
        if total > bounds.pattern_work_each {
            return PatternOutcome::Skipped(WORK);
        }
        *visits = visits.saturating_add(CALL_VISITS + work / UNITS_PER_VISIT);
        if *visits > bounds.visits {
            return PatternOutcome::Skipped(BUDGET);
        }
        let mut slots = [None, None];
        let input = Input::new(subject).range(start..);
        if vm.search_slots(cache, &input, &mut slots).is_none() {
            return PatternOutcome::NoMatch;
        }
        match slots.map(|slot| slot.map(|at| at.get())) {
            [Some(from), Some(to)] if from == to && !subject.is_char_boundary(to) => {
                start = to + 1;
            }
            _ => return PatternOutcome::Match,
        }
    }
}

/// Charges, parses and builds a pattern seen for the first time, adding the NFA bytes it uses
/// up to `nfa_bytes`; the outcome is kept as the pattern's entry.
fn first_sight(
    nfa_bytes: &mut usize,
    pattern: &str,
    bounds: &EvalBounds,
    visits: &mut u64,
) -> Entry {
    let charge = COMPILE_VISITS
        .saturating_add((pattern.len() as u64).saturating_mul(COMPILE_VISITS_PER_BYTE));
    *visits = visits.saturating_add(charge);
    if *visits > bounds.visits {
        return Entry::Refused(BUDGET);
    }
    let limits = Limits {
        bytes_max: bounds.pattern_bytes_max,
        depth_max: bounds.pattern_depth_max,
    };
    let unused = NFA_BYTES_MAX.saturating_sub(*nfa_bytes);
    // Parse and build recurse on top of the validator's own recursion.
    crate::script::on_engine_stack(|| {
        let hir = match ecma::parse(pattern, limits) {
            Ok(hir) => hir,
            Err(refusal) => return Entry::Refused(refusal.reason()),
        };
        if unused == 0 {
            return Entry::Refused(Refusal::TooLarge.reason());
        }
        // A refused build is charged its whole limit, so repeated near-misses use up the cap.
        let limit = NFA_SIZE_LIMIT.min(unused);
        // Without UTF-8 mode the engine never re-searches past split empty matches unseen;
        // `search` does that under the charge.
        let built = thompson::Compiler::new()
            .configure(
                thompson::Config::new()
                    .nfa_size_limit(Some(limit))
                    .utf8(false),
            )
            .build_from_hir(&hir);
        let Ok(nfa) = built else {
            *nfa_bytes += limit;
            return Entry::Refused(Refusal::TooLarge.reason());
        };
        *nfa_bytes += nfa.memory_usage().min(unused);
        let weight = weight(&nfa);
        match PikeVM::new_from_nfa(nfa) {
            Ok(vm) => Entry::Built { vm, weight },
            Err(_) => Entry::Refused(Refusal::TooLarge.reason()),
        }
    })
}

/// Sparse states count their transitions, unions their alternates, any other state 1.
fn weight(nfa: &thompson::NFA) -> u64 {
    nfa.states()
        .iter()
        .map(|state| match state {
            thompson::State::Sparse(t) => t.transitions.len().max(1) as u64,
            thompson::State::Union { alternates } => alternates.len().max(1) as u64,
            _ => 1,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::ecma::{self, Limits, Refusal};
    use PatternOutcome::{Match, NoMatch, Skipped};
    use regex_automata::nfa::thompson;

    const BOUNDS: EvalBounds = EvalBounds::DEFAULT;

    fn compile_charge(pattern: &str) -> u64 {
        COMPILE_VISITS + pattern.len() as u64 * COMPILE_VISITS_PER_BYTE
    }

    fn nfa_of(pattern: &str) -> thompson::NFA {
        let hir = ecma::parse(
            pattern,
            Limits {
                bytes_max: usize::MAX,
                depth_max: 64,
            },
        )
        .expect("parses");
        thompson::Compiler::new()
            .configure(
                thompson::Config::new()
                    .nfa_size_limit(Some(4 << 20))
                    .utf8(false),
            )
            .build_from_hir(&hir)
            .expect("builds")
    }

    #[test]
    fn an_admitted_build_uses_up_its_size() {
        let (mut p, mut v) = (Patterns::default(), 0);
        assert_eq!(p.test("^ab", "abc", &BOUNDS, &mut v), Match);
        assert_eq!(p.nfa_bytes, nfa_of("^ab").memory_usage());
        assert_eq!(
            v,
            compile_charge("^ab") + CALL_VISITS + weight(&nfa_of("^ab")) * 4 / UNITS_PER_VISIT
        );
    }

    #[test]
    fn one_cache_serves_every_pattern_in_turn() {
        let (mut p, mut v) = (Patterns::default(), 0);
        for _ in 0..3 {
            assert_eq!(p.test("^a$", "a", &BOUNDS, &mut v), Match);
            assert_eq!(p.test("^(?:bb)+$", "bbbb", &BOUNDS, &mut v), Match);
            assert_eq!(p.test("^a$", "bbbb", &BOUNDS, &mut v), NoMatch);
        }
    }

    #[test]
    fn refusals_come_in_order_and_a_refused_entry_is_never_charged_again() {
        let (mut p, mut v) = (Patterns::default(), 0);
        let long = "a".repeat(BOUNDS.pattern_bytes_max + 1);
        assert_eq!(
            p.test(&long, "a", &BOUNDS, &mut v),
            Skipped(Refusal::TooLong.reason())
        );
        assert_eq!(v, 0, "a pattern too long is refused before the charge");
        assert!(p.table.is_empty(), "and keeps no entry");
        let tight = EvalBounds {
            visits: compile_charge("(?=a)") - 1,
            ..EvalBounds::DEFAULT
        };
        let (mut q, mut w) = (Patterns::default(), 0);
        assert_eq!(
            q.test("(?=a)", "a", &tight, &mut w),
            Skipped(BUDGET),
            "the charge precedes the parse"
        );
        let unsupported = Skipped(Refusal::Unsupported.reason());
        let (mut r, mut u) = (Patterns::default(), 0);
        assert_eq!(r.test("(?=a)", "a", &BOUNDS, &mut u), unsupported);
        assert_eq!(r.test("(?=a)", "a", &BOUNDS, &mut u), unsupported);
        assert_eq!(u, compile_charge("(?=a)"), "kept and charged once");
        let deep = format!("{}a{}", "(".repeat(65), ")".repeat(65));
        let cases = [
            ("a{", Refusal::Invalid),
            (deep.as_str(), Refusal::TooDeep),
            ("a{4294967296}", Refusal::TooLarge),
        ];
        for (pattern, refusal) in cases {
            assert_eq!(
                r.test(pattern, "a", &BOUNDS, &mut u),
                Skipped(refusal.reason()),
                "{pattern}"
            );
        }
    }

    #[test]
    fn a_1_mb_pattern_is_refused_every_time_without_an_entry() {
        let (mut p, mut v) = (Patterns::default(), 0);
        let huge = "a".repeat(1 << 20);
        for _ in 0..1000 {
            assert_eq!(
                p.test(&huge, "a", &BOUNDS, &mut v),
                Skipped(Refusal::TooLong.reason())
            );
        }
        assert!(p.table.is_empty());
        assert_eq!(v, 0);
        assert_eq!(
            p.test("^a$", "a", &BOUNDS, &mut v),
            Match,
            "it never used up a table slot"
        );
    }

    #[test]
    fn a_17th_distinct_pattern_is_skipped_uncharged_and_the_first_16_stay() {
        let (mut p, mut v) = (Patterns::default(), 0);
        for i in 0..PATTERNS_MAX {
            assert_eq!(
                p.test(&format!("^p{i}$"), &format!("p{i}"), &BOUNDS, &mut v),
                Match
            );
        }
        let before = v;
        assert_eq!(p.test("^p16$", "p16", &BOUNDS, &mut v), Skipped(TOO_MANY));
        assert_eq!(v, before);
        assert_eq!(p.test("^p0$", "p0", &BOUNDS, &mut v), Match);
    }

    #[test]
    fn the_body_nfa_bytes_cap_skips_later_patterns_unbuilt() {
        let (mut p, mut v) = (Patterns::default(), 0);
        let large = Skipped(Refusal::TooLarge.reason());
        assert_eq!(p.test(r"\S{4000}", "a", &BOUNDS, &mut v), large);
        assert_eq!(
            p.nfa_bytes,
            NFA_SIZE_LIMIT.min(NFA_BYTES_MAX),
            "a refused build uses up its limit"
        );
        assert_eq!(p.test(r"\S{4001}", "a", &BOUNDS, &mut v), large);
        assert_eq!(p.nfa_bytes, NFA_BYTES_MAX);
        assert_eq!(
            p.test("a", "a", &BOUNDS, &mut v),
            large,
            "nothing left to build with"
        );
        assert_eq!(p.nfa_bytes, NFA_BYTES_MAX);
    }

    #[test]
    fn weights_are_pinned() {
        let words: Vec<String> = (0..500).map(|i| format!("word{i}x")).collect();
        let alternation = format!("^(?:{})$", words.join("|"));
        let semver = r"^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-(?:(?:0|[1-9][0-9]*|[0-9]*[a-zA-Z\-][0-9a-zA-Z\-]*)(?:\.(?:0|[1-9][0-9]*|[0-9]*[a-zA-Z\-][0-9a-zA-Z\-]*))*))?(?:\+(?:[0-9a-zA-Z\-]+(?:\.[0-9a-zA-Z\-]+)*))?$";
        let cases = [
            (
                "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$",
                105,
            ),
            (
                r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+\-]\d{2}:\d{2})$",
                37,
            ),
            (r"^[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}$", 25),
            (semver, 74),
            (alternation.as_str(), 1009),
            (r"^.{1,255}$", 6379),
            (r"^.{1,1024}$", 25_614),
        ];
        for (pattern, want) in cases {
            assert_eq!(weight(&nfa_of(pattern)), want, "{pattern}");
        }
    }

    #[test]
    fn every_call_pays_its_lookup_by_pattern_length() {
        let (mut p, mut v) = (Patterns::default(), 0);
        let long = format!("(?={})", "a".repeat(7995));
        let lookup = long.len() as u64 / LOOKUP_BYTES_PER_VISIT;
        assert_eq!(lookup, 7);
        assert_eq!(
            p.test(&long, "a", &BOUNDS, &mut v),
            Skipped(Refusal::Unsupported.reason())
        );
        assert_eq!(v, lookup + compile_charge(&long));
        assert_eq!(
            p.test(&long, "a", &BOUNDS, &mut v),
            Skipped(Refusal::Unsupported.reason())
        );
        assert_eq!(
            v,
            2 * lookup + compile_charge(&long),
            "a repeat pays the lookup only"
        );
    }

    #[test]
    fn a_first_call_pays_the_compile_and_every_call_its_work() {
        let (mut p, mut v) = (Patterns::default(), 0);
        let call = CALL_VISITS + weight(&nfa_of("^ab")) * 4 / UNITS_PER_VISIT;
        assert_eq!(p.test("^ab", "abc", &BOUNDS, &mut v), Match);
        assert_eq!(v, compile_charge("^ab") + call);
        assert_eq!(
            p.test("^ab", "xab", &BOUNDS, &mut v),
            NoMatch,
            "unanchored, but ^ holds"
        );
        assert_eq!(
            v,
            compile_charge("^ab") + 2 * call,
            "a second call pays no compile"
        );
    }

    #[test]
    fn work_over_the_cap_is_refused_unrun_and_uncharged() {
        let a64 = "a".repeat(65_536);
        let ab64: String = (0..65_536)
            .map(|i| if i % 3 == 0 { 'a' } else { 'b' })
            .collect();
        let boundaries = format!("(?:{}a)+!", r"\B".repeat(500));
        for (pattern, subject) in [
            (boundaries.as_str(), a64.as_str()),
            (r"[ab]*a[ab]{8000}c", ab64.as_str()),
        ] {
            let (mut p, mut v) = (Patterns::default(), 0);
            assert_eq!(
                p.test(pattern, subject, &BOUNDS, &mut v),
                Skipped(WORK),
                "{pattern}"
            );
            assert_eq!(
                v,
                compile_charge(pattern) + pattern.len() as u64 / LOOKUP_BYTES_PER_VISIT,
                "only the lookup and compile"
            );
        }
    }

    #[test]
    fn the_four_slow_patterns_are_checked_on_1_kib() {
        let s = format!("{}!", "a".repeat(1024));
        let cases = [
            ("(a+)+$", NoMatch),
            ("(a|aa)+$", NoMatch),
            ("(.*a){20}", Match),
            (r"^(\w+\s?)*$", NoMatch),
        ];
        for (pattern, want) in cases {
            let (mut p, mut v) = (Patterns::default(), 0);
            assert_eq!(p.test(pattern, &s, &BOUNDS, &mut v), want, "{pattern}");
        }
    }

    #[test]
    fn a_call_past_the_budget_is_charged_then_refused_unrun() {
        let s = "a".repeat(1024);
        let call = CALL_VISITS + weight(&nfa_of("^a+$")) * 1025 / UNITS_PER_VISIT;
        let tight = EvalBounds {
            visits: compile_charge("^a+$") + call,
            ..EvalBounds::DEFAULT
        };
        let (mut p, mut v) = (Patterns::default(), 0);
        assert_eq!(p.test("^a+$", &s, &tight, &mut v), Match);
        assert_eq!(p.test("^a+$", &s, &tight, &mut v), Skipped(BUDGET));
        assert_eq!(v, compile_charge("^a+$") + 2 * call);
    }

    #[test]
    fn empty_matches_inside_a_code_point_are_searched_past_under_the_charge() {
        let s = "aé".repeat(16_000);
        let pattern = r"a[^!]*!|\B";
        let (mut p, mut v) = (Patterns::default(), 0);
        let started = std::time::Instant::now();
        assert_eq!(p.test(pattern, &s, &BOUNDS, &mut v), Skipped(WORK));
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
        assert!(v <= BOUNDS.visits);
    }

    #[test]
    fn empty_matches_hold_only_at_code_point_boundaries() {
        let cases = [
            (r"\B|😀", "a😀b".to_owned(), Match),
            (r"\B", "aéa".to_owned(), NoMatch),
            (r"\B", "aé".repeat(3), Match),
            (r"\B", format!("{}a", "aé".repeat(3)), NoMatch),
            (r"\B", "é".to_owned(), Match),
        ];
        for (pattern, subject, want) in cases {
            let (mut p, mut v) = (Patterns::default(), 0);
            assert_eq!(
                p.test(pattern, &subject, &BOUNDS, &mut v),
                want,
                "{pattern} on {subject:?}"
            );
        }
    }
}
