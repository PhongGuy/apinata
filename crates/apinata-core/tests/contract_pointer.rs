//! `redact_pointer`: a JSON pointer is redacted key by key, so a hidden value that holds `/`
//! or `~` is found behind the pointer's own escapes.

use apinata_core::contract::redact_pointer;

fn mask(text: &str) -> String {
    text.replace("s3/cr~et", "[redacted]")
}

#[test]
fn a_hidden_key_is_masked_through_its_pointer_escapes() {
    assert_eq!(
        redact_pointer("/items/s3~1cr~0et/id", mask),
        "/items/[redacted]/id"
    );
}

#[test]
fn the_empty_pointer_and_plain_keys_pass_through() {
    assert_eq!(redact_pointer("", mask), "");
    assert_eq!(redact_pointer("/items/2/id", mask), "/items/2/id");
}

#[test]
fn a_value_that_spans_two_keys_is_masked_by_the_last_pass() {
    let span = |text: &str| text.replace("a/b", "[redacted]");
    assert_eq!(redact_pointer("/a/b", span), "/[redacted]");
}

#[test]
fn an_escaped_tilde_followed_by_one_stays_a_tilde() {
    // `~01` is the key `~1`, not a `/`.
    let seen = std::cell::RefCell::new(Vec::new());
    let record = |text: &str| {
        seen.borrow_mut().push(text.to_owned());
        text.to_owned()
    };
    assert_eq!(redact_pointer("/~01", record), "/~01");
    assert_eq!(seen.borrow()[0], "~1");
}
