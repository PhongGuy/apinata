//! `ExampleResponse::authored`: a response written by hand, checked before it is saved.

use apinata_core::{AuthoredError, ExampleBodyKind, ExampleResponse};

fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect()
}

/// The error of a refused response; `ExampleResponse` has no `Debug`, so no `unwrap_err`.
fn refused(result: Result<ExampleResponse, AuthoredError>) -> AuthoredError {
    match result {
        Ok(_) => panic!("accepted"),
        Err(e) => e,
    }
}

fn kind_for(content_type: &str) -> ExampleBodyKind {
    let h = headers(&[("content-type", content_type)]);
    let r = ExampleResponse::authored(200, None, &h, Some("x")).unwrap();
    r.body.unwrap().kind
}

#[test]
fn a_full_response_is_kept_as_given() {
    let h = headers(&[
        ("Content-Type", "application/json; charset=utf-8"),
        ("X-Trace", "abc"),
    ]);
    let r = ExampleResponse::authored(201, Some("Created"), &h, Some("{\"id\":1}")).unwrap();
    assert_eq!(r.status, Some(201));
    assert_eq!(r.status_text.as_deref(), Some("Created"));
    assert_eq!(r.headers, h);
    let body = r.body.unwrap();
    assert_eq!(body.kind, ExampleBodyKind::Json);
    assert_eq!(body.data, "{\"id\":1}", "JSON is not re-indented");
}

#[test]
fn the_body_kind_follows_the_content_type() {
    assert_eq!(kind_for("application/json"), ExampleBodyKind::Json);
    assert_eq!(kind_for("application/xml"), ExampleBodyKind::Xml);
    assert_eq!(kind_for("text/html; charset=utf-8"), ExampleBodyKind::Html);
    assert_eq!(kind_for("text/plain"), ExampleBodyKind::Text);
    assert_eq!(kind_for("image/svg+xml"), ExampleBodyKind::Text);
    let r = ExampleResponse::authored(200, None, &[], Some("x")).unwrap();
    assert_eq!(r.body.unwrap().kind, ExampleBodyKind::Text);
}

#[test]
fn no_body_and_an_empty_body_differ() {
    let none = ExampleResponse::authored(204, None, &[], None).unwrap();
    assert!(none.body.is_none());
    let empty = ExampleResponse::authored(200, None, &[], Some("")).unwrap();
    let body = empty.body.unwrap();
    assert_eq!((body.kind, body.data.as_str()), (ExampleBodyKind::Text, ""));
}

#[test]
fn a_blank_status_text_is_left_out() {
    let r = ExampleResponse::authored(200, Some("  "), &[], None).unwrap();
    assert_eq!(r.status_text, None);
}

#[test]
fn the_status_must_be_100_to_599() {
    for status in [0, 99, 600, 999] {
        let e = refused(ExampleResponse::authored(status, None, &[], None));
        assert_eq!(e, AuthoredError::Status { status });
        assert!(e.to_string().contains("between 100 and 599"), "{e}");
    }
    for status in [100, 599] {
        assert!(ExampleResponse::authored(status, None, &[], None).is_ok());
    }
}

#[test]
fn the_status_text_has_no_line_break_and_at_most_256_chars() {
    for text in ["OK\nX-Injected: 1", "OK\r"] {
        let e = refused(ExampleResponse::authored(200, Some(text), &[], None));
        assert!(matches!(e, AuthoredError::StatusText { .. }), "{e}");
    }
    // Counted in chars, not bytes: 256 two-byte letters fit.
    let fits = "é".repeat(256);
    assert!(ExampleResponse::authored(200, Some(&fits), &[], None).is_ok());
    let long = "é".repeat(257);
    let e = refused(ExampleResponse::authored(200, Some(&long), &[], None));
    assert!(matches!(e, AuthoredError::StatusText { .. }), "{e}");
}

#[test]
fn at_most_100_headers() {
    let many: Vec<(String, String)> = (0..101).map(|i| (format!("X-H{i}"), "v".into())).collect();
    assert!(ExampleResponse::authored(200, None, &many[..100], None).is_ok());
    let e = refused(ExampleResponse::authored(200, None, &many, None));
    assert_eq!(e, AuthoredError::TooManyHeaders { count: 101 });
}

#[test]
fn a_header_must_be_valid_http_and_bounded() {
    let bad = [
        ("", "v".to_owned()),
        ("bad name", "v".to_owned()),
        ("X-Ok", "line\nbreak".to_owned()),
        ("X-Ok", "nul\0".to_owned()),
        ("X-Ok", "v".repeat(4097)),
    ];
    for (name, value) in bad {
        let h = vec![
            ("X-First".to_owned(), "1".to_owned()),
            (name.to_owned(), value),
        ];
        let e = refused(ExampleResponse::authored(200, None, &h, None));
        assert!(
            matches!(e, AuthoredError::Header { position: 2, .. }),
            "{name}: {e}"
        );
    }
    let long_name = vec![("x".repeat(257), "v".to_owned())];
    let e = refused(ExampleResponse::authored(200, None, &long_name, None));
    assert!(
        matches!(e, AuthoredError::Header { position: 1, .. }),
        "{e}"
    );
    let edge = vec![("x".repeat(256), "v".repeat(4096))];
    assert!(ExampleResponse::authored(200, None, &edge, None).is_ok());
}

#[test]
fn a_header_value_may_hold_non_ascii_text() {
    let h = headers(&[("X-City", "K\u{f8}benhavn")]);
    assert!(ExampleResponse::authored(200, None, &h, None).is_ok());
}

#[test]
fn an_error_never_quotes_the_header() {
    let h = headers(&[("X-Secret-Name", "secret-Value-1\nmore")]);
    let e = refused(ExampleResponse::authored(200, None, &h, None));
    let shown = format!("{e} {e:?}");
    assert!(!shown.contains("secret-Value-1"), "{shown}");
    assert!(!shown.contains("X-Secret-Name"), "{shown}");
}

#[test]
fn the_body_must_be_under_the_limit() {
    let limit = usize::try_from(ExampleResponse::BODY_LIMIT).unwrap();
    let fits = "a".repeat(limit - 1);
    assert!(ExampleResponse::authored(200, None, &[], Some(&fits)).is_ok());
    let over = "a".repeat(limit);
    let e = refused(ExampleResponse::authored(200, None, &[], Some(&over)));
    assert_eq!(
        e,
        AuthoredError::BodyTooLarge {
            bytes: ExampleResponse::BODY_LIMIT,
            limit: ExampleResponse::BODY_LIMIT
        }
    );
}

#[test]
fn a_binary_content_type_with_a_body_is_refused() {
    for content_type in ["image/png", "application/octet-stream", "application/pdf"] {
        let h = headers(&[("Content-Type", content_type)]);
        let e = refused(ExampleResponse::authored(200, None, &h, Some("x")));
        assert_eq!(e, AuthoredError::BinaryBody);
        assert_eq!(e.to_string(), "binary bodies cannot be written by hand");
        // Headers alone describe nothing binary that would be written.
        assert!(ExampleResponse::authored(200, None, &h, None).is_ok());
    }
}
