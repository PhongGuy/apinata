use apinata_core::SecretMask;

// Escapes are built from parts so no tool or editor decodes them before the compiler does.
const BS: &str = "\\";

fn mask(secret: &str) -> SecretMask {
    SecretMask::new(&[secret.to_owned()])
}

/// The JSON escape `\uXXXX` for one UTF-16 code unit, in the given hex case.
fn u(unit: u16, upper: bool) -> String {
    if upper {
        format!("{BS}u{unit:04X}")
    } else {
        format!("{BS}u{unit:04x}")
    }
}

#[test]
fn a_secret_with_some_letters_json_escaped_is_redacted() {
    let m = mask("abcd-1234");
    for upper in [false, true] {
        let body = format!(
            r#"{{"k":"a{}cd-12{}4","n":1}}"#,
            u(u16::from(b'b'), upper),
            u(u16::from(b'3'), upper)
        );
        assert_eq!(m.redact(&body), r#"{"k":"[redacted]","n":1}"#, "{body}");
    }
}

#[test]
fn a_secret_with_an_escaped_slash_is_redacted() {
    let m = mask("ab/cd/ef");
    let body = format!(r#"{{"u":"ab{BS}/cd/ef"}}"#);
    assert_eq!(m.redact(&body), r#"{"u":"[redacted]"}"#);
}

#[test]
fn a_secret_with_a_surrogate_pair_is_redacted() {
    let m = mask("pw\u{1F600}xyz");
    for upper in [false, true] {
        let body = format!(
            r#"{{"p":"p{}{}{}xyz"}}"#,
            u(u16::from(b'w'), upper),
            u(0xD83D, upper),
            u(0xDE00, upper)
        );
        assert_eq!(m.redact(&body), r#"{"p":"[redacted]"}"#, "{body}");
    }
}

#[test]
fn a_secret_with_decimal_and_hex_character_references_is_redacted() {
    let m = mask("abcd-1234");
    for body in [
        "<k>&#97;bcd-1234</k>",
        "<k>a&#x62;cd-1&#X32;34</k>",
        "<k>&#97;b&#x63;d-1234</k>",
    ] {
        assert_eq!(m.redact(body), "<k>[redacted]</k>", "{body}");
    }
}

#[test]
fn a_secret_with_named_entities_is_redacted() {
    let m = mask("a&b<c>d\"e'f");
    let body = "<k v=\"a&amp;b<c&gt;d&quot;e&apos;f\"/>";
    assert_eq!(m.redact(body), "<k v=\"[redacted]\"/>");
    let body = "<k>a&amp;b&lt;c>d\"e'f</k>";
    assert_eq!(m.redact(body), "<k>[redacted]</k>");
}

#[test]
fn json_escapes_and_character_references_mix_in_one_secret() {
    let m = mask("abcd-1234");
    let body = format!("x &#97;{}cd-1234 y", u(u16::from(b'b'), false));
    assert_eq!(m.redact(&body), "x [redacted] y");
}

#[test]
fn an_escaped_secret_matches_ignoring_ascii_case() {
    let m = mask("abcd-1234");
    let body = format!("\"A{}CD-1234\"", u(u16::from(b'B'), false));
    assert_eq!(m.redact(&body), "\"[redacted]\"");
}

#[test]
fn a_body_with_escapes_but_no_secret_is_unchanged() {
    let m = mask("abcd-1234");
    let body = format!(
        r#"{{"k":"x{}y {BS}/ {BS}{BS}u0061 &amp; &#97; &#99999999999; &#0; &bogus; {}"}}"#,
        u(u16::from(b'b'), false),
        u(0xD83D, false)
    );
    assert_eq!(m.redact(&body), body);
    assert!(m.byte_spans(body.as_bytes()).is_empty());
}

#[test]
fn a_body_without_escapes_is_byte_identical() {
    let m = mask("abcd-1234");
    let body = r#"{"k":"abcd-1234","other":"plain text, no secret"}"#;
    assert_eq!(
        m.redact(body),
        r#"{"k":"[redacted]","other":"plain text, no secret"}"#
    );
    assert_eq!(m.byte_spans(body.as_bytes()), vec![6..15]);
    let clean = r#"{"k":"nothing here"}"#;
    assert_eq!(m.redact(clean), clean);
}

#[test]
fn a_json_escape_escaped_again_is_read_through_both_levels() {
    // `\\u0062` is `\u0062` once decoded and `b` twice, as JSON echoed inside JSON reads.
    let m = mask("abcd-1234");
    let body = format!("\"a{BS}{BS}u0062cd-1234\"");
    assert_eq!(m.redact(&body), "\"[redacted]\"");
}

#[test]
fn a_secret_that_looks_escaped_in_a_plain_text_body_is_redacted() {
    // A decodable copy is readable whatever the content type says, so the mask fails closed.
    let m = mask("abcd-1234");
    let body = format!("note: a{}cd-1234 end", u(u16::from(b'b'), false));
    assert_eq!(m.redact(&body), "note: [redacted] end");
}

#[test]
fn a_secret_holding_an_escape_sequence_is_still_redacted_as_written() {
    let secret = format!("ab{BS}u0063d-1234");
    let m = mask(&secret);
    let body = format!("text {secret} end");
    assert_eq!(m.redact(&body), "text [redacted] end");
}

#[test]
fn byte_spans_cover_the_whole_escaped_copy_in_raw_bytes() {
    let m = mask("abcd-1234");
    let escaped = format!("&#97;{}cd-1234", u(u16::from(b'b'), false));
    let mut body = vec![0xFF, 0x00];
    body.extend_from_slice(escaped.as_bytes());
    body.extend([0xFE]);
    assert_eq!(m.byte_spans(&body), vec![2..2 + escaped.len()]);
}

#[test]
fn escaped_spans_find_only_the_escaped_copies() {
    let m = mask("abcd-1234");
    let escaped = format!("a{}cd-1234", u(u16::from(b'b'), false));
    let body = format!("abcd-1234 {escaped}");
    assert_eq!(m.escaped_spans(&body), vec![10..10 + escaped.len()]);
    assert!(m.escaped_spans("abcd-1234").is_empty());
}

#[test]
fn a_secret_encoded_twice_is_redacted() {
    let m = mask("abcd-1234");
    for body in [
        "<k>&amp;#97;bcd-1234</k>".to_owned(),
        "<k>&amp;#x61;bcd-1234</k>".to_owned(),
        format!(r#"{{"k":"{BS}{BS}u0061bcd-1234"}}"#),
        format!(r#"{{"k":"{BS}u0026#97;bcd-1234"}}"#),
    ] {
        let out = m.redact(&body);
        assert!(!out.contains("bcd-1234"), "{body} -> {out}");
        assert!(out.contains("[redacted]"), "{body} -> {out}");
    }
}

#[test]
fn a_secret_holding_an_ampersand_encoded_twice_is_redacted() {
    let m = mask("ab&cd-1234");
    assert_eq!(m.redact("<k>ab&amp;amp;cd-1234</k>"), "<k>[redacted]</k>");
}

#[test]
fn a_secret_encoded_three_times_is_left_as_written() {
    let m = mask("abcd-1234");
    let body = "<k>&amp;amp;#97;bcd-1234</k>";
    assert_eq!(m.redact(body), body);
}

#[test]
fn a_secret_with_punctuation_named_references_is_redacted() {
    let m = mask("a/b:c=d+e.f(g)h,i!j?k#l$m%n*o_p");
    let body = "<k>a&sol;b&colon;c&equals;d&plus;e&period;f&lpar;g&rpar;h&comma;i&excl;j\
                &quest;k&num;l&dollar;m&percnt;n&ast;o&lowbar;p</k>";
    assert_eq!(m.redact(body), "<k>[redacted]</k>");
    let m = mask("a[b]c{d}e|f@g^h`i\\j;k");
    let body = "a&lsqb;b&rsqb;c&lcub;d&rcub;e&verbar;f&commat;g&Hat;h&grave;i&bsol;j&semi;k";
    assert_eq!(m.redact(body), "[redacted]");
}

#[test]
fn a_reference_without_its_semicolon_is_decoded_as_a_browser_does() {
    let m = mask("abcd-1234");
    for body in [
        "<p>&#97bcd-1234</p>",
        "<p>&#x61;bc&#100-1234</p>",
        "<p>&#0000097bcd-1234</p>",
    ] {
        assert_eq!(m.redact(body), "<p>[redacted]</p>", "{body}");
    }
    let m = mask("ab&cd<1234");
    assert_eq!(m.redact("<p>ab&ampcd&lt1234</p>"), "<p>[redacted]</p>");
}

#[test]
fn a_hex_reference_without_its_semicolon_reads_every_hex_digit() {
    let m = mask("abcd-1234");
    let body = "<p>&#x61bcd-1234</p>";
    assert_eq!(m.redact(body), body);
}

#[test]
fn a_short_secret_leaves_an_ordinary_page_alone() {
    let m = mask("ab12");
    let page = r#"<!doctype html><html><head><title>Docs &amp; notes</title></head><body>
<p>Copyright &copy;2024 &nbsp;Example&trade; &mdash; all rights&#8230;</p>
<a href="/search?q=ab&lt=2&amp;page=1">next &raquo;</a>
<p>x &lt; y &amp;&amp; y &gt; z; &quot;quoted&quot; it&#39;s &#x27;fine&#x27;</p>
<code>if (a &lt;= b) { c = d &amp; 0x12; }</code>
<p>The secret: a&#98;12</p>
</body></html>"#;
    let out = m.redact(page);
    assert_eq!(out, page.replace("a&#98;12", "[redacted]"));
}
