//! Names the hidden character a parser stopped at, for an error raised before anything is sent.

use std::ops::Range;

use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;

use crate::error::HiddenAt;
use crate::hidden_char::is_hidden_char;

/// What to call `c` when it is a likely cause of a parse failure: a hidden character, or a
/// space separator other than U+0020, which looks like a space and is not one to a parser.
pub(crate) fn hidden_kind(c: char) -> Option<&'static str> {
    // A tab or line break is in plain sight, and no parser here stops because of one.
    if matches!(c, '\t' | '\n' | '\r') {
        return None;
    }
    if is_hidden_char(c) {
        return Some("hidden character");
    }
    let space =
        CodePointMapData::<GeneralCategory>::new().get(c) == GeneralCategory::SpaceSeparator;
    (space && c != ' ').then_some("non-ASCII space")
}

/// `c` named for an error text, as `hidden character U+200B`.
pub(crate) fn hidden_name(c: char) -> Option<String> {
    hidden_kind(c).map(|kind| format!("{kind} U+{:04X}", u32::from(c)))
}

/// The hidden character at the position `e` reports for `text`, which must be the exact string
/// the parser was given. Nothing when a value of `secrets` covers that position.
pub(crate) fn json_hidden_at(
    text: &str,
    e: &serde_json::Error,
    secrets: &[String],
) -> Option<HiddenAt> {
    json_hidden_within(text, 0..text.len(), e, secrets)
}

/// [`json_hidden_at`] for a parser given only the `parsed` range of `full`, as after a trim.
/// Secrets are looked for in `full`, so one the cut went through still covers its remains.
fn json_hidden_within(
    full: &str,
    parsed: Range<usize>,
    e: &serde_json::Error,
    secrets: &[String],
) -> Option<HiddenAt> {
    let text = full.get(parsed.clone())?;
    // The end of input is reported at the last byte read, which is not what went wrong.
    if e.is_eof() {
        return None;
    }
    let (line, column) = (e.line(), e.column());
    let line_start = match line.checked_sub(2) {
        Some(earlier) => text.match_indices('\n').nth(earlier)?.0 + 1,
        None => 0,
    };
    // The parser stops on a character's first byte and counts its column in bytes, so a
    // position inside a character names nothing.
    let at = line_start + column.checked_sub(1)?;
    let c = text.get(at..)?.chars().next()?;
    hidden_kind(c)?;
    // Inside a string a hidden character is valid, so the cause is something else there, and
    // the parsers disagree on where in the string they point.
    if inside_string(&text[..at]) {
        return None;
    }
    let start = parsed.start + at;
    if covered(full, start, start + c.len_utf8(), secrets) {
        return None;
    }
    Some(HiddenAt {
        code_point: c,
        line,
        column,
    })
}

/// Whether JSON text the parser accepted as far as the end of `before` leaves a string open.
/// A `\u` escape takes its four bytes unread, as the parser does, even a closing quote.
fn inside_string(before: &str) -> bool {
    let (mut open, mut escaped, mut skip) = (false, false, 0);
    for byte in before.bytes() {
        if skip > 0 {
            skip -= 1;
        } else if escaped {
            escaped = false;
            skip = if byte == b'u' { 4 } else { 0 };
        } else if open && byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            open = !open;
        }
    }
    open
}

/// Whether a value of `secrets` lies over any byte of `start..end` in `text`. Each value is
/// looked for only in the window it would have to sit in, widened to whole characters, so a
/// near miss may count as covered and never the other way round.
fn covered(text: &str, start: usize, end: usize, secrets: &[String]) -> bool {
    secrets.iter().filter(|s| !s.is_empty()).any(|secret| {
        let reach = secret.len() - 1;
        let mut from = start.saturating_sub(reach);
        while !text.is_char_boundary(from) {
            from -= 1;
        }
        let mut to = (end + reach).min(text.len());
        while !text.is_char_boundary(to) {
            to += 1;
        }
        text[from..to].contains(secret.as_str())
    })
}

/// The text to end a parser's message with when it stopped at a hidden character, else empty.
/// The parser was given the `parsed` range of `full`.
pub(crate) fn json_hidden_suffix(
    full: &str,
    parsed: Range<usize>,
    e: &serde_json::Error,
    secrets: &[String],
) -> String {
    json_hidden_within(full, parsed, e, secrets)
        .and_then(|h| hidden_name(h.code_point))
        .map(|name| format!("{SUFFIX_LEAD}{name}"))
        .unwrap_or_default()
}

/// What joins a parser's message to the character [`json_hidden_suffix`] names.
const SUFFIX_LEAD: &str = ", which is ";

/// `message` without the ending [`json_hidden_suffix`] may have given it.
pub(crate) fn without_json_hidden_suffix(message: &str) -> &str {
    match message.rsplit_once(SUFFIX_LEAD) {
        Some((parser, name))
            if ["hidden character U+", "non-ASCII space U+"]
                .iter()
                .any(|kind| name.starts_with(kind)) =>
        {
            parser
        }
        _ => message,
    }
}

/// A note for an invalid URL that holds a hidden character in its scheme, host or port, else
/// empty. The userinfo is skipped: it is shown redacted, and its text never reaches the host.
pub(crate) fn url_hidden_note(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) if !scheme.contains(['/', '?', '#', '\\']) => (scheme, rest),
        _ => ("", url),
    };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or(rest);
    let host_and_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    (scheme.chars().chain(host_and_port.chars()))
        .find_map(hidden_name)
        .map(|name| format!(" ({name} before its path)"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::IgnoredAny;

    /// What is named for `text`, which the syntax check and the value parse must agree on.
    fn at(text: &str, secrets: &[&str]) -> Option<(char, usize, usize)> {
        let secrets: Vec<String> = secrets.iter().map(|s| (*s).to_owned()).collect();
        let named = |e: serde_json::Error| {
            json_hidden_at(text, &e, &secrets).map(|h| (h.code_point, h.line, h.column))
        };
        let checked = named(serde_json::from_str::<IgnoredAny>(text).expect_err(text));
        let parsed = named(serde_json::from_str::<serde_json::Value>(text).expect_err(text));
        assert_eq!(checked, parsed, "{text:?}");
        checked
    }

    const ZW: char = '\u{200b}';

    #[test]
    fn the_character_at_the_parsers_position_is_named() {
        let cases: &[(&str, (char, usize, usize))] = &[
            ("{\"a\":\u{200b}1}", (ZW, 1, 6)),
            ("[1,\u{200b}2]", (ZW, 1, 4)),
            ("[1\u{200b}2]", (ZW, 1, 3)),
            ("[tr\u{200b}ue]", (ZW, 1, 4)),
            ("[1\u{200b}]", (ZW, 1, 3)),
            ("[1]\u{200b}", (ZW, 1, 4)),
            ("[1,\u{200b}", (ZW, 1, 4)),
            ("[1\u{200b}\n", (ZW, 1, 3)),
            ("\u{feff}{}", ('\u{feff}', 1, 1)),
            ("{\u{202e}\"a\":1}", ('\u{202e}', 1, 2)),
            ("{\n\u{a0}\"a\": 1\n}", ('\u{a0}', 2, 1)),
            ("{\"a\":1,\n \u{3000}\"b\":2}", ('\u{3000}', 2, 2)),
            ("{\u{1}}", ('\u{1}', 1, 2)),
        ];
        for (text, want) in cases {
            assert_eq!(at(text, &[]), Some(*want), "{text:?}");
        }
    }

    #[test]
    fn the_column_counts_bytes() {
        // Eleven bytes come before the zero-width space, nine characters.
        assert_eq!(at("{\"é\":\"ü\",\u{200b}\"b\":1}", &[]), Some((ZW, 1, 12)));
    }

    #[test]
    fn a_position_that_is_not_on_a_hidden_character_names_nothing() {
        for text in [
            "{\"a\":}",
            "[é]",
            "[1 2]",
            // Inside a string the parser stops one byte early, and says "control character".
            "{\"a\":\"x\u{1}y\"}",
            "{\"a\":\"x\ty\"}",
            "{\"a\":\"x\ny\"}",
            // Inside a string no parser may name one; the value parse lands on the control
            // character itself.
            "[\"a\tb\"]",
            "[\"\u{7f}\u{1}\"]",
            "[\"a\\\"\u{200b}\u{1}\"]",
            // A short `\u` escape takes the closing quote with it, so this is still a string.
            "[\"\\u12\"\u{200b}]",
            "[\"\\u123\"\u{7f}]",
            // JSON's own whitespace is in plain sight and never the cause.
            "[1.\t]",
            "[tr\tue]",
            "{\"a\": 1.\r\n}",
            // The end of input points back at the last byte, which is not the cause.
            "{\"a\":\"x\u{200b}",
            // A control character right after a hidden one is reported inside the hidden one.
            "{\"a\":\"x\u{200b}\u{1}y\"}",
            "[1,\t",
            "{\"a\":1,\n",
            "",
        ] {
            assert_eq!(at(text, &[]), None, "{text:?}");
        }
    }

    #[test]
    fn a_position_inside_a_secret_names_nothing() {
        let text = "{\"a\":\u{200b}1}";
        assert_eq!(at(text, &["\u{200b}"]), None);
        assert_eq!(at(text, &["\u{200b}1"]), None);
        assert_eq!(at(text, &["\":\u{200b}"]), None);
        assert_eq!(at(text, &["a\":\u{200b}1}"]), None);
        // A secret elsewhere, or right beside the character, does not cover it.
        assert_eq!(at(text, &["zzz", ""]), Some((ZW, 1, 6)));
        assert_eq!(at("{\"a\":\"pw\"\u{200b}}", &["pw"]), Some((ZW, 1, 10)));
        assert_eq!(at("[\u{200b}\"pw\"]", &["pw"]), Some((ZW, 1, 2)));
    }

    #[test]
    fn a_secret_cut_by_trimming_still_covers_what_is_left_of_it() {
        // The parser read `[1]` and a zero-width space; the secret also held the space after.
        let full = " [1]\u{200b} ";
        let (from, to) = (1, full.len() - 1);
        let e = serde_json::from_str::<IgnoredAny>(&full[from..to]).expect_err("bad");
        let secret = ["\u{200b} ".to_owned()];
        assert_eq!(json_hidden_suffix(full, from..to, &e, &secret), "");
        assert_eq!(
            json_hidden_suffix(full, from..to, &e, &[]),
            ", which is hidden character U+200B"
        );
    }

    #[test]
    fn a_character_after_a_lone_surrogate_escape_is_not_named() {
        // Only the value parse reads escapes, and it steps past the next character to fail.
        let text = "[\"\\ud800\u{200b}\"]";
        let e = serde_json::from_str::<serde_json::Value>(text).expect_err("bad");
        assert_eq!(json_hidden_at(text, &e, &[]), None, "{e}");
    }

    #[test]
    fn a_closed_string_before_the_position_does_not_hide_it() {
        assert_eq!(at("{\"a\\\"b\":\u{200b}1}", &[]), Some((ZW, 1, 9)));
        assert_eq!(at("[\"\\\\\"\u{200b}]", &[]), Some((ZW, 1, 6)));
    }

    #[test]
    fn a_value_parse_stops_where_a_syntax_check_does() {
        let text = "{\"a\":\u{200b}1}";
        let e = serde_json::from_str::<serde_json::Value>(text).expect_err("bad");
        let h = json_hidden_at(text, &e, &[]).expect("named");
        assert_eq!((h.code_point, h.line, h.column), (ZW, 1, 6));
        assert_eq!(
            format!("{e}{}", json_hidden_suffix(text, 0..text.len(), &e, &[])),
            "expected value at line 1 column 6, which is hidden character U+200B"
        );
        let secret = ["\u{200b}".to_owned()];
        assert_eq!(json_hidden_suffix(text, 0..text.len(), &e, &secret), "");
        let plain = e.to_string();
        let named = format!("{e}{}", json_hidden_suffix(text, 0..text.len(), &e, &[]));
        assert_eq!(without_json_hidden_suffix(&named), plain);
        assert_eq!(without_json_hidden_suffix(&plain), plain);
        let space = "expected value at line 2 column 1, which is non-ASCII space U+00A0";
        assert_eq!(
            without_json_hidden_suffix(space),
            "expected value at line 2 column 1"
        );
        assert_eq!(without_json_hidden_suffix("a, which is b"), "a, which is b");
    }

    #[test]
    fn the_wording_tells_a_space_from_a_hidden_character() {
        let say = |text: &str| {
            let e = serde_json::from_str::<IgnoredAny>(text).expect_err(text);
            json_hidden_at(text, &e, &[]).expect(text).to_string()
        };
        assert_eq!(
            say("[1\u{200b}]"),
            "hidden character U+200B at line 1 column 3"
        );
        assert_eq!(
            say("[\n\u{a0}1]"),
            "non-ASCII space U+00A0 at line 2 column 1"
        );
        assert_eq!(
            say("[\u{e0001}]"),
            "hidden character U+E0001 at line 1 column 2"
        );
        assert_eq!(hidden_kind(' '), None);
        assert_eq!(hidden_kind('a'), None);
    }

    #[test]
    fn the_url_parser_still_rejects_what_the_note_explains() {
        for host in [
            "exa\u{202e}mple.test",
            "exa\u{200d}mple.test",
            "exa\u{a0}mple.test",
        ] {
            assert!(
                url::Url::parse(&format!("http://{host}/")).is_err(),
                "{host:?}"
            );
        }
        assert!(url::Url::parse("http://x.test:80\u{200b}/").is_err());
        assert!(url::Url::parse("\u{200b}http://x.test/").is_err());
        // These are dropped from a host, so no error is raised to explain.
        for host in [
            "exa\u{200b}mple.test",
            "exa\u{ad}mple.test",
            "exa\u{2060}mple.test",
        ] {
            assert!(
                url::Url::parse(&format!("http://{host}/")).is_ok(),
                "{host:?}"
            );
        }
    }

    #[test]
    fn a_script_reads_every_kind_without_the_character() {
        use crate::error::ResolveError;
        let text = "[1\u{200b}]";
        let e = serde_json::from_str::<IgnoredAny>(text).expect_err("bad");
        let hidden = json_hidden_at(text, &e, &[]);
        assert!(hidden.is_some());
        let named = format!("{e}{}", json_hidden_suffix(text, 0..text.len(), &e, &[]));
        let (index, title) = (0, "m".to_owned());
        let cases = [
            ResolveError::GrpcMessageJson {
                index,
                title: title.clone(),
                hidden,
            },
            ResolveError::McpArgsJson {
                index,
                title,
                hidden,
            },
            ResolveError::GraphqlVariables {
                message: named.clone(),
            },
            ResolveError::InvalidConnectAuth {
                reason: format!("it is not JSON: {named}"),
            },
            ResolveError::InvalidEmit {
                event: "e".to_owned(),
                reason: format!("the args are not JSON: {named}"),
            },
            ResolveError::InvalidUrl {
                url: "http://x\u{202e}y.test/".to_owned(),
            },
        ];
        for error in cases {
            let (host, script) = (error.to_string(), error.script_text());
            assert!(host.contains("U+20"), "{host}");
            assert!(!script.contains("U+20"), "{script}");
            assert!(host.starts_with(&script), "{host} / {script}");
        }
        assert_eq!(ResolveError::EmptyUrl.script_text(), "the URL is empty");
    }

    #[test]
    fn a_url_note_reads_the_scheme_host_and_port_only() {
        let note = |c: &str| format!(" (hidden character U+{c} before its path)");
        for (url, want) in [
            ("http://exa\u{202e}mple.test/", note("202E")),
            ("http://exa\u{200d}mple.test", note("200D")),
            ("\u{200b}http://x.test/", note("200B")),
            ("ht\u{200b}tp://x.test/", note("200B")),
            ("http://x.test:80\u{200b}/a", note("200B")),
            (
                "http://<redacted>@x\u{202e}y.test/?t=<redacted>",
                note("202E"),
            ),
            ("x\u{202e}y.test/a", note("202E")),
            (
                "http://exa\u{a0}mple.test/",
                " (non-ASCII space U+00A0 before its path)".to_owned(),
            ),
            // Not before the path, in the userinfo, or not there at all.
            ("http://x.test/a\u{202e}b", String::new()),
            ("http://x.test?q=\u{202e}", String::new()),
            ("http://x.test#\u{202e}", String::new()),
            ("http://us\u{202e}er:pw@x.test/", String::new()),
            ("http://{{host}}/a", String::new()),
            ("http://exa mple.test/", String::new()),
            ("http://exa%E2%80%AEmple.test/", String::new()),
            ("the token URL", String::new()),
            ("", String::new()),
        ] {
            assert_eq!(url_hidden_note(url), want, "{url:?}");
        }
    }
}
