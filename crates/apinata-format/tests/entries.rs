//! Where the entries of a mapping stand in a text.

use apinata_format::entries_of;

/// A key, what stands from its start to the end of that line, and its value as written.
type Found<'t> = (String, String, Option<&'t str>);

/// Whether `info` in `text` is a flow mapping, and its entries.
#[track_caller]
fn info(text: &str) -> (bool, Vec<Found<'_>>) {
    let entries = entries_of(text, "info").unwrap_or_else(|| panic!("found in {text:?}"));
    let list = (entries.list.iter())
        .map(|e| {
            let line = text[e.start..].lines().next().unwrap_or_default();
            let value = e.value.clone().map(|at| &text[at]);
            (e.key.clone(), line.to_owned(), value)
        })
        .collect();
    (entries.flow, list)
}

fn entry<'t>(key: &str, line: &str, value: Option<&'t str>) -> Found<'t> {
    (key.to_owned(), line.to_owned(), value)
}

#[test]
fn a_block_mapping_gives_each_key_and_value_as_it_stands() {
    let text = "# é\ninfo: # why\n  name: Ünï  # mine\n  'type': \"http\"\n  seq:   7\nhttp:\n  name: no\n";
    let expected = [
        entry("name", "name: Ünï  # mine", Some("Ünï")),
        entry("type", "'type': \"http\"", Some("\"http\"")),
        entry("seq", "seq:   7", Some("7")),
    ];
    assert_eq!(info(text), (false, expected.to_vec()));
    // Neither line endings, a byte order mark nor a tab moves anything.
    let other = format!("\u{feff}{}", text.replace('\n', "\r\n")).replace("seq: ", "seq:\t");
    let mut tabbed = expected.to_vec();
    tabbed[2].1 = "seq:\t  7".to_owned();
    assert_eq!(info(&other), (false, tabbed));
}

#[test]
fn a_flow_mapping_is_told_apart() {
    let text = "http: {info: {name: no}}\ninfo: {name: 'a, b', seq: 1} # end\n";
    let expected = vec![
        entry("name", "name: 'a, b', seq: 1} # end", Some("'a, b'")),
        entry("seq", "seq: 1} # end", Some("1")),
    ];
    assert_eq!(info(text), (true, expected));
}

#[test]
fn a_value_that_is_empty_or_no_scalar_has_no_place() {
    let text = "info:\n  name:\n  tags: [a, {b: c}]\n  more:\n    seq: 9\n  seq: ~\n";
    let expected = vec![
        entry("name", "name:", None),
        entry("tags", "tags: [a, {b: c}]", None),
        entry("more", "more:", None),
        entry("seq", "seq: ~", Some("~")),
    ];
    assert_eq!(info(text), (false, expected));
}

#[test]
fn no_mapping_under_the_key_is_none() {
    for text in [
        "",
        "a: 1\n",
        "- info\n",
        "info: x\n",
        "info:\n",
        "info: [a]\n",
        "http:\n  info:\n    a: 1\n",
        "info:\n  ? [a]\n  : 1\n",
        "info:\n  a: [\n",
    ] {
        assert_eq!(entries_of(text, "info"), None, "{text:?}");
    }
}

/// The text of the first value under `info`.
#[track_caller]
fn first_value(text: &str) -> &str {
    let entries = entries_of(text, "info").unwrap_or_else(|| panic!("found in {text:?}"));
    let value = entries.list.first().and_then(|entry| entry.value.clone());
    &text[value.unwrap_or_else(|| panic!("a value in {text:?}"))]
}

#[test]
fn a_quoted_value_ends_at_its_closing_quote() {
    for value in [
        "'x'",
        "\"x\"",
        "''",
        "\"\"",
        "'it''s # é'",
        "''''",
        r#""a \" # b""#,
        r#""a \\""#,
    ] {
        // What follows can hold quotes of its own, which must not be taken for the closing one.
        for after in ["", "  ", " # mine", "\t# it's \"mine\""] {
            for end in ["", "\n", "\r\n", "\n  seq: '1'\n"] {
                let text = format!("info:\n  name: {value}{after}{end}");
                assert_eq!(first_value(&text), value, "{text:?}");
            }
        }
        for after in ["", " ", " # it's \"mine\"\n  "] {
            for end in ["}", ", seq: '1'}\n"] {
                let text = format!("info: {{name: {value}{after}{end}");
                assert_eq!(first_value(&text), value, "{text:?}");
            }
        }
    }
}

#[test]
fn an_anchor_or_a_tag_is_no_part_of_a_value() {
    for before in ["", "&a ", "!!str ", "&a !!str  ", "!!str &a # it's\n    "] {
        for value in ["x", "\u{a0}x", "'x'", "\"x\""] {
            let text = format!("info:\n  name: {before}{value} # mine\n");
            assert_eq!(first_value(&text), value, "{text:?}");
        }
    }
}

#[test]
fn an_anchor_or_a_tag_before_a_mapping_does_not_hide_its_braces() {
    for before in ["&a ", "!!map ", "&a !!map ", "&a # {\n  "] {
        let flow = format!("info: {before}{{name: x}}\n");
        assert!(info(&flow).0, "{flow:?}");
    }
    for before in ["&a", "!!map", "&a # {"] {
        let block = format!("info: {before}\n  name: x\n");
        assert!(!info(&block).0, "{block:?}");
    }
}
