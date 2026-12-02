//! Cutting stored fields to a byte cap without leaving any part of a secret behind.

use super::redact::Redactor;
use crate::FormKind;
use crate::shown::{Shown, shown_char};

/// The marker that ends every cut field: `\n[truncated: kept {kept} of {total} bytes]`.
pub(crate) fn marker(kept: usize, total: u64) -> String {
    format!("\n[truncated: kept {kept} of {total} bytes]")
}

/// Where a cut field's kept content ends, and N, the original length its marker reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cut {
    pub(crate) kept: usize,
    pub(crate) total: u64,
}

/// `bytes` decoded lossily, redacted, and cut to at most `cap` bytes plus the marker,
/// with N = `bytes.len()`; the `Cut` is `Some` when it was cut.
pub(crate) fn cap_bytes(r: &Redactor, bytes: &[u8], cap: usize) -> (String, Option<Cut>) {
    cap_bytes_of(r, bytes, cap, bytes.len() as u64)
}

/// `cap_bytes` with N = `total`, the original length `bytes` were taken from; bytes
/// shorter than `total` are always stored as cut.
pub(crate) fn cap_bytes_of(
    r: &Redactor,
    bytes: &[u8],
    cap: usize,
    total: u64,
) -> (String, Option<Cut>) {
    if (bytes.len() as u64) >= total {
        return cap_window(r, bytes, cap, total);
    }
    // Bytes kept only in part may end inside a value, so their tail is trimmed and marked
    // too; a character split by the cut is dropped first, so the trim sees the prefix.
    let bytes = &bytes[..complete_len(bytes)];
    let (text, cut) = cap_window(r, bytes, cap, total);
    match cut {
        Some(_) => (text, cut),
        None => recut(r, text, cap, total),
    }
}

/// The length of `bytes` without a trailing UTF-8 sequence that the end cuts short.
fn complete_len(bytes: &[u8]) -> usize {
    let tail = bytes.len().saturating_sub(3);
    let Some(start) = (tail..bytes.len()).rev().find(|&i| bytes[i] & 0xC0 != 0x80) else {
        return bytes.len();
    };
    match std::str::from_utf8(&bytes[start..]) {
        Err(e) if e.error_len().is_none() => start,
        _ => bytes.len(),
    }
}

/// `cap_bytes` over a str, returning only the stored text.
#[cfg(test)]
pub(crate) fn cap_text(r: &Redactor, text: &str, cap: usize) -> String {
    cap_bytes(r, text.as_bytes(), cap).0
}

/// A stored field re-redacted with `r` under the truncation invariant. A field recorded
/// as cut has only its content redacted, recut to `cap` and re-marked with its own N. An
/// uncut field is redacted whole and, if that pushes it past `cap`, cut with `total` as N.
pub(crate) fn recap(
    r: &Redactor,
    stored: &str,
    cut: Option<Cut>,
    cap: usize,
    total: u64,
) -> (String, Option<Cut>) {
    match cut {
        // A kept length that is not a boundary of `stored` is a broken record; keep nothing.
        Some(c) => recut(
            r,
            r.redact(stored.get(..c.kept).unwrap_or("")),
            cap,
            c.total,
        ),
        None => cap_window(r, stored.as_bytes(), cap, total),
    }
}

/// The shared core of `cap_bytes` and `recap`: redact, cut at `cap`, trim, mark with `total`.
fn cap_window(r: &Redactor, bytes: &[u8], cap: usize, total: u64) -> (String, Option<Cut>) {
    // Redact a window one longest form, or byte listing, as drawn past the cap, so a value
    // starting before the cut is either whole in the window or straddles its end as a prefix
    // the trim then removes.
    let reach = r.longest_form().max(r.longest_listing());
    let mut window = window_end(bytes, cap, reach);
    // End the window on a character start, so a value's prefix is never followed by U+FFFD.
    while window < bytes.len() && bytes[window] & 0xC0 == 0x80 {
        window += 1;
    }
    let mut text = r.redact(&String::from_utf8_lossy(&bytes[..window]));
    if window == bytes.len() && text.len() <= cap {
        text.shrink_to_fit();
        return (text, None);
    }
    recut(r, text, cap, total)
}

/// The end of a window holding `drawn` bytes as drawn after `cap`. Characters drawn as nothing
/// do not count, up to a budget past which the window ends, since the trim covers any value
/// they push past it.
fn window_end(bytes: &[u8], cap: usize, drawn: usize) -> usize {
    // Enough for a three-byte invisible character after every drawn byte of the longest form.
    let mut hidden = drawn.saturating_mul(3);
    let mut end = cap.min(bytes.len());
    let mut owed = drawn;
    for chunk in bytes[end..].utf8_chunks() {
        for c in chunk.valid().chars() {
            if owed == 0 {
                return end;
            }
            match shown_char(c) {
                Some(d) => owed = owed.saturating_sub(d.len_utf8()),
                None if hidden < c.len_utf8() => return end,
                None => hidden -= c.len_utf8(),
            }
            end += c.len_utf8();
        }
        if owed == 0 {
            return end;
        }
        // Bytes that do not decode, or the rest of a character the cap split, count as drawn,
        // which can only end the window sooner by bytes the trim still sees.
        owed = owed.saturating_sub(chunk.invalid().len());
        end += chunk.invalid().len();
    }
    end
}

/// Already-redacted content cut to `cap`, trimmed, and marked with N = `total`.
fn recut(r: &Redactor, mut text: String, cap: usize, total: u64) -> (String, Option<Cut>) {
    truncate_to(&mut text, cap);
    trim_partial(r, &mut text);
    let kept = text.len();
    text.push_str(&marker(kept, total));
    text.shrink_to_fit();
    (text, Some(Cut { kept, total }))
}

/// Cuts `text` to at most `cap` bytes, backing off to a character boundary.
fn truncate_to(text: &mut String, cap: usize) {
    let mut end = cap.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

/// Drops any trailing proper prefix of any form, then of any byte listing of a value. The
/// listing trim runs once: a zero can begin a UTF-16 value, so repeating it would eat a whole
/// zero-filled listing one token at a time.
fn trim_partial(r: &Redactor, text: &mut String) {
    if r.needles().is_empty() {
        return;
    }
    trim_forms(r, text);
    if let Some(start) = r.listed_prefix_start(text)
        && start < text.len()
    {
        text.truncate(start);
        trim_forms(r, text);
    }
}

/// Drops any trailing proper prefix of any form, repeatedly. Text forms match ASCII
/// case-insensitively, as in redaction; base64 forms match exactly.
fn trim_forms(r: &Redactor, text: &mut String) {
    let bytes = text.as_bytes();
    let folded = Redactor::fold(text);
    let len = bytes.len();

    // reach[i] is how far a proper form prefix starting at i extends in the text, so a
    // suffix text[i..e] is a trimmable prefix exactly when e <= reach[i].
    let mut reach = vec![0usize; len];
    for (i, slot) in reach.iter_mut().enumerate() {
        if !text.is_char_boundary(i) {
            continue;
        }
        let mut best = 0;
        for f in r.needles() {
            let (n, t) = match f.kind {
                FormKind::Text => (f.needle(), &folded.as_bytes()[i..]),
                _ => (f.text.as_str(), &bytes[i..]),
            };
            if n.as_bytes()[0] != t[0] {
                continue;
            }
            let common = n.bytes().zip(t).take_while(|(a, b)| a == *b).count();
            let mut d = common.min(n.len() - 1);
            while !n.is_char_boundary(d) {
                d -= 1;
            }
            best = best.max(d);
        }
        *slot = i + best;
    }
    // A text form is also trimmed by its prefix as drawn, so characters drawn as nothing cannot
    // hide one; the prefix takes along any such characters after it.
    let shown = Shown::new(text);
    for drawn in r.needles().iter().filter_map(|f| f.drawn()) {
        for (start, mut end) in shown.prefixes(drawn) {
            while let Some(c) = text[end..]
                .chars()
                .next()
                .filter(|&c| shown_char(c).is_none())
            {
                end += c.len_utf8();
            }
            reach[start] = reach[start].max(end);
        }
    }

    // The earliest start covering each end e, assigned in one sweep over increasing starts;
    // `next` skips ends that already have one.
    let mut start_of = vec![usize::MAX; len + 1];
    let mut next: Vec<usize> = (0..=len + 1).collect();
    fn find(next: &mut [usize], mut x: usize) -> usize {
        while next[x] != x {
            next[x] = next[next[x]];
            x = next[x];
        }
        x
    }
    for (i, &r_end) in reach.iter().enumerate() {
        let mut e = find(&mut next, i + 1);
        while e <= r_end && e <= len {
            start_of[e] = i;
            next[e] = e + 1;
            e = find(&mut next, e);
        }
    }

    let mut end = len;
    while start_of[end] != usize::MAX {
        end = start_of[end];
    }
    text.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_bytes_ending_in_a_split_character_trim_the_prefix() {
        let r = Redactor::new(&["abcé-secret"]);
        let (text, cut) = cap_bytes_of(&r, b"x abc\xC3", 100, 900);
        assert!(!text.to_ascii_lowercase().contains("abc"), "{text}");
        assert_eq!(cut.map(|c| c.total), Some(900));
    }

    #[test]
    fn partial_bytes_are_cut_with_their_tail_prefix_trimmed() {
        let r = Redactor::new(&["s3cret-value"]);
        let (text, cut) = cap_bytes_of(&r, b"abc s3cr", 100, 900);
        assert_eq!(text, format!("abc {}", marker(4, 900)));
        assert_eq!(
            cut,
            Some(Cut {
                kept: 4,
                total: 900
            })
        );
    }

    /// The kept text, K and N of a stored field that ends in the marker.
    fn split_marker(stored: &str) -> Option<(&str, usize, u64)> {
        let at = stored.rfind("\n[truncated: kept ")?;
        let (text, tail) = stored.split_at(at);
        let nums = tail
            .strip_prefix("\n[truncated: kept ")?
            .strip_suffix(" bytes]")?;
        let (k, n) = nums.split_once(" of ")?;
        Some((text, k.parse().ok()?, n.parse().ok()?))
    }

    #[test]
    fn short_text_is_redacted_and_not_cut() {
        let r = Redactor::new(&["sec"]);
        assert_eq!(
            cap_bytes(&r, b"a sec b", 100),
            ("a [redacted] b".to_owned(), None)
        );
        assert_eq!(cap_text(&Redactor::none(), "", 0), "");
    }

    #[test]
    fn spec_example_cuts_no_prefix_of_the_secret() {
        let s = "ABCDEFGHIJKLMNOPQRST";
        // The padding keeps the window, which reaches past the longest form, short of the end.
        let text = format!("{}abc{s}{}", s.repeat(5), ".".repeat(400));
        let r = Redactor::new(&[s]);
        let stored = cap_text(&r, &text, 53);
        // `abc` is a case variant of the value's prefix `ABC`, so it is trimmed too.
        assert_eq!(
            stored,
            format!(
                "{}{}",
                "[redacted]".repeat(5),
                marker(50, text.len() as u64)
            )
        );
    }

    #[test]
    fn a_run_of_the_leading_character_is_over_redacted_never_leaked() {
        let r = Redactor::new(&["AAAB"]);
        let text = format!("x{}", "A".repeat(50));
        assert_eq!(cap_text(&r, &text, 10), format!("x{}", marker(1, 51)));
    }

    #[test]
    fn a_cut_inside_a_multibyte_value_leaves_no_prefix() {
        let s = "ééééé";
        let text = format!("ab{s}");
        let r = Redactor::new(&[s]);
        for cap in 0..text.len() {
            let stored = cap_text(&r, &text, cap);
            let (kept, k, n) = split_marker(&stored).expect("cut");
            assert_eq!((k, n), (kept.len(), text.len() as u64));
            assert!(
                !kept.contains('é') && !kept.contains('\u{FFFD}'),
                "cap {cap}: {stored}"
            );
        }
    }

    #[test]
    fn recap_trims_a_late_value_straddling_an_earlier_cut() {
        let text = "hello LATESECRET tail";
        let (stored, cut) = cap_bytes(&Redactor::none(), text.as_bytes(), 9);
        assert_eq!(stored, format!("hello LAT{}", marker(9, 21)));
        assert_eq!(cut, Some(Cut { kept: 9, total: 21 }));
        let late = Redactor::new(&["LATESECRET"]);
        assert_eq!(
            recap(&late, &stored, cut, 9, 21),
            (
                format!("hello {}", marker(6, 21)),
                Some(Cut { kept: 6, total: 21 })
            )
        );
        assert_eq!(
            recap(&late, "xLATESECRETx", None, 100, 12),
            ("x[redacted]x".to_owned(), None)
        );
    }

    #[test]
    fn recap_reads_only_the_recorded_content_of_a_cut_field() {
        let text = "xyzwLATE\u{1D11E}SECRET tail";
        let (stored, cut) = cap_bytes(&Redactor::none(), text.as_bytes(), 10);
        assert_eq!(stored, format!("xyzwLATE{}", marker(8, text.len() as u64)));
        let late = Redactor::new(&["LATE\u{1D11E}SECRET", "1"]);
        assert_eq!(
            recap(&late, &stored, cut, 10, 0).0,
            format!("xyzw{}", marker(4, text.len() as u64))
        );
    }

    #[test]
    fn recap_redacts_an_uncut_marker_shaped_tail_as_text() {
        let fake = "abc\n[truncated: kept 3 of 1234567 bytes]";
        let r = Redactor::new(&["1234567"]);
        assert_eq!(
            recap(&r, fake, None, 1024, fake.len() as u64),
            (fake.replace("1234567", "[redacted]"), None)
        );
    }

    #[test]
    fn recap_cuts_an_uncut_field_a_late_value_grew_past_its_cap() {
        let stored = cap_text(&Redactor::none(), "xbxb", 10);
        assert_eq!(stored, "xbxb");
        let (text, cut) = recap(&Redactor::new(&["b"]), &stored, None, 10, 4);
        assert_eq!(cut, Some(Cut { kept: 10, total: 4 }));
        assert_eq!(text, format!("x[redacted{}", marker(10, 4)));
    }

    #[test]
    fn a_trailing_prefix_in_lowercase_percent_hex_is_trimmed() {
        let r = Redactor::new(&["a/b"]);
        let text = "x a%2fQQQQ";
        assert_eq!(cap_text(&r, text, 6), format!("x {}", marker(2, 10)));
        // A cut inside an escape leaves a lone lowercase digit after the `%`.
        let r = Redactor::new(&["é"]);
        assert_eq!(cap_text(&r, "x %c3QQQ", 4), format!("x {}", marker(2, 8)));
    }

    #[test]
    fn a_value_after_a_percent_is_redacted_before_the_cut() {
        let r = Redactor::new(&["deadbeef"]);
        let text = "q=%deadbeef and some more text";
        assert_eq!(
            cap_text(&r, text, 14),
            format!("q=%[redacted] {}", marker(14, 30))
        );
    }

    #[test]
    fn a_trailing_prefix_after_a_percent_is_trimmed_in_any_case() {
        let r = Redactor::new(&["ab%2fQ"]);
        assert_eq!(
            cap_text(&r, "z%ab%2FQQQQQQQQQQ", 7),
            format!("z%[red{}", marker(6, 17))
        );
        assert_eq!(
            cap_text(&r, "z%AB%2FxQQQQQQQQQ", 7),
            format!("z%{}", marker(2, 17))
        );
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    // Lowercase `b` and `f` mix hex case after a `%`; the placeholder is masked before the
    // case-insensitive leak checks, so its letters cannot pass for a form.
    const ALPHABET: &[char] = &[
        'A', 'B', 'C', 'b', 'f', '0', '1', ' ', '/', '"', 'é', '+', '%', '\\',
    ];

    /// `kept` upper-cased with every placeholder, whole or cut short at the end, as a NUL.
    fn folded_without_placeholders(kept: &str) -> String {
        let mut out = kept.replace("[redacted]", "\0");
        if let Some(at) = out.rfind('[')
            && "[redacted]".starts_with(&out[at..])
        {
            out.replace_range(at.., "\0");
        }
        out.to_ascii_uppercase()
    }

    fn word(rng: &mut Rng, len: usize) -> String {
        (0..len)
            .map(|_| ALPHABET[rng.below(ALPHABET.len())])
            .collect()
    }

    #[test]
    fn randomised_cuts_never_store_a_form_or_end_in_part_of_one() {
        let mut rng = Rng(0x5EED_0FA1);
        for case in 0..3000 {
            let count = 1 + rng.below(3);
            let secrets: Vec<String> = (0..count)
                .map(|_| {
                    let len = 1 + rng.below(8);
                    word(&mut rng, len)
                })
                .collect();
            let r = Redactor::new(&secrets);
            let mut text = String::new();
            for _ in 0..rng.below(12) {
                let filler = rng.below(10);
                text.push_str(&word(&mut rng, filler));
                text.push_str(&secrets[rng.below(secrets.len())]);
            }
            let cap = rng.below(text.len() + 4);
            let (stored, cut) = cap_bytes(&r, text.as_bytes(), cap);
            let kept = if let Some(c) = cut {
                let (kept, k, n) = split_marker(&stored).expect("a cut field ends in the marker");
                assert_eq!((k, n), (kept.len(), text.len() as u64), "case {case}");
                assert_eq!(c, Cut { kept: k, total: n }, "case {case}");
                kept
            } else {
                stored.as_str()
            };
            assert!(kept.len() <= cap, "case {case}: {} > {cap}", kept.len());
            let probe = folded_without_placeholders(kept);
            for f in r.forms() {
                let form = if f.kind == FormKind::Text {
                    f.text.to_ascii_uppercase()
                } else {
                    f.text.clone()
                };
                let probe = if f.kind == FormKind::Text {
                    probe.clone()
                } else {
                    kept.replace("[redacted]", "\0")
                };
                assert!(
                    !probe.contains(&form),
                    "case {case}: {kept:?} holds {form:?}"
                );
                if cut.is_some() {
                    for end in (1..form.len()).filter(|&e| form.is_char_boundary(e)) {
                        assert!(
                            !probe.ends_with(&form[..end]),
                            "case {case}: {kept:?} ends in {form:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_prefix_split_by_an_invisible_character_is_trimmed() {
        let r = Redactor::new(&["s3cr3t-value"]);
        let (text, _) = cap_bytes_of(&r, "abc s3c\u{200B}r3t-v".as_bytes(), 100, 900);
        assert_eq!(text, format!("abc {}", marker(4, 900)));
    }

    #[test]
    fn invisible_characters_cannot_push_a_secret_past_the_window() {
        let r = Redactor::new(&["s3cr3t-value"]);
        // A run longer than the longest form, which a raw-byte window would stop inside.
        let run = "\u{200B}".repeat(r.longest_form() / 3 + 1);
        let body = format!("abc s3c\u{200B}r3t-v{run}alue tail");
        let stored = cap_text(&r, &body, 17);
        let (kept, _, _) = split_marker(&stored).expect("cut");
        assert!(
            !crate::shown_text(kept).to_ascii_uppercase().contains("S3C"),
            "{stored:?}"
        );
        // Widened past the invisible run, the window redacts the whole value.
        assert!(stored.starts_with("abc [red"), "{stored:?}");
    }

    #[test]
    fn a_huge_invisible_tail_is_not_scanned_whole() {
        let r = Redactor::new(&["s3cr3t-value"]);
        let tail = "\u{200B}".repeat(1 << 20);
        let body = format!("abc s3c\u{200B}r3t-v{tail}alue");
        let end = window_end(body.as_bytes(), 17, r.longest_form());
        assert!(end <= 17 + 4 * r.longest_form(), "{end}");
        let stored = cap_text(&r, &body, 17);
        let (kept, _, _) = split_marker(&stored).expect("cut");
        assert_eq!(kept, "abc ", "{stored:?}");
    }

    // Characters a display draws as nothing, mixed into generated bodies and secrets.
    const HIDDEN: &[char] = &['\u{200B}', '\u{AD}', '\u{FEFF}', '\u{2060}', '\u{E0041}'];

    /// `s` with a hidden character after each character at random.
    fn sprinkle(rng: &mut Rng, s: &str) -> String {
        let mut out = String::new();
        for c in s.chars() {
            out.push(c);
            for _ in 0..rng.below(4).saturating_sub(2) * (1 + rng.below(6)) {
                out.push(HIDDEN[rng.below(HIDDEN.len())]);
            }
        }
        out
    }

    #[test]
    fn randomised_cuts_leave_no_drawn_prefix_of_a_secret() {
        let mut rng = Rng(0x1068_D2A7);
        for case in 0..3000 {
            let count = 1 + rng.below(3);
            let secrets: Vec<String> = (0..count)
                .map(|_| {
                    let len = 4 + rng.below(6);
                    let w = word(&mut rng, len);
                    if rng.below(3) == 0 {
                        sprinkle(&mut rng, &w)
                    } else {
                        w
                    }
                })
                .collect();
            let r = Redactor::new(&secrets);
            let mut text = String::new();
            for _ in 0..rng.below(12) {
                let filler = rng.below(8);
                let filler = word(&mut rng, filler);
                text.push_str(&sprinkle(&mut rng, &filler));
                let secret = &secrets[rng.below(secrets.len())];
                let swap = rng.below(2) == 0;
                let copy: String = (secret.chars())
                    .map(|c| match c {
                        _ if !swap => c,
                        'a'..='z' => c.to_ascii_uppercase(),
                        _ => c.to_ascii_lowercase(),
                    })
                    .collect();
                text.push_str(&sprinkle(&mut rng, &copy));
            }
            let cap = rng.below(text.len() + 4);
            let total = if rng.below(4) == 0 {
                1 << 20
            } else {
                text.len() as u64
            };
            let (stored, cut) = cap_bytes_of(&r, text.as_bytes(), cap, total);
            let kept = match cut {
                Some(_) => {
                    split_marker(&stored)
                        .expect("a cut field ends in the marker")
                        .0
                }
                None => stored.as_str(),
            };
            let probe = folded_without_placeholders(&crate::shown_text(kept));
            for f in r.forms().iter().filter(|f| f.kind == FormKind::Text) {
                let drawn = crate::shown_text(&f.text).to_ascii_uppercase();
                if drawn.chars().count() < 4 {
                    continue;
                }
                assert!(
                    !probe.contains(&drawn),
                    "case {case}: {kept:?} draws {drawn:?}"
                );
                if cut.is_some() {
                    for end in (1..drawn.len()).filter(|&e| drawn.is_char_boundary(e)) {
                        assert!(
                            !probe.ends_with(&drawn[..end]),
                            "case {case}: {kept:?} ends in part of {drawn:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_cut_inside_a_base64_fragment_is_trimmed() {
        let r = Redactor::new(&["hunter22"]);
        let (text, cut) = cap_bytes_of(&r, b"xx aHVud", 100, 900);
        assert_eq!(text, format!("xx {}", marker(3, 900)));
        assert_eq!(
            cut,
            Some(Cut {
                kept: 3,
                total: 900
            })
        );
    }

    #[test]
    fn a_cut_inside_a_whole_base64_form_is_trimmed_exactly() {
        let r = Redactor::new(&["hunter22"]);
        let whole = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "hunter22");
        let (text, _) = cap_bytes_of(&r, format!("x {}", &whole[..5]).as_bytes(), 100, 900);
        assert_eq!(text, format!("x {}", marker(2, 900)));
    }

    const BYTES_SECRET: &str = "S3cret-tok-77";

    /// The secret printed as a decimal byte list, as spaced hex and as plain hex.
    fn byte_listings(value: &str) -> [String; 3] {
        let dec: Vec<String> = value.bytes().map(|b| b.to_string()).collect();
        let hex: Vec<String> = value.bytes().map(|b| format!("{b:02x}")).collect();
        [dec.join(","), hex.join(" "), hex.concat()]
    }

    #[test]
    fn a_byte_list_cut_inside_a_secret_leaves_no_part_of_it() {
        let r = Redactor::new(&[BYTES_SECRET]);
        for listing in byte_listings(BYTES_SECRET) {
            for end in 1..listing.len() {
                let bytes = format!("abc [{}", &listing[..end]);
                let (text, _) = cap_bytes_of(&r, bytes.as_bytes(), 1000, 9000);
                assert_eq!(text, format!("abc [{}", marker(5, 9000)), "{bytes}");
            }
        }
    }

    #[test]
    fn a_byte_list_straddling_the_cap_is_redacted_whole_in_the_window() {
        let r = Redactor::new(&[BYTES_SECRET]);
        let [dec, _, _] = byte_listings(BYTES_SECRET);
        let text = format!("ab [{dec},33] {}", ".".repeat(400));
        let stored = cap_text(&r, &text, 7);
        assert_eq!(stored, format!("ab [[re{}", marker(7, text.len() as u64)));
    }

    /// A zero-filled Buffer as a script prints it, and the same bytes as a hex dump.
    fn zero_listings(count: usize) -> [String; 2] {
        let data = vec!["0"; count].join(",");
        [
            format!("{{\"type\":\"Buffer\",\"data\":[{data}]}}"),
            "00".repeat(count),
        ]
    }

    // A zero can begin a UTF-16 value, but a cut drops at most the one token it may have split.
    #[test]
    fn a_cut_zero_listing_keeps_its_zeros() {
        let r = Redactor::new(&[BYTES_SECRET]);
        for body in zero_listings(2000) {
            let stored = cap_text(&r, &body, 1000);
            let (kept, _, _) = split_marker(&stored).expect("cut");
            assert!(kept.len() >= 1000 - 2, "{} of {body:.40}", kept.len());
        }
    }

    #[test]
    fn a_zero_listing_cut_at_the_console_cap_is_trimmed_quickly() {
        let r = Redactor::new(&[BYTES_SECRET]);
        let cap = super::super::entry::CONSOLE_CAP;
        for body in zero_listings(20_000) {
            let started = std::time::Instant::now();
            let stored = cap_text(&r, &body, cap);
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
            let (kept, _, _) = split_marker(&stored).expect("cut");
            assert!(kept.len() >= cap - 2, "{}", kept.len());
        }
    }

    // Filler holds no hex letter, so a listing stays its own run; its zeros and digits make
    // short runs of their own for a cut to land in.
    const PLAIN: &[char] = &['g', 'x', 'Z', ' ', '[', ']', '=', ':', 'é', '0', '7'];

    #[test]
    fn randomised_cuts_leave_no_byte_listing_of_a_secret() {
        let mut rng = Rng(0xB17E_5EED);
        for case in 0..2000 {
            let secrets: Vec<String> = (0..1 + rng.below(2))
                .map(|_| {
                    let len = 4 + rng.below(6);
                    (0..len)
                        .map(|_| char::from(b'!' + rng.below(90) as u8))
                        .collect()
                })
                .collect();
            let r = Redactor::new(&secrets);
            let mut text = String::new();
            for _ in 0..rng.below(8) {
                for _ in 0..1 + rng.below(6) {
                    text.push(PLAIN[rng.below(PLAIN.len())]);
                }
                // A separator keeps a filler digit from fusing with a listing's edge number.
                let listings = byte_listings(&secrets[rng.below(secrets.len())]);
                text.push([' ', ','][rng.below(2)]);
                text.push_str(&listings[rng.below(3)]);
                text.push([' ', ','][rng.below(2)]);
            }
            let cap = rng.below(text.len() + 4);
            let (stored, cut) = cap_bytes(&r, text.as_bytes(), cap);
            let kept = match cut {
                Some(_) => split_marker(&stored).expect("cut").0,
                None => stored.as_str(),
            };
            let probe = kept.to_ascii_lowercase();
            for secret in &secrets {
                for listing in byte_listings(&secret.to_ascii_lowercase())
                    .into_iter()
                    .chain(byte_listings(&secret.to_ascii_uppercase()))
                {
                    let listing = listing.to_ascii_lowercase();
                    assert!(
                        !probe.contains(&listing),
                        "case {case}: {kept:?} holds {listing:?}"
                    );
                    // A cut kept text never ends in a whole byte or more of a listing.
                    let unit = if listing.contains(',') || listing.contains(' ') {
                        listing.find([',', ' ']).unwrap_or(listing.len()) + 1
                    } else {
                        2
                    };
                    if cut.is_some() {
                        for end in unit..listing.len() {
                            assert!(
                                !probe.ends_with(&listing[..end]),
                                "case {case}: {kept:?} ends in part of {listing:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_long_run_of_a_forms_first_character_is_trimmed_in_bounded_time() {
        let r = Redactor::new(&[format!("A{}", "BCDEFGHIJK".repeat(10))]);
        let text = "a".repeat(40_000);
        let started = std::time::Instant::now();
        let (stored, cut) = cap_bytes(&r, text.as_bytes(), 39_990);
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(cut.map(|c| c.total), Some(40_000));
        assert!(stored.len() < 39_990 + 60);
    }
}
