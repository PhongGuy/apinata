//! Items cut together from one folder: each removal renumbers the ones still waiting, and what
//! only one of them has is never gone from both sides.

use crate::tree_support;

use apinata_core::{Collection, ItemPath};
use std::fs;
use tree_support::{ROOT, folder, ip, listing, open, request};

/// The same numbers for the same seed, so a failure can be run again.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 = (self.0)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % end
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

/// A text for the item `name`, in one of many forms that all have a place for a new `seq`, with
/// the marks in it that must not get lost.
fn text(random: &mut Random, name: &str, seq: usize, is_folder: bool) -> (String, Vec<String>) {
    let mut marks = Vec::new();
    let form = random.pick(&["N", "0xN", "N.0", "'N'", "&s N"]);
    let spelled = format!("seq: {}", form.replace('N', &seq.to_string()));
    let mut text = if is_folder {
        folder(name, 1)
    } else {
        request(name, 1)
    };
    if !is_folder {
        let auth = |token: &str| format!("  auth: {{type: bearer, token: {token}}}\n");
        let old = format!("OLD-{name}");
        text += &match random.below(4) {
            0 => auth("now"),
            1 => format!("{}runtime:\n{}", auth("now"), auth("now")),
            2 => {
                marks.push(old.clone());
                format!("{}runtime:\n{}", auth("now"), auth(&old))
            }
            _ => String::new(),
        };
    }
    text = text.replace("seq: 1", &spelled);
    if random.below(2) == 0 {
        marks.push(format!("# KEEP-{name}"));
        text = match random.below(3) {
            0 => format!("# KEEP-{name}\n{text}"),
            1 => text.replace(&spelled, &format!("{spelled} # KEEP-{name}")),
            _ => format!("{text}# KEEP-{name}\n"),
        };
    }
    if random.below(3) == 0 {
        // The writer would drop the last digit.
        text += &format!("note: 1.{seq}10\n");
        marks.push(format!("1.{seq}10"));
    }
    if random.below(3) == 0 {
        text.pop();
    }
    if random.below(3) == 0 {
        text = text.replace('\n', "\r\n");
    }
    (text, marks)
}

/// Every text under the collection, in one.
fn all_of(dir: &tempfile::TempDir) -> String {
    let texts = listing(dir.path()).into_iter().map(|(_, text)| text);
    texts.collect::<Vec<_>>().join("\n")
}

/// Cuts four items in a random order while another program adds comments. Returns how many
/// originals went.
fn cut_together(seed: u64) -> usize {
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut items = Vec::new();
    let mut marks = Vec::new();
    for (name, seq) in ["a", "b", "c", "d"].into_iter().zip(1..) {
        let is_folder = random.below(3) == 0;
        let (text, own) = text(&mut random, name, seq, is_folder);
        let (item, file) = if is_folder {
            (name.to_owned(), format!("{name}/folder.yml"))
        } else {
            (format!("{name}.yml"), format!("{name}.yml"))
        };
        items.push((item, file, text));
        marks.extend(own);
    }
    let mut files = vec![("opencollection.yml", ROOT)];
    files.extend(
        items
            .iter()
            .map(|(_, file, text)| (file.as_str(), text.as_str())),
    );
    let (from, mut c) = open(&files);
    let (to, mut other) = open(&[("opencollection.yml", ROOT)]);
    let late = |random: &mut Random, c: &mut Collection, marks: &mut Vec<String>| {
        let at = from.path().join(&items[random.below(4)].1);
        if random.below(3) == 0
            && let Ok(text) = fs::read_to_string(&at)
        {
            let mark = format!("# LATE-{}", marks.len());
            fs::write(at, format!("{mark}\n{text}")).expect("write");
            marks.push(mark);
        }
        if random.below(2) == 0 {
            c.reload();
        }
    };
    late(&mut random, &mut c, &mut marks);
    let mut taken: Vec<_> = (items.iter())
        .map(|(item, ..)| {
            let source = c.paste_source(&ip(item)).expect("source");
            (item, source.for_cut())
        })
        .collect();
    let mut went = 0;
    while !taken.is_empty() {
        let (item, (source, receipt)) = taken.remove(random.below(taken.len()));
        late(&mut random, &mut c, &mut marks);
        other.paste(&ItemPath::root(), &source).expect("pastes");
        late(&mut random, &mut c, &mut marks);
        went += usize::from(c.remove_copied(&ip(item), &receipt).is_ok());
        let (here, there) = (all_of(&from), all_of(&to));
        for mark in &marks {
            let found = here.contains(mark) || there.contains(mark);
            assert!(found, "seed {seed}: {mark} is gone\n{here}\n{there}");
        }
        assert!(!there.contains("OLD-"), "seed {seed}: {there}");
    }
    went
}

#[test]
fn nothing_is_lost_when_items_are_cut_together() {
    let went: usize = (0..300).map(cut_together).sum();
    // Both ends of a cut are met often enough to mean something.
    assert!((300..1100).contains(&went), "{went}");
}
