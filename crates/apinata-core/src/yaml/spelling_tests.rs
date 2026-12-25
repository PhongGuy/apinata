//! What the writer spells so that our own reader gets it back: read with `read_mapping`, never
//! compared with text alone.

use super::emit::to_bruno_yaml;
use yaml_serde::{Mapping, Value};

/// `v` as the file's first key, a value, a nested value and key, list items and a body. Every
/// file holds `&` and `*`, beside which a character the alias count rejects refuses the file.
fn everywhere(v: &Value) -> Mapping {
    let mut nested = Mapping::new();
    nested.insert("x_".into(), v.clone());
    let list = vec![v.clone(), Value::Sequence(vec![v.clone()])];
    nested.insert("list_".into(), Value::Sequence(list));
    nested.insert(v.clone(), v.clone());
    let mut doc = Mapping::new();
    doc.insert(v.clone(), v.clone());
    doc.insert("url_".into(), "http://h/?a=1&b=2".into());
    doc.insert("accept_".into(), "*/*".into());
    doc.insert("nested_".into(), Value::Mapping(nested));
    doc.insert("docs".into(), v.clone());
    doc
}

/// Whether `b` holds what `a` does, in order; a float may come back as an equal integer.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Mapping(a), Value::Mapping(b)) => {
            a.len() == b.len() && (a.iter().zip(b)).all(|((k, v), (l, w))| same(k, l) && same(v, w))
        }
        (Value::Sequence(a), Value::Sequence(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Number(a), Value::Number(b)) if a.is_f64() => {
            let (a, b) = (a.as_f64().expect("a float"), b.as_f64().expect("a number"));
            a == b || (a.is_nan() && b.is_nan())
        }
        _ => a == b,
    }
}

/// Why the file written for `v` does not read back as it was, if it does not.
fn fault(v: &Value) -> Option<String> {
    let doc = everywhere(v);
    let text = to_bruno_yaml(&doc);
    assert!(text.contains('&') && text.contains('*'));
    match apinata_format::read_mapping(text.as_bytes()) {
        Err(e) => Some(format!("{v:?} does not read: {e}")),
        Ok(read) if same(&doc.into(), &read.clone().into()) => None,
        Ok(_) => Some(format!("{v:?} reads as something else")),
    }
}

#[track_caller]
fn all_read_back(values: impl IntoIterator<Item = Value>) {
    let faults: Vec<String> = values.into_iter().filter_map(|v| fault(&v)).collect();
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// The text written for `v` as the value of `a`.
fn written(v: impl Into<Value>) -> String {
    let mut doc = Mapping::new();
    doc.insert("a".into(), v.into());
    to_bruno_yaml(&doc)
}

#[test]
fn characters_our_reader_does_not_keep_are_escaped() {
    let mut chars: Vec<char> = ('\u{7f}'..='\u{9f}').collect();
    chars.extend(['\u{2028}', '\u{2029}', '\u{feff}', '\u{fffe}', '\u{ffff}']);
    for &c in &chars {
        let escape = format!("\\u{:04x}", u32::from(c));
        assert_eq!(written(format!("a{c}b")), format!("a: \"a{escape}b\"\n"));
        let mut key = Mapping::new();
        key.insert(format!("{c}k").into(), 1.into());
        assert_eq!(to_bruno_yaml(&key), format!("\"{escape}k\": 1\n"));
    }
    let around = |c: &char| {
        [
            format!("{c}"),
            format!("{c}x"),
            format!("a {c} b"),
            format!("x\n{c}\n y{c}"),
        ]
    };
    all_read_back(chars.iter().flat_map(around).map(Value::from));
}

// The limit that breaks a long text at its line breaks still counts the text before the escapes.
#[test]
fn an_escape_does_not_move_a_line_break() {
    let short = format!("{}\n{}\u{85}", "a".repeat(15), "b".repeat(15));
    assert_eq!(
        written(short),
        format!("a: \"{}\\n{}\\u0085\"\n", "a".repeat(15), "b".repeat(15))
    );
    let long = format!("{}\n{}\u{85}", "a".repeat(20), "b".repeat(20));
    assert_eq!(
        written(long.clone()),
        format!("a: \"{}\n\n  {}\\u0085\"\n", "a".repeat(20), "b".repeat(20))
    );
    // A character `yaml` escapes itself keeps its own form beside the new one.
    assert_eq!(written("\u{1}\u{85}\u{7}"), "a: \"\\x01\\u0085\\a\"\n");
    all_read_back([long.into(), "\u{1}\u{85}\u{7}".into()]);
}

// Beyond the limit each of these breaks at the line that holds one space, which takes one backslash.
#[test]
fn a_line_of_one_space_keeps_it_and_gains_nothing() {
    let long = "words that are longer than forty characters";
    for (value, text) in [
        (
            "{\n  \"name\": \"a fairly long value here\"\n \n}\n  ".to_owned(),
            "a: \"{\n\n  \\  \\\"name\\\": \\\"a fairly long value here\\\"\n\n  \\ \n\n  }\n\n  \\  \"\n"
                .to_owned(),
        ),
        (
            format!("{long}\n \nb\u{feff}"),
            format!("a: \"{long}\n\n  \\ \n\n  b\\ufeff\"\n"),
        ),
        // Two spaces take one backslash each, as they did.
        (
            format!("{long}\n  \nb\u{feff}"),
            format!("a: \"{long}\n\n  \\ \\ \n\n  b\\ufeff\"\n"),
        ),
    ] {
        assert_eq!(written(value.as_str()), text, "{value:?}");
        all_read_back([value.into()]);
    }
}

#[test]
fn a_block_whose_first_text_starts_with_a_tab_says_its_indent() {
    for (value, text) in [
        ("\tx\ny", "a: |2-\n  \tx\n  y\n"),
        ("\tx\ny\n", "a: |2\n  \tx\n  y\n"),
        ("\tx\n\n", "a: |2+\n  \tx\n\n"),
        ("\n\n\tx", "a: |2-\n  \n\n  \tx\n"),
        ("\t\nx", "a: |2-\n  \t\n  x\n"),
        // These keep the plain header.
        ("x\n\ty", "a: |-\n  x\n  \ty\n"),
        ("\nx\n\ty", "a: |-\n  \n  x\n  \ty\n"),
    ] {
        assert_eq!(written(value), text, "{value:?}");
        all_read_back([value.into()]);
    }
}

#[test]
fn text_our_reader_takes_for_a_number_is_quoted() {
    for number in [
        "0b11", "+0b0", "-0b101", "0o17", "+0o7", "-0o7", "0x1F", "-0x1F", "+0xab",
    ] {
        assert_eq!(written(number), format!("a: \"{number}\"\n"));
        all_read_back([number.into()]);
    }
    for text in ["0b12", "0b", "-0o8", "+0xg", "0B11", "--0x1", "0b1 1"] {
        assert_eq!(written(text), format!("a: {text}\n"));
        all_read_back([text.into()]);
    }
}

#[test]
fn a_whole_float_no_integer_holds_takes_an_exponent() {
    let two = 2f64;
    for (float, text) in [
        (1e20, "1e+20"),
        (-1e19, "-1e+19"),
        (two.powi(64), "1.8446744073709552e+19"),
        // It fits, but the digits it is printed with do not.
        (-two.powi(63), "-9.223372036854776e+18"),
        // These keep the form they had.
        (two.powi(63), "9223372036854776000"),
        (two.powi(60), "1152921504606847000"),
        (-two.powi(60), "-1152921504606847000"),
        (3.0, "3"),
        (-0.0, "0"),
        (1.5, "1.5"),
        (1e21, "1e+21"),
        (1e-7, "1e-7"),
        (f64::NAN, ".nan"),
        (f64::NEG_INFINITY, "-.inf"),
    ] {
        assert_eq!(written(float), format!("a: {text}\n"), "{float:e}");
        all_read_back([float.into()]);
    }
    all_read_back([u64::MAX.into(), i64::MIN.into()]);
}

/// Every text of one to `most` of these pieces, which are those that decide how a line is written.
fn every_short_text(most: usize) -> impl Iterator<Item = String> {
    const DECIDING: [&str; 8] = ["x", " ", "\n", "\t", "\\", "\"", "#", ": "];
    (1..=most).flat_map(|len| {
        (0..8usize.pow(u32::try_from(len).expect("small"))).map(move |n| {
            (0..len)
                .map(|at| DECIDING[(n >> (3 * at)) % 8])
                .collect::<String>()
        })
    })
}

/// `text` alone, and before and after more characters than the limit for line breaks, each with
/// and without a last character that forces double quotes.
fn short_and_long(text: &str) -> impl Iterator<Item = String> {
    let long = "words that are longer than forty characters";
    let forms = [
        text.to_owned(),
        format!("{long}{text}"),
        format!("{text}{long}"),
    ];
    (forms.into_iter()).flat_map(|form| [format!("{form}\u{feff}"), form])
}

#[test]
fn every_short_text_reads_back_alone_and_in_a_long_one() {
    let texts = every_short_text(4).flat_map(|text| short_and_long(&text).collect::<Vec<_>>());
    all_read_back(texts.map(Value::from));
}

/// A repeatable stream of numbers (xorshift64), so a failure here is the same everywhere.
struct Seeded(u64);

impl Seeded {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        let len = u64::try_from(from.len()).expect("fits");
        from[usize::try_from(self.next() % len).expect("fits")]
    }
}

#[rustfmt::skip] // one piece per line would fill a page
const PIECES: [&str; 59] = [
    "\u{feff}", "\u{feff}", "&", "*", "&a", "*a", "\t", "\t", "\n", "\n", " ", " ", "#", ":", "-",
    "?", "'", "\"", "\\", "\r", "\u{85}", "\u{2028}", "\u{2029}", "\u{7f}", "\u{9f}", "\u{a0}",
    "\u{fffe}", "\u{ffff}", "\u{1}", "a", "b", "0", "1", "e", "x", "0b1", "-0x1", ".", "{", "}",
    "[", "]", ",", "|", ">", "%", "!", "---", "...", "é", "\u{1f600}", "~", "=", "<<", "@", "`",
    "+0o7", "\n \n", "words that are longer than forty characters",
];

#[test]
fn random_text_and_numbers_read_back() {
    let mut random = Seeded(0x9E37_79B9_7F4A_7C15);
    let mut values: Vec<Value> = Vec::new();
    for _ in 0..12_000 {
        let pieces = 1 + random.next() % 9;
        let text: String = (0..pieces).map(|_| random.pick(&PIECES)).collect();
        values.push(text.into());
    }
    for _ in 0..4_000 {
        let bits = random.next();
        #[allow(clippy::cast_precision_loss)] // any float near the integer limits will do
        let near = bits as f64 * random.pick(&[1.0, -1.0, 0.5, -0.5, 16.0, -40.0]);
        values.extend([f64::from_bits(bits).into(), near.into(), bits.into()]);
    }
    all_read_back(values);
}
