//! A find scan asks whether it was superseded once per line and stops as soon as it was, and a
//! pattern that needs too much work ends it with an error.

use std::cell::Cell;

use apinata_app::body_find::{
    FIND_HIT_CAP, FindOptions, Finder, InvalidPattern, RowMatches, find_in_chunked_until,
    find_in_chunked_with,
};
use apinata_app::body_text::chunk_lines;
use apinata_core::regex::TooCostly;

fn finder(query: &str, regex: bool) -> Finder {
    let options = FindOptions {
        regex,
        ..FindOptions::default()
    };
    Finder::new(query, options).unwrap().unwrap()
}

fn text() -> String {
    vec!["{\"id\": 1, \"name\": \"x\"}"; 1_000].join("\n")
}

// A cancel question that answers yes from its `stop`th asking on, counting every asking.
fn stop_at(asked: &Cell<usize>, stop: usize) -> impl Fn() -> bool + '_ {
    move || {
        asked.set(asked.get() + 1);
        asked.get() >= stop
    }
}

#[test]
fn an_editor_scan_stops_on_the_line_it_is_cancelled_at() {
    let asked = Cell::new(0);
    let found = finder("id", false).find_in_text_until(&text(), FIND_HIT_CAP, stop_at(&asked, 4));
    assert_eq!(found, None);
    assert_eq!(asked.get(), 4);
}

#[test]
fn an_editor_scan_never_cancelled_finds_what_the_capped_scan_finds() {
    let (text, finder) = (text(), finder("i.", true));
    let found = finder.find_in_text_until(&text, 50, || false);
    assert_eq!(found, Some(finder.find_in_text_capped(&text, 50)));
}

#[test]
fn a_rows_scan_stops_on_the_line_it_is_cancelled_at() {
    let chunked = chunk_lines(&text(), 8);
    let asked = Cell::new(0);
    let found = find_in_chunked_until(&chunked, &finder("name", false), stop_at(&asked, 3));
    assert_eq!(found, None);
    assert_eq!(asked.get(), 3);
}

#[test]
fn a_rows_scan_never_cancelled_finds_what_the_plain_scan_finds() {
    let (chunked, finder) = (chunk_lines(&text(), 8), finder("name", false));
    let found = find_in_chunked_until(&chunked, &finder, || false).unwrap();
    assert_eq!(found, find_in_chunked_with(&chunked, &finder));
    assert_eq!(found.unwrap().matches.len(), 1_000);
}

/// `(a+)+$` finishes on this, at more than half of what a whole body may cost.
const HALF: &str = "aaaaaaaaaaaaaaaaaaaa!";

#[test]
fn the_lines_of_a_body_share_one_work_limit() {
    let find = finder("(a+)+$", true);
    let (one, two) = (HALF.to_owned(), format!("{HALF}\n{HALF}"));
    assert_eq!(find.find_in_text(&one), Ok(vec![]));
    assert_eq!(find.find_in_text(&two), Err(TooCostly::Subject));
    let rows = |text: &str| find_in_chunked_with(&chunk_lines(text, 8), &find);
    assert_eq!(rows(&one), Ok(RowMatches::default()));
    assert_eq!(rows(&two), Err(TooCostly::Subject));
}

#[test]
fn a_costly_line_takes_the_hits_before_it_along() {
    let find = finder("(a+)+$", true);
    let costly = format!("aaa\naaa\naaa\n{}!", "a".repeat(30));
    assert_eq!(find.find_in_text("aaa\naaa"), Ok(vec![0..3, 4..7]));
    assert_eq!(find.find_in_text(&costly), Err(TooCostly::Subject));
    // The cap is passed on the third line, so the costly one is never searched.
    let capped = find.find_in_text_capped(&costly, 2);
    assert_eq!(capped, Ok((vec![0..3, 4..7], true)));
}

#[test]
fn the_length_limit_counts_the_whole_word_wrapping_and_no_literal() {
    let whole_word = FindOptions {
        whole_word: true,
        ..FindOptions::default()
    };
    let long = "x".repeat(4097);
    assert!(Finder::new(&long, FindOptions::default()).is_ok());
    // The wrapping is 33 characters.
    assert!(Finder::new(&long[..4063], whole_word).is_ok());
    assert_eq!(
        Finder::new(&long[..4064], whole_word).unwrap_err(),
        InvalidPattern
    );
}
