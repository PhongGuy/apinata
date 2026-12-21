//! Which parts of a send's URLs a secret supplied in a form that masking its value misses.
//!
//! Parsing drops tabs, resolves dot segments and rewrites the host and port, and a redirect may
//! keep only a piece of a path. What may be left of a secret then is hidden with the whole URL
//! part it stands in, so it never becomes a value that would also mask unrelated text. No hop is
//! searched for pieces: past the first URL, a secret that can be cut hides every path.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use percent_encoding::percent_decode_str;
use url::{Position, Url};

use crate::redact_url_userinfo;
use crate::resolve::host_bounds;
use crate::secret_names::MIN_CHARS;
use crate::session_log::{REDACTED, Redactor};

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
    /// The URL the request was parsed to, and the text of the one it is sent to first.
    first: Url,
    sent: String,
    /// The text of the one it is sent to when signing writes its query, less what that adds.
    signed: Option<String>,
    /// The secrets that stand in the server.
    hits: Vec<Hit>,
    /// Whether a secret no longer stands whole after the server, so no URL of the send shows
    /// its path, query or fragment.
    lost: bool,
    /// Whether one there could be cut by a redirect, so only the first URL shows them.
    splits: bool,
}

/// The URL a request is sent to, with what its auth writes into the query.
pub(crate) struct Sent<'a> {
    pub(crate) url: &'a str,
    /// Whether the send signs the query, writing it anew.
    pub(crate) signed: bool,
    /// Whether auth places a secret there that can be cut.
    pub(crate) places_cuttable: bool,
}

/// The parts of a URL to hide. `rest` is everything after the `/` that starts the path.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Parts {
    pub(crate) host: bool,
    pub(crate) port: bool,
    pub(crate) rest: bool,
}

/// One place a secret stands in the server as written, and what else it reaches.
#[derive(Clone, PartialEq, Eq)]
struct Hit {
    host: bool,
    port: bool,
    /// Whether it runs on into the path.
    rest: bool,
    /// Whether its value is only found beside an unchanged server.
    crosses: bool,
    /// Whether parsing changed a part it stands in.
    rewritten: bool,
    /// The bytes of the host it supplies, when it stands in only some of an unchanged host.
    piece: Option<Range<usize>>,
}

impl Sent<'_> {
    /// A URL that auth adds nothing to.
    pub(crate) fn plain(url: &str) -> Sent<'_> {
        Sent {
            url,
            signed: false,
            places_cuttable: false,
        }
    }
}

impl Parts {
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
    /// Finds each of `values` in `text`, which was parsed to `url` and is sent as `sent`. A value in `ordinary` never hides the server.
    pub(crate) fn trace(
        text: &str,
        url: &Url,
        sent: &Sent<'_>,
        values: &[String],
        ordinary: &[String],
    ) -> UrlMask {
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
        if found.is_empty() && !sent.places_cuttable {
            return UrlMask::default();
        }
        let mut traced = Traced {
            first: url.clone(),
            sent: sent.url.to_owned(),
            signed: (sent.signed.then(|| Url::parse(sent.url).ok()).flatten())
                .map(|url| String::from(unsigned(respell(&url)))),
            hits: Vec::new(),
            lost: false,
            splits: sent.places_cuttable,
        };
        let places = (!found.is_empty()).then(|| Places::new(text, url));
        let Some(places) = places.flatten() else {
            return UrlMask(Some(Arc::new(traced)));
        };
        // Auth that adds to the query writes the pairs before it anew.
        let query = url.query().unwrap_or_default();
        let kept = !sent.signed
            && Url::parse(sent.url).is_ok_and(|s| s.query().unwrap_or_default().contains(query));
        let again = (!kept).then(|| respell(url));
        // Every text drops the userinfo before it looks for values.
        let shown = redact_url_userinfo(again.as_ref().unwrap_or(url).as_str());
        let shown_rest = url_rest(&shown);
        for (value, own) in found {
            let spans = Redactor::new(&[value, &own]).text_ranges(&places.text);
            let written = spans.iter().filter(|s| s.end > places.rest).count();
            if written > 0 {
                // A secret stands whole where its value is found as often as it was written.
                traced.lost |= (text != shown || own != *value) && {
                    let left = Redactor::new(&[value]).text_ranges(&shown);
                    left.iter().filter(|s| s.end > shown_rest).count() < written
                };
                traced.splits |= can_be_cut(value);
            }
            if !ordinary.contains(value) {
                let hits = spans.iter().map(|span| places.hit(span, own != *value));
                (traced.hits).extend(hits.filter(|h| h.host || h.port));
            }
        }
        UrlMask(Some(Arc::new(traced)))
    }

    /// This mask for `url`, the same URL with another path, which `path` holds as written and
    /// `values` were substituted into.
    pub(crate) fn with_path(&self, url: &Url, path: &str, values: &[String]) -> UrlMask {
        // A delimiter in the path is escaped when the path is set, so it ends nothing here.
        let path = path.replace('?', "%3F").replace('#', "%23");
        let text = format!("{}{path}", &url[..Position::BeforePath]);
        // Without the query, where the same secret may stand whole.
        let mut bare = url.clone();
        bare.set_query(None);
        bare.set_fragment(None);
        let own = UrlMask::trace(&text, &bare, &Sent::plain(bare.as_str()), values, values);
        let both = || [self, &own].into_iter().flat_map(|mask| &mask.0);
        let mut hits = self.0.as_ref().map_or_else(Vec::new, |t| t.hits.clone());
        for hit in &mut hits {
            // What ran on into the replaced path no longer stands whole.
            hit.rewritten |= std::mem::take(&mut hit.rest);
        }
        UrlMask(both().next().map(|_| {
            Arc::new(Traced {
                first: url.clone(),
                sent: url.as_str().to_owned(),
                signed: both().find_map(|t| t.signed.clone()),
                hits,
                lost: both().any(|t| t.lost),
                splits: both().any(|t| t.splits),
            })
        }))
    }

    /// The parts of `url`, the request's own or a later hop's, that may hold what is left of a
    /// secret and that masking its value would leave showing. `server` asks for any host or port
    /// a secret supplied whole too, for a text that otherwise keeps them as written.
    pub(crate) fn parts(&self, url: &str, server: bool) -> Parts {
        let Some(traced) = &self.0 else {
            return Parts::default();
        };
        let is_first = || {
            let url = redact_url_userinfo(url);
            let is = |sent: &String| url == redact_url_userinfo(sent);
            is(&traced.sent)
                || (traced.signed.as_ref().zip(Url::parse(&url).ok())).is_some_and(|(sent, url)| {
                    *redact_url_userinfo(sent) == *unsigned(url).as_str()
                })
        };
        let rest = traced.lost || traced.splits && !is_first();
        let (first, hop) = (&traced.first, Url::parse(url).ok());
        let hop = hop.as_ref();
        let host = hop.is_some_and(|hop| first.host_str() == hop.host_str());
        let port = hop.is_some_and(|hop| first.port() == hop.port());
        let same = host && port && hop.is_some_and(|hop| first.scheme() == hop.scheme());
        let broken = |hit: &Hit| hit.rewritten || hit.crosses && !same || hit.rest && rest;
        let any = |shows: &dyn Fn(&Hit) -> bool| traced.hits.iter().any(shows);
        Parts {
            host: host && any(&|h| h.host && (broken(h) || server && h.piece.is_none())),
            port: port && any(&|h| h.port && (broken(h) || server)),
            rest,
        }
    }

    /// `url`, one of the send's, with the parts [`UrlMask::parts`] finds written `[redacted]`.
    pub(crate) fn hide(&self, url: &str) -> String {
        let spans = self.parts(url, false).spans(url, server_start(url));
        let mut out = url.to_owned();
        for span in spans.into_iter().rev() {
            out.replace_range(span, REDACTED);
        }
        out
    }

    /// `value`, a header of a response to one of the send's URLs. A Location or Content-Location
    /// names another URL of the send, whose parts this mask hides there too.
    pub(crate) fn hide_header(&self, name: &str, value: &str) -> String {
        let names_url = ["location", "content-location"].map(|n| name.eq_ignore_ascii_case(n));
        let Some(traced) = self.0.as_ref().filter(|_| names_url.contains(&true)) else {
            return value.to_owned();
        };
        if Url::parse(value).is_ok() {
            return self.hide(value);
        }
        // A relative reference names a later URL, whose rest shows only when no secret can be cut.
        match (traced.lost || traced.splits, value.strip_prefix('/')) {
            (false, _) | (_, Some("")) => value.to_owned(),
            (true, Some(_)) => format!("/{REDACTED}"),
            (true, None) if value.is_empty() => String::new(),
            (true, None) => REDACTED.to_owned(),
        }
    }

    /// `text`, which tells of a connection to `url`, without a host that a secret supplied.
    pub(crate) fn without_host(&self, url: &str, text: String) -> String {
        let Some(hop) = self.0.as_ref().and_then(|_| Url::parse(url).ok()) else {
            return text;
        };
        let host = hop.host_str().unwrap_or_default();
        if self.parts(url, true).host {
            return without(&text, host);
        }
        (self.host_pieces(url).into_iter())
            .filter_map(|piece| host.get(piece))
            .fold(text, |text, piece| without(&text, piece))
    }

    /// `text`, a failure of the send's own connection, without a host that a secret supplied.
    pub(crate) fn without_own_host(&self, text: String) -> String {
        match &self.0 {
            Some(traced) => self.without_host(traced.first.as_str(), text),
            None => text,
        }
    }

    /// Where secrets supply some of the host of `url`, counted from the host's start.
    pub(crate) fn host_pieces(&self, url: &str) -> Vec<Range<usize>> {
        let hop = Url::parse(url).ok();
        (self.0.iter())
            .filter(|t| hop.as_ref().and_then(Url::host_str) == t.first.host_str())
            .flat_map(|t| t.hits.iter().filter_map(|hit| hit.piece.clone()))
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

/// What a server reads as a delimiter, or as the start of an escaped one, and may cut a path or
/// query at.
const SPLITTERS: [char; 7] = ['/', '\\', '?', '#', '&', '=', '%'];

/// Whether a redirect may leave only a piece of `value`.
pub(crate) fn can_be_cut(value: &str) -> bool {
    value.contains(SPLITTERS)
}

// `url` with its query written anew from the pairs in it.
fn respell(url: &Url) -> Url {
    let mut again = url.clone();
    if url.query().is_some() {
        let pairs = url.query_pairs();
        again.query_pairs_mut().clear().extend_pairs(pairs);
    }
    again
}

// `url` without the query parameters that signing adds at each send.
fn unsigned(mut url: Url) -> Url {
    crate::oauth1::strip(&mut url, None, &mut Vec::new());
    url
}

/// Where the text after the `/` that starts the path of `url` begins.
pub(crate) fn url_rest(url: &str) -> usize {
    (path_start(url, server_start(url)) + 1).min(url.len())
}

/// `text` with every copy of `host` hidden. A host too short to be told from other text is left,
/// as every mask leaves one.
pub(crate) fn without(text: &str, host: &str) -> String {
    let host = host.trim_matches(['[', ']', '.']);
    match host.chars().count() >= MIN_CHARS {
        true => text.replace(host, REDACTED),
        false => text.to_owned(),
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

/// The parts of a URL as written, less what the parser drops.
struct Places {
    text: String,
    userinfo: Range<usize>,
    host: Range<usize>,
    port: Range<usize>,
    /// Where the text after the `/` that starts the path begins.
    rest: usize,
    /// Whether the parser spells the host, and the port, otherwise.
    host_rewritten: bool,
    port_rewritten: bool,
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
        let same = (url.host_str()).is_some_and(|h| h.eq_ignore_ascii_case(&text[host.clone()]));
        // The parser drops a default port and the `:` of an empty one.
        let same_port = parsed == text[port.clone()] && end != host.end + 1;
        // Where the server ends in `raw`, which still holds the characters the parser drops.
        let dropped = |c: char| matches!(c, '\t' | '\n' | '\r');
        let mut read = raw.char_indices().filter(|(_, c)| !dropped(*c));
        let cut = (read.nth(text[..end].chars().count())).map_or(raw.len(), |(at, _)| at);
        Some(Places {
            userinfo: server..host.start,
            rest: end + usize::from(text[end..].starts_with(['/', '\\'])),
            host_rewritten: !same || &text[slashes..server] != "//" || raw[..cut].contains(dropped),
            port_rewritten: !same_port,
            host,
            port,
            text,
        })
    }

    /// What the secret at `span` stands in; `changed` tells one the parser reads otherwise.
    fn hit(&self, span: &Range<usize>, changed: bool) -> Hit {
        let stands = |part: &Range<usize>| span.start.max(part.start) < span.end.min(part.end);
        // A short value that only happens to occur in the host does not supply it.
        let telling = |part: &Range<usize>| {
            let whole = span.start <= part.start && part.end <= span.end;
            stands(part) && (whole || span.len() >= MIN_CHARS)
        };
        let (from, to) = (span.start.max(self.host.start), span.end.min(self.host.end));
        let piece = (telling(&self.host) && !self.host_rewritten && to - from < self.host.len())
            .then(|| from - self.host.start..to - self.host.start);
        let (host, port) = (stands(&self.host), stands(&self.port));
        let colon = span.start <= self.host.end && self.host.end < span.end;
        let rest = span.end > self.rest;
        Hit {
            host: telling(&self.host),
            port: telling(&self.port),
            rest,
            crosses: span.start < self.host.start || rest || host && port,
            rewritten: changed
                || stands(&self.userinfo)
                || host && self.host_rewritten
                || (port || colon) && self.port_rewritten,
            piece,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_log::SCANS;

    fn traced(text: &str, values: &[&str]) -> (UrlMask, Url) {
        let values: Vec<String> = values.iter().map(|v| (*v).to_owned()).collect();
        let url = Url::parse(text).expect("parses");
        (
            UrlMask::trace(text, &url, &Sent::plain(url.as_str()), &values, &[]),
            url,
        )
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
                "http://h.test/[redacted]1/x",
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
    fn a_later_hop_shows_no_path_beside_a_secret_that_can_be_cut() {
        let cut = ("http://h.test/api/Zq9k/Pp5R/x?k=1", "Zq9k/Pp5R");
        let dots = ("http://h.test/api/Zq9k/../Pp5R/x", "Zq9k/../Pp5R");
        let plain = ("http://h.test/api/Zq9k/x?k=1", "Zq9k");
        let across = ("http://h.test/Zq9k/x?k=1", "h.test/Zq9k");
        let server = ("http://h.test:81/x", "h.test:81");
        for ((text, value), hop, want) in [
            (cut, cut.0, "http://h.test/api/[redacted]/x?k=1"),
            (cut, "http://h.test/en/Zq9k", "http://h.test/[redacted]"),
            (cut, "http://h.test/login", "http://h.test/[redacted]"),
            (cut, "https://o.test/y", "https://o.test/[redacted]"),
            (dots, "http://h.test/api/Pp5R/x", "http://h.test/[redacted]"),
            (dots, "http://h.test/login", "http://h.test/[redacted]"),
            (
                plain,
                "http://h.test/en/Zq9k?q=Zq9k#Zq9k",
                "http://h.test/en/[redacted]?q=[redacted]#[redacted]",
            ),
            (plain, "http://o.test/login", "http://o.test/login"),
            (across, "http://h.test/Zq9k/y", "http://[redacted]"),
            (across, "http://o.test/y", "http://o.test/[redacted]"),
            (server, "http://h.test:82/y", "http://[redacted]:82/y"),
            (server, "http://o.test:81/y", "http://o.test:[redacted]/y"),
        ] {
            assert_eq!(shown(text, &[value], Some(hop)), want, "{value} {hop}");
        }
    }

    // Hiding a part for one secret leaves another that spans it hidden too.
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
            "http://[redacted]:[redacted]/x"
        );
    }

    // A server named by the environment is kept, also when the parser rewrote its URL.
    #[test]
    fn an_ordinary_value_never_hides_its_server() {
        let value = ["https://api.test:443/v1".to_owned()];
        let text = "https://api.test:443/v1/x";
        let url = Url::parse(text).expect("parses");
        let parts = UrlMask::trace(text, &url, &Sent::plain(url.as_str()), &value, &value)
            .parts(url.as_str(), true);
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
            ("http://api.test:80/x", "api.", "http://[redacted]test/x"),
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
            "error sending request for url (http://[redacted]/[redacted]): refused, see http://o.test/[redacted]"
        );
    }

    // The work grows with the URL, not with how often a secret stands in it.
    #[test]
    fn a_secret_in_every_segment_costs_no_more_scans() {
        let text = format!("http://h.test/{}", "Zq9k/./".repeat(4000));
        let url = Url::parse(&text).expect("parses");
        SCANS.set(0);
        let mask = UrlMask::trace(
            &text,
            &url,
            &Sent::plain(url.as_str()),
            &["Zq9k/.".to_owned()],
            &[],
        );
        assert!(mask.parts(url.as_str(), false).rest);
        assert_eq!(SCANS.get(), 2);
    }
}
