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

/// The inside of a class of sixteen ranges past ASCII: a binary search, so its weight is
/// 1 + floor(log2(16)) / 2 = 3.
fn sixteen_ranges() -> String {
    let apart = (0..16).map(|i| char::from_u32(0x4e00 + 2 * i));
    apart.collect::<Option<String>>().unwrap()
}

#[test]
fn every_instruction_costs_one_unit_and_a_class_or_backreference_more() {
    let class = format!("[{}]", sixteen_ranges());
    let table = [
        // 8 for the call, then a unit for each instruction tried, the last a success.
        ("a", "", "a", 8 + 2),
        ("a", "", "bbba", 8 + 5),
        ("a", "", "bbbb", 8 + 5),
        ("ab|ac", "", "ac", 8 + 6),
        ("(?:ab)*", "", "abab", 9 + 9),
        ("(a)(b)", "", "ab", 10 + 7 + 2),
        // Five places to start, each one lookup in a class of weight 3.
        (class.as_str(), "", "aaaa", 8 + 5 * 3),
        // The reference compares two characters, at three times the price with `i`.
        (r"(ab)\1", "", "abab", 9 + 6 + 2 + 1),
        (r"(ab)\1", "i", "abAB", 9 + 6 + 2 * 3 + 1),
        // One character is left for it to compare; three more starts follow.
        (r"(ab)\1", "", "aba", 9 + 5 + 1 + 7),
    ];
    for (pattern, flags, subject, want) in table {
        let spent = need(pattern, flags, subject);
        assert_eq!(spent, want, "{pattern} /{flags} on {subject}");
    }
}

#[test]
fn a_pattern_that_backtracks_forever_spends_exactly_its_budget() {
    let subject = "a".repeat(30) + "!";
    for pattern in ["(a+)+$", "(?:a|a)*$", "(a*)*b"] {
        for fuel in [1_000, 100_000, 1_000_000] {
            let got = spend(pattern, "", &subject, fuel);
            assert_eq!(got, (Err(Exhausted::Fuel), fuel), "{pattern}");
        }
    }
}

#[test]
fn a_scan_costs_the_characters_it_tried_times_the_class_weight() {
    let class = format!("[^{}]*", sixteen_ranges());
    let table = [
        // Ten for the call, the loop and the end; five characters match and one fails.
        ("a*", "", "aaaaa!", 10 + 6),
        ("a*", "", "aaaaa", 10 + 6),
        (class.as_str(), "", "aaaaa", 10 + 6 * 3),
        // The lazy loop scans ahead once, then the `!` is tried at six places.
        ("a*?!", "", "aaaaa!", 8 + 1 + 6 + 6 + 1),
        // Up to five repeats are unrolled into plain instructions; seven are a loop.
        ("a{7}", "", "aaaaaaaa", 10 + 7),
        // It falls short at every start: 4, 3, 2 and 1 characters tried.
        ("a{7}", "", "aaa", 8 + 4 + 10),
    ];
    for (pattern, flags, subject, want) in table {
        let spent = need(pattern, flags, subject);
        assert_eq!(spent, want, "{pattern} /{flags} on {subject}");
    }
}

#[test]
fn a_scan_that_fails_short_of_its_minimum_is_charged() {
    let subject = "a".repeat(10_000);
    for pattern in [
        "a{2000000}",
        r"[\s\S]{2000000}",
        "a{2000000,}?",
        "(?<=a{2000000})",
        "(?!a{2000000})b",
    ] {
        for flags in ["", "i"] {
            let got = spend(pattern, flags, &subject, 500_000);
            assert_eq!(got, (Err(Exhausted::Fuel), 500_000), "{pattern} /{flags}");
        }
    }
}

#[test]
fn a_lookaround_costs_four_and_its_groups_beside_its_body() {
    let table = [
        // 8 for the call, 5 to enter, the body with its own end, and the pattern's end.
        ("(?=a)", "", "a", 8 + 5 + 2 + 1),
        ("(?!a)", "", "b", 8 + 5 + 1 + 1),
        // Two groups: in the setup, in the entry and in the match.
        ("(?=(a)(b))", "", "ab", 10 + 7 + 7 + 1 + 2),
        // Nothing lies behind the first start, so it fails after 6.
        ("(?<=a)b", "", "ab", 8 + 6 + 7 + 2),
        ("(?<!a)b", "", "b", 8 + 6 + 2),
        // A scan backwards: starts 0 to 6 fall short after 1 to 7 characters, the eighth fits.
        ("(?<=a{7})!", "", "aaaaaaa!", 8 + 7 * 6 + 28 + 16),
    ];
    for (pattern, flags, subject, want) in table {
        let spent = need(pattern, flags, subject);
        assert_eq!(spent, want, "{pattern} /{flags} on {subject}");
    }
}

#[test]
fn a_lookaround_that_runs_out_gives_no_answer() {
    let subject = "x".to_owned() + &"a".repeat(30) + "!";
    for pattern in [
        "(?=(a+)+$)",
        "x(?!(a+)+$)",
        "(?<=^(a+)+)!",
        "(?<!^(a+)+)!",
        "x(?!(?=(a+)+$))",
        "x(?=(?!(a+)+$))",
    ] {
        let got = spend(pattern, "", &subject, 100_000);
        assert_eq!(got, (Err(Exhausted::Fuel), 100_000), "{pattern}");
    }
}

/// Searches with a small need, each kind of charge and lookaround among them.
const SMALL: [(&str, &str, &str); 16] = [
    ("(a+)+$", "", "aaaaaa!"),
    ("(?!(a+)+$)a", "", "aaaaaa!"),
    ("(?!(a+)+!)a", "", "aaaaaa!"),
    ("(?=(a+)+$)a", "", "aaaaaa!"),
    ("(?=(a+)+!)a", "", "aaaaaa!"),
    ("(?<=^(a+)+)!", "", "aaaaaa!"),
    ("(?<!^(a+)+)!", "", "xaaaa!"),
    ("(?<!(a+)+)!", "", "xaaaa!"),
    ("a(?!(?=(a|b)*!))", "", "abab!"),
    ("a{9}", "", "aaaaaa"),
    ("a{2,4}?b", "", "aaaaab"),
    ("(?!a{9})a", "", "aaaaaa"),
    (r"(\w+)-\1", "i", "abc-ABC"),
    ("(?<y>a|b)*$", "", "abab"),
    ("(?:a|b)*c", "", "ababab"),
    ("^", "", ""),
];

#[test]
fn no_fuel_limit_turns_running_out_into_an_answer() {
    for (pattern, flags, subject) in SMALL {
        let re = Regex::with_flags(pattern, flags).unwrap();
        let truth = re.find(subject).map(|m| m.range());
        let need = need(pattern, flags, subject);
        for fuel in 0..need {
            let got = spend(pattern, flags, subject, fuel);
            assert_eq!(got, (Err(Exhausted::Fuel), fuel), "{pattern} with {fuel}");
        }
        let got = spend(pattern, flags, subject, need);
        assert_eq!(got, (Ok(truth), need), "{pattern}");
    }
}
