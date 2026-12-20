//! What the URL parser left of the secrets a request's URL was built from.
//!
//! Parsing drops tabs, resolves dot segments and rewrites the host and port, each of which can
//! leave a secret in a form that no encoding of its value matches. Comparing the text handed to
//! the parser with the URL it returned finds those forms without listing the rewrites.

use std::ops::Range;

use url::Url;

use crate::resolve::host_bounds;
use crate::secret_names::MIN_CHARS;
use crate::session_log::{REDACTED, Redactor};

/// Where a request's secrets stand in its parsed URL.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct UrlSecrets {
    /// The parsed host, when a secret supplied it or a telling part of it.
    pub(crate) host: Option<String>,
    /// The parsed port, under the same rule.
    pub(crate) port: Option<String>,
    /// The texts of the parsed URL that came from a rewritten secret and that masking its value
    /// would leave showing, longest first per secret.
    pub(crate) left: Vec<String>,
}

impl UrlSecrets {
    /// Finds each of `values` in `text`, the URL before parsing, and in `url`, what it became.
    /// The server is not marked for a value in `ordinary`.
    pub(crate) fn trace(
        text: &str,
        url: &Url,
        values: &[String],
        ordinary: &[String],
    ) -> UrlSecrets {
        let mut found = UrlSecrets::default();
        let text = parsed_chars(text);
        let Some((host, end)) = host_bounds(&text) else {
            return found;
        };
        let port_span = (host.end + 1).min(end)..end;
        let mut masked: Option<Masked<'_>> = None;
        for value in values {
            let bare = parsed_chars(value);
            // Padding at either end of the URL is trimmed before parsing.
            let bare = bare.trim_matches(|c: char| c <= ' ');
            if bare.is_empty() {
                continue;
            }
            let spans: Vec<Range<usize>> = (text.match_indices(bare))
                .map(|(at, found)| at..at + found.len())
                .collect();
            // A short value that only happens to occur in the host does not supply it.
            let supplies = |part: &Range<usize>| {
                let telling = bare.chars().count() >= MIN_CHARS;
                spans.iter().any(|span| {
                    let whole = span.start <= part.start && part.end <= span.end;
                    !part.is_empty() && overlap(span, part).is_some() && (telling || whole)
                })
            };
            let (in_host, in_port) = (supplies(&host), supplies(&port_span));
            let marks = !ordinary.contains(value);
            if in_host && marks {
                found.host = url.host_str().map(str::to_owned);
            }
            let port = url.port().map(|p| p.to_string()).filter(|_| in_port);
            if marks && port.is_some() {
                found.port.clone_from(&port);
            }
            if spans.is_empty() || survives(value, spans.len(), url.as_str()) {
                continue;
            }
            let masked = masked.get_or_insert_with(|| Masked::new(url, values));
            if in_host && let Some(host) = url.host_str() {
                masked.hide(host);
            }
            if let Some(port) = &port {
                masked.hide_port(port);
            }
            for span in &spans {
                if let Some(rest) = overlap(span, &(end..text.len())) {
                    masked.hide_parts(&text, rest);
                }
            }
        }
        found.left = masked.map(|m| m.left).unwrap_or_default();
        found
    }
}

/// A parsed URL as it shows with the values known so far masked, and what was added to them.
struct Masked<'a> {
    url: &'a Url,
    values: Vec<String>,
    shown: String,
    left: Vec<String>,
}

impl<'a> Masked<'a> {
    fn new(url: &'a Url, values: &[String]) -> Masked<'a> {
        Masked {
            url,
            values: values.to_vec(),
            shown: Redactor::new(values).redact(url.as_str()),
            left: Vec::new(),
        }
    }

    fn add(&mut self, text: &str) {
        self.values.push(text.to_owned());
        self.left.push(text.to_owned());
        self.shown = Redactor::new(&self.values).redact(self.url.as_str());
    }

    // Masks `text` when it still shows and is long enough not to take unrelated text with it.
    fn hide(&mut self, text: &str) {
        if text.chars().count() < MIN_CHARS {
            return;
        }
        let alone = Redactor::new(&[text]).redact(&self.shown);
        if alone != self.shown {
            self.add(text);
        }
    }

    // A short port would be found in unrelated numbers, so it is masked along with its host.
    fn hide_port(&mut self, port: &str) {
        if port.len() >= MIN_CHARS {
            self.hide(port);
        } else if self.shown.contains(&format!(":{port}"))
            && let Some(host) = self.url.host_str()
        {
            self.add(&format!("{host}:{port}"));
        }
    }

    // Masks what still shows of the secret at `span`, past the authority of `text`: each part
    // a delimiter ends, since the parser keeps or drops those one by one.
    fn hide_parts(&mut self, text: &str, span: Range<usize>) {
        let mut parts: Vec<&str> = Vec::new();
        for span in [span.clone(), without_split_escapes(text, span.clone())] {
            for part in text[span].split(['?', '#']) {
                parts.push(part);
                parts.extend(part.split(['/', '\\']));
            }
        }
        parts.sort_by_key(|p| std::cmp::Reverse(p.len()));
        parts.dedup();
        for part in &parts {
            self.hide(part);
        }
        // A path segment too short to look for is masked with the whole path around it.
        let path = self.url.path();
        let path_end =
            (text[span.start..span.end].find(['?', '#'])).map_or(span.end, |at| span.start + at);
        let in_path = !text[..span.start].contains(['?', '#']);
        if !in_path || path.chars().count() < MIN_CHARS {
            return;
        }
        let shown = Redactor::new(&self.values)
            .redact(path)
            .replace(REDACTED, "");
        let shown = Redactor::fold(&shown);
        let shows = (text[span.start..path_end].split(['/', '\\']))
            .filter(|part| part.chars().count() < MIN_CHARS && !part.trim_matches('.').is_empty())
            .any(|part| shown.contains(&Redactor::fold(part)));
        if shows {
            self.add(path);
        }
    }
}

// The characters of `text` the parser reads: it drops tabs and newlines wherever they stand.
fn parsed_chars(text: &str) -> String {
    (text.chars())
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect()
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> Option<Range<usize>> {
    let both = a.start.max(b.start)..a.end.min(b.end);
    (!both.is_empty()).then_some(both)
}

// Whether `value` stands in `url`, or the mask finds it there, as often as the text held it.
fn survives(value: &str, times: usize, url: &str) -> bool {
    url.matches(value).count() >= times
        || Redactor::new(&[value])
            .redact(url)
            .matches(REDACTED)
            .count()
            >= times
}

// `span` less the characters at its edges that complete a percent escape with the text beside
// it, as those decode into another character.
fn without_split_escapes(text: &str, span: Range<usize>) -> Range<usize> {
    let hex = |text: &str| text.chars().take_while(char::is_ascii_hexdigit).count();
    let before = &text[..span.start];
    let inner = &text[span.clone()];
    let start = match before.rfind('%') {
        Some(at) if before.len() - at <= 2 && hex(&before[at + 1..]) == before.len() - at - 1 => {
            hex(inner).min(3 - (before.len() - at))
        }
        _ => 0,
    };
    let end = match inner.rfind('%') {
        Some(at) if at >= start && inner.len() - at <= 2 => at,
        _ => inner.len(),
    };
    span.start + start..span.start + end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(text: &str, values: &[&str]) -> UrlSecrets {
        let values: Vec<String> = values.iter().map(|v| (*v).to_owned()).collect();
        let url = Url::parse(text).expect("parses");
        UrlSecrets::trace(text, &url, &values, &[])
    }

    // Only a rewritten secret leaves texts to hide, so its parts never cost unrelated text.
    #[test]
    fn a_secret_that_stands_whole_leaves_nothing() {
        for (text, value) in [
            ("http://h.test/shop/v1/shop/list", "shop/v1"),
            ("http://h.test/s3%20cr%3Fet/x", "s3 cr?et"),
            ("http://h.test/s3 cr\u{e9}t/x", "s3 cr\u{e9}t"),
            ("http://h.test/items/42", "4"),
            ("http://h.test/items", "absent-value"),
            ("http://h.test/a/../items", "."),
            ("http://api.test/x", "api.test"),
            ("https://u:pw@API.test/shop", "https://u:pw@API.test/shop"),
        ] {
            assert_eq!(trace(text, &[value]).left, [""; 0], "{text} {value}");
        }
    }

    #[test]
    fn a_rewritten_secret_leaves_what_the_parser_kept_of_it() {
        let left = |text: &str, value: &str| trace(text, &[value]).left;
        let url = "http://h.test/api/Zq9k/../Pp5R/api";
        assert_eq!(left(url, "Zq9k/../Pp5R"), ["Pp5R"]);
        let url = "http://h.test/api/Zq9k/Pp5R/../api";
        assert_eq!(left(url, "Zq9k/Pp5R"), ["Zq9k"]);
        assert_eq!(left("http://h.test:0080/x", "0080"), [""; 0]);
        assert_eq!(left("http://h.test:0081/x", "0081"), ["h.test:81"]);
        assert_eq!(left("http://h.test:08081/x", "08081"), ["8081"]);
        assert_eq!(left("http://127.1/x", "127.1"), ["127.0.0.1"]);
    }

    // A short value found in the host by chance does not make the host a secret.
    #[test]
    fn only_a_value_that_supplies_the_server_marks_it() {
        let server = |text: &str, value: &str| {
            let found = trace(text, &[value]);
            (found.host.is_some(), found.port.is_some())
        };
        assert_eq!(server("http://127.0.0.1:8080/x", "1"), (false, false));
        assert_eq!(server("http://127.0.0.1:81/x", "81"), (false, true));
        assert_eq!(server("http://api.test:8080/x", "api."), (true, false));
        assert_eq!(
            server("http://api.test:8080/x", "test:8080/x"),
            (true, true)
        );
        assert_eq!(server("http://h.test/api.test", "api.test"), (false, false));
    }
}
