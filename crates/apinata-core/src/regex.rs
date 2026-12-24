//! Regular expressions from outside Apinata, searched within limits on work, memory and pattern
//! length. A caller makes one [`RegexPool`] for the texts it checks together and takes a grant
//! from it for each text. A limit that ends a search is an error, never "no match".

use std::ops::Range;

use regress::{Exhausted, SearchLimits};

/// The longest pattern that is compiled, in UTF-16 units.
pub const REGEX_PATTERN_MAX_UNITS: usize = 4096;
/// The fuel a text is granted for each of its units, between the minimum and the maximum.
pub const REGEX_FUEL_PER_UNIT: u64 = 32;
/// The least fuel a text is granted, however short it is.
pub const REGEX_FUEL_MIN: u64 = 20_000_000;
/// The most fuel a text is granted, however long it is.
pub const REGEX_FUEL_MAX: u64 = 200_000_000;
/// The fuel a new [`RegexPool`] holds for all its texts together.
pub const REGEX_FUEL_TOTAL: u64 = 400_000_000;
/// The most backtrack entries one search may reserve.
pub const REGEX_STACK_ENTRIES: usize = 2_097_152;

/// Why a pattern was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RegexError {
    /// The pattern is over [`REGEX_PATTERN_MAX_UNITS`]; it was not parsed.
    #[error("the pattern is longer than {REGEX_PATTERN_MAX_UNITS} characters")]
    TooLong,
    /// The pattern does not compile. The text can quote a character or a group name of the
    /// pattern, so show it only to whoever wrote the pattern.
    #[error("{0}")]
    Invalid(String),
}

/// Which limit ended a search; whether the pattern matches is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TooCostly {
    /// The text's own grant ran out.
    #[error("the pattern needs more work than the limit for one text allows")]
    Subject,
    /// The pool ran out before the text had its full grant.
    #[error("the pattern searches used up their shared work limit")]
    Total,
    /// The search needed more than [`REGEX_STACK_ENTRIES`], or memory could not be had.
    #[error("the pattern needs more memory than the limit allows")]
    Memory,
}

/// The fuel that a group of texts shares.
#[derive(Debug)]
#[non_exhaustive]
pub struct RegexPool {
    left: u64,
}

impl Default for RegexPool {
    fn default() -> Self {
        Self::new()
    }
}

impl RegexPool {
    /// A pool of [`REGEX_FUEL_TOTAL`].
    pub fn new() -> RegexPool {
        Self::with_total(REGEX_FUEL_TOTAL)
    }

    pub(crate) fn with_total(total: u64) -> RegexPool {
        RegexPool { left: total }
    }

    /// The grant for one text of `units`: its share, or what the pool still holds if that is
    /// less. All searches of the text spend from it. `units` counts UTF-16 units for the text an
    /// assertion checks, and bytes for any other text.
    pub fn subject(&mut self, units: usize) -> SubjectFuel<'_> {
        let share = REGEX_FUEL_PER_UNIT
            .saturating_mul(units as u64)
            .clamp(REGEX_FUEL_MIN, REGEX_FUEL_MAX);
        SubjectFuel {
            left: share.min(self.left),
            cut: share > self.left,
            pool: self,
        }
    }

    /// Whether nothing is left, so every further search ends as [`TooCostly::Total`].
    pub fn is_empty(&self) -> bool {
        self.left == 0
    }
}

/// The fuel one text may still spend, taken from its [`RegexPool`].
#[derive(Debug)]
#[non_exhaustive]
pub struct SubjectFuel<'a> {
    pool: &'a mut RegexPool,
    left: u64,
    /// The pool held less than the text's full share.
    cut: bool,
}

impl SubjectFuel<'_> {
    /// Runs one search within what is left. Every search goes through here, so none can run
    /// without the stack limit or leave its fuel unpaid.
    fn run<T>(
        &mut self,
        search: impl FnOnce(&mut SearchLimits) -> Result<T, Exhausted>,
    ) -> Result<T, TooCostly> {
        let mut limits = SearchLimits {
            fuel: self.left,
            stack: REGEX_STACK_ENTRIES,
        };
        let found = search(&mut limits);
        self.pool.left -= self.left - limits.fuel;
        self.left = limits.fuel;
        found.map_err(|exhausted| match exhausted {
            Exhausted::Stack => TooCostly::Memory,
            Exhausted::Fuel if self.cut => TooCostly::Total,
            Exhausted::Fuel => TooCostly::Subject,
        })
    }
}

/// A compiled pattern that is only searched within limits.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct BoundedRegex {
    re: regress::Regex,
}

impl BoundedRegex {
    /// Compiles `pattern`, an ECMAScript regular expression.
    ///
    /// # Errors
    ///
    /// [`RegexError::TooLong`] for a pattern over the length limit, valid or not, and
    /// [`RegexError::Invalid`] for one that does not compile.
    pub fn new(pattern: &str, case_insensitive: bool) -> Result<BoundedRegex, RegexError> {
        // Parsing is part of the work the length limit bounds, so the count comes first.
        if pattern.encode_utf16().count() > REGEX_PATTERN_MAX_UNITS {
            return Err(RegexError::TooLong);
        }
        let flags = if case_insensitive { "i" } else { "" };
        regress::Regex::with_flags(pattern, flags)
            .map(|re| BoundedRegex { re })
            .map_err(|e| RegexError::Invalid(e.to_string()))
    }

    /// The bytes of the first match at or after byte `start`. A `start` inside a character
    /// counts as the next one, and a `start` past the end finds nothing. A caller that goes on
    /// after an empty match starts one character past it, or it finds the same match again.
    ///
    /// # Errors
    ///
    /// [`TooCostly`] when a limit ended the search, so the answer is unknown.
    pub fn find_at(
        &self,
        text: &str,
        start: usize,
        fuel: &mut SubjectFuel<'_>,
    ) -> Result<Option<Range<usize>>, TooCostly> {
        let found = self.find_match_at(text, start, fuel)?;
        Ok(found.map(|m| m.range()))
    }

    /// [`find_at`](Self::find_at) with the match's groups.
    pub(crate) fn find_match_at(
        &self,
        text: &str,
        start: usize,
        fuel: &mut SubjectFuel<'_>,
    ) -> Result<Option<regress::Match>, TooCostly> {
        // Rounding would bring a start past the end back to it, where an empty match is found
        // again for ever.
        if start > text.len() {
            return Ok(None);
        }
        let start = text.ceil_char_boundary(start);
        fuel.run(|limits| self.re.find_from_limited(text, start, limits))
    }

    /// Whether the pattern matches anywhere in UTF-16 `units`.
    #[cfg_attr(not(test), expect(dead_code, reason = "assertions move to it next"))]
    pub(crate) fn test_units(
        &self,
        units: &[u16],
        fuel: &mut SubjectFuel<'_>,
    ) -> Result<bool, TooCostly> {
        fuel.run(|limits| self.re.find_from_ucs2_limited(units, 0, limits))
            .map(|found| found.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn re(pattern: &str) -> BoundedRegex {
        BoundedRegex::new(pattern, false).unwrap()
    }

    /// The answer for `text` as UTF-16 with `total` in the pool, and the fuel it spent.
    fn spend(pattern: &str, text: &str, total: u64) -> (Result<bool, TooCostly>, u64) {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut pool = RegexPool::with_total(total);
        let answer = re(pattern).test_units(&units, &mut pool.subject(units.len()));
        (answer, total - pool.left)
    }

    #[test]
    fn a_subject_gets_its_share_or_what_the_pool_holds() {
        for (units, want) in [
            (0, REGEX_FUEL_MIN),
            (625_000, REGEX_FUEL_MIN),
            (1_000_000, 32_000_000),
            (6_250_000, REGEX_FUEL_MAX),
            (usize::MAX, REGEX_FUEL_MAX),
        ] {
            assert_eq!(RegexPool::new().subject(units).left, want, "{units}");
        }
        assert_eq!(RegexPool::with_total(7).subject(0).left, 7);
        assert_eq!(RegexPool::default().left, REGEX_FUEL_TOTAL);
    }

    #[test]
    fn which_limit_ran_out_is_told_apart() {
        let hostile = "a".repeat(30) + "!";
        let own = spend("(a+)+$", &hostile, REGEX_FUEL_TOTAL);
        assert_eq!(own, (Err(TooCostly::Subject), REGEX_FUEL_MIN));
        // A pool that holds exactly the subject's share did not cut it.
        let own = spend("(a+)+$", &hostile, REGEX_FUEL_MIN);
        assert_eq!(own, (Err(TooCostly::Subject), REGEX_FUEL_MIN));
        let shared = spend("(a+)+$", &hostile, REGEX_FUEL_MIN - 1);
        assert_eq!(shared, (Err(TooCostly::Total), REGEX_FUEL_MIN - 1));
    }

    #[test]
    fn each_limit_says_what_ran_out() {
        let texts =
            [TooCostly::Subject, TooCostly::Total, TooCostly::Memory].map(|e| e.to_string());
        assert_eq!(
            texts,
            [
                "the pattern needs more work than the limit for one text allows",
                "the pattern searches used up their shared work limit",
                "the pattern needs more memory than the limit allows",
            ]
        );
    }

    // The largest subject this pattern answers pins the stack limit from both sides. An
    // unlimited stack would answer both, and abort the process when memory is refused.
    #[test]
    fn every_search_carries_the_stack_limit() {
        let text = "a".repeat(699_050);
        let (fits, _) = spend("^(?:a|b)*$", &text[1..], REGEX_FUEL_TOTAL);
        assert_eq!(fits, Ok(true));
        let (over, _) = spend("^(?:a|b)*$", &text, REGEX_FUEL_TOTAL);
        assert_eq!(over, Err(TooCostly::Memory));
        let mut pool = RegexPool::new();
        let over = re("^(?:a|b)*$").find_at(&text, 0, &mut pool.subject(text.len()));
        assert_eq!(over, Err(TooCostly::Memory));
    }

    #[test]
    fn the_searches_of_a_subject_share_its_fuel_and_subjects_share_the_pool() {
        let mut pool = RegexPool::with_total(100);
        let a = re("a");
        let mut fuel = pool.subject(3);
        // 8 for the call and 2 for each try that finds the letter at once.
        assert_eq!(a.find_at("aaa", 0, &mut fuel), Ok(Some(0..1)));
        assert_eq!(a.find_at("aaa", 1, &mut fuel), Ok(Some(1..2)));
        assert_eq!(fuel.left, 80);
        assert_eq!(pool.left, 80);
        for _ in 0..8 {
            assert_eq!(a.find_at("a", 0, &mut pool.subject(1)), Ok(Some(0..1)));
        }
        assert!(pool.is_empty());
        let none = a.find_at("a", 0, &mut pool.subject(1));
        assert_eq!(none, Err(TooCostly::Total));
    }

    #[test]
    fn a_start_inside_a_character_or_past_the_end_is_safe() {
        let mut pool = RegexPool::new();
        let mut fuel = pool.subject(6);
        let text = "é😀";
        let any = re("[^]*");
        for (start, want) in [
            (0, Some(0..6)),
            (1, Some(2..6)),
            (2, Some(2..6)),
            (3, Some(6..6)),
            (5, Some(6..6)),
            (6, Some(6..6)),
            (7, None),
            (usize::MAX, None),
        ] {
            assert_eq!(any.find_at(text, start, &mut fuel), Ok(want), "{start}");
        }
    }

    #[test]
    fn a_pattern_has_a_length_limit_in_utf16_units() {
        for (fits, over) in [
            ("a".repeat(4096), "a".repeat(4097)),
            ("é".repeat(4096), "é".repeat(4097)),
            ("😀".repeat(2048), "😀".repeat(2048) + "a"),
        ] {
            assert!(BoundedRegex::new(&fits, false).is_ok());
            let refused = BoundedRegex::new(&over, false).unwrap_err();
            assert_eq!(refused, RegexError::TooLong);
        }
        // Too long comes before invalid.
        let refused = BoundedRegex::new(&"(".repeat(4097), false).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "the pattern is longer than 4096 characters"
        );
        let invalid = BoundedRegex::new("(", false).unwrap_err();
        assert!(matches!(invalid, RegexError::Invalid(m) if !m.is_empty()));
    }

    #[test]
    fn case_is_ignored_only_when_asked() {
        let mut pool = RegexPool::new();
        let mut find = |i| {
            let re = BoundedRegex::new("B", i).unwrap();
            re.find_at("abc", 0, &mut pool.subject(3)).unwrap()
        };
        assert_eq!((find(false), find(true)), (None, Some(1..2)));
    }

    #[test]
    fn each_hostile_pattern_costs_what_it_did() {
        let a30 = "a".repeat(30) + "!";
        let a1000 = "a".repeat(1000);
        let table = [
            (
                "(a+)+$",
                a30.as_str(),
                Err(TooCostly::Subject),
                REGEX_FUEL_MIN,
            ),
            ("(?:a|a)*$", &a30, Err(TooCostly::Subject), REGEX_FUEL_MIN),
            ("(a*)*b", &a30, Err(TooCostly::Subject), REGEX_FUEL_MIN),
            (
                "(?!(?:a+)+$)b",
                &a30,
                Err(TooCostly::Subject),
                REGEX_FUEL_MIN,
            ),
            (
                "(?<=^b(?:a+)+)!",
                &a30,
                Err(TooCostly::Subject),
                REGEX_FUEL_MIN,
            ),
            ("a{2000000}", &a1000, Ok(false), 502_510),
            ("[^]*\"total\"", &a1000, Ok(false), 1_004_011),
            ("(?!(?:a|b)*$)", &a1000, Ok(false), 2_013_020),
            (r"^(a*)\1\1b", &a1000, Ok(false), 338_183),
            (r"a*a*a*b", &a1000, Err(TooCostly::Subject), REGEX_FUEL_MIN),
        ];
        let got = table.map(|(p, text, ..)| {
            let (answer, spent) = spend(p, text, REGEX_FUEL_TOTAL);
            (p, answer, spent)
        });
        assert_eq!(got, table.map(|(p, _, answer, spent)| (p, answer, spent)));
    }
}
