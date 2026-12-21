//! Redaction of secret values, in every form they take on the wire, before logging.

use super::percent_view::PercentView;
use crate::secret_names::{
    MIN_CHARS, base64_run_spans, contains_bytes, for_each_match, utf16_bytes, wide_searched,
    wide_spans,
};
use crate::shown::{Drawn, Shown};
use crate::url_mask::{Parts, UrlMask};
use crate::{FormKind, FormPolicy, redact_base64_runs, wire_forms};
use std::cell::RefCell;
use std::fmt;
use std::ops::Range;
use std::rc::Rc;

/// The placeholder that replaces a redacted value.
pub(crate) const REDACTED: &str = "[redacted]";

/// One string a value may appear as, with the text to match it by.
pub(crate) struct Form {
    pub(crate) text: String,
    /// `text` folded for `Text` forms, else `text` itself.
    needle: String,
    /// A `Text` form as a display draws it, which it is matched by; `None` when it draws too
    /// short, and then the form is matched as written.
    drawn: Option<Drawn>,
    pub(crate) kind: FormKind,
}

/// Every wire form of a list of secret values, built once and applied to many fields.
pub(crate) struct Redactor {
    /// Non-empty values, kept for the whole-run base64 pass.
    values: Vec<String>,
    /// Every generated form, longest first.
    forms: Vec<Form>,
    /// Each value and its percent-decoded copy, folded, looked for in percent-decoded text.
    decoded: Vec<Vec<u8>>,
    /// What [`Redactor::redact_url`] hides besides the values.
    urls: UrlMask,
}

impl Form {
    /// The text to find, folded for a `Text` form.
    pub(crate) fn needle(&self) -> &str {
        &self.needle
    }

    /// The form as drawn, when it is matched that way.
    pub(crate) fn drawn(&self) -> Option<&Drawn> {
        self.drawn.as_ref()
    }

    // The span a match at `start` in `bytes` takes: the form itself, or for a base64 fragment
    // also the up to two neighbours its edges share bits with and any padding after it.
    fn widened(&self, bytes: &[u8], start: usize) -> (usize, usize) {
        let mut end = start + self.needle.len();
        let mut lead = start;
        if self.kind == FormKind::Base64Fragment {
            while start - lead < 2 && lead > 0 && is_b64(bytes[lead - 1]) {
                lead -= 1;
            }
            let after = end;
            while end - after < 2 && end < bytes.len() && is_b64(bytes[end]) {
                end += 1;
            }
            while end < bytes.len() && bytes[end] == b'=' {
                end += 1;
            }
        }
        (lead, end)
    }
}

thread_local! {
    // The mask of the Debug text being written on this thread, if a masked one is.
    static DEBUG_MASK: RefCell<Option<Rc<Redactor>>> = const { RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// How many texts this thread has scanned for forms.
    pub(crate) static SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Puts the previous Debug mask back when the masked text is done.
struct Restore(Option<Rc<Redactor>>);

impl Drop for Restore {
    fn drop(&mut self) {
        DEBUG_MASK.set(self.0.take());
    }
}

// What [`Redactor::cut`] redacts besides the parts it cuts: every form, or the given parts and
// the forms outside the server.
#[derive(Clone, Copy)]
enum Forms<'a> {
    All,
    Outside(Parts, &'a [Range<usize>]),
}

impl Redactor {
    /// The forms of every non-empty value, from `wire_forms` with its length floors.
    pub(crate) fn new<S: AsRef<str>>(values: &[S]) -> Redactor {
        let values: Vec<String> = values
            .iter()
            .map(|v| v.as_ref().to_owned())
            .filter(|v| !v.is_empty())
            .collect();
        let mut forms: Vec<Form> = Vec::new();
        for value in &values {
            for f in wire_forms(value, FormPolicy::new(4, 6)) {
                if forms.iter().any(|g| g.text == f.text && g.kind == f.kind) {
                    continue;
                }
                let needle = match f.kind {
                    FormKind::Text => Redactor::fold(&f.text),
                    _ => f.text.clone(),
                };
                forms.push(Form {
                    drawn: Redactor::drawn(&f.text, f.kind),
                    text: f.text,
                    needle,
                    kind: f.kind,
                });
            }
        }
        // Longest first over every form, so a short value's form cannot split a longer one.
        forms.sort_by_key(|f| std::cmp::Reverse(f.text.len()));
        // A URL builder may decode an escape the value holds, so its decoded copy is looked for
        // too, unless it is so short it would mask unrelated text.
        let mut decoded: Vec<Vec<u8>> = Vec::new();
        for value in &values {
            let own = value.as_bytes();
            let copy = (PercentView::decode(own, false).map(|view| view.bytes))
                .filter(|copy| String::from_utf8_lossy(copy).chars().count() >= MIN_CHARS);
            for needle in std::iter::once(own.to_vec()).chain(copy) {
                let needle = needle.to_ascii_uppercase();
                if !decoded.contains(&needle) {
                    decoded.push(needle);
                }
            }
        }
        Redactor {
            values,
            forms,
            decoded,
            urls: UrlMask::default(),
        }
    }

    /// [`Redactor::new`], also matching each text form as `shown` says it is shown.
    /// A shown form is trimmed of ASCII whitespace, and dropped when empty or already held.
    pub(crate) fn with_shown<S: AsRef<str>>(
        values: &[S],
        shown: impl Fn(&str) -> Vec<String>,
    ) -> Redactor {
        let mut r = Redactor::new(values);
        let texts: Vec<String> = (r.forms.iter())
            .filter(|f| f.kind == FormKind::Text)
            .map(|f| f.text.clone())
            .collect();
        for text in texts.iter().flat_map(|t| shown(t)) {
            let text = text.trim_ascii();
            let held = (r.forms.iter()).any(|f| f.kind == FormKind::Text && f.text == text);
            if text.is_empty() || held {
                continue;
            }
            r.forms.push(Form {
                text: text.to_owned(),
                needle: Redactor::fold(text),
                drawn: Redactor::drawn(text, FormKind::Text),
                kind: FormKind::Text,
            });
        }
        r.forms.sort_by_key(|f| std::cmp::Reverse(f.text.len()));
        r
    }

    /// This redactor, also hiding in a URL the parts `urls` finds a rewritten secret in.
    pub(crate) fn with_urls(mut self, urls: &UrlMask) -> Redactor {
        self.urls = urls.clone();
        self
    }

    /// A redactor with no values, which changes nothing but credential headers.
    pub(crate) fn none() -> Redactor {
        Redactor {
            values: Vec::new(),
            forms: Vec::new(),
            decoded: Vec::new(),
            urls: UrlMask::default(),
        }
    }

    /// The wire forms, longest first.
    #[cfg(test)]
    pub(crate) fn forms(&self) -> &[Form] {
        &self.forms
    }

    /// The forms in the same order, each with its match text.
    pub(crate) fn needles(&self) -> &[Form] {
        &self.forms
    }

    /// The case fold applied to text and forms before matching: ASCII upper case, which keeps
    /// byte offsets and makes percent-escape hex match in either case.
    pub(crate) fn fold(text: &str) -> String {
        text.to_ascii_uppercase()
    }

    // A `Text` form as a display draws it, which is what it is matched by when long enough.
    fn drawn(text: &str, kind: FormKind) -> Option<Drawn> {
        (kind == FormKind::Text).then(|| Drawn::of(text)).flatten()
    }

    /// The byte length of the longest form, or 0 when there are none.
    pub(crate) fn longest_form(&self) -> usize {
        self.forms.first().map_or(0, |f| f.text.len())
    }

    /// `text` with every form replaced by `[redacted]`: text forms match ASCII case-insensitively,
    /// base64 forms exactly, and a fragment also takes the base64 characters beside it.
    pub(crate) fn redact(&self, text: &str) -> String {
        if self.forms.is_empty() {
            return text.to_owned();
        }
        // Collect every occurrence of every form in the original text and in its decoded copy,
        // overlapping ones included, and replace each merged run once, so overlapping values
        // leave no tail and nothing inserted can match again.
        let spans = (self.spans(text).into_iter()).map(|(start, end)| (start, end, true));
        self.replaced(text, spans.collect())
    }

    /// `url` with its userinfo and query values hidden and every form outside them redacted.
    /// Both are located in the URL as written, so no cut splits a secret holding `&` or `=`
    /// into pieces no form matches, and no masked delimiter keeps a part from being cut.
    pub(crate) fn cut_url(&self, url: &str) -> String {
        self.cut(url, Forms::All)
    }

    /// [`Redactor::cut_url`] that hides `parts` whole and leaves the rest of the server as
    /// written, for an error whose reader names the server from its URL.
    /// `pieces` are ranges of the host to hide too.
    pub(crate) fn cut_url_hiding(
        &self,
        url: &str,
        parts: Parts,
        pieces: &[Range<usize>],
    ) -> String {
        self.cut(url, Forms::Outside(parts, pieces))
    }

    fn cut(&self, url: &str, forms: Forms<'_>) -> String {
        let cuts = crate::resolve::url_cuts(url);
        let server =
            crate::encode_url::authority_span(url).map(|span| match url[span.clone()].rfind('@') {
                Some(at) => span.start + at + 1..span.end,
                None => span,
            });
        // A form inside a cut part is left to the cut, so the part reads the same whether or
        // not a secret stands in it.
        let within = |part: &std::ops::Range<usize>, start: usize, end: usize| {
            part.start <= start && end <= part.end
        };
        let wanted = |start: usize, end: usize| {
            let kept = match (forms, &server) {
                (Forms::Outside(..), Some(server)) => within(server, start, end),
                _ => false,
            };
            !kept && !cuts.iter().any(|cut| within(cut, start, end))
        };
        let mut spans = Vec::new();
        if !self.forms.is_empty() {
            let found = self.spans(url).into_iter();
            spans.extend(
                found
                    .filter(|(start, end)| wanted(*start, *end))
                    .map(|(start, end)| (start, end, true)),
            );
        }
        if let (Forms::Outside(parts, pieces), Some(server)) = (forms, &server) {
            let shifted = |r: &Range<usize>| (server.start + r.start, server.start + r.end, true);
            spans.extend(pieces.iter().map(shifted));
            spans.extend(
                parts
                    .spans(url, server.start)
                    .into_iter()
                    .map(|r| (r.start, r.end, true)),
            );
            keep_slash(&mut spans, server);
        }
        spans.extend(cuts.iter().map(|cut| (cut.start, cut.end, false)));
        self.replaced(url, spans)
    }

    /// Where [`Redactor::redact`] finds a form in `text`, sorted, with overlapping ranges merged.
    pub(crate) fn text_ranges(&self, text: &str) -> Vec<Range<usize>> {
        let mut spans = self.spans(text);
        spans.sort_unstable();
        let mut merged: Vec<Range<usize>> = Vec::new();
        for (start, end) in spans {
            match merged.last_mut() {
                Some(last) if start < last.end => last.end = last.end.max(end),
                _ => merged.push(start..end),
            }
        }
        merged
    }

    /// Every occurrence of every form in `text` and in its decoded copies, overlapping ones
    /// included.
    pub(crate) fn spans(&self, text: &str) -> Vec<(usize, usize)> {
        #[cfg(test)]
        SCANS.set(SCANS.get() + 1);
        let mut spans = self.text_spans(text);
        spans.extend(self.escaped_spans(text.as_bytes()));
        spans.extend(self.listed_spans(text));
        spans.extend(self.percent_text_spans(text));
        spans.extend(self.label_spans(text.as_bytes()));
        spans
    }

    // `text` with each merged run of `spans` replaced once: by `[redacted]` when a form is in
    // the run (the flag), else by the URL cut's mark, which an empty query value gets too.
    fn replaced(&self, text: &str, mut spans: Vec<(usize, usize, bool)>) -> String {
        spans.retain(|(start, end, form)| start < end || !form);
        spans.sort_unstable();
        let mut out = String::with_capacity(text.len());
        let mut kept = 0;
        let mut spans = spans.into_iter().peekable();
        while let Some((start, mut end, mut form)) = spans.next() {
            // Overlapping spans merge; spans that only touch stay separate placeholders.
            while let Some(&(next_start, next_end, next_form)) = spans.peek() {
                if next_start >= end {
                    break;
                }
                end = end.max(next_end);
                form |= next_form;
                spans.next();
            }
            out.push_str(&text[kept..start]);
            out.push_str(if form {
                REDACTED
            } else {
                crate::resolve::URL_CUT
            });
            kept = end;
        }
        out.push_str(&text[kept..]);
        // A short value only shows in a whole base64 run, which no fixed form covers.
        let values: Vec<&str> = self.values.iter().map(String::as_str).collect();
        redact_base64_runs(&out, &values, REDACTED)
    }

    // Every match of every form in `text`. A text form is found as a display draws it, so
    // characters drawn as nothing cannot split one on screen.
    fn text_spans(&self, text: &str) -> Vec<(usize, usize)> {
        let haystack = Redactor::fold(text);
        let shown = Shown::new(text);
        let bytes = text.as_bytes();
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for form in &self.forms {
            if let Some(drawn) = &form.drawn {
                spans.extend(shown.find(drawn, true));
                continue;
            }
            let hay = if form.kind == FormKind::Text {
                haystack.as_str()
            } else {
                text
            };
            let mut from = 0;
            while let Some(found) = hay[from..].find(form.needle.as_str()) {
                let start = from + found;
                spans.push(form.widened(bytes, start));
                from = start + hay[start..].chars().next().map_or(1, char::len_utf8);
            }
        }
        spans
    }

    // Every match in `bytes` byte by byte: each form, each UTF-16 copy and each base64 run.
    fn raw_spans(&self, bytes: &[u8]) -> Vec<(usize, usize)> {
        // ASCII upper case keeps every offset, so text forms match their folded needles here.
        let folded = bytes.to_ascii_uppercase();
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for form in &self.forms {
            let hay = if form.kind == FormKind::Text {
                &folded[..]
            } else {
                bytes
            };
            for_each_match(hay, form.needle.as_bytes(), |start| {
                spans.push(form.widened(bytes, start));
                true
            });
        }
        let values: Vec<&str> = self.values.iter().map(String::as_str).collect();
        let wide = wide_spans(bytes, values.iter().copied());
        spans.extend(wide.into_iter().map(|(start, end, _)| (start, end)));
        let runs = base64_run_spans(bytes, &values, "");
        spans.extend(runs.into_iter().map(|run| (run.start, run.end)));
        spans.extend(self.label_spans(bytes));
        spans
    }

    // Every punycoded host label whose decoding holds a value, which no fixed form matches
    // when the value is only part of the label.
    fn label_spans(&self, bytes: &[u8]) -> Vec<(usize, usize)> {
        let values: Vec<&str> = self.values.iter().map(String::as_str).collect();
        let spans = crate::punycode_labels::label_spans(bytes, &values);
        spans
            .into_iter()
            .map(|span| (span.start, span.end))
            .collect()
    }

    // The matches that show only once `bytes` have their JSON escapes and character
    // references decoded, once or twice, each as the source range of the escapes it spans.
    fn escaped_spans(&self, bytes: &[u8]) -> Vec<(usize, usize)> {
        let Some(layers) = crate::escapes::decode_layers(bytes) else {
            return Vec::new();
        };
        let values: Vec<&str> = self.values.iter().map(String::as_str).collect();
        let mut out = Vec::new();
        for (level, decoded) in layers.texts() {
            let found = match std::str::from_utf8(decoded) {
                Ok(text) => {
                    let runs = base64_run_spans(text.as_bytes(), &values, "");
                    let mut spans = self.text_spans(text);
                    spans.extend(runs.into_iter().map(|run| (run.start, run.end)));
                    spans
                }
                Err(_) => self.raw_spans(decoded),
            };
            out.extend(
                (found.into_iter())
                    .filter_map(|(start, end)| layers.to_source(level, start..end))
                    .map(|span| (span.start, span.end)),
            );
        }
        out
    }

    /// Where a value sits in raw `bytes`, sorted with overlapping or touching spans merged: each
    /// form searched in the bytes as `redact` searches text, each UTF-16 copy, and each base64
    /// run that decodes to a value. Offsets index `bytes` itself, which need not be UTF-8.
    pub(crate) fn byte_spans(&self, bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
        if self.forms.is_empty() {
            return Vec::new();
        }
        let mut spans = self.raw_spans(bytes);
        spans.extend(self.escaped_spans(bytes));
        spans.extend(self.percent_spans(bytes));
        spans.sort_unstable();
        let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
        for (start, end) in spans {
            match merged.last_mut() {
                Some(last) if start <= last.end => last.end = last.end.max(end),
                _ => merged.push(start..end),
            }
        }
        merged
    }

    // Every value found in `bytes` only once their percent escapes are decoded, with `+` kept
    // and then read as a space, so a value split into parts encoded apart, or mixing raw and
    // escaped characters, is masked from its first source byte to its last.
    fn percent_spans(&self, bytes: &[u8]) -> Vec<(usize, usize)> {
        let mut spans = Vec::new();
        // Twice, as a value carried inside another URL's query is encoded once more.
        for plus in [false, true] {
            let Some(once) = PercentView::decode(bytes, plus) else {
                continue;
            };
            let twice = once.again(plus);
            for view in std::iter::once(&once).chain(twice.as_ref()) {
                let folded = view.bytes.to_ascii_uppercase();
                for needle in &self.decoded {
                    for_each_match(&folded, needle, |start| {
                        let span = start..start + needle.len();
                        if view.decodes(span.clone()) {
                            spans.push(view.to_source(span));
                        }
                        true
                    });
                }
            }
        }
        spans
    }

    // `percent_spans` over `text`, each widened outward to char boundaries, since a decoded
    // copy can start or end inside a raw char and a caller slices `text` by these spans.
    fn percent_text_spans(&self, text: &str) -> Vec<(usize, usize)> {
        (self.percent_spans(text.as_bytes()).into_iter())
            .map(|(start, end)| {
                let start = (0..=start).rev().find(|&i| text.is_char_boundary(i));
                let end = (end..=text.len()).find(|&i| text.is_char_boundary(i));
                (start.unwrap_or(0), end.unwrap_or(text.len()))
            })
            .collect()
    }

    // Every value a byte listing in `text` spells, as the text range of the bytes it covers,
    // so the listing keeps its shape around the placeholder.
    fn listed_spans(&self, text: &str) -> Vec<(usize, usize)> {
        let mut spans = Vec::new();
        for run in byte_runs(text) {
            for hit in self.byte_spans(&run.bytes) {
                if let (Some(first), Some(last)) = (
                    run.tokens.get(hit.start),
                    run.tokens.get(hit.end.wrapping_sub(1)),
                ) {
                    spans.push((first.start, last.end));
                }
            }
        }
        spans
    }

    /// The text length of the longest value printed as a byte list at its widest,
    /// `"999999":255,` per byte of its UTF-8 or UTF-16 copy.
    pub(crate) fn longest_listing(&self) -> usize {
        let longest = (self.listed_values()).map(|v| v.len().max(2 * v.encode_utf16().count()));
        longest.max().unwrap_or(0).saturating_mul(13)
    }

    // The values a byte listing is trimmed by: those whose UTF-16 copies the byte search looks
    // for, so a short ASCII value that only matches inside a longer run trims nothing.
    fn listed_values(&self) -> impl Iterator<Item = &str> {
        (self.values.iter().map(String::as_str)).filter(|v| wide_searched(v))
    }

    /// Where `text` starts to end in a byte listing that spells a prefix of a value, in UTF-8
    /// or UTF-16 and any ASCII case, so a cut can drop it; `None` when it does not.
    pub(crate) fn listed_prefix_start(&self, text: &str) -> Option<usize> {
        let mut targets: Vec<Vec<u8>> = Vec::new();
        for v in self.listed_values() {
            for case in [v.to_owned(), v.to_ascii_lowercase(), v.to_ascii_uppercase()] {
                targets.push(utf16_bytes(&case, false));
                targets.push(utf16_bytes(&case, true));
                targets.push(case.into_bytes());
            }
        }
        targets.sort_unstable();
        targets.dedup();
        let bytes = text.as_bytes();
        [
            decimal_prefix_start(bytes, &targets),
            hex_prefix_start(bytes, &targets),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// A header value, replaced whole for a credential header, masked as a shown response
    /// header is (a url loses its userinfo, a URL of the send its hidden parts), then redacted.
    pub(crate) fn redact_header(&self, name: &str, value: &str) -> String {
        if crate::is_credential_header(name) {
            REDACTED.to_owned()
        } else {
            let value = self.urls.hide_header(name, value);
            self.redact(&crate::mask_response_header(name, &value))
        }
    }

    /// Whether `bytes` hold any value: a form in their lossy text, or a UTF-16 copy, which no
    /// replacement inside the bytes could hide.
    pub(crate) fn holds(&self, bytes: &[u8]) -> bool {
        let lossy = String::from_utf8_lossy(bytes);
        // A match is judged by its span, not by a change, since a value spelled as the
        // marker redacts to itself; the replacement still finds whole base64 runs.
        if !self.forms.is_empty() {
            let spans: Vec<(usize, usize, bool)> = (self.spans(&lossy).into_iter())
                .map(|(start, end)| (start, end, true))
                .collect();
            if spans.iter().any(|(start, end, _)| start < end)
                || self.replaced(&lossy, spans) != lossy
            {
                return true;
            }
        }
        self.values.iter().any(|v| {
            [false, true]
                .into_iter()
                .any(|big| contains_bytes(bytes, &utf16_bytes(v, big)))
        })
    }

    /// `bytes` with each value's UTF-16 copies replaced by `[redacted]` in the same encoding,
    /// or `None` when they hold none.
    pub(crate) fn redact_wide(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        crate::secret_names::redact_wide(bytes, self.values.iter().map(String::as_str))
    }

    /// Whether a value has a UTF-16 copy that a lossy text cannot show whole: a non-ASCII
    /// value, whose code units may decode to U+FFFD.
    pub(crate) fn has_non_ascii_wide(&self) -> bool {
        self.values.iter().any(|v| !v.is_ascii())
    }

    /// Writes `shown`'s Debug text with every form redacted, in the layout `f` asks for.
    /// For a type whose Debug lists names that a secret may have been expanded into.
    pub(crate) fn fmt_debug(
        values: &[String],
        shown: &dyn fmt::Debug,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        if values.iter().all(String::is_empty) {
            return shown.fmt(f);
        }
        Redactor::fmt_debug_with(Redactor::new(values), shown, f)
    }

    /// Whether a [`Redactor::fmt_debug`] is writing, whose mask then covers every nested text.
    pub(crate) fn in_debug() -> bool {
        DEBUG_MASK.with_borrow(Option::is_some)
    }

    /// [`Redactor::fmt_debug`] with `mask`, which also hides the URL parts its [`UrlMask`] finds
    /// in every URL of the text.
    pub(crate) fn fmt_debug_with(
        mask: Redactor,
        shown: &dyn fmt::Debug,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        let mask = Rc::new(mask);
        // Nested URLs are masked through `debug_url` before they are cut; the guard puts the
        // outer mask back, also when a nested Debug panics.
        let _outer = Restore(DEBUG_MASK.replace(Some(Rc::clone(&mask))));
        let text = if f.alternate() {
            format!("{shown:#?}")
        } else {
            format!("{shown:?}")
        };
        f.write_str(&mask.redact_beside(&text, &mask.urls))
    }

    /// `url` for a Debug text: its userinfo and query values hidden, and every form of the
    /// enclosing [`Redactor::fmt_debug`] redacted when there is one, as [`Redactor::cut_url`].
    pub(crate) fn debug_url(url: &str) -> String {
        let mask = DEBUG_MASK.with_borrow(Clone::clone);
        match mask {
            Some(mask) => mask.cut_url(url),
            None => crate::resolve::redact_url(url),
        }
    }

    /// `line`, which tells how the hop to `url` was routed, with the parts of any URL in it and a
    /// host a secret supplied hidden. The values in it are left to the caller's mask.
    pub(crate) fn route_line(&self, line: &str, url: &str) -> String {
        let hidden = self.urls.spans_in(line).into_iter();
        let line = self.replaced(line, hidden.map(|r| (r.start, r.end, true)).collect());
        self.urls.without_host(url, line)
    }

    /// `url` with its whole userinfo dropped, then redacted. A username alone can be the
    /// credential (a token sent as the user), so a record of a send keeps none of it.
    pub(crate) fn redact_url(&self, url: &str) -> String {
        self.redact_beside(&crate::redact_url_userinfo(url), &self.urls)
    }

    /// `message`, a session's failure, redacted as [`Redactor::redact_url`] does a URL, with the
    /// URL parts and the host that `urls` hides.
    pub(crate) fn redact_message(&self, message: &str, urls: &UrlMask) -> String {
        urls.without_own_host(self.redact_beside(&crate::redact_url_userinfo(message), urls))
    }

    fn redact_beside(&self, text: &str, urls: &UrlMask) -> String {
        let hidden = urls.spans_in(text);
        if hidden.is_empty() {
            return self.redact(text);
        }
        let hidden = hidden.into_iter().map(|r| (r.start, r.end));
        let spans = self.spans(text).into_iter().chain(hidden);
        self.replaced(text, spans.map(|(start, end)| (start, end, true)).collect())
    }
}

// Splits each span that runs from the server at `server` into the path, so the `/` between them
// still shows where the server ends.
fn keep_slash(spans: &mut Vec<(usize, usize, bool)>, server: &Range<usize>) {
    let slash = server.end;
    for at in 0..spans.len() {
        let (start, end, form) = spans[at];
        if server.start <= start && start <= slash && slash < end {
            spans[at] = (slash + 1, end, form);
            if start < slash {
                spans.push((start, slash, form));
            }
        }
    }
    spans.retain(|(start, end, _)| start < end);
}

/// Bytes a text spells out as a list, with the text range each byte was read from.
pub(crate) struct ByteRun {
    pub(crate) bytes: Vec<u8>,
    pub(crate) tokens: Vec<Range<usize>>,
}

/// Every byte listing in `text` at least the minimum secret length long: decimal lists, as a
/// script prints a Buffer or typed array, spaced hex, and plain hex read at both alignments.
pub(crate) fn byte_runs(text: &str) -> Vec<ByteRun> {
    let bytes = text.as_bytes();
    let mut runs = decimal_runs(bytes, 0, MIN_CHARS);
    runs.extend(spaced_hex_runs(bytes, MIN_CHARS));
    runs.extend(plain_hex_runs(bytes, MIN_CHARS));
    runs
}

// Numbers 0 to 255 joined by commas, each optionally keyed `"<index>":`, from `from` on.
fn decimal_runs(bytes: &[u8], from: usize, min: usize) -> Vec<ByteRun> {
    let mut runs = Vec::new();
    let mut i = from;
    while i < bytes.len() {
        let Some((first, b)) = list_element(bytes, i) else {
            i += 1;
            continue;
        };
        let mut at = first.end;
        let mut run = ByteRun {
            bytes: vec![b],
            tokens: vec![first],
        };
        while let Some((token, b)) = after_comma(bytes, at).and_then(|j| list_element(bytes, j)) {
            at = token.end;
            run.bytes.push(b);
            run.tokens.push(token);
        }
        i = at;
        if run.bytes.len() >= min {
            runs.push(run);
        }
    }
    runs
}

fn after_comma(bytes: &[u8], at: usize) -> Option<usize> {
    let j = skip_space(bytes, at);
    (bytes.get(j) == Some(&b',')).then(|| skip_space(bytes, j + 1))
}

fn skip_space(bytes: &[u8], mut i: usize) -> usize {
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

// One list number at `i`, after its `"<index>":` key when it has one.
fn list_element(bytes: &[u8], i: usize) -> Option<(Range<usize>, u8)> {
    if bytes.get(i) != Some(&b'"') {
        return decimal_token(bytes, i);
    }
    let digits = (bytes[i + 1..].iter().take(11))
        .take_while(|b| b.is_ascii_digit())
        .count();
    let close = i + 1 + digits;
    if digits == 0 || digits > 10 || bytes.get(close..close + 2) != Some(b"\":") {
        return None;
    }
    decimal_token(bytes, skip_space(bytes, close + 2))
}

// A whole number 0 to 255 at `i`, not part of a longer number, a decimal or a negative one.
// A letter beside it does not count, so a word glued to a listing cannot hide its first byte.
fn decimal_token(bytes: &[u8], i: usize) -> Option<(Range<usize>, u8)> {
    let is_number = |b: &u8| b.is_ascii_digit() || *b == b'.';
    if i > 0 && (is_number(&bytes[i - 1]) || bytes[i - 1] == b'-') {
        return None;
    }
    let len = (bytes.get(i..)?.iter().take(4))
        .take_while(|b| b.is_ascii_digit())
        .count();
    if len == 0
        || len > 3
        || (len > 1 && bytes[i] == b'0')
        || bytes.get(i + len).is_some_and(is_number)
    {
        return None;
    }
    let value = (bytes[i..i + len].iter()).fold(0u16, |n, d| n * 10 + u16::from(d - b'0'));
    Some((i..i + len, u8::try_from(value).ok()?))
}

// Two-digit hex bytes joined by single spaces, as an inspected Buffer prints them.
fn spaced_hex_runs(bytes: &[u8], min: usize) -> Vec<ByteRun> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let Some(b) = hex_pair(bytes, i) else {
            i += 1;
            continue;
        };
        let mut run = ByteRun {
            bytes: vec![b],
            tokens: std::iter::once(i..i + 2).collect(),
        };
        let mut at = i + 2;
        while bytes.get(at) == Some(&b' ')
            && let Some(b) = hex_pair(bytes, at + 1)
        {
            run.bytes.push(b);
            run.tokens.push(at + 1..at + 3);
            at += 3;
        }
        i = at;
        if run.bytes.len() >= min {
            runs.push(run);
        }
    }
    runs
}

// Two hex digits at `i` with no hex digit on either side; other letters may touch them.
fn hex_pair(bytes: &[u8], i: usize) -> Option<u8> {
    let pair = bytes.get(i..i + 2)?;
    let alone = (i == 0 || !bytes[i - 1].is_ascii_hexdigit())
        && !bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit);
    alone.then(|| hex_byte(pair)).flatten()
}

fn hex_byte(pair: &[u8]) -> Option<u8> {
    let digit = |b: u8| char::from(b).to_digit(16);
    u8::try_from(digit(pair[0])? << 4 | digit(pair[1])?).ok()
}

// Each stretch of hex digits read as bytes from its first and from its second digit, since
// a value's hex may sit at either alignment inside a longer stretch.
fn plain_hex_runs(bytes: &[u8], min: usize) -> Vec<ByteRun> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_hexdigit() {
            i += 1;
            continue;
        }
        let start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
            i += 1;
        }
        for lead in 0..2 {
            let count = (i - start).saturating_sub(lead) / 2;
            if count < min {
                continue;
            }
            let tokens: Vec<Range<usize>> = (0..count)
                .map(|k| start + lead + 2 * k..start + lead + 2 * k + 2)
                .collect();
            let decoded = tokens.iter().filter_map(|t| hex_byte(&bytes[t.clone()]));
            runs.push(ByteRun {
                bytes: decoded.collect(),
                tokens,
            });
        }
    }
    runs
}

// The start of a decimal listing ending `bytes` that spells a prefix of a target. A last
// number the text ends on may be cut short, so it stands for any byte its digits begin.
fn decimal_prefix_start(bytes: &[u8], targets: &[Vec<u8>]) -> Option<usize> {
    let longest = targets.iter().map(Vec::len).max()?;
    let from = bytes.len().saturating_sub(13 * (longest + 1));
    let run = decimal_runs(bytes, from, 1).pop()?;
    let n = run.bytes.len();
    let last = run.tokens[n - 1].clone();
    let rest = &bytes[last.end..];
    let open = rest.is_empty();
    let separators = |b: &u8| b.is_ascii_whitespace() || b.is_ascii_digit() || b",\":".contains(b);
    if !rest.iter().all(separators) {
        return None;
    }
    let begins = |held: &[u8], t: &[u8]| {
        held.len() <= t.len() && held.eq_ignore_ascii_case(&t[..held.len()])
    };
    let found = (0..n).find(|&k| {
        targets.iter().any(|t| {
            let done = &run.bytes[k..n - 1];
            let cut = open
                && done.len() < t.len()
                && begins(done, t)
                && [
                    t[done.len()].to_ascii_lowercase(),
                    t[done.len()].to_ascii_uppercase(),
                ]
                .iter()
                .any(|c| c.to_string().as_bytes().starts_with(&bytes[last.clone()]));
            cut || begins(&run.bytes[k..], t)
        })
    });
    found.map(|k| run.tokens[k].start)
}

// The start of a plain or spaced hex listing ending `bytes` that spells a prefix of a target,
// however short, read at any digit since plain hex has no alignment of its own.
fn hex_prefix_start(bytes: &[u8], targets: &[Vec<u8>]) -> Option<usize> {
    let longest = targets.iter().map(Vec::len).max()?;
    let mut start = bytes.len();
    while start > 0
        && bytes.len() - start < 3 * longest + 3
        && (bytes[start - 1].is_ascii_hexdigit() || bytes[start - 1] == b' ')
    {
        start -= 1;
    }
    let listings: Vec<String> = (targets.iter())
        .flat_map(|t| {
            let pairs: Vec<String> = t.iter().map(|b| format!("{b:02x}")).collect();
            [pairs.concat(), pairs.join(" ")]
        })
        .collect();
    let lower = bytes[start..].to_ascii_lowercase();
    (0..lower.len())
        .filter(|&k| lower[k].is_ascii_hexdigit())
        .find(|&k| {
            listings
                .iter()
                .any(|l| l.as_bytes().starts_with(&lower[k..]))
        })
        .map(|k| start + k)
}

/// Whether `b` belongs to the standard or URL-safe base64 alphabet, padding included.
fn is_b64(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_' | b'=')
}

/// Every secret in a list masked as the session log masks it: in each wire form and as a
/// display draws it, for a caller that keeps text at rest without the values.
#[non_exhaustive]
pub struct SecretMask {
    redactor: Redactor,
}

// Prints no secret, so a mask can sit in a type that derives `Debug`.
impl std::fmt::Debug for SecretMask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretMask")
            .field("values", &self.redactor.values.len())
            .finish_non_exhaustive()
    }
}

impl SecretMask {
    /// The mask of every non-empty value in `values`.
    pub fn new(values: &[String]) -> SecretMask {
        SecretMask {
            redactor: Redactor::new(values),
        }
    }

    /// [`SecretMask::new`], also matching each text form as `shown` says it is shown.
    pub fn with_shown(values: &[String], shown: impl Fn(&str) -> Vec<String>) -> SecretMask {
        SecretMask {
            redactor: Redactor::with_shown(values, shown),
        }
    }

    /// `text` with every match replaced by `[redacted]`.
    pub fn redact(&self, text: &str) -> String {
        self.redactor.redact(text)
    }

    /// Where a secret sits in raw `bytes`, which need not be UTF-8: sorted byte ranges with
    /// overlapping ones merged, empty when nothing matched.
    pub fn byte_spans(&self, bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
        self.redactor.byte_spans(bytes)
    }

    /// Where a secret sits in `text` only once its JSON escapes and character references are
    /// decoded, once or twice, or its percent escapes once, as sorted source ranges each
    /// covering whole escapes; a copy written plainly is not among them.
    pub fn escaped_spans(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        if self.redactor.forms.is_empty() {
            return Vec::new();
        }
        let mut spans = self.redactor.escaped_spans(text.as_bytes());
        spans.extend(self.redactor.percent_text_spans(text));
        spans.sort_unstable();
        spans.dedup();
        spans.into_iter().map(|(start, end)| start..end).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

    /// RFC 3986 unreserved characters stay literal; everything else is percent-encoded.
    const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    /// The unreserved set with `/` also literal.
    const PATH: &AsciiSet = &UNRESERVED.remove(b'/');

    // Characters a display draws as nothing, one of each kind the matcher skips.
    const INVISIBLE: [char; 8] = [
        '\u{200b}',
        '\u{ad}',
        '\u{2060}',
        '\u{feff}',
        '\u{34f}',
        '\u{fe0f}',
        '\u{202e}',
        '\u{e0041}',
    ];

    #[test]
    fn a_value_split_by_an_invisible_character_anywhere_is_redacted() {
        let r = Redactor::new(&["s3cr3t-value"]);
        for c in INVISIBLE {
            for cut in 1.."s3cr3t-value".len() {
                let split = format!("{}{c}{}", &"s3cr3t-value"[..cut], &"s3cr3t-value"[cut..]);
                assert_eq!(
                    r.redact(&format!("x {split} y")),
                    "x [redacted] y",
                    "{split:?}"
                );
            }
        }
    }

    // Controls a fallback font can draw as a blank zero-width glyph: NUL, GS, DEL, C1 and ESC.
    const CONTROLS: [char; 6] = ['\u{0}', '\u{1b}', '\u{1d}', '\u{7f}', '\u{85}', '\u{9f}'];

    #[test]
    fn a_value_split_by_a_control_character_is_redacted() {
        let r = Redactor::new(&["s3cr3t-value"]);
        for c in CONTROLS {
            let split = format!("s3cr3t{c}-value");
            assert_eq!(
                r.redact(&format!("x {split} y")),
                "x [redacted] y",
                "{split:?}"
            );
        }
    }

    #[test]
    fn a_tab_or_line_break_still_splits_a_value() {
        let r = Redactor::new(&["s3cr3t-value"]);
        for c in ['\t', '\n', '\r'] {
            let split = format!("x s3cr3t{c}-value y");
            assert_eq!(r.redact(&split), split);
        }
    }

    #[test]
    fn invisible_characters_outside_a_value_are_kept() {
        let r = Redactor::new(&["abcd"]);
        let text = "\u{feff}\u{e9}\u{200b}ab\u{ad}CD\u{200b}\u{e9}";
        assert_eq!(
            r.redact(text),
            "\u{feff}\u{e9}\u{200b}[redacted]\u{200b}\u{e9}"
        );
    }

    #[test]
    fn a_space_drawn_as_a_plain_space_matches_one() {
        let r = Redactor::new(&["ab cd"]);
        assert_eq!(r.redact("x ab\u{a0}cd y"), "x [redacted] y");
        assert_eq!(r.redact("x ab\u{3000}cd y"), "x [redacted] y");
    }

    #[test]
    fn a_value_holding_an_invisible_character_matches_without_it() {
        let r = Redactor::new(&["k\u{2764}\u{fe0f}y9"]);
        assert_eq!(r.redact("x k\u{2764}y9 y"), "x [redacted] y");
        assert_eq!(r.redact("x k\u{2764}\u{fe0f}y9 y"), "x [redacted] y");
    }

    #[test]
    fn a_value_of_only_invisible_characters_matches_as_written() {
        let r = Redactor::new(&["\u{200b}\u{200b}\u{200b}\u{200b}"]);
        assert_eq!(
            r.redact("a\u{200b}\u{200b}\u{200b}\u{200b}b"),
            "a[redacted]b"
        );
        assert_eq!(r.redact("ab"), "ab");
    }

    // A value drawing as fewer characters than the floor would mask ordinary text.
    #[test]
    fn a_value_drawn_shorter_than_the_floor_matches_as_written() {
        let r = Redactor::new(&["a\u{fe0f}\u{fe0f}\u{fe0f}"]);
        assert_eq!(r.redact("a cat A"), "a cat A");
        assert_eq!(r.redact("x a\u{fe0f}\u{fe0f}\u{fe0f} y"), "x [redacted] y");
    }

    #[test]
    fn invisible_characters_at_a_values_edges_are_masked_with_it() {
        let r = Redactor::new(&["\u{200b}abcd\u{ad}"]);
        assert_eq!(r.redact("x\u{200b}abcd\u{ad}y"), "x[redacted]y");
        assert_eq!(
            r.redact("x\u{200b}\u{200b}abcd\u{ad}\u{ad}y"),
            "x\u{200b}[redacted]\u{ad}y"
        );
        assert_eq!(r.redact("xabcdy"), "x[redacted]y");
    }

    // Every mix of a secret's pieces, invisible characters and spaces is redacted without a
    // panic and keeps no drawn secret.
    #[test]
    fn no_drawn_value_is_left_in_any_mix() {
        let pieces = [
            "a", "b", "c", "d", "ab", "cd", "abcd", "\u{200b}", "\u{ad}", " ", "\u{a0}", "x",
        ];
        let values = ["\u{200b}abcd\u{200b}", "abcd", "ab\u{ad}cd", "\u{ad}a bc"];
        let mut texts = vec![String::new()];
        for _ in 0..5 {
            let longer: Vec<String> = (texts.iter())
                .flat_map(|t| pieces.iter().map(move |p| format!("{t}{p}")))
                .collect();
            texts.extend(longer.into_iter().filter(|t| t.chars().count() <= 10));
            texts.sort();
            texts.dedup();
        }
        for value in values {
            let r = Redactor::new(&[value]);
            let drawn = crate::shown_text(value).to_ascii_uppercase();
            for text in &texts {
                let out = r.redact(text);
                let shown = crate::shown_text(&out).to_ascii_uppercase();
                assert!(!shown.contains(&drawn), "{value:?} in {text:?}: {out:?}");
            }
        }
    }

    // A shown form stands in for a page that draws the no-break space as a space.
    fn as_spaces(form: &str) -> Vec<String> {
        vec![form.replace('\u{a0}', " ")]
    }

    #[test]
    fn a_value_is_also_matched_as_it_is_shown() {
        let r = Redactor::with_shown(&["ab\u{a0}cd"], as_spaces);
        assert_eq!(r.redact("x ab cd y"), "x [redacted] y");
        assert_eq!(r.redact("x ab\u{a0}cd y"), "x [redacted] y");
    }

    // The JSON form keeps the control as an escape and the no-break space as it is.
    #[test]
    fn a_json_form_is_also_matched_as_it_is_shown() {
        let r = Redactor::with_shown(&["ab\u{1}\u{a0}cd"], as_spaces);
        assert_eq!(r.redact("x ab\\u0001 cd y"), "x [redacted] y");
    }

    #[test]
    fn shown_forms_are_trimmed_and_an_empty_one_is_dropped() {
        let r = Redactor::with_shown(&["abcd"], |f| {
            vec![format!("  {}  ", f.replace('b', "")), " ".into()]
        });
        assert_eq!(r.redact("x acd y"), "x [redacted] y");
        assert_eq!(r.redact("x y"), "x y");
    }

    #[test]
    fn shown_forms_are_deduplicated_and_kept_longest_first() {
        let r = Redactor::with_shown(&["abcdef"], |f| vec![f.to_owned(), f.replace("ef", "")]);
        let texts: Vec<&str> = r.forms().iter().map(|f| f.text.as_str()).collect();
        assert_eq!(texts.iter().filter(|t| **t == "abcdef").count(), 1);
        assert!(texts.contains(&"abcd"));
        assert!(
            texts.windows(2).all(|w| w[0].len() >= w[1].len()),
            "{texts:?}"
        );
    }

    #[test]
    fn an_html_entity_echo_is_redacted() {
        let r = Redactor::new(&["p&<>\"'s+\u{e9}1"]);
        for echo in [
            "p&amp;&lt;&gt;&quot;&#x27;s+\u{e9}1",
            "p&#38;&#60;&#62;&#34;&#39;s+\u{e9}1",
            "p&amp;&lt;&gt;&quot;&#39;s+&#233;1",
        ] {
            assert_eq!(
                r.redact(&format!("<b>{echo}</b>")),
                "<b>[redacted]</b>",
                "{echo}"
            );
        }
    }

    #[test]
    fn holds_finds_a_value_in_a_large_input_either_way() {
        let r = Redactor::new(&["ab\u{e9}"]);
        let filler = vec![b'a'; 200_000];
        assert!(!r.holds(&filler));
        let wide = crate::secret_names::utf16_bytes("ab\u{e9}", true);
        assert!(r.holds(&[filler.as_slice(), &wide].concat()));
        assert!(r.holds(&[filler.as_slice(), "ab\u{e9}".as_bytes()].concat()));
    }

    #[test]
    fn a_short_non_ascii_value_counts_as_wide_but_a_short_ascii_one_does_not() {
        assert!(Redactor::new(&["\u{e9}"]).has_non_ascii_wide());
        assert!(!Redactor::new(&["ab"]).has_non_ascii_wide());
        let r = Redactor::new(&["\u{e9}t"]);
        let body = crate::secret_names::utf16_bytes("\u{e9}t", false);
        assert_eq!(
            r.redact_wide(&body),
            Some(crate::secret_names::utf16_bytes("[redacted]", false))
        );
    }

    #[test]
    fn query_and_path_segment_encodings_are_redacted() {
        let r = Redactor::new(&["a b+c/d"]);
        let out = r.redact("x?k=a%20b+c/d&p=/a%20b+c%2Fd");
        assert!(!out.contains("b+c") && !out.contains("a%20b"), "{out}");
    }

    #[test]
    fn an_x_wsse_header_is_replaced_whole() {
        assert_eq!(
            Redactor::none().redact_header("X-WSSE", "UsernameToken Username=\"u\""),
            "[redacted]"
        );
    }

    #[test]
    fn replaces_every_wire_form_of_a_value() {
        let r = Redactor::new(&["a b/c\"d"]);
        for form in [
            "a b/c\"d",
            "a b/c\\\"d",
            "a b\\/c\\\"d",
            "a%20b%2Fc%22d",
            "a%20b/c%22d",
            "a+b%2Fc%22d",
        ] {
            assert_eq!(
                r.redact(&format!("x{form}y")),
                "x[redacted]y",
                "form {form}"
            );
        }
        let texts: Vec<&str> = r.forms().iter().map(|f| f.text.as_str()).collect();
        for form in [
            "a b/c\"d",
            "a b/c\\\"d",
            "a b\\/c\\\"d",
            "a%20b%2Fc%22d",
            "a%20b/c%22d",
            "a+b%2Fc%22d",
        ] {
            assert!(texts.contains(&form), "{form}");
        }
    }

    #[test]
    fn longest_form_wins_over_a_shorter_value_inside_it() {
        let r = Redactor::new(&["abc", "abcdef"]);
        assert_eq!(r.redact("1abcdef2abc3"), "1[redacted]2[redacted]3");
        let longest = r.forms().iter().map(|f| f.text.len()).max();
        assert_eq!(Some(r.longest_form()), longest);
        assert!(
            r.forms()
                .windows(2)
                .all(|w| w[0].text.len() >= w[1].text.len())
        );
        let texts: Vec<&str> = r.forms().iter().map(|f| f.text.as_str()).collect();
        for text in ["abcdef", "abc"] {
            assert!(texts.contains(&text), "{text}");
        }
    }

    #[test]
    fn empty_values_are_ignored_and_no_values_is_a_no_op() {
        let r = Redactor::new(&["", "k"]);
        assert_eq!(r.redact("kk"), "[redacted][redacted]");
        let none = Redactor::none();
        assert_eq!(none.redact("anything"), "anything");
        assert_eq!(none.longest_form(), 0);
        assert!(none.forms().is_empty());
    }

    #[test]
    fn a_value_inside_the_placeholder_terminates() {
        let r = Redactor::new(&["red", "acted"]);
        assert_eq!(r.redact("red acted"), "[redacted] [redacted]");
    }

    #[test]
    fn overlapping_values_leave_no_tail() {
        let r = Redactor::new(&["abcd", "cdef"]);
        assert_eq!(r.redact("xabcdefy"), "x[redacted]y");
        assert_eq!(Redactor::new(&["aa"]).redact("aaa"), "[redacted]");
    }

    #[test]
    fn hex_after_a_percent_does_not_hide_a_value() {
        assert_eq!(Redactor::new(&["x%a"]).redact("x%ab"), "[redacted]b");
        let r = Redactor::new(&["deadbeef"]);
        assert_eq!(r.redact("q=%deadbeef"), "q=%[redacted]");
    }

    #[test]
    fn form_urlencoded_values_are_redacted() {
        for (value, wire) in [("a~b", "a%7Eb"), ("x*y z", "x*y+z")] {
            let r = Redactor::new(&[value]);
            assert_eq!(r.redact(&format!("k={wire}")), "k=[redacted]", "{value}");
            assert_eq!(
                r.redact_url(&format!("https://h.test/?k={wire}")),
                "https://h.test/?k=[redacted]",
                "{value}"
            );
        }
    }

    #[test]
    fn lowercase_percent_hex_is_redacted() {
        let r = Redactor::new(&["a/b"]);
        assert_eq!(r.redact("x=a%2fb&y=a%2Fb"), "x=[redacted]&y=[redacted]");
    }

    #[test]
    fn json_escaped_slash_is_redacted() {
        let r = Redactor::new(&["a/b"]);
        assert_eq!(r.redact("{\"k\":\"a\\/b\"}"), "{\"k\":\"[redacted]\"}");
    }

    #[test]
    fn credential_headers_are_replaced_whole_in_any_case() {
        let none = Redactor::none();
        for name in [
            "Authorization",
            "proxy-authorization",
            "COOKIE",
            "Set-Cookie",
        ] {
            assert_eq!(
                none.redact_header(name, "Bearer abc"),
                "[redacted]",
                "{name}"
            );
        }
        assert_eq!(none.redact_header("X-Trace", "Bearer abc"), "Bearer abc");
        let r = Redactor::new(&["abc"]);
        assert_eq!(
            r.redact_header("X-Trace", "Bearer abc"),
            "Bearer [redacted]"
        );
    }

    #[test]
    fn url_userinfo_is_dropped_and_values_redacted() {
        let r = Redactor::new(&["tok en"]);
        assert_eq!(
            r.redact_url("https://user:pw@api.test/a?key=tok%20en&q=tok+en"),
            "https://api.test/a?key=[redacted]&q=[redacted]"
        );
        assert_eq!(r.redact_url("https://api.test/x"), "https://api.test/x");
        assert_eq!(r.redact_url("https://user@api.test/"), "https://api.test/");
        assert_eq!(r.redact_url("not a url @ all"), "not a url @ all");
    }

    // An NTLM Authorization is replaced whole; a challenge header that echoes the password is
    // redacted by value like any other header.
    #[test]
    fn ntlm_headers_hide_the_message_and_the_password() {
        let r = Redactor::new(&["ntlm-pass-1"]);
        assert_eq!(
            r.redact_header("Authorization", "NTLM TlRMTVNTUAAD"),
            "[redacted]"
        );
        let out = r.redact_header("WWW-Authenticate", "NTLM realm=ntlm-pass-1");
        assert!(!out.contains("ntlm-pass-1"), "{out}");
    }

    // Baseline helpers: independent of the code under test.
    const AWKWARD: &str = "Ab1 \"q\"/x+y";
    const UNI: &str = "p&ss/wörd<x>+ 1";

    fn pct(v: &str) -> String {
        utf8_percent_encode(v, UNRESERVED).to_string()
    }
    fn json(v: &str) -> String {
        let q = serde_json::to_string(v).unwrap();
        q[1..q.len() - 1].to_owned()
    }
    /// Lowercases the two hex digits after every `%`.
    fn lower_hex(s: &str) -> String {
        let c: Vec<char> = s.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < c.len() {
            out.push(c[i]);
            if c[i] == '%' && i + 2 < c.len() {
                out.extend(c[i + 1..=i + 2].iter().map(|d| d.to_ascii_lowercase()));
                i += 3;
            } else {
                i += 1;
            }
        }
        out
    }

    fn log_rows(v: &str) -> Vec<(&'static str, String)> {
        let p = pct(v);
        let j1 = json(v);
        let form: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
        let mut u = url::Url::parse("http://h.test/").unwrap();
        u.set_query(Some(v));
        let query = u.query().unwrap().to_owned();
        // A path segment as the url crate writes it: `/` becomes `%2F`, `+` stays literal.
        let mut u = url::Url::parse("http://h.test/").unwrap();
        u.path_segments_mut().unwrap().push(v);
        let segment = u.path().trim_start_matches('/').to_owned();
        vec![
            ("raw", v.to_owned()),
            ("json", j1.clone()),
            ("php slash", j1.replace('/', "\\/")),
            ("percent", p.clone()),
            ("percent lower", lower_hex(&p)),
            ("percent path", utf8_percent_encode(v, PATH).to_string()),
            ("percent plus", p.replace("%20", "+")),
            ("form", form),
            ("query", query),
            ("path segment", segment),
            ("upper case", v.to_ascii_uppercase()),
            ("lower case", v.to_ascii_lowercase()),
        ]
    }

    #[test]
    fn every_baseline_echo_is_redacted() {
        for v in [AWKWARD, UNI] {
            let r = Redactor::new(&[v]);
            for (name, row) in log_rows(v) {
                assert_eq!(
                    r.redact(&format!("<{row}>")),
                    "<[redacted]>",
                    "{name} of {v:?}"
                );
            }
        }
    }

    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

    /// `\uXXXX` for every character (UTF-16 units), hex digits in the given case.
    fn unicode_all(v: &str, upper: bool) -> String {
        let mut out = String::new();
        for ch in v.chars() {
            for u in ch.encode_utf16(&mut [0; 2]).iter() {
                out.push_str(&if upper {
                    format!("\\u{u:04X}")
                } else {
                    format!("\\u{u:04x}")
                });
            }
        }
        out
    }

    /// Lowercases the hex of every second `%XX`, so one value mixes both cases.
    fn alternate_hex(s: &str) -> String {
        let c: Vec<char> = s.chars().collect();
        let (mut out, mut i, mut nth) = (String::new(), 0, 0);
        while i < c.len() {
            out.push(c[i]);
            if c[i] == '%' && i + 2 < c.len() {
                for d in &c[i + 1..=i + 2] {
                    out.push(if nth % 2 == 1 {
                        d.to_ascii_lowercase()
                    } else {
                        *d
                    });
                }
                nth += 1;
                i += 3;
            } else {
                i += 1;
            }
        }
        out
    }

    /// `\uXXXX` for every character, upper hex at even positions and lower hex at odd ones.
    fn mixed_unicode(v: &str) -> String {
        let mut out = String::new();
        for (i, ch) in v.chars().enumerate() {
            for u in ch.encode_utf16(&mut [0; 2]).iter() {
                out.push_str(&if i % 2 == 0 {
                    format!("\\u{u:04X}")
                } else {
                    format!("\\u{u:04x}")
                });
            }
        }
        out
    }

    #[test]
    fn base64_unicode_and_percent_twice_forms_are_redacted() {
        let r = Redactor::new(&[AWKWARD]);
        for echo in [
            STANDARD.encode(AWKWARD),
            URL_SAFE_NO_PAD.encode(AWKWARD),
            unicode_all(AWKWARD, true),
            pct(&pct(AWKWARD)),
            alternate_hex(&pct(AWKWARD)),
        ] {
            assert_eq!(r.redact(&format!("<{echo}>")), "<[redacted]>", "{echo}");
        }
        let v = "\u{e9}\u{f6}\u{fc}\u{df} key";
        let r = Redactor::new(&[v]);
        assert_eq!(r.redact(&format!("<{}>", mixed_unicode(v))), "<[redacted]>");
    }

    #[test]
    fn host_forms_are_redacted() {
        let r = Redactor::new(&["B\u{fc}cher.Example"]);
        assert_eq!(
            r.redact("https://xn--bcher-kva.example/"),
            "https://[redacted]/"
        );
    }

    #[test]
    fn a_base64_fragment_takes_its_edge_characters() {
        let r = Redactor::new(&["hunter22"]);
        assert_eq!(r.redact("<QQaHVudGVyMjZZ>"), "<[redacted]>");
        assert_eq!(r.redact("<QQ aHVudGVyMj ZZ>"), "<QQ [redacted] ZZ>");
    }

    #[test]
    fn a_base64_run_decoding_to_the_value_is_redacted() {
        let r = Redactor::new(&["abcd"]);
        assert!(!r.redact("Basic dXNlcjphYmNk").contains("dXNlcjphYmNk"));
    }

    const BYTES_SECRET: &str = "S3cret-tok-77";

    /// `bytes` as a script prints a byte list: decimal numbers joined by `sep`.
    fn decimals(bytes: &[u8], sep: &str) -> String {
        let all: Vec<String> = bytes.iter().map(u8::to_string).collect();
        all.join(sep)
    }

    fn hex(bytes: &[u8], sep: &str, upper: bool) -> String {
        let all: Vec<String> = (bytes.iter())
            .map(|b| match upper {
                true => format!("{b:02X}"),
                false => format!("{b:02x}"),
            })
            .collect();
        all.join(sep)
    }

    #[test]
    fn a_secret_in_a_buffers_json_is_redacted_keeping_the_list() {
        let r = Redactor::new(&[BYTES_SECRET]);
        let list = decimals(BYTES_SECRET.as_bytes(), ",");
        assert_eq!(
            r.redact(&format!(
                "{{\"type\":\"Buffer\",\"data\":[104,105,{list},33]}}"
            )),
            "{\"type\":\"Buffer\",\"data\":[104,105,[redacted],33]}"
        );
    }

    #[test]
    fn a_secret_in_a_typed_arrays_json_is_redacted_between_its_keys() {
        let r = Redactor::new(&[BYTES_SECRET]);
        let bytes = [b"h", BYTES_SECRET.as_bytes(), b"!"].concat();
        let pairs: Vec<String> = (bytes.iter().enumerate())
            .map(|(i, b)| format!("\"{i}\":{b}"))
            .collect();
        let last = bytes.len() - 1;
        assert_eq!(
            r.redact(&format!("{{{}}}", pairs.join(","))),
            format!("{{\"0\":104,\"1\":[redacted],\"{last}\":33}}")
        );
    }

    #[test]
    fn a_secret_in_a_byte_list_over_several_lines_is_redacted() {
        let r = Redactor::new(&[BYTES_SECRET]);
        let list = decimals(BYTES_SECRET.as_bytes(), ",\n    ");
        assert_eq!(
            r.redact(&format!("[\n    104,\n    {list},\n    33\n]")),
            "[\n    104,\n    [redacted],\n    33\n]"
        );
    }

    #[test]
    fn a_secret_in_spaced_hex_is_redacted_in_either_case() {
        let r = Redactor::new(&[BYTES_SECRET]);
        for upper in [false, true] {
            let spaced = hex(BYTES_SECRET.as_bytes(), " ", upper);
            assert_eq!(
                r.redact(&format!("<Buffer 68 {spaced} 21>")),
                "<Buffer 68 [redacted] 21>",
                "{spaced}"
            );
        }
    }

    #[test]
    fn a_secret_in_plain_hex_is_redacted_at_either_alignment() {
        let r = Redactor::new(&[BYTES_SECRET]);
        for upper in [false, true] {
            let plain = hex(BYTES_SECRET.as_bytes(), "", upper);
            assert_eq!(r.redact(&format!("hex 68{plain}21")), "hex 68[redacted]21");
            assert_eq!(r.redact(&format!("hex a{plain}")), "hex a[redacted]");
        }
    }

    #[test]
    fn a_utf16_secret_in_a_byte_list_is_redacted() {
        let r = Redactor::new(&[BYTES_SECRET]);
        let wide = crate::secret_names::utf16_bytes(BYTES_SECRET, false);
        let list = decimals(&wide, ",");
        assert_eq!(r.redact(&format!("[{list}]")), "[[redacted]]");
    }

    #[test]
    fn buffers_nested_in_an_object_or_side_by_side_are_redacted() {
        let r = Redactor::new(&[BYTES_SECRET]);
        let buffer = format!(
            "{{\"type\":\"Buffer\",\"data\":[{}]}}",
            decimals(BYTES_SECRET.as_bytes(), ",")
        );
        let masked = "{\"type\":\"Buffer\",\"data\":[[redacted]]}";
        assert_eq!(
            r.redact(&format!("{{\"b\":{buffer}}}")),
            format!("{{\"b\":{masked}}}")
        );
        assert_eq!(
            r.redact(&format!("{buffer} {buffer}")),
            format!("{masked} {masked}")
        );
    }

    #[test]
    fn number_lists_and_hex_holding_no_secret_are_kept() {
        let r = Redactor::new(&[BYTES_SECRET]);
        for text in [
            "[1,2,3,4,5,6,7,8]",
            "{\"0\":115,\"1\":51,\"2\":99}",
            "<Buffer 0a 0b 0c 0d 0e>",
            "id 0a0b0c0d0e0f1011",
            "[300,400,500,600] [1.5,2.5,3.5,4.5] [-1,-2,-3,-4]",
        ] {
            assert_eq!(r.redact(text), text);
        }
    }

    // A URL builder splits a value at `&`, `=` or `#` and encodes each part on its own, or
    // decodes an escape the value holds, so no whole-value form matches what it shows.
    #[test]
    fn a_value_a_url_builder_split_or_partly_encoded_is_redacted_whole() {
        for (value, shown, masked) in [
            ("a+b&c d", "?key=a%2Bb&c%20d&n=1", "?key=[redacted]&n=1"),
            ("a+b&c d", "?key=a%2bb&c%20d", "?key=[redacted]"),
            ("x%41y&z", "/xAy%26z/mcp", "/[redacted]/mcp"),
            ("p\u{e4}ss&x=1", "?k=p%C3%A4ss&x=1", "?k=[redacted]"),
            ("a b#c d", "?k=a%20b#c%20d", "?k=[redacted]"),
            ("a b&c", "?k=a+b&c=", "?k=[redacted]="),
            (
                "\u{e9}&\u{e9}=\u{e9}x",
                "?k=%C3%A9&%C3%A9=%C3%A9x",
                "?k=[redacted]",
            ),
        ] {
            let r = Redactor::new(&[value]);
            assert_eq!(r.redact(shown), masked, "{value:?} in {shown:?}");
            assert!(r.holds(shown.as_bytes()), "{value:?} in {shown:?}");
        }
    }

    #[test]
    fn byte_spans_cover_a_value_a_url_builder_split_and_encoded() {
        let r = Redactor::new(&["a+b&c d"]);
        assert_eq!(r.byte_spans(b"?key=a%2Bb&c%20d&n=1"), vec![5..16]);
    }

    #[test]
    fn escaped_spans_leave_out_a_plain_copy_beside_an_escape_or_a_plus() {
        let mask = SecretMask::new(&["s3cr3t-value".to_owned()]);
        assert!(mask.escaped_spans("a+b %41 s3cr3t-value").is_empty());
        assert_eq!(mask.escaped_spans("a+b s3cr3t%2Dvalue"), vec![4..18]);
    }

    // A decoded copy can start on a continuation byte or end on a lead byte of a raw char.
    #[test]
    fn escaped_spans_from_a_decoded_copy_end_on_char_boundaries() {
        let mask = SecretMask::new(&["abcd%C3".to_owned()]);
        assert_eq!(mask.escaped_spans("%61bcd\u{e9}"), vec![0..8]);
        let mask = SecretMask::new(&["%A9xyz".to_owned()]);
        assert_eq!(mask.escaped_spans("\u{e9}%78yz"), vec![0..7]);
    }

    #[test]
    fn a_split_value_percent_encoded_twice_is_redacted() {
        let r = Redactor::new(&["a+b&c d"]);
        assert_eq!(
            r.redact("?redirect=%3Fkey%3Da%252Bb%26c%2520d%26n%3D1"),
            "?redirect=%3Fkey%3D[redacted]%26n%3D1"
        );
    }

    #[test]
    fn a_partly_encoded_prefix_of_a_value_is_kept() {
        let r = Redactor::new(&["a+b&c d"]);
        assert_eq!(r.redact("?key=a%2Bb&n=1"), "?key=a%2Bb&n=1");
    }

    #[test]
    fn a_value_inside_the_placeholder_terminates_for_base64_and_text_forms() {
        let r = Redactor::new(&["redact", "abcdefgh"]);
        assert_eq!(r.redact("redact abcdefgh"), "[redacted] [redacted]");
    }
}
