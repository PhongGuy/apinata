//! The line and word edits behind the Emacs and Sublime key maps, over plain text.

use std::ops::Range;

use apinata_app::text_edit::{
    TextEdit, delete_lines, duplicate_lines, join_lines, kill_range, move_lines, next_occurrence,
    select_lines, word_at,
};

// The text after `edit`, and the selection it leaves.
fn run(text: &str, edit: TextEdit) -> (String, Range<usize>) {
    let mut out = text.to_string();
    out.replace_range(edit.range.clone(), &edit.text);
    assert!(
        edit.select.end <= out.len(),
        "{edit:?} selects past {out:?}"
    );
    (out, edit.select)
}

#[test]
fn kill_takes_the_rest_of_the_line_then_the_newline() {
    assert_eq!(kill_range("abc\ndef", 1), Some(1..3));
    assert_eq!(kill_range("abc\ndef", 3), Some(3..4));
    assert_eq!(kill_range("abc\ndef", 5), Some(5..7));
    assert_eq!(kill_range("abc\ndef", 7), None);
    assert_eq!(kill_range("", 0), None);
}

#[test]
fn kill_of_a_blank_rest_takes_the_newline_too() {
    assert_eq!(kill_range("ab  \ncd", 2), Some(2..5));
    assert_eq!(kill_range("ab  ", 2), Some(2..4));
}

#[test]
fn kill_keeps_a_crlf_newline_whole() {
    assert_eq!(kill_range("ab\r\ncd", 1), Some(1..2));
    assert_eq!(kill_range("ab\r\ncd", 2), Some(2..4));
}

#[test]
fn duplicate_copies_the_line_and_selects_the_copy() {
    assert_eq!(
        run("ab\ncd", duplicate_lines("ab\ncd", 1..1)),
        ("ab\nab\ncd".into(), 4..4)
    );
    assert_eq!(
        run("ab\ncd", duplicate_lines("ab\ncd", 4..4)),
        ("ab\ncd\ncd".into(), 7..7)
    );
    assert_eq!(run("", duplicate_lines("", 0..0)), ("\n".into(), 1..1));
}

#[test]
fn duplicate_copies_every_selected_line_and_keeps_crlf() {
    let text = "a\r\nb\r\nc";
    assert_eq!(
        run(text, duplicate_lines(text, 0..4)),
        ("a\r\nb\r\na\r\nb\r\nc".into(), 6..10)
    );
}

#[test]
fn a_selection_ending_at_a_line_start_leaves_that_line_out() {
    assert_eq!(
        run("ab\ncd", duplicate_lines("ab\ncd", 0..3)),
        ("ab\nab\ncd".into(), 3..6)
    );
}

#[test]
fn delete_removes_the_lines_with_their_newline() {
    assert_eq!(
        run("ab\ncd\nef", delete_lines("ab\ncd\nef", 4..4).unwrap()),
        ("ab\nef".into(), 3..3)
    );
    assert_eq!(
        run("ab\ncd\nef", delete_lines("ab\ncd\nef", 0..4).unwrap()),
        ("ef".into(), 0..0)
    );
}

#[test]
fn deleting_the_last_line_takes_the_newline_before_it() {
    assert_eq!(
        run("ab\ncd", delete_lines("ab\ncd", 4..4).unwrap()),
        ("ab".into(), 0..0)
    );
    assert_eq!(
        run("ab\r\ncd", delete_lines("ab\r\ncd", 5..5).unwrap()),
        ("ab".into(), 0..0)
    );
    assert_eq!(
        run("ab", delete_lines("ab", 1..1).unwrap()),
        ("".into(), 0..0)
    );
    assert_eq!(delete_lines("", 0..0), None);
}

#[test]
fn move_up_swaps_with_the_line_above_and_keeps_the_caret_column() {
    assert_eq!(
        run("ab\ncd\nef", move_lines("ab\ncd\nef", 4..4, true).unwrap()),
        ("cd\nab\nef".into(), 1..1)
    );
    assert_eq!(move_lines("ab\ncd", 1..1, true), None);
}

#[test]
fn move_down_swaps_with_the_line_below() {
    assert_eq!(
        run("ab\ncd\nef", move_lines("ab\ncd\nef", 1..1, false).unwrap()),
        ("cd\nab\nef".into(), 4..4)
    );
    assert_eq!(
        run("ab\ncd", move_lines("ab\ncd", 0..2, false).unwrap()),
        ("cd\nab".into(), 3..5)
    );
    assert_eq!(move_lines("ab\ncd", 4..4, false), None);
}

#[test]
fn move_keeps_crlf_between_the_swapped_lines() {
    let text = "ab\r\ncd\r\n";
    assert_eq!(
        run(text, move_lines(text, 0..0, false).unwrap()),
        ("cd\r\nab\r\n".into(), 4..4)
    );
}

#[test]
fn join_pulls_the_next_line_up_with_one_space() {
    assert_eq!(
        run(
            "ab  \n   cd\nef",
            join_lines("ab  \n   cd\nef", 0..0).unwrap()
        ),
        ("ab cd\nef".into(), 2..2)
    );
    assert_eq!(
        run("ab\r\ncd", join_lines("ab\r\ncd", 1..1).unwrap()),
        ("ab cd".into(), 2..2)
    );
    assert_eq!(
        run("ab\n\ncd", join_lines("ab\n\ncd", 0..0).unwrap()),
        ("ab\ncd".into(), 2..2)
    );
    assert_eq!(join_lines("ab", 0..0), None);
}

#[test]
fn join_of_a_selection_joins_all_its_lines() {
    let text = "a\n b\n c\nd";
    assert_eq!(
        run(text, join_lines(text, 0..6).unwrap()),
        ("a b c\nd".into(), 0..5)
    );
}

#[test]
fn select_lines_takes_whole_lines_and_grows_on_repeat() {
    let text = "ab\ncd\nef";
    assert_eq!(select_lines(text, 1..1), 0..3);
    assert_eq!(select_lines(text, 0..3), 0..6);
    assert_eq!(select_lines(text, 0..6), 0..8);
    assert_eq!(select_lines(text, 0..8), 0..8);
}

#[test]
fn word_at_finds_the_word_around_or_before_the_caret() {
    let text = "foo bar_1.baz";
    assert_eq!(word_at(text, 0), 0..3);
    assert_eq!(word_at(text, 3), 0..3);
    assert_eq!(word_at(text, 5), 4..9);
    assert_eq!(word_at(text, 13), 10..13);
    assert_eq!(word_at("  ", 1), 1..1);
}

#[test]
fn next_occurrence_searches_on_then_wraps() {
    let text = "ab x ab x ab";
    assert_eq!(next_occurrence(text, "ab", 2), Some(5..7));
    assert_eq!(next_occurrence(text, "ab", 12), Some(0..2));
    assert_eq!(next_occurrence(text, "zz", 0), None);
    assert_eq!(next_occurrence(text, "", 0), None);
}
