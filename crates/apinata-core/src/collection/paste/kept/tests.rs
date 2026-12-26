//! Which texts are kept, and how a new name and `seq` go into one.

use super::*;

#[test]
fn comments_are_told_from_other_number_signs() {
    for (text, comments) in [
        ("a: x\n", false),
        ("a: x # c\n", true),
        ("# c\na: x\n", true),
        ("a: 'x # y'\n", false),
        ("a: x#y\n", false),
        ("a: |\n  # x\n", false),
        ("a: |\n  # x\n# c\n", true),
        ("a: \"\\x23\"\n", false),
        // Without counting the escape, its `#` in the written text would hide the comment.
        ("a: \"\\x23\" # c\n", true),
        ("a: \"\\u0023 \\U00000023\" # c\n", true),
        // An alias repeats a `#` in the written text, which would hide a comment too.
        ("a: &a x#y\nb: *a # c\n", true),
        // False answers, all on the side that keeps an original and warns.
        ("a: '\\x23 #'\n", true),
        ("a: [1.10, x#y]\n", true),
    ] {
        assert_eq!(has_comments(text), comments, "{text}");
    }
}

#[test]
fn a_kept_text_is_never_printed() {
    let text = "a: x # token\n";
    let kept = Kept::new(text.to_owned());
    assert!(!format!("{kept:?}").contains("token"));
}

/// `text` as a paste keeps it when its item gets `name` and `seq`.
fn renamed(text: &str, name: &str, seq: u64) -> Option<String> {
    let kept = Kept::new(text.to_owned()).with_info(name, seq)?;
    Some(kept.text().to_owned())
}

#[test]
fn a_new_name_and_seq_change_no_other_byte() {
    for (text, expected) in [
        (
            "# top\ninfo: # why\n  name: x # mine\n  type:   http\n  seq: 1   # first\n\n\nhttp: {url: 'u'} # end",
            "# top\ninfo: # why\n  name: y # mine\n  type:   http\n  seq: 7   # first\n\n\nhttp: {url: 'u'} # end",
        ),
        // Quotes go with the value they are around, and a quoted key is still the key.
        (
            "\"info\":\n    'name': \"x\"\n    \"seq\": 1\n",
            "\"info\":\n    'name': y\n    \"seq\": 7\n",
        ),
        (
            "http:\r\n  url: u\r\ninfo:\r\n  seq: 1 # a\r\n  name: x\r\n",
            "http:\r\n  url: u\r\ninfo:\r\n  seq: 7 # a\r\n  name: y\r\n",
        ),
        (
            "\u{feff}# é\ninfo: {name: x, seq: 1} # b\n",
            "\u{feff}# é\ninfo: {name: \"y\", seq: 7} # b\n",
        ),
        (
            "info:\n  name: ~ # c\n  seq: 1\n",
            "info:\n  name: y # c\n  seq: 7\n",
        ),
        (
            "info:\n  seq:\t1 # c\n  name: x\n",
            "info:\n  seq:\t7 # c\n  name: y\n",
        ),
    ] {
        assert_eq!(renamed(text, "y", 7).as_deref(), Some(expected), "{text}");
    }
}

#[test]
fn a_missing_name_or_seq_gets_a_line_where_the_writer_puts_it() {
    for (text, expected) in [
        (
            "info:\n  name: x # a\n  type: http # b\n  # c\nhttp: {}\n",
            "info:\n  name: x # a\n  type: http # b\n  seq: 7\n  # c\nhttp: {}\n",
        ),
        (
            "info:\r\n  # a\r\n  type: http\r\n  tags: [t] # b\r\n",
            "info:\r\n  # a\r\n  name: x\r\n  type: http\r\n  seq: 7\r\n  tags: [t] # b\r\n",
        ),
        ("info:\n  name: x # a", "info:\n  name: x # a\n  seq: 7"),
        // A new line ends as the one above it does.
        (
            "http: {}\r\ninfo:\n  name: x # a\r\n",
            "http: {}\r\ninfo:\n  name: x # a\n  seq: 7\r\n",
        ),
        (
            "info: {type: http} # a\n",
            "info: {name: \"x\", type: http, seq: 7} # a\n",
        ),
    ] {
        assert_eq!(renamed(text, "x", 7).as_deref(), Some(expected), "{text}");
    }
}

#[test]
fn a_name_that_needs_quotes_gets_them() {
    for (name, block, flow) in [
        ("a # b", "\"a # b\"", "\"a # b\""),
        ("404", "\"404\"", "\"404\""),
        ("a, b}", "a, b}", "\"a, b}\""),
        ("it's \"x\"", "it's \"x\"", "\"it's \\\"x\\\"\""),
    ] {
        let text = "info:\n  name: x # c\n  seq: 1\n";
        let expected = format!("info:\n  name: {block} # c\n  seq: 1\n");
        assert_eq!(renamed(text, name, 1), Some(expected));
        let expected = format!("info: {{name: {flow}, seq: 1}} # c\n");
        assert_eq!(
            renamed("info: {name: x, seq: 1} # c\n", name, 1),
            Some(expected)
        );
    }
}

#[test]
fn a_text_with_no_safe_place_for_the_name_or_seq_is_not_kept() {
    for text in [
        "# c\ndocs: mine\n",
        "info: # c\ndocs: mine\n",
        "info: {} # c\n",
        "info:\n  name: # c\n  seq: 1\n",
        "info:\n  name: [x] # c\n  seq: 1\n",
        "info:\n  name: |-\n    x\n  # c\n  seq: 1\n",
    ] {
        assert_eq!(renamed(text, "y", 7), None, "{text}");
    }
    // A name over two lines has no form that fits on one.
    assert_eq!(renamed("info:\n  name: x # c\n", "a\nb", 7), None);
}

#[test]
fn what_the_writer_would_not_write_stays_as_it_is() {
    for more in [
        "note: 1.10\n",
        "note: 12345678901234567890.123456789\n",
        "note: !!binary aGk=\n",
        "note: &a x\nagain: *a\n",
        "note: True\n",
        "runtime:\n  auth: old\n",
    ] {
        let text = |name, seq| format!("info:\n  name: {name}\n  seq: {seq}\n{more}");
        assert_eq!(renamed(&text("x", 1), "y", 7), Some(text("y", 7)));
    }
}

// Nothing is replaced where the value is right, so it may be of any form.
#[test]
fn a_name_and_seq_that_are_right_already_are_left_alone() {
    for text in [
        "info:\n  name: |-\n    x\n  # c\n  seq: 7\n",
        "a: &x x\ninfo:\n  name: *x\n  seq: 7\n",
    ] {
        assert_eq!(renamed(text, "x", 7).as_deref(), Some(text));
    }
}

/// The `.yml` files under `dir` that hold `info`, other than collection roots, with their paths.
fn items(dir: &std::path::Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).expect("lists") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            items(&path, found);
        } else if path.extension().is_some_and(|e| e == "yml")
            && let Ok(text) = std::fs::read_to_string(&path)
            && read_mapping(text.as_bytes())
                .is_ok_and(|root| root.contains_key("info") && !root.contains_key("opencollection"))
        {
            found.push((path.display().to_string(), text));
        }
    }
}

// A comment on each end shows that nothing around the change moved.
#[test]
fn every_fixture_item_keeps_its_text_under_a_new_name_and_seq() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut found = Vec::new();
    items(&dir, &mut found);
    let mut lost = Vec::new();
    for (path, text) in &found {
        let text = format!("# first\n{text}\n# last");
        match renamed(&text, "new # name", 987) {
            Some(new) => {
                assert!(
                    new.starts_with("# first\n") && new.ends_with("\n# last"),
                    "{path}"
                );
                assert!(new.contains("name: \"new # name\"") && new.contains("seq: 987"));
            }
            None => lost.push(path.clone()),
        }
    }
    assert!(found.len() > 500, "{}", found.len());
    // The `info` of this one is no mapping, so it has no place for either.
    let [lost] = lost.as_slice() else {
        panic!("{lost:?}")
    };
    assert!(lost.ends_with("struct-blockkey-after-blank.yml"), "{lost}");
}

// The comments hold quotes of their own, and no replaced value may take one along.
#[test]
fn a_replaced_value_leaves_the_comment_beside_it() {
    for (name, seq) in [
        ("x", "1"),
        ("'x'", "'1'"),
        ("\"x\"", "\"1\""),
        ("'it''s # x'", "\"\\x31\""),
        ("\"a \\\" # b\"", "0x1"),
        ("x#y", "1.0"),
        ("&n x", "&s 1"),
        ("!!str x", "!!int 1"),
    ] {
        for (info, plain, quoted) in [
            ("info:\n  name: N # it's\n  seq: S # \"c\"\n# d\n", "y", "7"),
            (
                "info:\r\n  name: N\t# \"c\r\n  seq: S  # it's\r\n",
                "y",
                "7",
            ),
            ("info:\n  seq: S # it's\n  name: N # \"c\"", "y", "7"),
            ("info: {name: N, seq: S} # it's \"c\"\n", "\"y\"", "7"),
            ("info: { seq: S , name: N } # it's", "\"y\"", "7"),
            (
                "info: &a {name: N # it's\n  , seq: S # \"c\"\n  } # d\n",
                "\"y\"",
                "7",
            ),
        ] {
            let text = info.replace('N', name).replace('S', seq);
            // An anchor or a tag before the value is kept too.
            let before = |value: &str| match value.split_once(' ') {
                Some((mark, _)) if mark.starts_with(['&', '!']) => format!("{mark} "),
                _ => String::new(),
            };
            let expected = info
                .replace('N', &format!("{}{plain}", before(name)))
                .replace('S', &format!("{}{quoted}", before(seq)));
            assert_eq!(renamed(&text, "y", 7), Some(expected), "{text}");
        }
    }
}

/// Whether `new` is `old` with one piece put in and nothing taken away.
fn only_adds(old: &str, new: &str) -> bool {
    (0..=old.len())
        .filter(|at| old.is_char_boundary(*at))
        .any(|at| new.starts_with(&old[..at]) && new.ends_with(&old[at..]))
        && new.len() > old.len()
}

#[test]
fn a_key_put_in_takes_nothing_away() {
    for (text, expected) in [
        (
            "info: # it's\n  type: http # \"a\"\n  name: x # b\n# d\n",
            "info: # it's\n  type: http # \"a\"\n  name: x # b\n  seq: 7\n# d\n",
        ),
        (
            "info:\n  name: \"x\" # it's \"a\"\n  # b\n  tags: [t]\n",
            "info:\n  name: \"x\" # it's \"a\"\n  # b\n  seq: 7\n  tags: [t]\n",
        ),
        ("info: &a {name: x} # b", "info: &a {name: x, seq: 7} # b"),
        (
            "info: { name: 'x' # it's\n  } # b\n",
            "info: { name: 'x', seq: 7 # it's\n  } # b\n",
        ),
        (
            "info: { name: x, } # b\r\n",
            "info: { name: x, seq: 7, } # b\r\n",
        ),
        (
            "info: # a\n  # b\n  seq: 7 # c\n",
            "info: # a\n  # b\n  name: x\n  seq: 7 # c\n",
        ),
        (
            "info: { # a\n  seq: 7 } # b\n",
            "info: { # a\n  name: \"x\", seq: 7 } # b\n",
        ),
        (
            "---\ninfo:\n  name: x # a\n... # b\n",
            "---\ninfo:\n  name: x # a\n  seq: 7\n... # b\n",
        ),
    ] {
        assert_eq!(renamed(text, "x", 7).as_deref(), Some(expected), "{text}");
        assert!(only_adds(text, expected), "{text}");
    }
}

// Each of these is edited rightly or left to the writer, and a comment is never lost.
#[test]
fn an_odd_text_is_edited_rightly_or_not_at_all() {
    for (text, expected) in [
        // Without a blank after the anchor the brace is taken for a part of it.
        ("info: &a{name: x, seq: 1} # c\n", None),
        ("info: &a{name: x} # c\n", None),
        ("info: &a{\n  name: x # c\n  }\n", None),
        // A line separator ends a line for one of the two parsers only.
        ("info:\n  name: x\u{2028}# c\n  seq: 1\n", None),
        ("info:\n  name: x\u{85}# c\n  seq: 1\n", None),
        // Another place reads the old name.
        ("info:\n  name: &n x # c\n  seq: 1\nmore: *n\n", None),
        ("info: &i\n  name: x # c\n  seq: 1\nmore: *i\n", None),
        ("info:\n  name: x\n    y # c\n  seq: 1\n", None),
        ("info:\n  name: 'x\n    y' # c\n  seq: 1\n", None),
        ("info:\n  name: >-\n    x\n\n  # c\n  seq: 1\n", None),
        (
            "info:\n  name: # c\n    x # d\n  seq: 1\n",
            Some("info:\n  name: # c\n    y # d\n  seq: 7\n"),
        ),
        (
            "? info # a\n: name: x # b\n  seq: 1 # c\n",
            Some("? info # a\n: name: y # b\n  seq: 7 # c\n"),
        ),
        (
            "info:\r  name: x # a\r  seq: 1 # b\r",
            Some("info:\r  name: y # a\r  seq: 7 # b\r"),
        ),
        ("info:\r  name: x # a\rhttp: {} # b\r", None),
    ] {
        assert_eq!(renamed(text, "y", 7).as_deref(), expected, "{text:?}");
    }
}

#[test]
fn a_seq_after_a_value_over_several_lines_follows_its_last_line() {
    for (text, expected) in [
        (
            "info:\n  name: |-\n    x\n  # c\n",
            "info:\n  name: |-\n    x\n  seq: 7\n  # c\n",
        ),
        (
            "info:\n  name: |-\n    x\n# c\nhttp: {} # d\n",
            "info:\n  name: |-\n    x\n  seq: 7\n# c\nhttp: {} # d\n",
        ),
        (
            "info:\n  name: |-\n    x\nhttp: # c\n  url: u # d\n",
            "info:\n  name: |-\n    x\n  seq: 7\nhttp: # c\n  url: u # d\n",
        ),
        (
            "info:\n  name: |- # b\n    x\n",
            "info:\n  name: |- # b\n    x\n  seq: 7\n",
        ),
        (
            "info:\r\n  name: >-\r\n    x\r\n\r\n  # c\r\n  # d\r\n",
            "info:\r\n  name: >-\r\n    x\r\n  seq: 7\r\n\r\n  # c\r\n  # d\r\n",
        ),
        (
            "info:\n  name: >-\r\n    x\r\n\r\n  # c\r\n  # d\r\n",
            "info:\n  name: >-\r\n    x\n  seq: 7\r\n\r\n  # c\r\n  # d\r\n",
        ),
        (
            "info:\n  name: |-\n    x",
            "info:\n  name: |-\n    x\n  seq: 7",
        ),
        // The comment of the next section stays in one piece.
        (
            "info:\n  name: |-\n    x\n\n# about http\n# more\nhttp: {}\n",
            "info:\n  name: |-\n    x\n  seq: 7\n\n# about http\n# more\nhttp: {}\n",
        ),
        (
            "info:\n  name: x\n  type: |-\n    http\n\n# about http\n# more\nhttp: {}\n",
            "info:\n  name: x\n  type: |-\n    http\n  seq: 7\n\n# about http\n# more\nhttp: {}\n",
        ),
    ] {
        assert_eq!(renamed(text, "x", 7).as_deref(), Some(expected), "{text:?}");
        assert!(only_adds(text, expected), "{text:?}");
    }
}

// These spaces belong to the name, unlike the line end the writer adds.
#[test]
fn a_name_that_ends_in_a_space_of_another_kind_keeps_it() {
    for name in ["y\u{a0}", "y\u{3000}"] {
        let expected = format!("info:\n  name: {name} # c\n  seq: 1\n");
        let text = "info:\n  name: x # c\n  seq: 1\n";
        assert_eq!(renamed(text, name, 1), Some(expected), "{name:?}");
    }
}

#[test]
fn a_long_name_stays_on_one_line() {
    let name = "word ".repeat(60) + "end";
    let text = |name: &str| format!("info:\n  name: {name} # c\n  seq: 1\n");
    assert_eq!(renamed(&text("x"), &name, 1), Some(text(&name)));
}
