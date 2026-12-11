//! Masking of known secret values in free text, in every form they may take on the wire.

use crate::{
    FormKind, FormPolicy, SecretMask, redact_base64_runs, redact_punycode_labels, replace_ascii_ci,
    replace_base64_fragment, wire_forms,
};

/// The placeholder a scrub leaves where a secret was.
pub const SCRUBBED: &str = "[redacted]";

/// `text` with every non-empty secret replaced by [`SCRUBBED`], in each form it may take on the
/// wire: raw, JSON-escaped, percent-encoded (also with `/` literal or space as `+`), and the
/// further forms of [`crate::encoded_forms`].
pub fn scrub_secret_values(text: &str, secrets: &[String]) -> String {
    SecretScrubber::new(secrets).scrub(text)
}

/// Every wire form of a secret list, built once so a caller scrubbing many fields reuses it.
#[non_exhaustive]
pub struct SecretScrubber {
    /// Longest first; Text needles are stored upper-cased, since they match in any ASCII case.
    needles: Vec<(String, FormKind)>,
    /// The secrets themselves, for the base64 run scan that finds short values.
    values: Vec<String>,
    /// The escape-aware matcher, for a copy that shows only once its escapes are decoded.
    mask: SecretMask,
}

impl SecretScrubber {
    /// The generator's forms of every non-empty secret, ordered longest first.
    pub fn new(secrets: &[String]) -> SecretScrubber {
        let mut needles: Vec<(String, FormKind)> = Vec::new();
        let mut values = Vec::new();
        for secret in secrets.iter().filter(|s| !s.is_empty()) {
            values.push(secret.clone());
            for form in wire_forms(secret, FormPolicy::new(4, 6)) {
                let text = match form.kind {
                    FormKind::Text => form.text.to_ascii_uppercase(),
                    _ => form.text,
                };
                let entry = (text, form.kind);
                if !needles.contains(&entry) {
                    needles.push(entry);
                }
            }
        }
        // Longest first over every form, so a short secret's form cannot split a longer one.
        needles.sort_by_key(|(f, _)| std::cmp::Reverse(f.len()));
        let mask = SecretMask::new(&values);
        SecretScrubber {
            needles,
            values,
            mask,
        }
    }

    /// `text` with every form replaced by `[redacted]`, then each base64 run decoding to
    /// text that holds a secret (the only way to see a 4 byte value inside a credential).
    pub fn scrub(&self, text: &str) -> String {
        // Each written placeholder is parked as a stand-in char while later needles run, so a
        // short secret such as `acted` cannot match inside it; none free means no parking.
        let parked = self.stand_in(text);
        let mark = parked.map_or(SCRUBBED.to_owned(), String::from);
        // A punycoded host label holding a secret goes whole first, as no form matches it.
        let values: Vec<&str> = self.values.iter().map(String::as_str).collect();
        let labelled = redact_punycode_labels(text, &values, &mark);
        let out =
            self.needles
                .iter()
                .fold(
                    self.escapes_masked(&labelled, &mark),
                    |t, (form, kind)| match kind {
                        FormKind::Text => replace_ascii_ci(&t, form, &mark),
                        FormKind::Base64Fragment => replace_base64_fragment(&t, form, &mark),
                        _ => t.replace(form.as_str(), &mark),
                    },
                );
        let out = redact_base64_runs(&out, &values, SCRUBBED);
        match parked {
            Some(c) => out.replace(c, SCRUBBED),
            None => out,
        }
    }

    // `text` with each merged match run that holds a copy written with JSON escapes, XML
    // references or percent escapes replaced by `mark`, so another secret's plain match beside
    // it leaves no tail.
    fn escapes_masked(&self, text: &str, mark: &str) -> String {
        if self.values.is_empty() || !text.contains(['\\', '&', '%', '+']) {
            return text.to_owned();
        }
        let escaped = self.mask.escaped_spans(text);
        if escaped.is_empty() {
            return text.to_owned();
        }
        let mut out = String::with_capacity(text.len());
        let mut kept = 0;
        for run in self.mask.byte_spans(text.as_bytes()) {
            if !escaped
                .iter()
                .any(|e| e.start < run.end && run.start < e.end)
            {
                continue;
            }
            // Widened outward to char boundaries, so a byte match never cuts a char in two.
            let start = (0..=run.start).rev().find(|&i| text.is_char_boundary(i));
            let end = (run.end..=text.len()).find(|&i| text.is_char_boundary(i));
            let (start, end) = (start.unwrap_or(0).max(kept), end.unwrap_or(text.len()));
            out.push_str(&text[kept..start]);
            out.push_str(mark);
            kept = end.max(kept);
        }
        out.push_str(&text[kept..]);
        out
    }

    /// A private-use char found in neither `text` nor any form, to stand for a placeholder.
    fn stand_in(&self, text: &str) -> Option<char> {
        ('\u{E000}'..='\u{F8FF}').find(|c| {
            !text.contains(*c)
                && !self.needles.iter().any(|(f, _)| f.contains(*c))
                && !self.values.iter().any(|v| v.contains(*c))
        })
    }

    /// Whether `bytes` contain any form's bytes or a base64 run holding a secret, for a body
    /// that may not be UTF-8. Never reports absence where `scrub` would change the text.
    pub fn in_bytes(&self, bytes: &[u8]) -> bool {
        let folded = bytes.to_ascii_uppercase();
        let found = self.needles.iter().any(|(form, kind)| {
            let haystack = if *kind == FormKind::Text {
                &folded
            } else {
                bytes
            };
            !form.is_empty()
                && haystack
                    .windows(form.len())
                    .any(|window| window == form.as_bytes())
        });
        found || {
            let text = String::from_utf8_lossy(bytes);
            self.scrub(&text) != text
        }
    }
}
