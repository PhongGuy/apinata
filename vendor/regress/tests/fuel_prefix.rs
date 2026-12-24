//! FUEL: built without `utf16`, a search over UTF-8 jumps to where a match can start, and pays
//! for the bytes it skips. Apinata builds with `utf16`, where this path does not exist.
#![cfg(not(feature = "utf16"))]
use regress::{Exhausted, Regex, SearchLimits};

/// Whether `ab` is found in `subject`, if the search got to an answer, and the fuel it spent.
fn spend(subject: &str, fuel: u64) -> (Result<bool, Exhausted>, u64) {
    let mut limits = SearchLimits {
        fuel,
        stack: 1 << 21,
    };
    let found = Regex::new("ab")
        .unwrap()
        .find_from_limited(subject, 0, &mut limits);
    (found.map(|m| m.is_some()), fuel - limits.fuel)
}

#[test]
fn a_jump_to_the_first_candidate_is_charged_found_or_not() {
    let gap = "-".repeat(1_000);
    let (_, near) = spend("ab", 5_000);
    assert_eq!(
        spend(&(gap.clone() + "ab"), 5_000),
        (Ok(true), near + 1_000)
    );
    // 8 for the call; no place to start was found, so nothing else ran.
    assert_eq!(spend(&gap, 5_000), (Ok(false), 1_008));
    assert_eq!(spend(&gap, 1_007), (Err(Exhausted::Fuel), 1_007));
}
