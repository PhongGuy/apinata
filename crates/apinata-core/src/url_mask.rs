//! Which parts of a send's URLs a secret supplied in a form that masking its value misses.
//!
//! Parsing drops tabs, resolves dot segments and rewrites the host and port, and a redirect may
//! keep only a piece of a path. What is left of a secret then is hidden with the whole URL part
//! it stands in, so it never becomes a value that would also mask unrelated text.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use percent_encoding::percent_decode_str;
use url::{Position, Url};

use crate::resolve::host_bounds;
use crate::secret_names::MIN_CHARS;
use crate::session_log::Redactor;

/// Where the secrets of one send stand in its URL, asked of every URL the send shows.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct UrlMask(Option<Arc<Traced>>);

// The URL it holds may spell a secret.
impl fmt::Debug for UrlMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UrlMask").finish_non_exhaustive()
    }
}

#[derive(PartialEq, Eq)]
struct Traced {
    /// The URL the request was parsed to.
    first: Url,
    hits: Vec<Hit>,
}

/// The parts of a URL to hide. `rest` is everything after the `/` that starts the path.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Parts {
    pub(crate) host: bool,
    pub(crate) port: bool,
    pub(crate) rest: bool,
}

/// One place a secret stands in the URL as written.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Hit {
    /// The parts it supplies something of; an ordinary value never supplies the server.
    parts: Parts,
    /// The first and last segment of the parsed path it may stand in.
    path: Option<(usize, usize)>,
    /// Whether it takes the `/` after its last segment.
    slash: bool,
    /// Whether it stands in the query or fragment.
    tail: bool,
    /// Whether its value is only found beside an unchanged server.
    crosses: bool,
    /// Whether parsing changed a part it stands in.
    rewritten: bool,
    /// The bytes of the host it supplies, when it stands in only some of an unchanged host.
    piece: Option<(usize, usize)>,
}

impl Parts {
    fn or(self, other: Parts) -> Parts {
        Parts {
            host: self.host || other.host,
            port: self.port || other.port,
            rest: self.rest || other.rest,
        }
    }

    fn meets(self, other: Parts) -> bool {
        self.host && other.host || self.port && other.port || self.rest && other.rest
    }

    /// The ranges of `text` to hide, whose host starts at `from`.
    pub(crate) fn spans(self, text: &str, from: usize) -> Vec<Range<usize>> {
        let slash = path_start(text, from);
        let split = from + host_len(&text[from..slash]);
        let hidden = [
            (self.host, from..split),
            (self.port, (split + 1).min(slash)..slash),
            (self.rest, (slash + 1).min(text.len())..text.len()),
        ];
        (hidden.into_iter())
            .filter(|(hide, range)| *hide && !range.is_empty())
            .map(|(_, range)| range)
            .collect()
    }
}

impl UrlMask {
    /// Finds each of `values` in `text`, which was parsed to `url`. A value in `ordinary` never
    /// hides the server.
    pub(crate) fn trace(text: &str, url: &Url, values: &[String], ordinary: &[String]) -> UrlMask {
        // Most values stand elsewhere in the request, which is told without building a mask.
        let copies = decoded_copies(&parsed_chars(text));
        let found: Vec<(&String, String)> = (values.iter())
            .map(|value| (value, as_parsed(value)))
            .filter(|(_, own)| !own.is_empty())
            .filter(|(_, own)| {
                let own = decoded_copies(own);
                copies.iter().any(|c| own.iter().any(|own| c.contains(own)))
            })
            .collect();
        let Some(places) = (!found.is_empty())
            .then(|| Places::new(text, url))
            .flatten()
        else {
            return UrlMask::default();
        };
        let mask = |texts: Vec<&str>| Redactor::new(&texts);
        let written = || found.iter().map(|(value, _)| value.as_str());
        let own = found.iter().filter(|(value, own)| own != *value);
        let all = mask(written().chain(own.map(|(_, own)| own.as_str())).collect());
        // Each is the same scan again, for the rare send where its answer can differ.
        let whole = (found.iter().any(|(value, own)| own != *value))
            .then(|| mask(written().collect()).text_ranges(&places.text));
        let plain = (found.iter().any(|(value, _)| ordinary.contains(value))).then(|| {
            let marked = found.iter().filter(|(value, _)| !ordinary.contains(value));
            let texts = marked.flat_map(|(value, own)| [value.as_str(), own.as_str()]);
            mask(texts.collect()).text_ranges(&places.text)
        });
        let held = |ranges: &Option<Vec<Range<usize>>>, span: &Range<usize>| {
            ranges.as_ref().is_none_or(|ranges| {
                let at = ranges.partition_point(|r| r.end < span.end);
                ranges.get(at).is_some_and(|r| r.start <= span.start)
            })
        };
        let hits = (all.spans(&places.text).into_iter())
            .map(|(start, end)| start..end)
            .map(|span| places.hit(&span, held(&plain, &span), !held(&whole, &span)));
        UrlMask::of(url, hits)
    }

    fn of(first: &Url, hits: impl Iterator<Item = Hit>) -> UrlMask {
        let mut hits: Vec<Hit> = hits.filter(|hit| hit.parts != Parts::default()).collect();
        hits.dedup();
        let first = first.clone();
        UrlMask((!hits.is_empty()).then(|| Arc::new(Traced { first, hits })))
    }

    /// This mask for `url`, the same URL with another path, which `path` holds as written and
    /// `values` were substituted into.
    pub(crate) fn with_path(&self, url: &Url, path: &str, values: &[String]) -> UrlMask {
        // A delimiter in the path is escaped when the path is set, so it ends nothing here.
        let path = path.replace('?', "%3F").replace('#', "%23");
        let text = format!("{}{path}", &url[..Position::BeforePath]);
        let own = UrlMask::trace(&text, url, values, values);
        let kept = self.0.iter().flat_map(|t| &t.hits).map(|hit| Hit {
            path: None,
            parts: Parts {
                rest: hit.tail,
                ..hit.parts
            },
            // What stood in the replaced path no longer stands whole.
            rewritten: hit.rewritten || hit.path.is_some(),
            ..*hit
        });
        UrlMask::of(url, kept.chain(own.0.iter().flat_map(|t| &t.hits).copied()))
    }

    /// The parts of `url`, the request's own or a later hop's, that hold what is left of a
    /// secret and that masking its value would leave showing. `server` asks for any host or port
    /// a secret supplied whole too, for a text that otherwise keeps them as written.
    pub(crate) fn parts(&self, url: &str, server: bool) -> Parts {
        let mut hidden = Parts::default();
        let Some((traced, hop)) = self.0.as_ref().zip(Url::parse(url).ok()) else {
            return hidden;
        };
        let hop = HopView::new(&traced.first, &hop);
        let seen: Vec<(Parts, bool)> = (traced.hits.iter())
            .map(|hit| (hop.shared(hit), hop.holds_whole(hit)))
            .collect();
        // A value that loses one part to the mask is no longer found whole in the others.
        loop {
            let next = (seen.iter())
                .filter(|(parts, whole)| !whole || parts.meets(hidden))
                .fold(hidden, |all, (parts, _)| all.or(*parts));
            if next == hidden {
                break;
            }
            hidden = next;
        }
        let supplied = (traced.hits.iter().zip(&seen)).filter(|_| server);
        supplied.fold(hidden, |all, (hit, (parts, _))| {
            all.or(Parts {
                host: parts.host && hit.piece.is_none(),
                rest: false,
                ..*parts
            })
        })
    }

    /// Where secrets supply some of the host of `url`, counted from the host's start.
    pub(crate) fn host_pieces(&self, url: &str) -> Vec<Range<usize>> {
        let hop = Url::parse(url).ok();
        (self.0.iter())
            .filter(|t| hop.as_ref().and_then(Url::host_str) == t.first.host_str())
            .flat_map(|t| t.hits.iter().filter_map(|hit| hit.piece))
            .map(|(start, end)| start..end)
            .collect()
    }

    /// What to hide in `text`, a URL or a message that names some.
    pub(crate) fn spans_in(&self, text: &str) -> Vec<Range<usize>> {
        let mut spans = Vec::new();
        let mut at = 0;
        while let Some(sep) = (text[at..].find("://").map(|i| at + i)).filter(|_| self.0.is_some())
        {
            let scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-');
            let start = at + text[at..sep].trim_end_matches(scheme).len();
            at = (text[sep..].find(char::is_whitespace)).map_or(text.len(), |i| sep + i);
            // A message closes the URL with punctuation of its own.
            let url = match (start, at == text.len()) {
                (0, true) => text,
                _ => text[start..at].trim_end_matches([')', ':', ',', '"']),
            };
            let found = self.parts(url, false).spans(url, server_start(url));
            spans.extend(found.into_iter().map(|r| start + r.start..start + r.end));
        }
        spans
    }
}

/// Where the host of `url` starts, past any userinfo.
pub(crate) fn server_start(url: &str) -> usize {
    let from = url.find("://").map_or(0, |at| at + 3);
    (url[from..path_start(url, from)].rfind('@')).map_or(from, |at| from + at + 1)
}

/// Where the path, query or fragment after the server at `from` starts.
pub(crate) fn path_start(text: &str, from: usize) -> usize {
    (text[from..].find(['/', '?', '#'])).map_or(text.len(), |at| from + at)
}

/// The length of the host in `host:port`, whose own colons stand in brackets.
pub(crate) fn host_len(server: &str) -> usize {
    let from = server.find(']').unwrap_or(0);
    (server[from..].find(':')).map_or(server.len(), |at| from + at)
}

// The characters of `text` the parser reads: it drops tabs and newlines wherever they stand.
fn parsed_chars(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], "")
}

// `text` folded for matching, as written and with its escapes and plus signs decoded.
fn decoded_copies(text: &str) -> Vec<String> {
    let mut copies = vec![Redactor::fold(text)];
    for text in [text.to_owned(), text.replace('+', " ")] {
        let copy = Redactor::fold(&percent_decode_str(&text).decode_utf8_lossy());
        if !copies.contains(&copy) {
            copies.push(copy);
        }
    }
    copies
}

// A value as the parser reads it: trimmed, as padding at either end of a URL is, and with the
// scheme a session's handshake runs over.
fn as_parsed(value: &str) -> String {
    let own = parsed_chars(value);
    let own = own.trim_matches(|c: char| c <= ' ');
    let http = |(scheme, rest): (&str, &str)| match &*scheme.to_ascii_lowercase() {
        "ws" | "grpc" => Some(format!("http://{rest}")),
        "wss" | "grpcs" => Some(format!("https://{rest}")),
        _ => None,
    };
    (own.split_once("://").and_then(http)).unwrap_or_else(|| own.to_owned())
}

/// The parts of a URL as the parser read them, and which of them it changed.
struct Places {
    text: String,
    userinfo: Range<usize>,
    host: Range<usize>,
    port: Range<usize>,
    /// Each path segment as written, with its index in the parsed path.
    segments: Vec<(Range<usize>, usize)>,
    tail: Range<usize>,
    server_rewritten: bool,
    rest_rewritten: bool,
    /// Where the parser drops the `:` of an empty port or adds the `/` of an empty path.
    seam: Option<usize>,
}

impl Places {
    fn new(raw: &str, url: &Url) -> Option<Places> {
        let raw = raw.trim_matches(|c: char| c <= ' ');
        let text = parsed_chars(raw);
        let (host, end) = host_bounds(&text)?;
        let port = (host.end + 1).min(end)..end;
        let before = &text[..host.start];
        let slashes = before.find(':')? + 1;
        let server = before.len() - before[slashes..].trim_start_matches(['/', '\\']).len();
        let parsed = url.port().map(|p| p.to_string()).unwrap_or_default();
        let same = (url.host_str()).is_some_and(|h| h.eq_ignore_ascii_case(&text[host.clone()]))
            && parsed == text[port.clone()]
            && &text[slashes..server] == "//";
        let path_end = (text[end..].find(['?', '#'])).map_or(text.len(), |at| end + at);
        let tab = |c: char| matches!(c, '\t' | '\n' | '\r');
        // Where the server ends in `raw`, which still holds the characters the parser drops.
        let mut read = raw.char_indices().filter(|(_, c)| !tab(*c));
        let cut = (read.nth(text[..end].chars().count())).map_or(raw.len(), |(at, _)| at);
        let mut rest_rewritten = raw[cut..].contains(tab) || text[end..path_end].contains('\\');
        let mut segments = Vec::new();
        let (mut start, mut depth) = ((end + 1).min(path_end), 0_usize);
        for segment in text[start..path_end].split(['/', '\\']) {
            segments.push((start..start + segment.len(), depth));
            start += segment.len() + 1;
            // The parser reads an escaped dot as a dot when it resolves a segment.
            match &*segment.to_ascii_lowercase().replace("%2e", ".") {
                "." => rest_rewritten = true,
                ".." => (rest_rewritten, depth) = (true, depth.saturating_sub(1)),
                _ => depth += 1,
            }
        }
        let seam = match text[host.end..end].len() {
            1 => Some(host.end),
            _ => (end == path_end && end < text.len()).then_some(end),
        };
        Some(Places {
            seam,
            userinfo: server..host.start,
            tail: (path_end + 1).min(text.len())..text.len(),
            server_rewritten: !same || raw[..cut].contains(tab),
            rest_rewritten,
            segments,
            host,
            port,
            text,
        })
    }

    // Whether the secret at `span` holds part of an escape, which reads as another character.
    fn splits_escape(&self, span: &Range<usize>) -> bool {
        let text = self.text.as_bytes();
        let inside = |at: usize| {
            (1..3.min(at + 1)).any(|back| {
                let escape = text.get(at - back..at - back + 3).unwrap_or_default();
                escape.starts_with(b"%") && escape[1..].iter().all(u8::is_ascii_hexdigit)
            })
        };
        inside(span.start) || inside(span.end)
    }

    /// What the secret at `span` stands in. `supplies` tells one that may hide the server, and
    /// `changed` one found only as the parser reads it.
    fn hit(&self, span: &Range<usize>, supplies: bool, changed: bool) -> Hit {
        let stands = |part: &Range<usize>| span.start.max(part.start) < span.end.min(part.end);
        // A short value that only happens to occur in the host does not supply it.
        let telling = |part: &Range<usize>| {
            let whole = span.start <= part.start && part.end <= span.end;
            supplies && stands(part) && (whole || span.len() >= MIN_CHARS)
        };
        let (from, to) = (span.start.max(self.host.start), span.end.min(self.host.end));
        let piece = (telling(&self.host) && !self.server_rewritten && to - from < self.host.len())
            .then(|| (from - self.host.start, to - self.host.start));
        let from = self.segments.partition_point(|(s, _)| s.end <= span.start);
        let to = self.segments.partition_point(|(s, _)| s.start < span.end);
        let touched = (self.segments.get(from..to).unwrap_or_default().iter())
            .filter(|(segment, _)| stands(segment));
        let path = (touched.clone().map(|(_, at)| *at).min())
            .zip(touched.clone().map(|(_, at)| *at).max());
        let tail = stands(&self.tail);
        let (rest, server) = (path.is_some() || tail, span.start < self.port.end);
        let (userinfo, host, port) = (
            stands(&self.userinfo),
            stands(&self.host),
            stands(&self.port),
        );
        Hit {
            parts: Parts {
                host: telling(&self.host),
                port: telling(&self.port),
                rest,
            },
            path,
            slash: (touched.clone().next_back())
                .is_some_and(|(s, _)| s.end < span.end && s.end + 1 < self.tail.start),
            tail,
            crosses: server && (span.start < self.host.start || rest || host && port),
            piece,
            rewritten: changed
                || self
                    .seam
                    .is_some_and(|at| span.start <= at && at < span.end)
                || userinfo
                || (host || port) && self.server_rewritten
                || rest && (self.rest_rewritten || self.splits_escape(span)),
        }
    }
}
/// A hop's URL beside the request's own.
struct HopView {
    same_host: bool,
    same_port: bool,
    same_server: bool,
    /// How many leading path segments both hold, and how many the hop has.
    shared: usize,
    segments: usize,
    /// Whether the hop still has the request's query or fragment.
    tail: bool,
}

impl HopView {
    fn new(first: &Url, hop: &Url) -> HopView {
        let (ours, theirs) = (first.path().split('/'), hop.path().split('/'));
        let same_host = first.host_str() == hop.host_str();
        let same_port = first.port() == hop.port();
        // Auth may add to the query the request was parsed with.
        let query = (first.query()).is_some_and(|q| hop.query().is_some_and(|h| h.starts_with(q)));
        HopView {
            same_host,
            same_port,
            same_server: same_host && same_port && first.scheme() == hop.scheme(),
            shared: (ours.zip(theirs.clone()).skip(1))
                .take_while(|(a, b)| a == b)
                .count(),
            segments: theirs.count().saturating_sub(1),
            tail: query || first.fragment().is_some() && first.fragment() == hop.fragment(),
        }
    }

    /// The parts of the hop that `hit` still supplies something of.
    fn shared(&self, hit: &Hit) -> Parts {
        Parts {
            host: hit.parts.host && self.same_host,
            port: hit.parts.port && self.same_port,
            rest: hit.path.is_some_and(|(first, _)| first < self.shared) || hit.tail && self.tail,
        }
    }

    /// Whether the secret of `hit` still stands whole in the hop, where its value is masked.
    fn holds_whole(&self, hit: &Hit) -> bool {
        let path = hit.path.is_none_or(|(_, last)| {
            last < self.shared && !(hit.slash && self.segments <= last + 1)
        });
        !hit.rewritten && path && (!hit.crosses || self.same_server) && (!hit.tail || self.tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_log::SCANS;

    fn traced(text: &str, values: &[&str]) -> (UrlMask, Url) {
        let values: Vec<String> = values.iter().map(|v| (*v).to_owned()).collect();
        let url = Url::parse(text).expect("parses");
        (UrlMask::trace(text, &url, &values, &[]), url)
    }

    // The URL as a text that masks the values, then the parts, shows it.
    fn shown(text: &str, values: &[&str], hop: Option<&str>) -> String {
        let (mask, url) = traced(text, values);
        let mask = Redactor::new(values).with_urls(&mask);
        mask.redact_url(hop.unwrap_or(url.as_str()))
    }

    #[test]
    fn a_secret_that_stands_whole_hides_no_part() {
        for (text, value) in [
            ("http://h.test/shop/v1/shop/list", "shop/v1"),
            ("http://h.test/s3%20cr%3Fet/x", "s3 cr?et"),
            ("http://h.test/s3 cr\u{e9}t/x", "s3 cr\u{e9}t"),
            ("http://h.test/items/42", "4"),
            ("http://h.test/a/../items", "absent-value"),
            ("http://api.test/x?a=b&c=d", "api.test"),
            ("https://API.test/shop/x", "https://API.test/shop"),
            ("https://api.test:443/items", "items"),
        ] {
            let (mask, url) = traced(text, &[value]);
            assert_eq!(mask.parts(url.as_str(), false), Parts::default(), "{text}");
        }
    }

    #[test]
    fn a_rewritten_secret_hides_each_part_it_stands_in() {
        for (text, value, want) in [
            (
                "https://api.test:443/data/metadata",
                "https://api.test:443/data",
                "https://[redacted]/[redacted]",
            ),
            (
                "http://h.test/api/Zq9k/../Pp5R/x?page=2",
                "Zq9k/../Pp5R",
                "http://h.test/[redacted]",
            ),
            ("http://127.1/x", "127.1", "http://[redacted]/x"),
            ("http://127.1/x", "http://127.1/", "http://[redacted]/x"),
            (
                "http://127.0.0.1:0081/x",
                "0081",
                "http://127.0.0.1:[redacted]/x",
            ),
            ("http://[0::1]:81/x", "0::1", "http://[redacted]:81/x"),
            (
                "http://u:pw@h.test/Zq9k/x",
                "u:pw@h.test/Zq9k",
                "http://[redacted]/[redacted]",
            ),
            ("http://u:pw@h.test/Zq9k/x", "u:pw", "http://h.test/Zq9k/x"),
            (
                "http://h.test:9?key=Zq9k",
                "http://h.test:9?key=Zq9k",
                "http://[redacted]:[redacted]/[redacted]",
            ),
            (
                "http://h.test:/Zq9k/x",
                "h.test:/Zq9k",
                "http://[redacted]/[redacted]",
            ),
            (
                "http://h.test/Zq9k%41/x",
                "Zq9k%4",
                "http://h.test/[redacted]",
            ),
            (
                "http://h.test/x?a=Zq\t9k",
                "Zq\t9k",
                "http://h.test/[redacted]",
            ),
            (
                "http://h.test/Zq9k/x/",
                "ws://h.test/Zq9k",
                "http://[redacted]/[redacted]",
            ),
        ] {
            assert_eq!(shown(text, &[value], None), want, "{text} {value}");
        }
    }

    #[test]
    fn a_hop_hides_only_what_it_still_holds() {
        let cut = ("http://h.test/api/Zq9k/Pp5R/x?k=1", "Zq9k/Pp5R");
        let dots = (
            "http://h.test/api/Zq9k/../Pp5R/x?k=Zq9k/../Pp5R",
            "Zq9k/../Pp5R",
        );
        let across = ("http://h.test/Zq9k/x?k=1", "h.test/Zq9k");
        for ((text, value), hop, want) in [
            (cut, "http://h.test/api/Zq9k/y", "http://h.test/[redacted]"),
            (cut, "http://h.test/api/Zq9k", "http://h.test/[redacted]"),
            (cut, "http://h.test/api/y", "http://h.test/api/y"),
            (
                cut,
                "http://h.test/api/Zq9k/Pp5R/y",
                "http://h.test/api/[redacted]/y",
            ),
            (
                cut,
                "https://o.test/api/Zq9k/Pp5R",
                "https://o.test/api/[redacted]",
            ),
            (
                dots,
                "https://h.test/api/Pp5R/y",
                "https://h.test/[redacted]",
            ),
            (
                dots,
                "http://h.test/y?k=Zq9k/../Pp5R",
                "http://h.test/[redacted]",
            ),
            (dots, "http://h.test/y?k=2", "http://h.test/y?k=2"),
            (across, "http://h.test/Zq9k/y", "http://[redacted]/y"),
            (across, "http://h.test/y", "http://[redacted]/y"),
            (across, "http://o.test/Zq9k/y", "http://o.test/[redacted]"),
            (across, "http://o.test/y", "http://o.test/y"),
        ] {
            assert_eq!(shown(text, &[value], Some(hop)), want, "{value} {hop}");
        }
    }

    // Hiding a part for one secret would break up another that spans it.
    #[test]
    fn a_secret_beside_a_hidden_part_is_hidden_with_it() {
        let text = "http://h.test/Zq9k/../Pp5R/x";
        assert_eq!(
            shown(text, &["Zq9k/../Pp5R", "h.test"], None),
            "http://[redacted]/[redacted]"
        );
        let text = "http://127.1:81/Zq9k/x";
        assert_eq!(
            shown(text, &["127.1", "81/Zq9k"], None),
            "http://[redacted]:[redacted]"
        );
    }

    // A server named by the environment is kept, also when the parser rewrote its URL.
    #[test]
    fn an_ordinary_value_never_hides_its_server() {
        let value = ["https://api.test:443/v1".to_owned()];
        let text = "https://api.test:443/v1/x";
        let url = Url::parse(text).expect("parses");
        let parts = UrlMask::trace(text, &url, &value, &value).parts(url.as_str(), true);
        assert_eq!((parts.host, parts.port, parts.rest), (false, false, true));
    }

    // A short value found in the host by chance is left, and a longer one takes only itself out.
    #[test]
    fn an_error_hides_what_a_secret_supplied_of_the_server() {
        for (text, value, want) in [
            ("http://127.0.0.1:8080/x", "1", "http://127.0.0.1:8080/x"),
            (
                "http://127.0.0.1:81/x",
                "81",
                "http://127.0.0.1:[redacted]/x",
            ),
            (
                "http://api.test:8080/x",
                "api.",
                "http://[redacted]test:8080/x",
            ),
            (
                "http://api.test:8080/x",
                "test:8080/x",
                "http://api.[redacted]/[redacted]",
            ),
            (
                "http://h.test/api.test",
                "api.test",
                "http://h.test/[redacted]",
            ),
            ("http://0x7f.1:81/x", "0x7f", "http://[redacted]:81/x"),
        ] {
            let (mask, url) = traced(text, &[value]);
            let parts = mask.parts(url.as_str(), true);
            let shown = Redactor::new(&[value]).cut_url_hiding(
                url.as_str(),
                parts,
                &mask.host_pieces(url.as_str()),
            );
            assert_eq!(shown, want, "{text} {value}");
        }
    }

    #[test]
    fn a_url_inside_a_message_is_hidden_too() {
        let (mask, url) = traced("http://127.1/Zq9k/./x", &["127.1", "Zq9k/./x"]);
        let text = format!("error sending request for url ({url}): refused, see http://o.test/x");
        assert_eq!(
            Redactor::none().with_urls(&mask).redact_url(&text),
            "error sending request for url (http://[redacted]/[redacted]): refused, see http://o.test/x"
        );
    }

    // The work grows with the URL, not with how often a secret stands in it.
    #[test]
    fn a_secret_in_every_segment_costs_one_scan() {
        let text = format!("http://h.test/{}", "Zq9k/./".repeat(4000));
        let url = Url::parse(&text).expect("parses");
        SCANS.set(0);
        let mask = UrlMask::trace(&text, &url, &["Zq9k".to_owned()], &[]);
        assert!(mask.parts(url.as_str(), false).rest);
        assert_eq!(SCANS.get(), 1);
    }
}
