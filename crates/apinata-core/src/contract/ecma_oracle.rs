//! Differential tests of the `pattern` parser against the JavaScript engine core ships, used as
//! an oracle only: `new RegExp(p, 'u').test(s)` over a fixed seeded corpus.

use super::ecma::{Limits, Refusal, parse};
use regex_automata::Input;
use regex_automata::nfa::thompson::{self, pikevm::PikeVM};
use rquickjs::{Context, Ctx, Runtime};

const LIMITS: Limits = Limits {
    bytes_max: 8192,
    depth_max: 64,
};

/// Patterns where QuickJS departs from ES2024 and the parser follows the spec. Each entry needs
/// a comment line above it giving the pattern, both verdicts and the ES clause.
const ENGINE_DEVIATIONS: &[&str] = &[];

const SUBJECTS: &[&str] = &[
    "",
    "a",
    "ab",
    "aéa",
    "a b",
    "\n",
    "\r\n",
    "\u{2028}",
    "\u{FEFF}",
    "\u{A0}x",
    "0\u{660}9",
    "\u{1F600}",
    "a\u{1F600}b",
    "_-",
    "\u{8}",
    "\u{85}",
    "\u{E000}\u{FFFF}",
    "AbC",
    "foo bar",
];
const SUBJECT_CHARS: &[char] = &[
    'a',
    'b',
    'c',
    'A',
    '0',
    '9',
    '_',
    ' ',
    '-',
    'é',
    '\n',
    '\r',
    '\t',
    '\u{8}',
    '\u{85}',
    '\u{A0}',
    '\u{660}',
    '\u{1680}',
    '\u{2000}',
    '\u{2028}',
    '\u{2029}',
    '\u{3000}',
    '\u{FEFF}',
    '\u{FFFF}',
    '\u{E000}',
    '\u{1F600}',
];

/// A fixed xorshift sequence, so the corpus is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

fn with_oracle<R>(f: impl FnOnce(&Ctx<'_>) -> R) -> R {
    let rt = Runtime::new().expect("engine starts");
    let ctx = Context::full(&rt).expect("context starts");
    ctx.with(|c| f(&c))
}

/// `Some(matched)`, or `None` when the engine rejects the pattern.
fn oracle(ctx: &Ctx<'_>, pattern: &str, subject: &str) -> Option<bool> {
    let globals = ctx.globals();
    globals.set("__p", pattern).expect("sets the pattern");
    globals.set("__s", subject).expect("sets the subject");
    let code: i32 = ctx
        .eval("(() => { try { return new RegExp(__p, 'u').test(__s) ? 1 : 0; } catch (e) { return 2; } })()")
        .expect("evaluates");
    match code {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// A full leftmost search. `is_match` stops at the first empty match, which can split a code
/// point and is then discarded, hiding a real match that starts earlier.
fn found(vm: &PikeVM, cache: &mut thompson::pikevm::Cache, subject: &str) -> bool {
    vm.search_slots(cache, &Input::new(subject), &mut [])
        .is_some()
}

/// Every subject on which the parser's matcher and the oracle disagree, or the refusal.
fn compare(ctx: &Ctx<'_>, pattern: &str, subjects: &[String], out: &mut Vec<String>) {
    let vm = match parse(pattern, LIMITS) {
        Ok(hir) => {
            let nfa = thompson::Compiler::new()
                .build_from_hir(&hir)
                .expect("a corpus pattern builds");
            PikeVM::new_from_nfa(nfa).expect("a PikeVM")
        }
        // A refusal the plan defines as Unsupported is not a verdict on matching.
        Err(Refusal::Unsupported) => return,
        Err(r) => return out.push(format!("{pattern:?}: refused as {r:?}")),
    };
    let mut cache = vm.create_cache();
    for s in subjects {
        let want = oracle(ctx, pattern, s);
        let got = found(&vm, &mut cache, s);
        if want != Some(got) {
            out.push(format!(
                "{pattern:?} on {s:?}: oracle {want:?}, parser {got}"
            ));
        }
    }
}

fn subjects(rng: &mut Rng) -> Vec<String> {
    let mut all: Vec<String> = SUBJECTS.iter().map(|s| (*s).to_owned()).collect();
    for _ in 0..16 {
        let len = rng.below(11);
        all.push(
            (0..len)
                .map(|_| SUBJECT_CHARS[rng.below(SUBJECT_CHARS.len())])
                .collect(),
        );
    }
    all
}

const ATOMS: &[&str] = &[
    "a",
    "b",
    "0",
    "_",
    " ",
    "-",
    "é",
    ".",
    r"\d",
    r"\D",
    r"\s",
    r"\S",
    r"\w",
    r"\W",
    "[ab]",
    "[^a]",
    "[a-c]",
    "[^]",
    "[]",
    r"[\s\d]",
    r"[^\w]",
    r"[\b]",
    r"\n",
    r"\r",
    r"\u2028",
    r"\uFEFF",
    r"\u{1F600}",
    r"\uD83D\uDE00",
    "\u{1F600}",
    r"\x41",
    r"\.",
    r"[\uD800-\uFFFF]",
    r"[\u0000-\uDFFF]",
    r"\uD800",
    r"[é-ü]",
    r"\u0660",
    r"\u{D83D}\u{DE00}",
];
const ASSERTIONS: &[&str] = &["^", "$", r"\b", r"\B"];
const QUANTIFIERS: &[&str] = &[
    "*", "+", "?", "{2}", "{1,3}", "{0,}", "*?", "+?", "??", "{0,2}?",
];

fn disjunction(rng: &mut Rng, depth: usize, names: &mut u32) -> String {
    let n = 1 + rng.below(3);
    (0..n)
        .map(|_| alternative(rng, depth, names))
        .collect::<Vec<_>>()
        .join("|")
}

fn alternative(rng: &mut Rng, depth: usize, names: &mut u32) -> String {
    (0..1 + rng.below(4))
        .map(|_| term(rng, depth, names))
        .collect()
}

fn term(rng: &mut Rng, depth: usize, names: &mut u32) -> String {
    let atom = match rng.below(if depth < 3 { 10 } else { 7 }) {
        0 => return rng.pick(ASSERTIONS).to_owned(),
        1..=6 => rng.pick(ATOMS).to_owned(),
        7 => format!("({})", disjunction(rng, depth + 1, names)),
        8 => format!("(?:{})", disjunction(rng, depth + 1, names)),
        _ => {
            *names += 1;
            let name = *names;
            format!("(?<n{name}>{})", disjunction(rng, depth + 1, names))
        }
    };
    if rng.below(2) == 0 {
        atom
    } else {
        format!("{atom}{}", rng.pick(QUANTIFIERS))
    }
}

fn report(mismatches: &[String]) {
    assert!(
        mismatches.is_empty(),
        "{} mismatches, first: {:#?}",
        mismatches.len(),
        &mismatches[..mismatches.len().min(20)]
    );
}

#[test]
fn hand_written_patterns_agree_with_the_engine() {
    let patterns = [
        "^.$",
        ".",
        r"^\s$",
        r"^\S+$",
        r"^\d+$",
        r"\D",
        r"^\w+$",
        r"\W",
        r"\b",
        r"\B",
        r"\ba",
        r"a\b",
        "^[^]$",
        "[]",
        r"^[\s\d]+$",
        r"^[^\w\s]$",
        r"[\b]",
        r"\u{1F600}",
        r"^\uD83D\uDE00$",
        r"[\uD83D\uDE00]",
        r"\uD800",
        r"[\u0000-\uDFFF]",
        r"^[\uD800-\uFFFF]+$",
        r"\u{D83D}\u{DE00}",
        "^(?:a|b)*$",
        "(?<x>a)b?",
        "^a{2,3}$",
        r"\cJ",
        r"\x41",
        "[é-ü]",
        r"\0",
        "^$",
        "$",
        "a|",
        "[(?=]",
        r"\\",
        r"[a\-z]",
        r"\uFEFF",
        "^[^]*$",
        "^.*$",
        r"^(?:\b)+a",
        "^(?:^)*a$",
    ];
    let mut rng = Rng(0x1677_2026);
    let mut mismatches = Vec::new();
    with_oracle(|ctx| {
        for p in patterns {
            compare(ctx, p, &subjects(&mut rng), &mut mismatches);
        }
    });
    report(&mismatches);
}

#[test]
fn generated_patterns_agree_with_the_engine() {
    let mut rng = Rng(0x1677_0001);
    let mut mismatches = Vec::new();
    with_oracle(|ctx| {
        for _ in 0..400 {
            let mut names = 0;
            let pattern = disjunction(&mut rng, 0, &mut names);
            let subjects = subjects(&mut rng);
            compare(ctx, &pattern, &subjects, &mut mismatches);
        }
    });
    report(&mismatches);
}

#[test]
fn patterns_the_parser_calls_invalid_are_rejected_by_the_engine() {
    let invalid = [
        r"\a",
        r"\-",
        r"\c1",
        r"\c",
        r"\x4",
        r"\xZZ",
        r"\u12",
        r"\u{110000}",
        r"\u{}",
        r"\u{12",
        r"\00",
        r"\01",
        "[b-a]",
        r"[\d-z]",
        r"[a-\w]",
        "[",
        "[a",
        "]",
        "}",
        "{",
        r"\",
        r"[\B]",
        r"[\k]",
        r"[\1]",
        r"[\c1]",
        r"[\uDC00-\uD800]",
        r"[\a]",
        r"[\00]",
        "[b-a]x",
        "*a",
        "a|*",
        "(*)",
        "a**",
        "a{2}{3}",
        "a*??",
        "^*",
        r"\b+",
        "$?",
        "{2}",
        "a{",
        "a{1",
        "a{1,",
        "a{,2}",
        "a{x}",
        "a{3,2}",
        "(",
        "(a",
        ")",
        "a)",
        "(?<>a)",
        "(?<1a>a)",
        "(?<a-b>a)",
        "(?<a",
        r"\(?=a)",
        r"\1",
        r"\k",
        r"\k<n>",
        r"(a)\2",
        r"(?<n>a)\k<m>",
    ];
    let mut wrong = Vec::new();
    with_oracle(|ctx| {
        for p in invalid {
            let engine_rejects = ENGINE_DEVIATIONS.contains(&p) || oracle(ctx, p, "a").is_none();
            if parse(p, LIMITS).err() != Some(Refusal::Invalid) || !engine_rejects {
                wrong.push(p);
            }
        }
    });
    assert!(wrong.is_empty(), "{wrong:?}");
}
