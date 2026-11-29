//! `ExampleResponse::scrub` and `request_secrets`: what a saved example keeps of a response.

use crate::common;

use apinata_core::{
    Collection, ContextOptions, ExampleBodyKind, ExampleResponse, MemoryStore, Response,
    SecretStore, VarContext, derived_secrets, request_secrets,
};
use common::{request as file, write_tree};
use std::sync::Arc;

const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
const REQUEST: &str = "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"https://x.test/\"\n  headers:\n    - name: X-Token\n      value: \"{{token}}\"\n";
const TOKEN: &str = "s3cr3t-Token";

/// The secrets `r.yml` knows with `dev` selected and `token` stored, plus `derived`.
fn secrets(derived: &[String]) -> Vec<apinata_core::NamedSecret> {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("r.yml", REQUEST),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let store = MemoryStore::new();
    store.set(&c.secret_key("dev", "token"), TOKEN).unwrap();
    let ctx = VarContext::new(
        &c,
        ContextOptions::new().env("dev").secrets(Arc::new(store)),
    )
    .expect("context");
    request_secrets(file(&c, "r.yml"), &ctx, derived).expect("resolves")
}

fn echoed() -> ExampleResponse {
    ExampleResponse::from_response(
        &Response::new(200)
            .with_header("set-cookie", "sid=abc123; Path=/")
            .with_header("x-token", TOKEN)
            .with_text_body(format!("{{\"token\":\"{TOKEN}\"}}")),
    )
}

#[test]
fn without_secrets_only_the_headers_are_masked() {
    let mut example = echoed();
    let scrubbed = example.scrub(None);
    assert!(!scrubbed.withheld);
    assert_eq!(
        example.headers,
        vec![
            ("set-cookie".to_owned(), "sid=[redacted]".to_owned()),
            ("x-token".to_owned(), TOKEN.to_owned()),
        ]
    );
    assert!(example.body.unwrap().data.contains(TOKEN));
}

#[test]
fn known_secrets_become_placeholders_in_headers_and_text_body() {
    let mut example = echoed();
    let scrubbed = example.scrub(Some(&secrets(&[])));
    assert!(!scrubbed.withheld);
    assert_eq!(
        example.headers,
        vec![
            ("set-cookie".to_owned(), "sid=[redacted]".to_owned()),
            ("x-token".to_owned(), "{{token}}".to_owned()),
        ]
    );
    assert_eq!(example.body.unwrap().data, "{\"token\":\"{{token}}\"}");
}

#[test]
fn a_binary_body_holding_a_secret_is_withheld_and_the_description_says_so() {
    let bytes = [b"\xff\x00".as_slice(), TOKEN.as_bytes(), b"\xfe"].concat();
    let mut example = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "application/octet-stream")
            .with_body(bytes, String::new()),
    );
    assert_eq!(example.body.as_ref().unwrap().kind, ExampleBodyKind::Binary);
    let scrubbed = example.scrub(Some(&secrets(&[])));
    assert!(scrubbed.withheld);
    assert!(example.body.is_none());
    assert_eq!(example.status, Some(200));
    assert_eq!(
        scrubbed.description(""),
        ExampleResponse::WITHHELD_NOTE.to_owned()
    );
    assert_eq!(
        scrubbed.description("mine"),
        format!("mine\n{}", ExampleResponse::WITHHELD_NOTE)
    );
}

#[test]
fn a_binary_body_holding_a_secret_as_utf16_is_withheld() {
    for little in [true, false] {
        let wide: Vec<u8> = TOKEN
            .encode_utf16()
            .flat_map(|u| {
                if little {
                    u.to_le_bytes()
                } else {
                    u.to_be_bytes()
                }
            })
            .collect();
        let mut example = ExampleResponse::from_response(
            &Response::new(200)
                .with_header("content-type", "application/octet-stream")
                .with_body([b"\xff\xfe".as_slice(), &wide].concat(), String::new()),
        );
        assert!(
            example.scrub(Some(&secrets(&[]))).withheld,
            "little {little}"
        );
        assert!(example.body.is_none());
    }
}

#[test]
fn a_clean_binary_body_is_kept_and_the_description_is_untouched() {
    let mut example = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "application/octet-stream")
            .with_body(vec![0xff, 0x00, 1, 2], String::new()),
    );
    let before = example.body.clone();
    let scrubbed = example.scrub(Some(&derived_secrets(&[TOKEN.to_owned()])));
    assert!(!scrubbed.withheld);
    assert_eq!(example.body, before);
    assert_eq!(scrubbed.description("mine"), "mine");
}

#[test]
fn request_secrets_put_derived_values_after_the_named_ones() {
    let found = secrets(&["derived-Value-1".to_owned()]);
    let labels: Vec<&str> = found.iter().map(|s| s.label()).collect();
    assert_eq!(labels, ["token", "derived credential"]);
    assert_eq!(found[1].placeholder(), "[redacted]");
}

#[test]
fn only_a_whole_response_under_the_limit_is_savable() {
    assert!(ExampleResponse::savable(
        &Response::new(200).with_text_body("ok")
    ));
    assert!(!ExampleResponse::savable(
        &Response::new(200).with_text_body("ok").with_truncated(10)
    ));
    let limit = ExampleResponse::BODY_LIMIT as usize;
    assert!(!ExampleResponse::savable(
        &Response::new(200).with_body(vec![b'a'; limit], "")
    ));
    assert!(ExampleResponse::savable(
        &Response::new(200).with_body(vec![b'a'; limit - 1], "")
    ));
}

#[test]
fn has_example_matches_a_name_trimmed_as_core_trims_it() {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", REQUEST)]);
    let mut c = Collection::open(dir.path()).expect("opens");
    let item = apinata_core::ItemPath::new("r.yml").expect("path");
    c.add_example(&item, "one", "", &ExampleResponse::new(200))
        .expect("added");
    let request = file(&c, "r.yml");
    // U+FEFF is JavaScript whitespace but not Rust's.
    assert!(request.has_example("\u{feff}one "));
    assert!(!request.has_example("two"));
}

fn has_length(example: &ExampleResponse) -> bool {
    (example.headers.iter()).any(|(n, _)| n.eq_ignore_ascii_case("content-length"))
}

#[test]
fn a_reindented_body_drops_only_the_stale_content_length() {
    let compact = "{\"a\":1}";
    let example = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("Content-Type", "application/json")
            .with_header("Content-Length", compact.len().to_string())
            .with_text_body(compact),
    );
    assert_eq!(example.body.as_ref().unwrap().data, "{\n  \"a\": 1\n}");
    assert_eq!(
        example.headers,
        [("content-type".to_owned(), "application/json".to_owned())]
    );
}

#[test]
fn a_body_saved_as_received_keeps_its_content_length() {
    let text = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "text/plain")
            .with_header("content-length", "5")
            .with_text_body("hello"),
    );
    assert!(has_length(&text));
    let json = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "application/json")
            .with_header("content-length", "12")
            .with_text_body("{\n  \"a\": 1\n}"),
    );
    assert!(has_length(&json), "already laid out as saved");
    let binary = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "image/png")
            .with_header("content-length", "3")
            .with_body(vec![0x89, 0x50, 0xff], ""),
    );
    assert!(has_length(&binary), "base64 decodes to the received bytes");
}

#[test]
fn a_scrub_that_changes_the_body_drops_the_content_length() {
    let body = format!("token={TOKEN}");
    let response = |body: &str| {
        Response::new(200)
            .with_header("content-type", "text/plain")
            .with_header("content-length", body.len().to_string())
            .with_text_body(body.to_owned())
    };
    let mut replaced = ExampleResponse::from_response(&response(&body));
    replaced.scrub(Some(&derived_secrets(&[TOKEN.to_owned()])));
    assert!(!has_length(&replaced), "a placeholder changes the length");
    let mut clean = ExampleResponse::from_response(&response("nothing here"));
    clean.scrub(Some(&derived_secrets(&[TOKEN.to_owned()])));
    assert!(has_length(&clean));
    let mut withheld = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "application/octet-stream")
            .with_header("content-length", TOKEN.len().to_string())
            .with_body(TOKEN.as_bytes().to_vec(), ""),
    );
    assert!(
        withheld
            .scrub(Some(&derived_secrets(&[TOKEN.to_owned()])))
            .withheld
    );
    assert!(!has_length(&withheld), "no body is left to measure");
}

#[test]
fn a_decoded_body_drops_the_wire_coding_and_length() {
    let decoded = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "text/plain")
            .with_header("content-encoding", "gzip")
            .with_header("content-length", "25")
            .with_text_body("hello")
            .with_encoded_size(25),
    );
    assert_eq!(
        decoded.headers,
        [("content-type".to_owned(), "text/plain".to_owned())]
    );
    // Kept as sent, the coded bytes are what the example saves, so their headers stay true.
    let raw = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "application/octet-stream")
            .with_header("content-encoding", "gzip")
            .with_header("content-length", "3")
            .with_body(vec![0x1f, 0x8b, 0x08], ""),
    );
    assert_eq!(raw.headers.len(), 3, "{:?}", raw.headers);
}

// Escapes are built from parts so no tool or editor decodes them before the compiler does.
const BS: &str = "\\";

fn typed(content_type: &str, body: &str) -> ExampleResponse {
    ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", content_type)
            .with_header("x-token", "&#115;3cr3t-Token")
            .with_text_body(body.to_owned()),
    )
}

#[test]
fn escaped_copies_in_headers_and_text_bodies_become_redacted() {
    let json = format!(r#"{{"token":"s3cr3t-{BS}u0054oken"}}"#);
    for (kind, body, want) in [
        (
            "application/json",
            json.as_str(),
            r#""token": "[redacted]""#,
        ),
        (
            "application/xml",
            "<t>s3cr3t-&#84;oken</t>",
            "<t>[redacted]</t>",
        ),
    ] {
        let mut example = typed(kind, body);
        assert!(!example.scrub(Some(&secrets(&[]))).withheld, "{kind}");
        assert_eq!(example.headers[1].1, "[redacted]", "{kind}");
        let data = example.body.expect("kept").data;
        assert!(data.contains(want), "{kind}: {data}");
        assert!(!data.contains("3cr3t"), "{kind}: {data}");
    }
}

#[test]
fn a_binary_body_holding_an_escaped_secret_is_withheld() {
    let bytes = [b"\xff\x00".as_slice(), b"&#115;3cr3t-Token", b"\xfe"].concat();
    let mut example = ExampleResponse::from_response(
        &Response::new(200)
            .with_header("content-type", "application/octet-stream")
            .with_body(bytes, String::new()),
    );
    assert!(example.scrub(Some(&secrets(&[]))).withheld);
    assert!(example.body.is_none());
}

#[test]
fn a_body_with_escapes_and_no_secret_is_kept_byte_for_byte() {
    let body = format!(r#"{{"a":"x{BS}u0062y{BS}n","b":"&amp;&#97;"}}"#);
    let mut example = typed("text/plain", &body);
    example.scrub(Some(&secrets(&[])));
    assert_eq!(example.body.expect("kept").data, body);
}
