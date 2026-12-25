use apinata_format::same_content;

#[track_caller]
fn same(a: &str, b: &str) {
    assert!(same_content(a, b), "{a:?} and {b:?}");
    assert!(same_content(b, a), "{b:?} and {a:?}");
}

#[track_caller]
fn differ(a: &str, b: &str) {
    assert!(!same_content(a, b), "{a:?} and {b:?}");
    assert!(!same_content(b, a), "{b:?} and {a:?}");
}

#[test]
fn how_a_text_is_written_makes_no_difference() {
    for (a, b) in [
        ("a: x\n", "a: 'x'\n"),
        ("a: x\n", "\"a\": \"x\"\n"),
        ("a: \"1.10\"\n", "a: '1.10'\n"),
        ("a: \"x\\ny\\n\"\n", "a: |\n  x\n  y\n"),
        ("a: x y\n", "a: >-\n  x\n  y\n"),
        ("a: {b: [1, 2]}\n", "a:\n  b:\n    - 1\n    - 2\n"),
        ("a: x\n", "---\na: x\n...\n"),
        ("a: x\n", "# one\na: x # two\n\n"),
        ("a: x\nb: |\n  y\n  z\n", "a: x\r\nb: |\r\n  y\r\n  z\r\n"),
        ("a: x\n", "\u{feff}a: x\n"),
        ("a: x\n", "a:\tx\n"),
        ("a: x", "a: x\n"),
    ] {
        same(a, b);
    }
}

#[test]
fn plain_forms_of_null_are_one_value_and_quoted_ones_are_text() {
    for null in ["a:\n", "a: ~\n", "a: null\n"] {
        same(null, "a: null\n");
        for text in ["a: ''\n", "a: \"~\"\n", "a: 'null'\n", "a: x\n"] {
            differ(null, text);
        }
    }
    // The writer has one form for these, so a copy would not say which it was.
    differ("a: Null\n", "a: null\n");
}

#[test]
fn any_other_text_kind_or_order_differs() {
    for (a, b) in [
        ("a: 1.10\n", "a: 1.1\n"),
        ("a: 3.0\n", "a: 3\n"),
        ("a: True\n", "a: true\n"),
        ("a: 1\nb: 2\n", "b: 2\na: 1\n"),
        ("a: 1\n", "a: 1\nb: 2\n"),
        ("a: []\n", "a: {}\n"),
        ("a: [1]\n", "a: 1\n"),
        ("a: [[1], 2]\n", "a: [[1, 2]]\n"),
        ("a: \"x\u{85}y\"\n", "a: x y\n"),
        ("a: 1\n", "a: 1\n---\na: 1\n"),
        ("a: 1\n", ""),
    ] {
        differ(a, b);
    }
}

// The app reads past these without a word, so not even two equal texts count as the same.
#[test]
fn a_tag_an_anchor_or_an_error_never_matches() {
    for text in [
        "a: !!binary aGk=\n",
        "a: !!str x\n",
        "a: ! x\n",
        "a: !<tag:example.com,2026:x> x\n",
        "a: !!map {b: 1}\n",
        "a: !!seq [1]\n",
        "a: &x 1\n",
        "a: &x [1]\n",
        "a: &x {b: 1}\n",
        "a: &x 1\nb: *x\n",
        "a: [\n",
        "a: \"x\n",
    ] {
        differ(text, text);
    }
}
