//! ECMAScript `pattern` text parsed into a regex-syntax Hir.
//!
//! The grammar is ES2024's Pattern with `[+UnicodeMode]` and no flags, read by recursive
//! descent over code points. An invalid construct stops the parse at once; an unsupported one is
//! noted and the parse goes on, so a pattern that is invalid anywhere is reported as invalid.

use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, Hir, Look, Repetition};

/// The caps a pattern is parsed under.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub(super) bytes_max: usize,
    pub(super) depth_max: usize,
}

/// Why a pattern is not checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    Invalid,
    Unsupported,
    TooLong,
    TooDeep,
    TooLarge,
}

impl Refusal {
    /// The fixed skip reason; it never quotes the pattern.
    pub(super) fn reason(self) -> &'static str {
        match self {
            Refusal::Invalid => "`pattern` is not a valid ECMAScript regular expression",
            Refusal::Unsupported => "`pattern` uses a construct this check does not support",
            Refusal::TooLong => "`pattern` is too long to check",
            Refusal::TooDeep => "`pattern` nests too deeply to check",
            Refusal::TooLarge => "`pattern` is too large to check",
        }
    }
}

const LINE_TERMINATORS: &[(u32, u32)] = &[(0x0A, 0x0A), (0x0D, 0x0D), (0x2028, 0x2029)];
const DIGIT: &[(u32, u32)] = &[(0x30, 0x39)];
const WORD: &[(u32, u32)] = &[(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)];
const SPACE: &[(u32, u32)] = &[
    (0x09, 0x0D),
    (0x20, 0x20),
    (0xA0, 0xA0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
    (0xFEFF, 0xFEFF),
];

/// The characters a `\` may escape to stand for themselves outside a class.
const SYNTAX: &str = "^$\\.*+?()[]{}|/";

/// The scalar values in `lo..=hi`: the surrogate block is cut out, so a lone surrogate keeps
/// only what a string can hold, which is nothing.
fn scalar_ranges(lo: u32, hi: u32) -> impl Iterator<Item = ClassUnicodeRange> {
    [(lo, hi.min(0xD7FF)), (lo.max(0xE000), hi)]
        .into_iter()
        .filter(|&(a, b)| a <= b)
        .filter_map(|(a, b)| {
            Some(ClassUnicodeRange::new(
                char::from_u32(a)?,
                char::from_u32(b)?,
            ))
        })
}

/// The class of `set`'s ranges, negated when `negate` is set.
fn set_class(set: &[(u32, u32)], negate: bool) -> ClassUnicode {
    let mut class = ClassUnicode::new(set.iter().flat_map(|&(lo, hi)| scalar_ranges(lo, hi)));
    if negate {
        class.negate();
    }
    class
}

/// The atom matching the one code point (or code unit) `cp`.
fn code_point(cp: u32) -> Hir {
    Hir::class(Class::Unicode(ClassUnicode::new(scalar_ranges(cp, cp))))
}

/// Parse `pattern` as an ES2024 Pattern with `[+UnicodeMode]` and no flags.
pub(super) fn parse(pattern: &str, limits: Limits) -> Result<Hir, Refusal> {
    if pattern.len() > limits.bytes_max {
        return Err(Refusal::TooLong);
    }
    let mut parser = Parser {
        chars: pattern.chars().collect(),
        pos: 0,
        limits,
        unsupported: false,
        group_count: 0,
        group_names: Vec::new(),
        numbered_refs: Vec::new(),
        named_refs: Vec::new(),
    };
    let hir = parser.disjunction(0)?;
    if parser.pos < parser.chars.len() {
        return Err(Refusal::Invalid);
    }
    parser.finish()?;
    Ok(hir)
}

/// A name inside `<` `>`, as the parser classifies it.
enum Name {
    Ascii(String),
    Unsupported,
}

/// A class member before it is unioned in.
enum Member {
    Point(u32),
    Set(ClassUnicode),
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    limits: Limits,
    /// Set by a construct that is valid but not checked; reported once the parse ends cleanly.
    unsupported: bool,
    group_count: usize,
    group_names: Vec<String>,
    numbered_refs: Vec<u64>,
    named_refs: Vec<String>,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        if hit {
            self.pos += 1;
        }
        hit
    }

    /// Backreferences are settled at the end, since they may name a group that comes later:
    /// one to no group is invalid, one to a real group is unsupported.
    fn finish(&self) -> Result<(), Refusal> {
        let count = self.group_count as u64;
        if self.numbered_refs.iter().any(|&n| n > count)
            || self
                .named_refs
                .iter()
                .any(|n| !self.group_names.contains(n))
        {
            return Err(Refusal::Invalid);
        }
        if self.unsupported || !self.numbered_refs.is_empty() || !self.named_refs.is_empty() {
            return Err(Refusal::Unsupported);
        }
        Ok(())
    }

    /// Alternatives split on `|` up to the end or a `)`, which is left for the caller; `depth`
    /// is the number of groups open around it.
    fn disjunction(&mut self, depth: usize) -> Result<Hir, Refusal> {
        let mut alternatives = vec![self.alternative(depth)?];
        while self.eat('|') {
            alternatives.push(self.alternative(depth)?);
        }
        Ok(Hir::alternation(alternatives))
    }

    fn alternative(&mut self, depth: usize) -> Result<Hir, Refusal> {
        let mut terms = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            terms.push(self.term(c, depth)?);
        }
        Ok(Hir::concat(terms))
    }

    /// One atom and the quantifier after it. Laziness is read and dropped, since only whether
    /// a match exists is asked; a quantifier on an assertion or on nothing is invalid.
    fn term(&mut self, c: char, depth: usize) -> Result<Hir, Refusal> {
        let (atom, quantifiable) = self.atom(c, depth)?;
        let Some((min, max)) = self.quantifier()? else {
            return Ok(atom);
        };
        if !quantifiable {
            return Err(Refusal::Invalid);
        }
        self.eat('?');
        Ok(Hir::repetition(Repetition {
            min,
            max,
            greedy: true,
            sub: Box::new(atom),
        }))
    }

    /// An atom or assertion, and whether a quantifier may follow it.
    fn atom(&mut self, c: char, depth: usize) -> Result<(Hir, bool), Refusal> {
        self.pos += 1;
        let hir = match c {
            '^' => return Ok((Hir::look(Look::Start), false)),
            '$' => return Ok((Hir::look(Look::End), false)),
            '\\' if matches!(self.peek(), Some('b' | 'B')) => {
                return Ok((self.atom_escape()?, false));
            }
            '(' => return self.group(depth),
            '.' => Hir::class(Class::Unicode(set_class(LINE_TERMINATORS, true))),
            '\\' => self.atom_escape()?,
            ']' | '{' | '}' | '*' | '+' | '?' => return Err(Refusal::Invalid),
            '[' => self.class()?,
            c => code_point(u32::from(c)),
        };
        Ok((hir, true))
    }

    /// A quantifier's bounds when one starts here. In Unicode mode a `{` that does not complete
    /// a quantifier is invalid; a count past `u32::MAX` is too large, read saturating.
    fn quantifier(&mut self) -> Result<Option<(u32, Option<u32>)>, Refusal> {
        let bounds = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                self.pos += 1;
                let min = self.count().ok_or(Refusal::Invalid)?;
                let max = if self.eat(',') {
                    if self.peek() == Some('}') {
                        None
                    } else {
                        Some(self.count().ok_or(Refusal::Invalid)?)
                    }
                } else {
                    Some(min)
                };
                if !self.eat('}') {
                    return Err(Refusal::Invalid);
                }
                let big = u64::from(u32::MAX);
                if min > big || max.is_some_and(|m| m > big) {
                    return Err(Refusal::TooLarge);
                }
                if max.is_some_and(|m| min > m) {
                    return Err(Refusal::Invalid);
                }
                let narrow = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
                return Ok(Some((narrow(min), max.map(narrow))));
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some(bounds))
    }

    /// The decimal digits here, saturating; none when there is no digit.
    fn count(&mut self) -> Option<u64> {
        let mut value: Option<u64> = None;
        while let Some(d) = self.peek().and_then(|d| d.to_digit(10)) {
            self.pos += 1;
            value = Some(
                value
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(u64::from(d)),
            );
        }
        value
    }

    /// A group after its `(`, through its `)`, as its inner Hir and whether it may be
    /// quantified. The depth is checked before recursing, so it bounds the parser's own stack.
    fn group(&mut self, depth: usize) -> Result<(Hir, bool), Refusal> {
        if depth + 1 > self.limits.depth_max {
            return Err(Refusal::TooDeep);
        }
        let mut quantifiable = true;
        let mut lookaround = false;
        if self.eat('?') {
            match self.peek() {
                Some(':') => self.pos += 1,
                Some('=' | '!') => {
                    self.pos += 1;
                    lookaround = true;
                }
                Some('<') if matches!(self.chars.get(self.pos + 1), Some('=' | '!')) => {
                    self.pos += 2;
                    lookaround = true;
                }
                Some('<') => {
                    self.pos += 1;
                    self.group_count += 1;
                    match self.group_name()? {
                        Name::Ascii(name) if self.group_names.contains(&name) => {
                            self.unsupported = true;
                        }
                        Name::Ascii(name) => self.group_names.push(name),
                        Name::Unsupported => self.unsupported = true,
                    }
                }
                // Any other `(?` form is not checked; its rest parses as the group's body.
                _ => self.unsupported = true,
            }
        } else {
            self.group_count += 1;
        }
        if lookaround {
            self.unsupported = true;
            quantifiable = false;
        }
        let inner = self.disjunction(depth + 1)?;
        if !self.eat(')') {
            return Err(Refusal::Invalid);
        }
        Ok((if lookaround { Hir::empty() } else { inner }, quantifiable))
    }

    /// The escape after a `\` outside a class; the whole escape body is consumed.
    fn atom_escape(&mut self) -> Result<Hir, Refusal> {
        let Some(c) = self.peek() else {
            return Err(Refusal::Invalid);
        };
        self.pos += 1;
        let set = |set, negate| Ok(Hir::class(Class::Unicode(set_class(set, negate))));
        match c {
            'b' => Ok(Hir::look(Look::WordAscii)),
            'B' => Ok(Hir::look(Look::WordAsciiNegate)),
            'd' | 'D' => set(DIGIT, c == 'D'),
            'w' | 'W' => set(WORD, c == 'W'),
            's' | 'S' => set(SPACE, c == 'S'),
            'p' | 'P' => {
                self.property_body()?;
                self.unsupported = true;
                Ok(Hir::empty())
            }
            '1'..='9' => {
                let mut n = u64::from(c as u32 - u32::from('0'));
                while let Some(d) = self.peek().and_then(|d| d.to_digit(10)) {
                    self.pos += 1;
                    n = n.saturating_mul(10).saturating_add(u64::from(d));
                }
                self.numbered_refs.push(n);
                Ok(Hir::empty())
            }
            'k' => {
                if !self.eat('<') {
                    return Err(Refusal::Invalid);
                }
                match self.group_name()? {
                    Name::Ascii(name) => self.named_refs.push(name),
                    Name::Unsupported => self.unsupported = true,
                }
                Ok(Hir::empty())
            }
            c => self.character_escape(c).map(code_point),
        }
    }

    /// A class after its `[`, through its `]`. Each member is unioned in; a `-` between two
    /// members forms a range unless a `]` follows it, so `[a-]` holds `-` and `[--/]` is a range.
    fn class(&mut self) -> Result<Hir, Refusal> {
        let negate = self.eat('^');
        let mut class = ClassUnicode::empty();
        loop {
            match self.peek() {
                None => return Err(Refusal::Invalid),
                Some(']') => {
                    self.pos += 1;
                    break;
                }
                Some(_) => {}
            }
            let lo = self.class_atom()?;
            let ranged =
                self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&n| n != ']');
            let member = if ranged {
                self.pos += 1;
                match (lo, self.class_atom()?) {
                    (Member::Point(a), Member::Point(b)) if a <= b => {
                        ClassUnicode::new(scalar_ranges(a, b))
                    }
                    _ => return Err(Refusal::Invalid),
                }
            } else {
                match lo {
                    Member::Point(cp) => ClassUnicode::new(scalar_ranges(cp, cp)),
                    Member::Set(set) => set,
                }
            };
            class.union(&member);
        }
        if negate {
            class.negate();
        }
        if class.ranges().is_empty() {
            return Ok(Hir::fail());
        }
        Ok(Hir::class(Class::Unicode(class)))
    }

    /// One class member: a code point, or a class escape's set, which can never end a range.
    fn class_atom(&mut self) -> Result<Member, Refusal> {
        let Some(c) = self.peek() else {
            return Err(Refusal::Invalid);
        };
        self.pos += 1;
        if c != '\\' {
            return Ok(Member::Point(u32::from(c)));
        }
        let Some(e) = self.peek() else {
            return Err(Refusal::Invalid);
        };
        self.pos += 1;
        let set = |set, negate| Ok(Member::Set(set_class(set, negate)));
        match e {
            'b' => Ok(Member::Point(0x08)),
            '-' => Ok(Member::Point(u32::from('-'))),
            'd' | 'D' => set(DIGIT, e == 'D'),
            'w' | 'W' => set(WORD, e == 'W'),
            's' | 'S' => set(SPACE, e == 'S'),
            'p' | 'P' => {
                self.property_body()?;
                self.unsupported = true;
                Ok(Member::Set(ClassUnicode::empty()))
            }
            'B' | 'k' | '1'..='9' => Err(Refusal::Invalid),
            e => self.character_escape(e).map(Member::Point),
        }
    }

    /// The code point a character escape names, `c` being the code point after the `\`.
    fn character_escape(&mut self, c: char) -> Result<u32, Refusal> {
        match c {
            'f' => Ok(0x0C),
            'n' => Ok(0x0A),
            'r' => Ok(0x0D),
            't' => Ok(0x09),
            'v' => Ok(0x0B),
            'c' => match self.peek() {
                Some(l) if l.is_ascii_alphabetic() => {
                    self.pos += 1;
                    Ok(u32::from(l) % 32)
                }
                _ => Err(Refusal::Invalid),
            },
            '0' if self.peek().is_some_and(|d| d.is_ascii_digit()) => Err(Refusal::Invalid),
            '0' => Ok(0),
            'x' => self.hex_digits(2).ok_or(Refusal::Invalid),
            'u' => self.unicode_escape(),
            c if SYNTAX.contains(c) => Ok(u32::from(c)),
            _ => Err(Refusal::Invalid),
        }
    }

    /// Exactly `n` hex digits, consumed only when all are there.
    fn hex_digits(&mut self, n: usize) -> Option<u32> {
        let digits = self.chars.get(self.pos..self.pos + n)?;
        let value = digits
            .iter()
            .try_fold(0u32, |acc, d| Some(acc * 16 + d.to_digit(16)?))?;
        self.pos += n;
        Some(value)
    }

    /// The body after `\u`: four hex digits, a surrogate pair of two such escapes, or braces.
    fn unicode_escape(&mut self) -> Result<u32, Refusal> {
        if self.eat('{') {
            let mut value: u32 = 0;
            let mut digits = 0;
            while let Some(d) = self.peek().and_then(|d| d.to_digit(16)) {
                self.pos += 1;
                digits += 1;
                value = value.saturating_mul(16).saturating_add(d);
            }
            if digits == 0 || !self.eat('}') || value > 0x10FFFF {
                return Err(Refusal::Invalid);
            }
            return Ok(value);
        }
        let lead = self.hex_digits(4).ok_or(Refusal::Invalid)?;
        // A lead surrogate pairs with a trail written directly after it as another `\u` escape.
        if (0xD800..=0xDBFF).contains(&lead)
            && self.chars.get(self.pos..self.pos + 2) == Some(&['\\', 'u'][..])
        {
            let save = self.pos;
            self.pos += 2;
            match self.hex_digits(4) {
                Some(trail) if (0xDC00..=0xDFFF).contains(&trail) => {
                    return Ok(0x10000 + ((lead - 0xD800) << 10) + (trail - 0xDC00));
                }
                _ => self.pos = save,
            }
        }
        Ok(lead)
    }

    /// The `{...}` after `\p` or `\P`, consumed whole; the property itself is not checked.
    fn property_body(&mut self) -> Result<(), Refusal> {
        if !self.eat('{') {
            return Err(Refusal::Invalid);
        }
        let start = self.pos;
        while let Some(c) = self.peek() {
            self.pos += 1;
            if c == '}' {
                return if self.pos - 1 > start {
                    Ok(())
                } else {
                    Err(Refusal::Invalid)
                };
            }
            if !(c.is_ascii_alphanumeric() || c == '_' || c == '=') {
                return Err(Refusal::Invalid);
            }
        }
        Err(Refusal::Invalid)
    }

    /// A group name up to and including its `>`: an ASCII identifier, or unsupported when it
    /// holds a non-ASCII character or a `\`. Empty, a digit first, another ASCII character or no
    /// `>` is invalid.
    fn group_name(&mut self) -> Result<Name, Refusal> {
        let start = self.pos;
        let end = self.chars[start..]
            .iter()
            .position(|&c| c == '>')
            .map(|i| start + i)
            .ok_or(Refusal::Invalid)?;
        self.pos = end + 1;
        let name = &self.chars[start..end];
        let Some(&first) = name.first() else {
            return Err(Refusal::Invalid);
        };
        if name.iter().any(|&c| !c.is_ascii() || c == '\\') {
            return Ok(Name::Unsupported);
        }
        let ident = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
        if first.is_ascii_digit() || !name.iter().all(|&c| ident(c)) {
            return Err(Refusal::Invalid);
        }
        Ok(Name::Ascii(name.iter().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex_automata::Input;
    use regex_automata::nfa::thompson::{self, pikevm::PikeVM};

    const LIMITS: Limits = Limits {
        bytes_max: 8192,
        depth_max: 64,
    };

    fn refusal(pattern: &str) -> Option<Refusal> {
        parse(pattern, LIMITS).err()
    }

    /// Whether `pattern` matches somewhere in `subject`, through a Thompson NFA and the PikeVM.
    fn matches(pattern: &str, subject: &str) -> bool {
        let hir = parse(pattern, LIMITS).unwrap_or_else(|r| panic!("{pattern:?} refused: {r:?}"));
        let nfa = thompson::Compiler::new()
            .build_from_hir(&hir)
            .expect("builds");
        let vm = PikeVM::new_from_nfa(nfa).expect("a PikeVM");
        let mut cache = vm.create_cache();
        vm.search_slots(&mut cache, &Input::new(subject), &mut [])
            .is_some()
    }

    fn table(pattern: &str, yes: &[&str], no: &[&str]) {
        for s in yes {
            assert!(matches(pattern, s), "{pattern:?} should match {s:?}");
        }
        for s in no {
            assert!(!matches(pattern, s), "{pattern:?} should not match {s:?}");
        }
    }

    #[test]
    fn dot_is_any_scalar_value_but_a_line_terminator() {
        table(
            "^.$",
            &["a", "\u{85}", "\u{1F600}", "\u{FEFF}", "\0"],
            &["\n", "\r", "\u{2028}", "\u{2029}", "", "ab"],
        );
    }

    #[test]
    fn s_is_the_ecmascript_white_space_and_line_terminator_set() {
        let space = [
            "\t", "\n", "\u{B}", "\u{C}", "\r", " ", "\u{A0}", "\u{1680}", "\u{2000}", "\u{2005}",
            "\u{200A}", "\u{2028}", "\u{2029}", "\u{202F}", "\u{205F}", "\u{3000}", "\u{FEFF}",
        ];
        let other = ["a", "\u{85}", "\u{180E}", "\u{200B}", "\u{1F600}", "_"];
        table(r"^\s$", &space, &other);
        table(r"^\S$", &other, &space);
    }

    #[test]
    fn d_and_w_are_ascii_only() {
        table(r"^\d$", &["0", "9"], &["\u{660}", "\u{FF10}", "a"]);
        table(r"^\D$", &["\u{660}", "a"], &["5"]);
        table(r"^\w$", &["a", "Z", "0", "_"], &["é", "-", "\u{1F600}"]);
        table(r"^\W$", &["é", "-"], &["_"]);
    }

    #[test]
    fn word_boundaries_use_the_ascii_word_set() {
        table(r"\bfoo\b", &["foo", "a foo b", "éfooé"], &["afoo", "foo_"]);
        table(r"a\Bb", &["ab"], &["a b"]);
        table(r"\B", &["", "é", "éé"], &["a", "aéa"]);
    }

    #[test]
    fn escapes_name_their_code_points() {
        table(r"^\0$", &["\0"], &["0"]);
        table(r"^\cJ\cj$", &["\n\n"], &["cJcj"]);
        table(r"^\x41\u0042\u{43}\u{0000044}$", &["ABCD"], &["abcd"]);
        table(r"^\t\n\v\f\r$", &["\t\n\u{B}\u{C}\r"], &[""]);
        table(r"^\u{1F600}$", &["\u{1F600}"], &["\u{FFFD}"]);
        table(r"^\uD83D\uDE00$", &["\u{1F600}"], &["\u{FFFD}", ""]);
        table("^\u{1F600}$", &["\u{1F600}"], &["\u{1F600}\u{1F600}"]);
        table(
            r"^\.\/\\\^\$\|\(\)\[\]\{\}\*\+\?$",
            &["./\\^$|()[]{}*+?"],
            &["a"],
        );
    }

    #[test]
    fn a_lone_surrogate_atom_matches_nothing() {
        table(
            r"\uD800",
            &[],
            &["", "\u{FFFD}", "\u{D7FF}", "\u{E000}", "\u{10000}"],
        );
        table(r"a|\uDFFF", &["a"], &["b", "\u{FFFD}"]);
        table(r"\u{D83D}\u{DE00}", &[], &["\u{1F600}"]);
    }

    #[test]
    fn anchors_alternation_and_an_unanchored_search() {
        table("^a$", &["a"], &["ba", "ab", ""]);
        table("es", &["test", "es"], &["e s"]);
        table("", &["", "x"], &[]);
        table("a|", &["", "b"], &[]);
        table("^a|b$", &["ax", "xb"], &["xa", "bx"]);
    }

    #[test]
    fn escapes_are_classified_left_to_right() {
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
            "]",
            "}",
            "{",
            r"\",
        ];
        for p in invalid {
            assert_eq!(refusal(p), Some(Refusal::Invalid), "{p:?}");
        }
        for p in [r"\1", r"\9", r"\k<n>", r"\k"] {
            assert_eq!(
                refusal(p),
                Some(Refusal::Invalid),
                "{p:?}: no group to refer to"
            );
        }
        for p in [r"\p{L}", r"\P{L}"] {
            assert_eq!(refusal(p), Some(Refusal::Unsupported), "{p:?}");
        }
        let valid = [
            r"\0", r"\cJ", r"\x41", r"\u0041", r"\u{41}", r"\/", "/", "a|", "|", "", "-",
        ];
        for p in valid {
            assert_eq!(refusal(p), None, "{p:?}");
        }
        assert_ne!(Refusal::Invalid.reason(), Refusal::Unsupported.reason());
    }

    #[test]
    fn a_lone_surrogate_member_is_nothing_and_cuts_a_range() {
        table(r"^[\uD800a]$", &["a"], &["\u{FFFD}", "\u{E000}"]);
        table(
            r"^[\u0000-\uDFFF]$",
            &["\0", "a", "\u{D7FF}"],
            &["\u{E000}", "\u{1F600}"],
        );
        table(
            r"^[\uD800-\uFFFF]$",
            &["\u{E000}", "\u{FFFF}"],
            &["\u{D7FF}", "\u{1F600}"],
        );
        table(r"[\u{D800}-\u{DFFF}]", &[], &["a", "\u{D7FF}", "\u{E000}"]);
        table(r"^[^\uD800]$", &["a", "\u{1F600}"], &[""]);
    }

    #[test]
    fn classes_ranges_and_negation() {
        table("^[a-c]$", &["a", "b", "c"], &["d", "A"]);
        table("^[^a-c]$", &["d", "\n", "\u{1F600}"], &["b", ""]);
        table(r"^[\d_]$", &["5", "_"], &["a"]);
        table(r"^[\b]$", &["\u{8}"], &["b"]);
        table("^[a-]$", &["a", "-"], &["b"]);
        table("^[-a]$", &["a", "-"], &["b"]);
        table(r"^[a\-z]$", &["a", "-", "z"], &["b"]);
        table(r"^[\]]$", &["]"], &["\\"]);
        table("^[(?=]$", &["(", "?", "="], &["a"]);
        table("^[^]$", &["\n", "\u{1F600}", "a"], &["", "ab"]);
        table("[]", &[], &["", "a"]);
        table("a[]|b", &["b"], &["a"]);
        table("^[é-ü]$", &["é", "ü"], &["e"]);
        table(r"^[\uD83D\uDE00]$", &["\u{1F600}"], &["a"]);
        table(r"^[\s]$", &["\u{FEFF}", "\u{3000}", "\n"], &["a", "\u{85}"]);
        table(r"^[^\s]$", &["a", "\u{85}"], &["\u{FEFF}", "\n"]);
    }

    #[test]
    fn classes_are_classified_left_to_right() {
        let invalid = [
            "[b-a]",
            r"[\d-z]",
            r"[a-\w]",
            "[",
            "[a",
            "[\\",
            r"[\B]",
            r"[\k]",
            r"[\1]",
            r"[\c1]",
            r"[\uDC00-\uD800]",
            r"[\a]",
            r"[\00]",
        ];
        for p in invalid {
            assert_eq!(refusal(p), Some(Refusal::Invalid), "{p:?}");
        }
        assert_eq!(refusal(r"[\p{L}]"), Some(Refusal::Unsupported));
        let valid = [
            "[(?=]", r"[\-]", r"[\b]", "[a-]", "[-a]", r"[\]]", "[^]", "[]", r"[\0]", r"[\/]",
            "[--/]",
        ];
        for p in valid {
            assert_eq!(refusal(p), None, "{p:?}");
        }
    }

    #[test]
    fn groups_and_quantifiers_build_the_expected_language() {
        table("^(ab)+$", &["ab", "abab"], &["", "aba"]);
        table("^(?:ab)*$", &["", "abab"], &["a"]);
        table(
            "^a?b{2}c{1,2}d{2,}$",
            &["bbcdd", "abbccddd"],
            &["bbcd", "bbcccdd"],
        );
        table("^a{0}$", &[""], &["a"]);
        table("^a*?b+?c??$", &["b", "aabbc"], &["c"]);
        table(r"^(?<year>\d{4})-(?<m>\d\d)$", &["2026-12"], &["26-12"]);
        table("^(?:^)*a$", &["a"], &["ba"]);
        table(r"^(?:\b)+a", &["a"], &[" a"]);
        table("^(a|bc)+$", &["abca"], &["ab"]);
        table("^(?:)$|^()x$", &["", "x"], &["y"]);
    }

    #[test]
    fn groups_and_quantifiers_are_classified_left_to_right() {
        let invalid = [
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
            r"(a)\2",
            r"(?:a)\1",
            r"(?<n>a)\k<m>",
            r"(?<n>a)\k",
        ];
        for p in invalid {
            assert_eq!(refusal(p), Some(Refusal::Invalid), "{p:?}");
        }
        let unsupported = [
            "(?=a)",
            "(?!a)",
            "(?<=a)",
            "(?<!a)",
            r"\\(?=a)",
            "(?i:a)",
            "(?-i:a)",
            "(?<é>a)",
            "(?<a>x)(?<a>y)",
            "(?<a>x)|(?<a>y)",
            r"(?<n>a)\k<n>",
            r"(a)\1",
            r"\1(a)",
            r"\k<n>(?<n>a)",
        ];
        for p in unsupported {
            assert_eq!(refusal(p), Some(Refusal::Unsupported), "{p:?}");
        }
        let valid = [
            "(?<name>a)",
            "(?<$a_1>a)",
            "(?<a>x)(?<b>y)",
            r"\\",
            r"\\(a)",
            "a{2}?",
            "a{0,4294967295}",
            "(?:)",
            "()",
        ];
        for p in valid {
            assert_eq!(refusal(p), None, "{p:?}");
        }
    }

    #[test]
    fn limits_refuse_long_deep_and_huge_patterns() {
        let nest = |n: usize| format!("{}a{}", "(".repeat(n), ")".repeat(n));
        assert_eq!(refusal(&nest(64)), None);
        assert_eq!(refusal(&nest(65)), Some(Refusal::TooDeep));
        assert_eq!(
            refusal(&"(?:".repeat(65)),
            Some(Refusal::TooDeep),
            "checked before the group closes"
        );
        assert_eq!(refusal(&"a".repeat(8192)), None);
        assert_eq!(refusal(&"a".repeat(8193)), Some(Refusal::TooLong));
        assert_eq!(
            refusal(&"é".repeat(4097)),
            Some(Refusal::TooLong),
            "the cap counts UTF-8 bytes"
        );
        assert_eq!(refusal("a{4294967296}"), Some(Refusal::TooLarge));
        assert_eq!(refusal("a{1,4294967296}"), Some(Refusal::TooLarge));
        assert_eq!(
            refusal(&format!("a{{{}}}", "9".repeat(5000))),
            Some(Refusal::TooLarge)
        );
        let shallow = Limits {
            bytes_max: 8192,
            depth_max: 1,
        };
        assert_eq!(parse("(a)", shallow).err(), None);
        assert_eq!(parse("((a))", shallow).err(), Some(Refusal::TooDeep));
        let short = Limits {
            bytes_max: 3,
            depth_max: 64,
        };
        assert_eq!(parse("abcd", short).err(), Some(Refusal::TooLong));
    }

    #[test]
    fn the_hir_equals_regex_syntax_on_the_same_patterns_spelled_out() {
        const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";
        const SPACE: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";
        let uuid = "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$";
        let email = r"^[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}$";
        let cases = [
            (uuid.to_owned(), uuid.to_owned()),
            (email.to_owned(), email.to_owned()),
            (
                r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+\-]\d{2}:\d{2})$".to_owned(),
                r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:Z|[+\-][0-9]{2}:[0-9]{2})$".to_owned(),
            ),
            (r"^.{1,255}$".to_owned(), format!("^{DOT}{{1,255}}$")),
            (r"^(?:\w+\s?)*$".to_owned(), format!("^(?:[0-9A-Za-z_]+[{SPACE}]?)*$")),
            (r"\bfoo\B".to_owned(), r"(?-u:\b)foo(?-u:\B)".to_owned()),
            ("[^]".to_owned(), r"[\x{0}-\x{10FFFF}]".to_owned()),
            (r"^\S*\u{1F600}$".to_owned(), format!(r"^[^{SPACE}]*\x{{1F600}}$")),
        ];
        for (ecma, spelled) in cases {
            let want = regex_syntax::parse(&spelled).expect("the spelled-out form parses");
            assert_eq!(parse(&ecma, LIMITS).expect("parses"), want, "{ecma}");
        }
    }
}
