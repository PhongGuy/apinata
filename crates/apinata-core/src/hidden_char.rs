//! Which characters could disguise untrusted text shown to a person, shared by every shell.

use std::borrow::Cow;
use std::ops::Range;

use icu_properties::props::{ExtendedPictographic, GeneralCategory, HangulSyllableType, Script};
use icu_properties::{CodePointMapData, CodePointSetData};
use unicode_segmentation::UnicodeSegmentation as _;

/// Whether `c` is a control, bidi, invisible or filler character that a shell must make
/// visible before showing untrusted text: `char::is_control`, U+00AD, U+034F, U+061C,
/// U+115F, U+1160, U+200B-U+200F, U+2028-U+202E, U+2060-U+206F, U+3164, U+FEFF, U+FFA0
/// and U+E0000-U+E007F. Variation selectors are not included; see [`is_variation_selector`].
pub fn is_hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{034f}'
                | '\u{061c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// Whether `c` changes the direction text is drawn in for more than itself: the embeddings,
/// overrides and isolates U+202A-U+202E and U+2066-U+2069. These make text read differently
/// from what is sent; the marks U+200E, U+200F and U+061C are not among them.
pub fn is_direction_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether `c` is a variation selector (U+FE00-U+FE0F, U+E0100-U+E01EF). These only choose
/// a glyph's style, so a shell drops them rather than marking them.
pub fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

/// `text` as a shell may draw it outside an editable field: each [`is_hidden_char`] becomes
/// U+FFFD, one for one. `\n`, `\t` and `\r\n` are kept, and so are a joiner or non-joiner
/// that [`standalone_hidden`] leaves unmarked, a variation selector after a kept non-ASCII
/// character, and the tags of the England, Scotland and Wales flags. Text with nothing to
/// mark comes back borrowed.
pub fn display_safe(text: &str) -> Cow<'_, str> {
    if !may_need_marks(text) {
        return Cow::Borrowed(text);
    }
    // Walk cluster by cluster, since a joiner is judged inside its own. `carrier` says the
    // last character was kept and non-ASCII, which lets a selector stay; `flag_end` is where
    // the current flag's tags stop. The owned copy starts at the first character marked.
    let mut shown: Option<String> = None;
    let mut carrier = false;
    let mut flag_end = 0;
    for (start, cluster) in text.grapheme_indices(true) {
        for (offset, c) in cluster.char_indices() {
            let at = start + offset;
            let after = at + c.len_utf8();
            if c == FLAG_BASE {
                flag_end = after + rgi_flag_tags_len(&text[after..]);
            }
            let mark = match c {
                '\n' | '\t' => false,
                '\r' => !text[after..].starts_with('\n'),
                _ if is_joiner(c) => !joiner_joins(cluster, offset),
                _ if is_variation_selector(c) => !carrier,
                '\u{e0020}'..='\u{e007f}' => at >= flag_end,
                _ => is_hidden_char(c),
            };
            carrier = !mark && !c.is_ascii();
            if mark {
                shown
                    .get_or_insert_with(|| text[..at].to_owned())
                    .push('\u{fffd}');
            } else if let Some(shown) = shown.as_mut() {
                shown.push(c);
            }
        }
    }
    shown.map_or(Cow::Borrowed(text), Cow::Owned)
}

/// One hidden character a shell must mark in place, as [`standalone_hidden`] reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HiddenChar {
    /// Byte offset of the hidden character.
    pub at: usize,
    /// The hidden character.
    pub c: char,
    /// Byte range of the extended grapheme cluster holding it; `at..at + c.len_utf8()`
    /// when the character is a whole cluster. Both ends are grapheme boundaries.
    pub cluster: Range<usize>,
}

/// The hidden characters of `text` that a shell must mark in place, in text order; those of
/// one cluster are consecutive and share `cluster`. Yielded: every [`is_hidden_char`] that is
/// a whole grapheme by itself, except `\t`, `\n` and `\r`; a joiner or non-joiner that joins
/// nothing; U+034F; U+3164 and U+FFA0; U+115F or U+1160 outside a syllable of conjoining
/// jamo; and a tag character outside the England, Scotland and Wales flags. A joiner stays
/// unmarked before a pictograph it joins, and after a letter of a script that joins or stacks
/// its letters (Arabic, the Indic scripts and their like), whatever marks lie between. A
/// variation selector is never yielded. Every decision is made inside one cluster, so
/// scanning a cluster by itself finds the same characters.
pub fn standalone_hidden(text: &str) -> impl Iterator<Item = HiddenChar> {
    // Text with no candidate is the common case, so it is swapped for the empty string and
    // never segmented.
    let scanned = if may_hold_hidden(text) { text } else { "" };
    scanned.grapheme_indices(true).flat_map(|(at, cluster)| {
        // `flag_end` is where the current flag's tags stop.
        let single = cluster.chars().nth(1).is_none();
        let span = at..at + cluster.len();
        let mut flag_end = 0;
        cluster.char_indices().filter_map(move |(offset, c)| {
            if c == FLAG_BASE {
                let tags = offset + c.len_utf8();
                flag_end = tags + rgi_flag_tags_len(&cluster[tags..]);
            }
            let found = match c {
                _ if is_joiner(c) => !joiner_joins(cluster, offset),
                '\u{034f}' | '\u{3164}' | '\u{ffa0}' => true,
                '\u{115f}' | '\u{1160}' => !filler_fills(cluster, offset),
                '\u{e0020}'..='\u{e007f}' => offset >= flag_end,
                '\t' | '\n' | '\r' => false,
                _ => single && is_hidden_char(c),
            };
            found.then(|| HiddenChar {
                at: at + offset,
                c,
                cluster: span.clone(),
            })
        })
    })
}

/// Whether `text` holds any character [`standalone_hidden`] could yield or must track.
fn may_hold_hidden(text: &str) -> bool {
    text.chars().any(|c| {
        !matches!(c, '\t' | '\n' | '\r') && (is_hidden_char(c) || is_variation_selector(c))
    })
}

/// Whether `text` holds any character [`display_safe`] could replace.
fn may_need_marks(text: &str) -> bool {
    // A carriage return is only marked when no line feed follows it.
    let lone_return = || (text.split('\r').skip(1)).any(|rest| !rest.starts_with('\n'));
    may_hold_hidden(text) || lone_return()
}

fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200c}' | '\u{200d}')
}

/// The scripts whose letters join or stack, so a joiner after one of their letters may be
/// part of the spelling: each has a letter that joins its neighbours, or a virama.
const JOINING_SCRIPTS: [Script; 65] = [
    Script::Adlm,
    Script::Ahom,
    Script::Arab,
    Script::Bali,
    Script::Batk,
    Script::Beng,
    Script::Bhks,
    Script::Brah,
    Script::Cakm,
    Script::Chrs,
    Script::Deva,
    Script::Diak,
    Script::Dogr,
    Script::Gong,
    Script::Gonm,
    Script::Gran,
    Script::Gujr,
    Script::Gukh,
    Script::Guru,
    Script::Hano,
    Script::Java,
    Script::Kawi,
    Script::Khar,
    Script::Khmr,
    Script::Khoj,
    Script::Knda,
    Script::Kthi,
    Script::Lana,
    Script::Laoo,
    Script::Mand,
    Script::Mani,
    Script::Mlym,
    Script::Modi,
    Script::Mong,
    Script::Mtei,
    Script::Mymr,
    Script::Nand,
    Script::Newa,
    Script::Nkoo,
    Script::Orya,
    Script::Ougr,
    Script::Phag,
    Script::Phlp,
    Script::Rjng,
    Script::Rohg,
    Script::Saur,
    Script::Shrd,
    Script::Sidd,
    Script::Sind,
    Script::Sinh,
    Script::Sogd,
    Script::Soyo,
    Script::Sund,
    Script::Sylo,
    Script::Syrc,
    Script::Takr,
    Script::Taml,
    Script::Telu,
    Script::Tfng,
    Script::Tglg,
    Script::Thai,
    Script::Tibt,
    Script::Tirh,
    Script::Tutg,
    Script::Zanb,
];

/// Whether the joiner at byte `at` of `cluster` has something to join: a zero-width joiner
/// right before a pictograph, or either joiner whose base letter is of a joining script.
fn joiner_joins(cluster: &str, at: usize) -> bool {
    // The segmenter only keeps a pictograph in the joiner's cluster for an emoji sequence.
    let (before, joiner_on) = cluster.split_at(at);
    let mut rest = joiner_on.chars();
    if rest.next() == Some('\u{200d}')
        && (rest.next())
            .is_some_and(|next| CodePointSetData::new::<ExtendedPictographic>().contains(next))
    {
        return true;
    }
    // The base is the nearest earlier character that is no combining mark. Another joiner
    // is no mark, so only the first joiner of a run can count as joining.
    let category = CodePointMapData::<GeneralCategory>::new();
    let base = before.chars().rev().find(|c| {
        !matches!(
            category.get(*c),
            GeneralCategory::NonspacingMark | GeneralCategory::EnclosingMark
        )
    });
    base.is_some_and(|base| JOINING_SCRIPTS.contains(&CodePointMapData::<Script>::new().get(base)))
}

/// Whether the jamo filler (U+115F or U+1160) at byte `at` of `cluster` stands in for a
/// missing jamo of a real syllable: a lead filler right before a vowel, or a vowel filler
/// right after a lead, a vowel or a lead-vowel syllable, in a cluster that holds a real jamo.
fn filler_fills(cluster: &str, at: usize) -> bool {
    let kind = CodePointMapData::<HangulSyllableType>::new();
    let (before, filler_on) = cluster.split_at(at);
    let mut rest = filler_on.chars();
    let fits = if rest.next() == Some('\u{115f}') {
        (rest.next()).is_some_and(|next| kind.get(next) == HangulSyllableType::VowelJamo)
    } else {
        (before.chars().next_back()).is_some_and(|prev| {
            let prev = kind.get(prev);
            prev == HangulSyllableType::LeadingJamo
                || prev == HangulSyllableType::VowelJamo
                || prev == HangulSyllableType::LVSyllable
        })
    };
    // The two fillers are jamo by type themselves, so a pair of them alone fits and is blank.
    fits && (cluster.chars()).any(|c| {
        !matches!(c, '\u{115f}' | '\u{1160}') && kind.get(c) != HangulSyllableType::NotApplicable
    })
}

/// The black flag that the subdivision flags are built on.
const FLAG_BASE: char = '\u{1f3f4}';

/// The tag runs of the only three subdivision flags in use: `gbeng`, `gbsct` and `gbwls`,
/// each closed by the cancel tag.
const RGI_FLAG_TAGS: [&str; 3] = [
    "\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
    "\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}",
    "\u{e0067}\u{e0062}\u{e0077}\u{e006c}\u{e0073}\u{e007f}",
];

/// The byte length of the flag tags at the start of `rest`, the text after a [`FLAG_BASE`]:
/// zero unless it starts with one of [`RGI_FLAG_TAGS`]. Any other tag run could carry
/// unseen text behind a plain black flag.
fn rgi_flag_tags_len(rest: &str) -> usize {
    (RGI_FLAG_TAGS.iter())
        .find(|tags| rest.starts_with(**tags))
        .map_or(0, |tags| tags.len())
}

#[cfg(test)]
mod tests {
    use super::{display_safe, standalone_hidden};
    use std::borrow::Cow;
    use std::ops::Range;
    use unicode_segmentation::UnicodeSegmentation as _;

    fn borrowed(text: &str) -> bool {
        matches!(display_safe(text), Cow::Borrowed(_))
    }

    #[test]
    fn an_override_becomes_the_replacement_character() {
        assert_eq!(display_safe("no\u{202e}de"), "no\u{fffd}de");
    }

    #[test]
    fn every_hidden_character_is_replaced_one_for_one() {
        let text = "a\u{200b}b\u{2066}c\u{feff}d\u{7}e\u{ad}f\u{e0041}g\u{2028}h";
        let shown = display_safe(text);
        assert_eq!(
            shown,
            "a\u{fffd}b\u{fffd}c\u{fffd}d\u{fffd}e\u{fffd}f\u{fffd}g\u{fffd}h"
        );
        assert_eq!(shown.chars().count(), text.chars().count());
    }

    #[test]
    fn a_family_emoji_survives() {
        assert!(borrowed("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"));
        assert!(borrowed("\u{2764}\u{fe0f}\u{200d}\u{1f525}"));
    }

    #[test]
    fn persian_with_a_zero_width_non_joiner_survives() {
        assert!(borrowed(
            "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}"
        ));
    }

    #[test]
    fn line_breaks_and_tabs_survive() {
        assert!(borrowed("a\n\tb\r\nc"));
    }

    #[test]
    fn a_carriage_return_without_a_line_feed_is_marked() {
        assert_eq!(display_safe("a\rb\r"), "a\u{fffd}b\u{fffd}");
    }

    #[test]
    fn a_joiner_between_ascii_letters_is_marked() {
        assert_eq!(display_safe("c\u{200d}url"), "c\u{fffd}url");
        assert_eq!(display_safe("c\u{200c}url"), "c\u{fffd}url");
    }

    #[test]
    fn a_variation_selector_after_ascii_is_marked() {
        assert_eq!(display_safe("1\u{fe0f}"), "1\u{fffd}");
    }

    #[test]
    fn a_joiner_with_nothing_to_join_is_marked() {
        assert_eq!(display_safe("\u{200d}x"), "\u{fffd}x");
        assert_eq!(display_safe("\u{202e}\u{200d}"), "\u{fffd}\u{fffd}");
    }

    #[test]
    fn clean_text_comes_back_borrowed() {
        assert!(borrowed("node server.js --port 8080"));
        assert!(borrowed(""));
    }

    fn alone(text: &str) -> Vec<(usize, char)> {
        standalone_hidden(text).map(|h| (h.at, h.c)).collect()
    }

    fn clusters(text: &str) -> Vec<(usize, Range<usize>)> {
        standalone_hidden(text).map(|h| (h.at, h.cluster)).collect()
    }

    #[test]
    fn a_standalone_override_is_found_at_its_byte_offset() {
        assert_eq!(alone("a\u{202e}b"), [(1, '\u{202e}')]);
        assert_eq!(
            alone("\u{e9}\u{200b}x\u{feff}"),
            [(2, '\u{200b}'), (6, '\u{feff}')]
        );
    }

    #[test]
    fn a_family_emoji_has_no_standalone_hidden_character() {
        assert_eq!(alone("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"), []);
    }

    #[test]
    fn persian_with_a_zero_width_non_joiner_has_none() {
        assert_eq!(
            alone("\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}"),
            []
        );
    }

    #[test]
    fn a_variation_selector_is_never_standalone() {
        assert_eq!(alone("\u{2764}\u{fe0f}"), []);
        assert_eq!(alone("1\u{fe0f}"), []);
    }

    #[test]
    fn a_control_is_found_but_not_a_tab_or_a_line_break() {
        assert_eq!(alone("a\u{1b}[31m"), [(1, '\u{1b}')]);
        assert_eq!(alone("a\tb\nc\r\nd\re"), []);
    }

    const RIDERS: &[(&str, &[(usize, char)])] = &[
        // A joiner or non-joiner after a plain letter joins nothing.
        ("a\u{200d}b", &[(1, '\u{200d}')]),
        ("c\u{200d}url\u{202e}", &[(1, '\u{200d}'), (7, '\u{202e}')]),
        ("c\u{200c}url", &[(1, '\u{200c}')]),
        ("\u{200d}\u{301}x", &[(0, '\u{200d}')]),
        ("1\u{fe0f}\u{200d}", &[(4, '\u{200d}')]),
        // The combining grapheme joiner, after ASCII and after a letter of another script.
        ("a\u{34f}b", &[(1, '\u{34f}')]),
        ("\u{5d0}\u{34f}\u{5b8}", &[(2, '\u{34f}')]),
        ("\u{34f}", &[(0, '\u{34f}')]),
        // Tag characters outside a flag sequence: lone, after a letter, the language tag.
        ("\u{e0041}", &[(0, '\u{e0041}')]),
        ("a\u{e0062}\u{e0063}", &[(1, '\u{e0062}'), (5, '\u{e0063}')]),
        ("\u{e0001}", &[(0, '\u{e0001}')]),
        ("x\u{e007f}", &[(1, '\u{e007f}')]),
        // A black flag whose tag run never reaches the cancel tag.
        (
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}",
            &[
                (4, '\u{e0067}'),
                (8, '\u{e0062}'),
                (12, '\u{e0073}'),
                (16, '\u{e0063}'),
                (20, '\u{e0074}'),
            ],
        ),
        // A tag run that is no subdivision code: upper case, too short, empty, too long.
        (
            "\u{1f3f4}\u{e0047}\u{e0062}\u{e0073}\u{e007f}",
            &[
                (4, '\u{e0047}'),
                (8, '\u{e0062}'),
                (12, '\u{e0073}'),
                (16, '\u{e007f}'),
            ],
        ),
        (
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e007f}",
            &[(4, '\u{e0067}'), (8, '\u{e0062}'), (12, '\u{e007f}')],
        ),
        ("\u{1f3f4}\u{e007f}", &[(4, '\u{e007f}')]),
        // A well-formed subdivision that is not one of the three flags (Texas), and a
        // code that only starts like one.
        (
            "\u{1f3f4}\u{e0075}\u{e0073}\u{e0074}\u{e0078}\u{e007f}",
            &[
                (4, '\u{e0075}'),
                (8, '\u{e0073}'),
                (12, '\u{e0074}'),
                (16, '\u{e0078}'),
                (20, '\u{e007f}'),
            ],
        ),
        (
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0061}\u{e0062}\u{e0063}\u{e0064}\u{e007f}",
            &[
                (4, '\u{e0067}'),
                (8, '\u{e0062}'),
                (12, '\u{e0061}'),
                (16, '\u{e0062}'),
                (20, '\u{e0063}'),
                (24, '\u{e0064}'),
                (28, '\u{e007f}'),
            ],
        ),
        // Tags left over after a whole flag.
        (
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}\u{e0061}",
            &[(28, '\u{e0061}')],
        ),
    ];

    #[test]
    fn a_hidden_character_riding_on_a_cluster_is_found_at_its_byte_offset() {
        for (text, want) in RIDERS {
            assert_eq!(alone(text), *want, "{text:?}");
        }
        let long = format!("\u{1f3f4}{}\u{e007f}", "\u{e0061}".repeat(8));
        assert_eq!(alone(&long).len(), 9, "an eight letter tag run is no flag");
    }

    #[test]
    fn each_hidden_character_names_the_cluster_that_holds_it() {
        assert_eq!(clusters("a\u{200d}b"), [(1, 0..4)]);
        assert_eq!(clusters("x\u{202e}y"), [(1, 1..4)]);
        assert_eq!(clusters("a\u{e0062}\u{e0063}"), [(1, 0..9), (5, 0..9)]);
        assert_eq!(clusters("\u{5d0}\u{34f}\u{5b8}"), [(2, 0..6)]);
        assert_eq!(clusters("ok \u{915}\u{34f}"), [(6, 3..8)]);
    }

    #[test]
    fn every_cluster_range_sits_on_grapheme_boundaries_and_holds_its_character() {
        for (text, _) in RIDERS {
            let edges: Vec<usize> = (text.grapheme_indices(true).map(|(at, _)| at))
                .chain([text.len()])
                .collect();
            for hidden in standalone_hidden(text) {
                let Range { start, end } = hidden.cluster;
                assert!(edges.contains(&start) && edges.contains(&end), "{text:?}");
                assert!(start <= hidden.at && hidden.at + hidden.c.len_utf8() <= end);
                assert!(text[hidden.at..].starts_with(hidden.c), "{text:?}");
            }
        }
    }

    #[test]
    fn display_safe_keeps_the_three_flags_and_marks_every_other_tag() {
        for flag in [
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}",
            "a\u{1f3f4}\u{e0067}\u{e0062}\u{e0077}\u{e006c}\u{e0073}\u{e007f}b",
        ] {
            assert!(borrowed(flag), "{flag:?}");
        }
        assert_eq!(
            display_safe("\u{1f3f4}\u{e0075}\u{e0073}\u{e0074}\u{e0078}\u{e007f}"),
            "\u{1f3f4}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}"
        );
        assert_eq!(
            display_safe("\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}"),
            "\u{1f3f4}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}"
        );
        let trailing = "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}\u{e0061}";
        assert_eq!(
            display_safe(trailing),
            format!("{}\u{fffd}", &trailing[..28])
        );
    }

    #[test]
    fn joiners_and_tags_that_scripts_and_emoji_need_are_not_found() {
        let cases = [
            // Family, profession (woman technologist), rainbow flag, pirate flag.
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
            "\u{1f469}\u{200d}\u{1f4bb}",
            "\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}",
            "\u{1f3f4}\u{200d}\u{2620}\u{fe0f}",
            // Scotland, England and Wales, alone and between letters.
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}",
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0077}\u{e006c}\u{e0073}\u{e007f}",
            "a\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}b",
            // Persian with a non-joiner, an Arabic joined form, Devanagari and Sinhala
            // conjuncts with a joiner, Malayalam with a non-joiner after the virama.
            "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
            "\u{647}\u{200d}",
            "\u{915}\u{94d}\u{200d}\u{937}",
            "\u{dc1}\u{dca}\u{200d}\u{dbb}\u{dd3}",
            "\u{d15}\u{d4d}\u{200c}\u{d15}",
            // Variation selectors: text heart with VS16, a keycap, an ideographic selector.
            "\u{2764}\u{fe0f}",
            "1\u{fe0f}\u{20e3}",
            "\u{845b}\u{e0100}",
            // Hangul fillers bound into a syllable keep their old treatment.
            "\u{115f}\u{1161}",
        ];
        for text in cases {
            assert_eq!(alone(text), [], "{text:?}");
        }
    }

    const ZWJ: char = '\u{200d}';
    const ZWNJ: char = '\u{200c}';

    /// Joiners and fillers that do no job where they sit, with every character to mark.
    const DISGUISES: &[(&str, &[(usize, char)])] = &[
        // After a letter of a script that never joins: Latin precomposed and decomposed,
        // Greek, Cyrillic, Han, Hangul, Hebrew.
        ("\u{e9}\u{200d}b", &[(2, ZWJ)]),
        ("e\u{301}\u{200d}b", &[(3, ZWJ)]),
        ("\u{3b1}\u{200c}\u{3b2}", &[(2, ZWNJ)]),
        ("\u{44f}\u{200d}x", &[(2, ZWJ)]),
        ("\u{4e2d}\u{200d}\u{6587}", &[(3, ZWJ)]),
        ("\u{d55c}\u{200d}\u{ae00}", &[(3, ZWJ)]),
        ("\u{5d0}\u{200d}\u{5d1}", &[(2, ZWJ)]),
        // A joiner that ends an emoji or sits before a skin tone joins no pictograph.
        ("\u{1f468}\u{200d}", &[(4, ZWJ)]),
        ("\u{1f468}\u{200d}\u{1f3fd}", &[(4, ZWJ)]),
        // The second joiner of a pair follows a joiner, not a letter.
        ("\u{915}\u{200d}\u{200d}", &[(6, ZWJ)]),
        // The blank fillers are marked even when a mark or joiner rides on them.
        ("\u{3164}\u{301}", &[(0, '\u{3164}')]),
        ("\u{ffa0}\u{200d}", &[(0, '\u{ffa0}'), (3, ZWJ)]),
        // Jamo fillers outside a real syllable: with a mark, with each other, with no lead.
        ("\u{115f}\u{301}", &[(0, '\u{115f}')]),
        ("\u{115f}\u{1160}", &[(0, '\u{115f}'), (3, '\u{1160}')]),
        ("\u{1160}\u{11a8}", &[(0, '\u{1160}')]),
        ("\u{1160}", &[(0, '\u{1160}')]),
        // A lead filler before a lead jamo fills nothing, though the syllable is real.
        ("\u{115f}\u{1100}\u{1161}", &[(0, '\u{115f}')]),
    ];

    /// Text whose joiners and fillers do their job, so nothing in it is marked.
    const HONEST: &[&str] = &[
        // Bengali ya-phalaa after ra, an Arabic letter with fatha before a non-joiner.
        "\u{9b0}\u{200d}\u{9cd}\u{9af}",
        "\u{628}\u{64e}\u{200c}\u{647}",
        // Kannada and Khmer conjuncts, Burmese asat with a joiner.
        "\u{cb0}\u{200d}\u{ccd}\u{c95}",
        "\u{1780}\u{17d2}\u{200d}\u{1781}",
        "\u{1004}\u{103a}\u{200d}\u{1039}\u{1000}",
        // Jamo fillers inside a syllable of conjoining jamo.
        "\u{1100}\u{1160}",
        "\u{115f}\u{1160}\u{11a8}",
        "\u{1100}\u{1161}\u{1160}",
        "\u{ac00}\u{1160}",
        // Two pictographs joined into a pair no vendor draws as one.
        "\u{1f468}\u{200d}\u{1f9a4}",
    ];

    #[test]
    fn a_joiner_or_filler_doing_no_job_is_found() {
        let missed: Vec<&str> = (DISGUISES.iter())
            .filter(|(text, want)| alone(text) != *want)
            .map(|(text, _)| *text)
            .collect();
        assert_eq!(missed, [""; 0]);
    }

    #[test]
    fn a_joiner_or_filler_doing_its_job_is_not_found() {
        for text in HONEST {
            assert_eq!(alone(text), [], "{text:?}");
        }
    }

    /// Every text the tests above scan.
    fn corpus() -> Vec<&'static str> {
        (RIDERS.iter().chain(DISGUISES).map(|(text, _)| *text))
            .chain(HONEST.iter().copied())
            .chain([
                "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
                "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
                "\u{2764}\u{fe0f}\u{200d}\u{1f525}",
                "\u{647}\u{200d}",
                "\u{915}\u{94d}\u{200d}\u{937}",
                "\u{dc1}\u{dca}\u{200d}\u{dbb}\u{dd3}",
                "\u{d15}\u{d4d}\u{200c}\u{d15}",
                "1\u{fe0f}\u{20e3}",
                "\u{115f}\u{1161}",
                "a\u{200b}b\u{2066}c\u{feff}d\u{7}e\u{ad}f\u{e0041}g\u{2028}h",
                "\u{202e}\u{200d}",
                "\u{61c}\u{200d}\u{628}",
                "a\rb\r\n\u{200d}c",
            ])
            .collect()
    }

    #[test]
    fn scanning_each_cluster_alone_finds_what_scanning_the_whole_text_finds() {
        for text in corpus() {
            let apart: Vec<(usize, char)> = (text.grapheme_indices(true))
                .flat_map(|(at, cluster)| standalone_hidden(cluster).map(move |h| (at + h.at, h.c)))
                .collect();
            assert_eq!(apart, alone(text), "{text:?}");
        }
    }

    #[test]
    fn display_safe_replaces_a_joiner_that_does_no_job() {
        assert_eq!(display_safe("\u{e9}\u{200d}b"), "\u{e9}\u{fffd}b");
        assert_eq!(display_safe("e\u{301}\u{200c}b"), "e\u{301}\u{fffd}b");
        assert_eq!(
            display_safe("\u{5d0}\u{200d}\u{5d1}"),
            "\u{5d0}\u{fffd}\u{5d1}"
        );
        assert_eq!(
            display_safe("\u{1f468}\u{200d}\u{1f3fd}"),
            "\u{1f468}\u{fffd}\u{1f3fd}"
        );
        assert_eq!(
            display_safe("\u{915}\u{200d}\u{200d}"),
            "\u{915}\u{200d}\u{fffd}"
        );
        // A hidden letter of a joining script is replaced and lends the joiner nothing.
        assert_eq!(
            display_safe("\u{61c}\u{200d}\u{628}"),
            "\u{fffd}\u{fffd}\u{628}"
        );
    }

    #[test]
    fn display_safe_keeps_a_joiner_that_does_its_job() {
        for text in HONEST.iter().filter(|text| text.contains([ZWJ, ZWNJ])) {
            assert!(borrowed(text), "{text:?}");
        }
    }

    #[test]
    fn display_safe_replaces_exactly_the_joiners_that_are_found() {
        for text in corpus() {
            let shown = display_safe(text);
            let replaced: Vec<usize> = (text.char_indices().zip(shown.chars()))
                .filter(|((_, c), s)| super::is_joiner(*c) && *s == '\u{fffd}')
                .map(|((at, _), _)| at)
                .collect();
            let found: Vec<usize> = standalone_hidden(text)
                .filter(|h| super::is_joiner(h.c))
                .map(|h| h.at)
                .collect();
            assert_eq!(replaced, found, "{text:?}");
        }
    }

    #[test]
    fn display_safe_segments_no_text_without_a_candidate() {
        assert!(!super::may_need_marks(
            "plain \u{e9}\u{4e2d}\u{1f600}\ttext\n"
        ));
        assert!(!super::may_need_marks(&"a".repeat(1 << 20)));
        assert!(!super::may_need_marks("a\r\nb\r\n"));
        for held in [
            "a\u{200d}",
            "\u{202e}",
            "a\rb",
            "a\r\n\r",
            "\u{fe0f}",
            "\u{e0041}",
        ] {
            assert!(super::may_need_marks(held), "{held:?}");
        }
    }

    #[test]
    fn the_joining_scripts_are_the_ones_the_property_data_gives() {
        use icu_properties::props::{
            CanonicalCombiningClass, IndicSyllabicCategory, JoiningType, Script,
        };
        use icu_properties::{CodePointMapData, PropertyNamesShort};
        use std::collections::BTreeSet;

        // A script counts when one of its characters joins its neighbours or is a virama.
        let script = CodePointMapData::<Script>::new();
        let joining = CodePointMapData::<JoiningType>::new();
        let class = CodePointMapData::<CanonicalCombiningClass>::new();
        let indic = CodePointMapData::<IndicSyllabicCategory>::new();
        let names = PropertyNamesShort::<Script>::new();
        let name = |s: Script| names.get(s).unwrap_or("?").to_owned();
        let derived: BTreeSet<String> = ('\0'..=char::MAX)
            .filter(|c| {
                [
                    JoiningType::DualJoining,
                    JoiningType::LeftJoining,
                    JoiningType::RightJoining,
                    JoiningType::JoinCausing,
                ]
                .contains(&joining.get(*c))
                    || class.get(*c) == CanonicalCombiningClass::Virama
                    || [
                        IndicSyllabicCategory::Virama,
                        IndicSyllabicCategory::InvisibleStacker,
                    ]
                    .contains(&indic.get(*c))
            })
            .map(|c| script.get(c))
            .filter(|s| ![Script::Common, Script::Inherited].contains(s))
            .map(name)
            .collect();
        let listed: BTreeSet<String> = super::JOINING_SCRIPTS.into_iter().map(name).collect();
        assert_eq!(listed, derived);
        assert_eq!(
            super::JOINING_SCRIPTS.len(),
            derived.len(),
            "a script is listed twice"
        );
    }

    #[test]
    fn the_segmenter_follows_the_unicode_version_the_rules_were_checked_against() {
        assert_eq!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0));
    }

    #[test]
    fn ascii_text_of_any_length_has_no_standalone_hidden_character() {
        assert_eq!(
            alone("GET /users?page=2 HTTP/1.1\r\n\tHost: example.test\n"),
            []
        );
        assert_eq!(alone(&"a".repeat(1 << 20)), []);
    }

    #[test]
    fn text_with_no_candidate_is_never_segmented() {
        assert!(!super::may_hold_hidden(
            "plain \u{e9}\u{4e2d}\u{1f600}\ttext\r\n"
        ));
        assert!(!super::may_hold_hidden(&"a".repeat(1 << 20)));
        for held in [
            "a\u{200d}",
            "\u{34f}",
            "\u{e0041}",
            "\u{202e}",
            "\u{1b}",
            "\u{fe0f}",
        ] {
            assert!(super::may_hold_hidden(held), "{held:?}");
        }
    }

    #[test]
    fn display_safe_marks_the_same_riders() {
        assert_eq!(display_safe("a\u{34f}b"), "a\u{fffd}b");
        assert_eq!(display_safe("\u{5d0}\u{34f}"), "\u{5d0}\u{fffd}");
        assert_eq!(display_safe("a\u{e0062}"), "a\u{fffd}");
        assert_eq!(display_safe("\u{e0001}"), "\u{fffd}");
    }

    #[test]
    fn clean_text_has_no_standalone_hidden_character() {
        assert_eq!(alone("node server.js"), []);
        assert_eq!(alone(""), []);
    }
}
