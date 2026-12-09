//! Masking of punycoded host labels that hold a secret once decoded. A non-ASCII secret that is
//! only part of a label shows on the wire as the punycode of the whole label, which no fixed
//! form of the secret matches.

use std::ops::Range;

/// Where `text` holds an `xn--` label whose IDNA decoding contains one of `values` (in any
/// case, or as a host maps it), as sorted, disjoint byte ranges on ASCII boundaries. Values
/// under 4 characters are ignored.
pub fn punycode_label_spans(text: &str, values: &[&str]) -> Vec<Range<usize>> {
    label_spans(text.as_bytes(), values)
}

const PUNY: &[u8] = b"xn--";
/// The longest DNS name; a longer run of label chars cannot be a host, so it is not decoded.
const MAX_HOST: usize = 253;

fn is_label_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

/// One run of label bytes, from its first `xn--` (or its start when it has none) to its end.
struct Label {
    span: Range<usize>,
    puny: bool,
}

/// [`punycode_label_spans`] over raw `bytes`, which need not be UTF-8: every label and every
/// span is ASCII, so the ranges fall on char boundaries of any UTF-8 text.
pub(crate) fn label_spans(bytes: &[u8], values: &[&str]) -> Vec<Range<usize>> {
    let lower = bytes.to_ascii_lowercase();
    if !lower.windows(PUNY.len()).any(|w| w == PUNY) {
        return Vec::new();
    }
    // Each value as a host may show it: lowercase and IDNA-mapped. Its punycode is a whole
    // label form that the fixed wire forms already cover.
    let mut needles: Vec<String> = (values.iter())
        .filter(|v| v.chars().count() >= crate::secret_names::MIN_CHARS)
        .flat_map(|v| crate::host_forms(v))
        .map(|f| f.to_lowercase())
        .filter(|f| !f.is_empty() && !f.contains("xn--"))
        .collect();
    needles.sort();
    needles.dedup();
    if needles.is_empty() {
        return Vec::new();
    }
    let labels = labels(&lower);
    let decoded: Vec<String> = labels.iter().map(|l| decode(&lower, l)).collect();
    let mut spans: Vec<Range<usize>> = Vec::new();
    // A label is masked whole when its decoding holds a value, since its punycode need not
    // hold the value's own punycode.
    for (label, text) in labels.iter().zip(&decoded) {
        let hit = label.span.len() > MAX_HOST || needles.iter().any(|n| text.contains(n.as_str()));
        if label.puny && hit {
            spans.push(label.span.clone());
        }
    }
    // A value holding a dot spans labels: each dotted chain is decoded label by label and every
    // label an occurrence touches is masked, as one span.
    let dotted: Vec<&String> = needles.iter().filter(|n| n.contains('.')).collect();
    if !dotted.is_empty() {
        for chain in chains(bytes, &labels) {
            if !chain.clone().any(|i| labels[i].puny) {
                continue;
            }
            let mut joined = String::new();
            let mut at = Vec::new();
            for i in chain.clone() {
                if i > chain.start {
                    joined.push('.');
                }
                at.push(joined.len()..joined.len() + decoded[i].len());
                joined.push_str(&decoded[i]);
            }
            for needle in &dotted {
                for (start, found) in joined.match_indices(needle.as_str()) {
                    let end = start + found.len();
                    let touched: Vec<usize> = (0..at.len())
                        .filter(|&k| at[k].start < end && start < at[k].end)
                        .collect();
                    if let (Some(&first), Some(&last)) = (touched.first(), touched.last()) {
                        let (first, last) = (chain.start + first, chain.start + last);
                        spans.push(labels[first].span.start..labels[last].span.end);
                    }
                }
            }
        }
    }
    spans.sort_by_key(|s| (s.start, s.end));
    let mut merged: Vec<Range<usize>> = Vec::new();
    for span in spans {
        match merged.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => merged.push(span),
        }
    }
    merged
}

// Every run of label bytes in `lower`, each starting at its first `xn--` when it has one, so
// an escape before a label (`%2Fxn--`) stays out of it.
fn labels(lower: &[u8]) -> Vec<Label> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lower.len() {
        if !is_label_byte(lower[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < lower.len() && is_label_byte(lower[i]) {
            i += 1;
        }
        let puny = lower[start..i].windows(PUNY.len()).position(|w| w == PUNY);
        out.push(Label {
            span: puny.map_or(start, |p| start + p)..i,
            puny: puny.is_some(),
        });
    }
    out
}

// A label as a host shows it decoded: a punycoded one through IDNA, tried from each `xn--` in
// it in turn, else its own lowercase text. One that decodes from none stays as written.
fn decode(lower: &[u8], label: &Label) -> String {
    let text = String::from_utf8_lossy(&lower[label.span.clone()]).into_owned();
    if !label.puny || label.span.len() > MAX_HOST {
        return text;
    }
    let mut from = 0;
    while let Some(p) = text[from..].find("xn--").map(|p| from + p) {
        let decoded = url::quirks::domain_to_unicode(&text[p..]);
        if !decoded.is_empty() && decoded != text[p..] {
            return format!("{}{}", &text[..p], decoded.to_lowercase());
        }
        from = p + PUNY.len();
    }
    text
}

// The index ranges of `labels` that form dotted names: neighbours joined by exactly one `.`.
fn chains(bytes: &[u8], labels: &[Label]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..=labels.len() {
        let joined = i < labels.len() && {
            let (prev, next) = (&labels[i - 1].span, &labels[i].span);
            next.start == prev.end + 1 && bytes[prev.end] == b'.'
        };
        if !joined {
            out.push(start..i);
            start = i;
        }
    }
    out
}

/// `text` with each span of [`punycode_label_spans`] replaced by `replacement`.
pub fn redact_punycode_labels(text: &str, values: &[&str], replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut kept = 0;
    for span in punycode_label_spans(text, values) {
        out.push_str(&text[kept..span.start]);
        out.push_str(replacement);
        kept = span.end;
    }
    out.push_str(&text[kept..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::quirks::domain_to_ascii;

    const M: &str = "[redacted]";

    fn redact(text: &str, values: &[&str]) -> String {
        redact_punycode_labels(text, values, M)
    }

    // The host a URL parser makes of `host`: lowercase, mapped, and punycoded per label.
    fn wire(host: &str) -> String {
        let ascii = domain_to_ascii(host);
        assert!(ascii.contains("xn--"), "{host} -> {ascii}");
        ascii
    }

    #[test]
    fn a_secret_inside_a_label_masks_the_whole_label() {
        let host = wire("xbj\u{f8}rn.invalid");
        assert_eq!(host, "xn--xbjrn-xua.invalid");
        assert_eq!(
            redact(&format!("error: ws://{host}/: not found"), &["bj\u{f8}rn"]),
            format!("error: ws://{M}.invalid/: not found")
        );
    }

    #[test]
    fn a_secret_at_either_edge_of_a_label_is_masked() {
        for label in ["bj\u{f8}rnx", "xbj\u{f8}rn", "a-bj\u{f8}rn-b"] {
            let host = wire(&format!("{label}.invalid"));
            assert_eq!(
                redact(&format!("<{host}>"), &["bj\u{f8}rn"]),
                format!("<{M}.invalid>"),
                "{label}"
            );
        }
    }

    #[test]
    fn case_and_host_mapping_of_the_secret_do_not_matter() {
        let host = wire("xbj\u{f8}rn.invalid").to_ascii_uppercase();
        for value in ["BJ\u{d8}RN", "\u{ff42}\u{ff4a}\u{f8}\u{ff52}\u{ff4e}"] {
            assert_eq!(redact(&host, &[value]), format!("{M}.INVALID"), "{value}");
        }
    }

    #[test]
    fn a_sharp_s_secret_is_masked_as_the_host_maps_it() {
        let host = wire("xstra\u{df}e.invalid");
        assert_eq!(redact(&host, &["stra\u{df}e"]), format!("{M}.invalid"));
    }

    #[test]
    fn an_unrelated_punycode_label_is_kept() {
        let text = "https://xn--bcher-kva.example/ and xn--xbjrn-xua.invalid";
        assert_eq!(
            redact(text, &["bj\u{f8}rn"]),
            format!("https://xn--bcher-kva.example/ and {M}.invalid")
        );
        assert_eq!(redact(text, &["sm\u{f8}rrebr\u{f8}d"]), text);
    }

    #[test]
    fn a_secret_spanning_labels_masks_every_label_it_touches() {
        let host = wire("xbj\u{f8}rn.inner.invalid");
        assert_eq!(redact(&host, &["bj\u{f8}rn.inner"]), format!("{M}.invalid"));
    }

    #[test]
    fn a_label_after_an_escape_is_masked_from_its_prefix() {
        let host = wire("xbj\u{f8}rn.invalid");
        assert_eq!(
            redact(&format!("next=%2F{host}"), &["bj\u{f8}rn"]),
            format!("next=%2F{M}.invalid")
        );
    }

    #[test]
    fn a_run_too_long_for_a_host_is_masked_undecoded() {
        let run = format!("xn--{}", "a".repeat(300));
        assert_eq!(
            redact(&format!("<{run}>"), &["bj\u{f8}rn"]),
            format!("<{M}>")
        );
        assert_eq!(redact(&format!("<{run}>"), &[]), format!("<{run}>"));
    }

    #[test]
    fn text_without_a_punycode_label_or_a_long_value_is_unchanged() {
        assert_eq!(
            redact("xbj\u{f8}rn.invalid", &["bj\u{f8}rn"]),
            "xbj\u{f8}rn.invalid"
        );
        let host = wire("x\u{f8}r\u{f8}.invalid");
        assert_eq!(redact(&host, &["\u{f8}r\u{f8}"]), host);
    }

    #[test]
    fn non_ascii_text_around_a_label_is_sliced_safely() {
        let host = wire("xbj\u{f8}rn.invalid");
        let text = format!("\u{e9}\u{1F600}{host}\u{e9}xn--\u{e9}");
        assert_eq!(
            redact(&text, &["bj\u{f8}rn"]),
            format!("\u{e9}\u{1F600}{M}.invalid\u{e9}xn--\u{e9}")
        );
    }

    #[test]
    fn every_masker_hides_a_secret_inside_a_label() {
        let text = format!("ws://{}/", wire("xbj\u{f8}rn.invalid"));
        let mask = crate::SecretMask::new(&["bj\u{f8}rn".to_owned()]);
        assert_eq!(mask.redact(&text), format!("ws://{M}.invalid/"));
        let named = crate::secret_names::masking("bj\u{f8}rn", "{{t}}");
        assert_eq!(
            crate::replace_secrets(&text, &[named]),
            format!("ws://{M}.invalid/")
        );
        let spans = mask.byte_spans(text.as_bytes());
        assert_eq!(spans, vec![5..18], "{text}");
    }
}
