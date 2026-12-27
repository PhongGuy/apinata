//! Single `info` entries put into a text and taken out of it.

use super::*;
use std::path::Path;

const ORDER: &[&[&str]] = &[order::TOP, order::INFO];

/// `text` with its `seq` set, or removed for `None`.
fn with_seq(text: &str, seq: Option<u64>) -> Option<String> {
    with_info(text, &[("seq", seq.map(Value::from))], ORDER)
}

/// The `.yml` files among the fixtures that hold `info`, other than collection roots, with their
/// paths.
pub(crate) fn fixture_items() -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut open = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).expect("lists") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                open.push(path);
            } else if path.extension().is_some_and(|e| e == "yml")
                && let Ok(text) = std::fs::read_to_string(&path)
                && read_mapping(text.as_bytes()).is_ok_and(|root| {
                    root.contains_key("info") && !root.contains_key("opencollection")
                })
            {
                found.push((path.display().to_string(), text));
            }
        }
    }
    assert!(found.len() > 500, "{}", found.len());
    found
}

#[test]
fn a_removed_entry_takes_its_line_and_nothing_else() {
    for (text, expected) in [
        (
            "# a\ninfo: # b\n  name: x # c\n  seq: 7\n  tags: [t] # d\nnote: 1.10\n",
            "# a\ninfo: # b\n  name: x # c\n  tags: [t] # d\nnote: 1.10\n",
        ),
        // The last entry goes with the line end before it.
        (
            "info:\n  name: x # c\n  seq: 7\n# d\nnote: &a x\nagain: *a\n",
            "info:\n  name: x # c\n# d\nnote: &a x\nagain: *a\n",
        ),
        ("info:\n  name: x\n  seq: 7", "info:\n  name: x"),
        ("info:\n  name: x\n  seq: 7  \n", "info:\n  name: x\n"),
        (
            "info:\r\n  name: x\r\n  seq: 7\r\n\r\nhttp: {}\r\n",
            "info:\r\n  name: x\r\n\r\nhttp: {}\r\n",
        ),
        (
            "info:\r\n  seq: 7\r\n  name: x\r\n",
            "info:\r\n  name: x\r\n",
        ),
        (
            "info:\n  name: x\n  # about it\n  'seq': \"7\"\n",
            "info:\n  name: x\n  # about it\n",
        ),
        // There is nothing to remove.
        ("info: {name: x} # c\n", "info: {name: x} # c\n"),
    ] {
        assert_eq!(with_seq(text, None).as_deref(), Some(expected), "{text:?}");
    }
}

#[test]
fn an_entry_that_does_not_have_its_line_to_itself_is_not_removed() {
    for text in [
        "info: {name: x, seq: 7}\n",
        "info:\n  name: x\n  seq: 7 # mine\n",
        // A lone `\r` ends the comment, so both are on what counts as one line.
        "info:\n  # own\r  seq: 7\n  name: x\n",
        "info:\n  name: x\n  seq: # mine\n    7\n",
        "info:\n  name: x\n  seq:\n    7\n",
        "info:\n  name: x\n  seq:\n",
        "info:\n  name: x\n  seq: [7]\n",
        "info:\n  name: x\n  seq: |-\n    7\n",
        "a: &a 7\ninfo:\n  name: x\n  seq: *a\n",
        // Another place reads it.
        "info:\n  name: x\n  seq: &a 7\nmore: *a\n",
        // Without it `info` would be empty, which is no mapping.
        "info:\n  seq: 7\n",
        "? info\n: seq: 7\n  name: x\n",
        "info: mine\n",
        "docs: mine\n",
        "info: [\n",
    ] {
        assert_eq!(with_seq(text, None), None, "{text:?}");
    }
}

/// `text` with a new `seq` and then without it again must be `text`. Returns whether it took one.
#[track_caller]
fn there_and_back(text: &str) -> bool {
    let Some(numbered) = with_seq(text, Some(987)) else {
        return false;
    };
    assert_ne!(numbered, text);
    let back = with_seq(&numbered, None);
    assert_eq!(back.as_deref(), Some(text), "{numbered:?}");
    true
}

#[test]
fn a_seq_put_in_and_removed_leaves_every_fixture_as_it_was() {
    let mut refused = Vec::new();
    for (path, text) in fixture_items() {
        let mut root = read_mapping(text.as_bytes()).expect("reads");
        change_value(&mut root, &["info", "seq"], None, ORDER);
        let text = with_seq(&text, None).unwrap_or_else(|| to_bruno_yaml(&root));
        let lf = text.replace("\r\n", "\n");
        let crlf = lf.replace('\n', "\r\n");
        let commented = format!("# first\n{lf}\n# last");
        for text in [&lf, lf.trim_end(), &crlf, crlf.trim_end(), &commented] {
            if !there_and_back(text) {
                refused.push(path.clone());
            }
        }
    }
    refused.dedup();
    // The `info` of this one is no mapping.
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].ends_with("struct-blockkey-after-blank.yml"));
}

// Every mix of line ends around the place where the `seq` goes.
#[test]
fn a_seq_put_in_and_removed_leaves_every_line_end_as_it_was() {
    let mut taken = 0;
    for head in ["", "# a@", "http: {}@", "---@"] {
        for name in [
            "name: x",
            "name: x # b",
            "'name': \"x\"  ",
            "name: |-@    x",
        ] {
            for tail in [
                "",
                "@",
                "@@",
                "@# c",
                "@  # c@",
                "@  tags: [t] # c@",
                "@docs: d@",
            ] {
                let text = format!("{head}info:@  {name}{tail}");
                let places = text.matches('@').count();
                // One line end of the other kind at each place in turn, or none.
                for (all, odd) in [("\n", "\r\n"), ("\r\n", "\n"), ("\n", "\r")] {
                    for at in 0..=places {
                        let mut index = 0;
                        let text: String = (text.split_inclusive('@'))
                            .map(|part| {
                                let end = if index == at { odd } else { all };
                                index += 1;
                                part.replace('@', end)
                            })
                            .collect();
                        taken += usize::from(there_and_back(&text));
                    }
                }
            }
        }
    }
    assert!(taken > 1000, "{taken}");
}

// What the app wrote stays as it would write it, so its files keep to the reference bytes.
#[test]
fn an_edit_of_a_written_file_gives_what_the_writer_would() {
    let mut refused = Vec::new();
    for (path, text) in fixture_items() {
        let root = read_mapping(text.as_bytes()).expect("reads");
        let written = to_bruno_yaml(&root);
        for (key, value) in [
            ("seq", Value::from(987)),
            ("name", Value::from("other")),
            ("name", Value::from("404")),
            ("name", Value::from("a: b # c")),
        ] {
            let mut root = root.clone();
            change_value(&mut root, &["info", key], Some(value.clone()), ORDER);
            match with_info(&written, &[(key, Some(value))], ORDER) {
                Some(edited) => assert_eq!(edited, to_bruno_yaml(&root), "{path}"),
                None => refused.push(path.clone()),
            }
        }
    }
    refused.dedup();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].ends_with("struct-blockkey-after-blank.yml"));
}

#[test]
fn a_renumbered_text_is_told_from_any_other_change() {
    let text = |seq: &str| format!("# a\ninfo:\n  name: x # b\n  seq: {seq} # c\nnote: 1.10\n");
    for own in ["1", "0x3", "1.0", "3", "\"3\"", "soon", "~", "&s 1"] {
        let now = text(own.replace(own.trim_start_matches("&s "), "3").as_str());
        assert!(same_but_seq(&text(own), &now), "{own}");
        assert!(!same_but_seq(&text(own), &format!("{now}# d\n")), "{own}");
        // White space at the end counts too.
        assert!(!same_but_seq(&text(own), &format!("{now}\n")), "{own}");
        assert!(!same_but_seq(&text(own), &now.replace("1.10", "1.1")));
        assert!(!same_but_seq(
            &text(own),
            &now.replace("name: x", "name: y")
        ));
    }
    // Another place reads the number, so more than the `seq` would change.
    assert!(!same_but_seq(
        "info:\n  name: x\n  seq: &s 1\nnote: *s\n",
        "info:\n  name: x\n  seq: &s 3\nnote: *s\n"
    ));
    // Not how the app writes a number, though it reads as one.
    assert!(!same_but_seq(&text("1"), &text("0x3")));
    let none = text("3").replace("  seq: 3 # c\n", "");
    let put_in = none.replace("# b\n", "# b\n  seq: 3\n");
    assert!(same_but_seq(&none, &put_in));
    for now in ["soon", "-1", "1.5", "~", "[3]"] {
        assert!(!same_but_seq(&text("1"), &text(now)), "{now}");
    }
    assert!(!same_but_seq(&text("1"), &none));
    assert!(!same_but_seq(&text("1"), "info: ["));
    assert!(!same_but_seq("info: [", &text("3")));
    // The own `seq` has no place that can be written.
    assert!(!same_but_seq(&text(""), &text("3")));
    assert!(!same_but_seq(&text("[1]"), &text("3")));
}
