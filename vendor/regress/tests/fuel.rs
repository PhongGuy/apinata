//! FUEL: the limited API's own contract. Every assertion is on fuel, never on a clock.
#![cfg(feature = "utf16")]
use regress::{Exhausted, Regex, SearchLimits};
use std::ops::Range;

type Answer = Result<Option<Range<usize>>, Exhausted>;

const AMPLE: SearchLimits = SearchLimits {
    fuel: 1 << 40,
    stack: 1 << 21,
};

/// One search from the start under `limits`: its answer and the fuel it spent. It runs over
/// UTF-8 and over UCS-2; subjects are ASCII, so both must agree on everything.
fn search(re: &Regex, subject: &str, limits: SearchLimits) -> (Answer, u64) {
    let mut left = limits;
    let found = re.find_from_limited(subject, 0, &mut left);
    let utf8 = (found.map(|m| m.map(|m| m.range())), limits.fuel - left.fuel);
    let units: Vec<u16> = subject.encode_utf16().collect();
    let mut left = limits;
    let found = re.find_from_ucs2_limited(&units, 0, &mut left);
    let ucs2 = (found.map(|m| m.map(|m| m.range())), limits.fuel - left.fuel);
    assert_eq!(utf8, ucs2, "UTF-8 and UCS-2 disagree");
    utf8
}

/// The answer and the fuel spent with `fuel` to spend and the whole stack.
fn spend(pattern: &str, flags: &str, subject: &str, fuel: u64) -> (Answer, u64) {
    let re = Regex::with_flags(pattern, flags).unwrap();
    search(&re, subject, SearchLimits { fuel, ..AMPLE })
}

/// The fuel a search needs to answer.
fn need(pattern: &str, flags: &str, subject: &str) -> u64 {
    let (answer, spent) = spend(pattern, flags, subject, AMPLE.fuel);
    assert!(answer.is_ok(), "{pattern} on {subject}: {answer:?}");
    spent
}

#[test]
fn the_answer_is_the_first_match_the_iterator_yields_from_the_start_given() {
    let (re, text) = (Regex::new("a|(?=b)").unwrap(), "xéabab");
    for start in [0, 1, 3, 4, 5, 6, 7, 99] {
        let want = re.find_from(text, start).next().map(|m| m.range());
        let got = re.find_from_limited(text, start, &mut AMPLE.clone());
        assert_eq!(got.unwrap().map(|m| m.range()), want, "from {start}");
    }
}

#[test]
fn a_call_that_cannot_be_paid_for_tries_nothing() {
    // 8 for the call, and one for each loop and group the matcher allocates.
    assert_eq!(spend("a", "", "a", 7), (Err(Exhausted::Fuel), 7));
    assert_eq!(spend("(a)(b)", "", "ab", 9), (Err(Exhausted::Fuel), 9));
    assert_eq!(spend("(?:ab)*", "", "ab", 8), (Err(Exhausted::Fuel), 8));
}

#[test]
fn a_match_that_cannot_be_paid_for_is_not_returned() {
    // The call takes 9; the match copies one group and one name for 5 more.
    assert_eq!(spend("(?<n>a)", "", "a", 13), (Err(Exhausted::Fuel), 13));
    assert_eq!(need("(?<n>a)", "", "a"), need("(a)", "", "a") + 4);
}

#[test]
fn running_out_is_an_error_with_a_message() {
    let error: Box<dyn std::error::Error> = Box::new(Exhausted::Fuel);
    assert_eq!(error.to_string(), "the search ran out of fuel");
    let stack = Exhausted::Stack.to_string();
    assert_eq!(stack, "the search ran out of backtrack stack");
}
