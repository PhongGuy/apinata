use apinata_core::{FormKind, FormPolicy, WireForm, host_forms, replace_ascii_ci, wire_forms};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use percent_encoding::{AsciiSet, CONTROLS, NON_ALPHANUMERIC, utf8_percent_encode};

const AWKWARD: &str = "Ab1 \"q\"/x+y";
const UNI: &str = "p&ss/wörd<x>+ 1";
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
const QUERY: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'\'');
const SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'?')
    .add(b'{')
    .add(b'}')
    .add(b'/')
    .add(b'%');

fn p() -> FormPolicy {
    FormPolicy::new(4, 6)
}
fn texts(v: &str, policy: FormPolicy) -> Vec<String> {
    wire_forms(v, policy).into_iter().map(|f| f.text).collect()
}
fn has(forms: &[String], f: &str) -> bool {
    forms.iter().any(|x| x == f)
}
fn pct(v: &str, set: &'static AsciiSet) -> String {
    utf8_percent_encode(v, set).to_string()
}

#[test]
fn the_whatwg_and_uri_component_sets_are_listed() {
    let forms = texts(AWKWARD, p());
    for (name, f) in [
        ("query", pct(AWKWARD, QUERY)),
        ("segment", pct(AWKWARD, SEGMENT)),
        ("query again", pct(&pct(AWKWARD, QUERY), UNRESERVED)),
        ("segment again", pct(&pct(AWKWARD, SEGMENT), UNRESERVED)),
        ("encodeURIComponent", "Ab1%20%22q%22%2Fx%2By".to_owned()),
        (
            "encodeURIComponent lower",
            "Ab1%20%22q%22%2fx%2by".to_owned(),
        ),
        ("php slash", "Ab1 \\\"q\\\"\\/x+y".to_owned()),
    ] {
        assert!(has(&forms, &f), "{name}: {f} missing");
    }
    let mut u = url::Url::parse("http://h.test/").unwrap();
    u.set_password(Some(AWKWARD)).unwrap();
    assert!(has(&forms, u.password().unwrap()), "url password");
    let mut u = url::Url::parse("http://h.test/").unwrap();
    u.set_path(AWKWARD);
    assert!(has(&forms, u.path().trim_start_matches('/')), "url path");
}

#[test]
fn go_html_and_slash_rescapes_come_in_both_hex_cases() {
    let forms = texts(UNI, p());
    for f in [
        "p\\u0026ss\\/w\\u00f6rd\\u003cx\\u003e+ 1",
        "p\\u0026ss\\/w\\u00F6rd\\u003Cx\\u003E+ 1",
        "p\\u0026ss/w\\u00f6rd\\u003cx\\u003e+ 1",
    ] {
        assert!(has(&forms, f), "{f} missing");
    }
}

#[test]
fn the_unicode_escape_covers_every_character() {
    let forms = texts(AWKWARD, p());
    assert!(has(
        &forms,
        "\\u0041\\u0062\\u0031\\u0020\\u0022\\u0071\\u0022\\u002F\\u0078\\u002B\\u0079"
    ));
    assert!(has(
        &forms,
        "\\u0041\\u0062\\u0031\\u0020\\u0022\\u0071\\u0022\\u002f\\u0078\\u002b\\u0079"
    ));
}

#[test]
fn kinds_follow_how_each_form_matches() {
    let forms = wire_forms(AWKWARD, p());
    let kind_of = |t: &str| forms.iter().find(|f| f.text == t).map(|f| f.kind);
    assert_eq!(kind_of(AWKWARD), Some(FormKind::Text));
    assert_eq!(kind_of(&STANDARD.encode(AWKWARD)), Some(FormKind::Base64));
    let fragment = &apinata_core::base64_fragment_forms("hunter22")[0];
    let forms = wire_forms("hunter22", p());
    assert!(
        forms
            .iter()
            .any(|f| &f.text == fragment && f.kind == FormKind::Base64Fragment)
    );
}

#[test]
fn basic_forms_ignore_the_floors_and_extended_ones_obey_them() {
    let short = wire_forms("A/b", p());
    let t: Vec<&str> = short.iter().map(|f| f.text.as_str()).collect();
    assert!(t.contains(&"A/b") && t.contains(&"A%2Fb"), "{t:?}");
    assert!(
        !t.contains(&"a/b"),
        "lowercase is Extended and under 6 characters"
    );
    assert!(short.iter().all(|f| f.kind == FormKind::Text));
    // A value under min_value_chars gets Basic forms only; a high form floor drops base64.
    let none = wire_forms("Ab1_", FormPolicy::new(5, 1));
    assert!(
        none.iter()
            .all(|f| f.kind == FormKind::Text && !f.text.contains("\\u"))
    );
    let high = wire_forms("Ab1_", FormPolicy::new(4, 100));
    assert!(
        high.iter()
            .all(|f| f.kind == FormKind::Text && !f.text.contains("\\u"))
    );
    assert!(
        wire_forms("Ab1_", FormPolicy::new(4, 1))
            .iter()
            .any(|f| f.kind == FormKind::Base64Fragment)
    );
}

#[test]
fn the_list_is_deduplicated_longest_first_and_never_empty_text() {
    assert!(wire_forms("", p()).is_empty());
    for v in [AWKWARD, UNI, "x", "a b"] {
        let forms: Vec<WireForm> = wire_forms(v, p());
        assert!(forms.iter().all(|f| !f.text.is_empty()), "{v}");
        assert!(
            forms.windows(2).all(|w| w[0].text.len() >= w[1].text.len()),
            "{v}"
        );
        let mut keys: Vec<(&str, FormKind)> =
            forms.iter().map(|f| (f.text.as_str(), f.kind)).collect();
        let n = keys.len();
        keys.sort_by_key(|k| (k.0.to_owned(), k.1 as u8));
        keys.dedup();
        assert_eq!(keys.len(), n, "{v}");
    }
}

#[test]
fn host_forms_give_lowercase_punycode_and_unicode() {
    let forms = host_forms("Bücher.EXAMPLE");
    assert!(forms.contains(&"bücher.example".to_owned()), "{forms:?}");
    assert!(
        forms.contains(&"xn--bcher-kva.example".to_owned()),
        "{forms:?}"
    );
}

#[test]
fn replace_ascii_ci_is_left_to_right_and_non_overlapping() {
    assert_eq!(replace_ascii_ci("aXbxAXc", "ax", "-"), "-bx-c");
    assert_eq!(replace_ascii_ci("aaa", "aa", "-"), "-a");
    assert_eq!(replace_ascii_ci("é Ab é", "ab", "[x]"), "é [x] é");
    assert_eq!(replace_ascii_ci("abc", "", "-"), "abc");
}

// A match may hold characters a display draws as nothing; they go with it.
#[test]
fn replace_ascii_ci_matches_across_invisible_characters() {
    assert_eq!(
        replace_ascii_ci("x a\u{200b}B\u{ad}cd y", "abcd", "-"),
        "x - y"
    );
    assert_eq!(
        replace_ascii_ci("\u{feff}abcd\u{200b}", "abcd", "-"),
        "\u{feff}-\u{200b}"
    );
    assert_eq!(replace_ascii_ci("a\u{a0}bc", "a bc", "-"), "-");
}

#[test]
fn replace_ascii_ci_matches_a_needle_drawn_shorter_than_four_as_written() {
    assert_eq!(
        replace_ascii_ci("a cat", "a\u{fe0f}\u{fe0f}\u{fe0f}", "-"),
        "a cat"
    );
    assert_eq!(
        replace_ascii_ci(
            "a\u{fe0f}\u{fe0f}\u{fe0f}",
            "a\u{fe0f}\u{fe0f}\u{fe0f}",
            "-"
        ),
        "-"
    );
}

#[test]
fn replace_ascii_ci_masks_a_needles_own_invisible_edges() {
    assert_eq!(
        replace_ascii_ci("x\u{200b}\u{200b}abcd", "\u{200b}abcd", "-"),
        "x\u{200b}-"
    );
}

// One match's edge may reach the invisible character another match already took.
#[test]
fn replace_ascii_ci_never_reaches_back_into_an_earlier_match() {
    let needle = "\u{200b}abcd\u{200b}";
    assert_eq!(replace_ascii_ci("abcd\u{200b}abcd", needle, "-"), "--");
}

// Every text up to five pieces long, built from a secret's pieces, invisible characters and
// spaces, is replaced without a panic and keeps no drawn secret.
#[test]
fn replace_ascii_ci_leaves_no_drawn_needle_in_any_mix() {
    let pieces = [
        "a", "b", "c", "d", "ab", "cd", "abcd", "\u{200b}", "\u{ad}", " ", "\u{a0}", "x",
    ];
    let needles = ["\u{200b}abcd\u{200b}", "abcd", "ab\u{ad}cd", "\u{ad}a bc"];
    let mut texts = vec![String::new()];
    for _ in 0..5 {
        let longer: Vec<String> = (texts.iter())
            .flat_map(|t| pieces.iter().map(move |p| format!("{t}{p}")))
            .collect();
        texts.extend(longer.into_iter().filter(|t| t.chars().count() <= 10));
        texts.sort();
        texts.dedup();
    }
    for needle in needles {
        let drawn = apinata_core::shown_text(needle).to_ascii_uppercase();
        for text in &texts {
            let out = replace_ascii_ci(text, needle, "-");
            let shown = apinata_core::shown_text(&out).to_ascii_uppercase();
            assert!(!shown.contains(&drawn), "{needle:?} in {text:?}: {out:?}");
        }
    }
}

#[test]
fn html_and_non_ascii_escapes_vary_in_hex_case_independently() {
    let forms = texts(UNI, p());
    for f in [
        "p\\u0026ss\\/w\\u00F6rd\\u003cx\\u003e+ 1",
        "p\\u0026ss\\/w\\u00f6rd\\u003Cx\\u003E+ 1",
    ] {
        assert!(has(&forms, f), "{f} missing");
    }
    let forms = texts("\u{1F600}emoji&<>x", p());
    for f in [
        "\\uD83D\\uDE00emoji\\u0026\\u003c\\u003ex",
        "\\ud83d\\ude00emoji\\u0026\\u003C\\u003Ex",
    ] {
        assert!(has(&forms, f), "{f} missing");
    }
}

#[test]
fn host_forms_decode_percent_escapes_like_the_url_crate() {
    assert!(host_forms("p%41ss0").contains(&"pass0".to_owned()));
}

#[test]
fn every_legacy_list_is_a_subset_of_the_generator() {
    use crate::secret_forms_legacy as old;
    let corpus = [
        AWKWARD,
        UNI,
        "Sk Live/9é😀Q",
        "k>?~~?x",
        "hunter22",
        "Key/a b~*é",
        "a b",
        "x",
    ];
    for v in corpus {
        let shell = texts(v, p());
        let mcp = texts(v, FormPolicy::new(4, 1));
        let miss = |legacy: Vec<String>, list: &[String], who: &str| {
            for f in legacy.into_iter().filter(|f| !f.is_empty()) {
                assert!(has(list, &f), "{who}: {f:?} of {v:?} not generated");
            }
        };
        miss(old::session_forms(v), &shell, "session log");
        if v.chars().count() >= 4 {
            miss(old::core_forms(v), &shell, "saved examples");
            miss(old::history_forms(v), &shell, "history");
            miss(old::mcp_forms(v), &mcp, "mcp");
        }
    }
}

/// A value holding every character HTML escapers rewrite, plus `+` and a non-ASCII letter.
const MARKUP: &str = "p&<>\"'s+\u{e9}1";

/// `MARKUP` as each HTML escaper family writes it, by hand so the test does not trust the
/// generator: quote styles, Go's `+`, all-numeric with and without zero padding, and
/// non-ASCII as a numeric reference.
const MARKUP_ECHOES: [&str; 16] = [
    "p&amp;&lt;&gt;\"'s+\u{e9}1",
    "p&amp;&lt;&gt;&quot;'s+\u{e9}1",
    "p&amp;&lt;&gt;&quot;&#39;s+\u{e9}1",
    "p&amp;&lt;&gt;&quot;&#039;s+\u{e9}1",
    "p&amp;&lt;&gt;&quot;&#x27;s+\u{e9}1",
    "p&amp;&lt;&gt;&quot;&apos;s+\u{e9}1",
    "p&amp;&lt;&gt;&#34;&#39;s+\u{e9}1",
    "p&amp;&lt;&gt;&#34;&#39;s&#43;\u{e9}1",
    "p&#38;&#60;&#62;&#34;&#39;s+\u{e9}1",
    "p&#x26;&#x3c;&#x3e;&#x22;&#x27;s+\u{e9}1",
    "p&#X26;&#X3C;&#X3E;&#X22;&#X27;s+\u{e9}1",
    "p&#038;&#060;&#062;&#034;&#039;s+\u{e9}1",
    "p&#x0026;&#x003C;&#x003E;&#x0022;&#x0027;s+\u{e9}1",
    "p&amp;&lt;&gt;&quot;&#39;s+&#233;1",
    "p&amp;&lt;&gt;&quot;&#39;s+&#xe9;1",
    "P&AMP;&LT;&GT;&QUOT;&#39;S+\u{e9}1",
];

#[test]
fn every_html_escaper_family_is_listed_in_any_ascii_case() {
    let folded: Vec<String> = (texts(MARKUP, p()).iter())
        .map(|f| f.to_ascii_uppercase())
        .collect();
    for echo in MARKUP_ECHOES {
        assert!(has(&folded, &echo.to_ascii_uppercase()), "{echo} missing");
    }
}

#[test]
fn an_html_echo_in_a_page_is_replaced_whole() {
    use apinata_core::{derived_secrets, replace_secrets};
    let secrets = derived_secrets(&[MARKUP.to_owned()]);
    for echo in MARKUP_ECHOES {
        let page = format!("<p title=\"{echo}\">{echo}</p>");
        let hidden = replace_secrets(&page, &secrets);
        assert_eq!(hidden, "<p title=\"[redacted]\">[redacted]</p>", "{echo}");
    }
}

#[test]
fn a_value_without_markup_characters_gains_no_entity_form() {
    for v in ["hunter22", "Sk Live/9-x", "Key/a b~*"] {
        for f in texts(v, p()) {
            assert!(!f.contains("&#") && !f.contains("&amp;"), "{v}: {f}");
        }
    }
}

#[test]
fn a_short_value_gets_no_entity_forms() {
    for f in texts("a&b", p()) {
        assert!(!f.contains("&amp;") && !f.contains("&#"), "{f}");
    }
}

#[test]
fn a_secret_mask_finds_a_secret_as_drawn() {
    let mask = apinata_core::SecretMask::new(&["s3cr3t-value-123".to_owned()]);
    assert_eq!(mask.redact("k=s3cr3t-\u{200B}value-123;"), "k=[redacted];");
    assert_eq!(mask.redact("k=s3cr3t-value-123"), "k=[redacted]");
    assert_eq!(mask.redact("nothing here"), "nothing here");
}

#[test]
fn a_secret_mask_with_shown_forms_also_masks_those() {
    let values = ["s3cr3t-value-123".to_owned()];
    let mask = apinata_core::SecretMask::with_shown(&values, |f| vec![f.replace('-', " ")]);
    assert_eq!(mask.redact("x s3cr3t value 123 y"), "x [redacted] y");
}

// Raw bytes around each copy that are not UTF-8, so the search cannot lean on a text decode.
fn binary_with(parts: &[&[u8]]) -> (Vec<u8>, Vec<std::ops::Range<usize>>) {
    let mut body = vec![0xFF, 0x00];
    let mut spans = Vec::new();
    for part in parts {
        spans.push(body.len()..body.len() + part.len());
        body.extend_from_slice(part);
        body.extend([0xFE, 0x01]);
    }
    (body, spans)
}

#[test]
fn byte_spans_find_each_copy_of_a_secret_in_binary_bytes() {
    let secret = "s3cr3t-value-123";
    let mask = apinata_core::SecretMask::new(&[secret.to_owned()]);
    let wide = |big: bool| -> Vec<u8> {
        secret
            .encode_utf16()
            .flat_map(|u| {
                if big {
                    u.to_be_bytes()
                } else {
                    u.to_le_bytes()
                }
            })
            .collect()
    };
    let b64 = STANDARD.encode(secret);
    let (body, spans) = binary_with(&[
        secret.as_bytes(),
        b"S3CR3T-VALUE-123",
        b64.as_bytes(),
        &wide(false),
        &wide(true),
    ]);
    assert_eq!(mask.byte_spans(&body), spans);
}

#[test]
fn byte_spans_cover_a_base64_copy_at_any_alignment() {
    let secret = "s3cr3t-value-123";
    let mask = apinata_core::SecretMask::new(&[secret.to_owned()]);
    for lead in ["", "x", "xy"] {
        let encoded = STANDARD.encode(format!("{lead}{secret}"));
        let (body, _) = binary_with(&[encoded.as_bytes()]);
        let spans = mask.byte_spans(&body);
        assert!(!spans.is_empty(), "lead {lead:?}");
        let covered: Vec<u8> = spans
            .iter()
            .flat_map(|s| body[s.clone()].to_vec())
            .collect();
        // What is left once the spans are cut out must not decode back to the secret.
        let mut left = body.clone();
        for s in spans.iter().rev() {
            left.drain(s.clone());
        }
        assert!(
            !String::from_utf8_lossy(&left).contains(&encoded[4..encoded.len() - 4]),
            "lead {lead:?}: {covered:?}"
        );
    }
}

#[test]
fn byte_spans_are_empty_without_a_secret_or_a_match() {
    let (body, _) = binary_with(&[b"nothing to hide here"]);
    assert!(
        apinata_core::SecretMask::new(&[])
            .byte_spans(&body)
            .is_empty()
    );
    let mask = apinata_core::SecretMask::new(&["s3cr3t-value-123".to_owned()]);
    assert!(mask.byte_spans(&body).is_empty());
}

#[test]
fn byte_spans_merge_overlapping_copies() {
    let mask = apinata_core::SecretMask::new(&["abcdef-123".to_owned(), "def-123-xyz".to_owned()]);
    let (body, _) = binary_with(&[b"abcdef-123-xyz"]);
    assert_eq!(
        mask.byte_spans(&body),
        std::iter::once(2..16).collect::<Vec<_>>()
    );
}
