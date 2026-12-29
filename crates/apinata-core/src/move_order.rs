//! The numbers a move gives the items of a folder, worked out from the order the folder shows.
//! The lists here are in that order: folders first, then the other items.

/// One item as its folder shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) folder: bool,
    /// The seq its file stores.
    pub(crate) seq: Option<u64>,
}

/// Where a moved item goes, by index into the other items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    Before(usize),
    After(usize),
    /// Last of its kind; `next` is the seq a new item in the folder would get.
    Last {
        next: u64,
    },
}

/// The seqs to write; a file that already stores its number is not in it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Numbers {
    /// The other items, by index.
    pub(crate) others: Vec<(usize, u64)>,
    pub(crate) item: Option<u64>,
}

/// The index at which `item` goes in when it lands at `to` among `others`.
pub(crate) fn landing(others: &[Listed], item: Listed, to: Slot) -> usize {
    let folders = others.iter().take_while(|o| o.folder).count();
    let at = match to {
        Slot::Before(t) => t,
        Slot::After(t) => t + 1,
        Slot::Last { .. } => others.len(),
    };
    if item.folder {
        at.min(folders)
    } else {
        at.max(folders)
    }
}

/// The item among `others` that `item` goes next to when it lands at `to`, and whether it goes
/// below it. That is the target when it is of the item's kind, or else the last of the folders or
/// the first of the other items. `None` when `others` holds none of its kind.
pub(crate) fn neighbour(others: &[Listed], item: Listed, to: Slot) -> Option<(usize, bool)> {
    let same_kind = |t: usize| others[t].folder == item.folder;
    match to {
        Slot::Before(t) if same_kind(t) => return Some((t, false)),
        Slot::After(t) if same_kind(t) => return Some((t, true)),
        _ => {}
    }
    let at = landing(others, item, to);
    if at > 0 && same_kind(at - 1) {
        return Some((at - 1, true));
    }
    (at < others.len() && same_kind(at)).then_some((at, false))
}

/// The numbers that show `item` at `to` among `others`. `from` is the index in `others` it stood
/// at when it is already in this folder; a move that leaves the order as it is writes nothing.
/// Folders are shown first, so one put beside a request goes last of the folders, and a request
/// put beside a folder goes first of the requests.
pub(crate) fn place(others: &[Listed], item: Listed, from: Option<usize>, to: Slot) -> Numbers {
    place_past(others, item, from, to, 1)
}

/// [`place`] with a number for `item` of at least `least`, from which the ones after it count on.
pub(crate) fn place_past(
    others: &[Listed],
    item: Listed,
    from: Option<usize>,
    to: Slot,
    least: u64,
) -> Numbers {
    if from == Some(landing(others, item, to)) {
        return Numbers::default();
    }
    // With every other item numbered, a number past them all is enough.
    if let Slot::Last { next } = to
        && others.iter().all(|o| o.seq.is_some_and(|s| s > 0))
    {
        return Numbers {
            others: Vec::new(),
            item: (item.seq != Some(next)).then_some(next),
        };
    }
    let merged = merged(others);
    let beside = |t: usize, below: bool| {
        let found = merged.iter().position(|&i| i == t);
        found.map_or(merged.len(), |p| p + usize::from(below))
    };
    let slot = match (neighbour(others, item, to), to) {
        (Some((t, below)), _) => beside(t, below),
        (None, Slot::Before(t)) => beside(t, false),
        (None, Slot::After(t)) => beside(t, true),
        (None, Slot::Last { .. }) => merged.len(),
    };
    let mut order: Vec<Option<usize>> = merged.into_iter().map(Some).collect();
    order.insert(slot, None);
    let mut numbers = Numbers::default();
    let mut seq = 0u64;
    for who in order {
        seq = seq.saturating_add(1);
        if who.is_none() {
            seq = seq.max(least);
        }
        match who {
            Some(i) if others[i].seq != Some(seq) => numbers.others.push((i, seq)),
            None if item.seq != Some(seq) => numbers.item = Some(seq),
            _ => {}
        }
    }
    numbers
}

/// The numbers 1..n for the items a moved one left behind, in the order they are shown.
pub(crate) fn close_up(others: &[Listed]) -> Vec<(usize, u64)> {
    (merged(others).into_iter().zip(1u64..))
        .filter(|&(i, seq)| others[i].seq != Some(seq))
        .collect()
}

/// Folders and other items share one numbering, so the two lists merge by stored seq, a folder
/// first on a tie and an item without one, or at 0, last. Each list keeps its own order.
fn merged(items: &[Listed]) -> Vec<usize> {
    let key = |i: usize| items[i].seq.filter(|&s| s > 0).unwrap_or(u64::MAX);
    let folders = items.iter().take_while(|i| i.folder).count();
    let (mut f, mut r) = (0, folders);
    let mut out = Vec::with_capacity(items.len());
    while f < folders || r < items.len() {
        if r == items.len() || (f < folders && key(f) <= key(r)) {
            out.push(f);
            f += 1;
        } else {
            out.push(r);
            r += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequence::sort_by_name_then_seq;

    const SEQS: [Option<u64>; 5] = [None, Some(0), Some(1), Some(2), Some(7)];

    /// Item `n` of the 10: a folder or not, with each of `SEQS`.
    fn nth(n: usize) -> Listed {
        Listed {
            folder: n.is_multiple_of(2),
            seq: SEQS[n / 2],
        }
    }

    /// Every folder of `len` items, each in file name order.
    fn folders_of(len: u32) -> impl Iterator<Item = Vec<Listed>> {
        (0..10usize.pow(len)).map(move |n| (0..len).map(|d| nth(n / 10usize.pow(d) % 10)).collect())
    }

    /// The indexes of `items` in the order the tree shows them, their file names being in index
    /// order: folders by name with each seq spliced in, then the rest by seq, the seq-less last.
    fn shown(items: &[Listed]) -> Vec<usize> {
        const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];
        let (folders, mut rest): (Vec<usize>, Vec<usize>) =
            (0..items.len()).partition(|&i| items[i].folder);
        rest.sort_by_key(|&i| (items[i].seq.is_none(), items[i].seq, i));
        let mut out = sort_by_name_then_seq(folders, |&i| NAMES[i], |&i| items[i].seq);
        out.extend(rest);
        out
    }

    /// `order` with the item out and back in where `to` says, folders still first. This knows
    /// nothing of seqs, so it is the answer the numbers must give.
    fn wanted(items: &[Listed], others: &[usize], item: usize, to: Slot) -> Vec<usize> {
        let mut order = others.to_vec();
        order.insert(
            match to {
                Slot::Before(t) => t,
                Slot::After(t) => t + 1,
                Slot::Last { .. } => others.len(),
            },
            item,
        );
        let (mut out, rest): (Vec<usize>, Vec<usize>) =
            order.into_iter().partition(|&i| items[i].folder);
        out.extend(rest);
        out
    }

    /// Puts `items[item]` at every slot among the others and checks each result; `stays` when it
    /// is already in the folder. Returns how many moves it made.
    fn check(items: &[Listed], item: usize, stays: bool) -> usize {
        let before = shown(items);
        let others: Vec<usize> = before.iter().copied().filter(|&i| i != item).collect();
        let listed: Vec<Listed> = others.iter().map(|&i| items[i]).collect();
        let from = before.iter().position(|&i| i == item).filter(|_| stays);
        let highest = listed.iter().filter_map(|o| o.seq).max().unwrap_or(0);
        let next = highest.max(listed.len() as u64) + 1;
        let slots = (0..others.len()).flat_map(|t| [Slot::Before(t), Slot::After(t)]);
        let slots: Vec<Slot> = slots.chain([Slot::Last { next }]).collect();
        for &to in &slots {
            let numbers = place(&listed, items[item], from, to);
            let mut after = items.to_vec();
            let own = numbers.item.map(|seq| (item, seq));
            let written = (numbers.others.iter().map(|&(i, seq)| (others[i], seq))).chain(own);
            for (i, seq) in written {
                assert_ne!(after[i].seq, Some(seq), "{items:?} {item} {to:?}: no news");
                after[i].seq = Some(seq);
            }
            let want = wanted(items, &others, item, to);
            assert_eq!(shown(&after), want, "{items:?} {item} {to:?}: {numbers:?}");
            if stays && want == before {
                assert_eq!(numbers, Numbers::default(), "{items:?} {item} {to:?}");
                continue;
            }
            // Another reader may order a missing or shared seq its own way, so none is left.
            let mut seqs: Vec<Option<u64>> = after.iter().map(|i| i.seq).collect();
            seqs.sort_unstable();
            let numbered = listed.iter().all(|o| o.seq.is_some_and(|s| s > 0));
            if matches!(to, Slot::Last { .. }) && numbered {
                assert!(numbers.others.is_empty(), "{items:?} {item} {to:?}");
                assert_eq!(after[item].seq, Some(next), "{items:?} {item} {to:?}");
            } else {
                let all: Vec<Option<u64>> = (1..=items.len() as u64).map(Some).collect();
                assert_eq!(seqs, all, "{items:?} {item} {to:?}");
            }
        }
        slots.len()
    }

    #[test]
    fn every_move_in_a_folder_of_four_lands_where_it_was_put() {
        let mut moves = 0;
        for items in (1..=4).flat_map(folders_of) {
            moves += (0..items.len())
                .map(|i| check(&items, i, true))
                .sum::<usize>();
        }
        assert_eq!(moves, 295_610);
    }

    #[test]
    fn every_move_into_a_folder_of_three_lands_where_it_was_put() {
        // The last item is the one that comes from another folder.
        let moves: usize = (1..=4)
            .flat_map(folders_of)
            .map(|items| check(&items, items.len() - 1, false))
            .sum();
        assert_eq!(moves, 75_310);
    }

    #[test]
    fn what_a_moved_item_leaves_behind_keeps_its_order_and_closes_up() {
        let mut folders = 0;
        for items in (0..=4).flat_map(folders_of) {
            let before = shown(&items);
            let listed: Vec<Listed> = before.iter().map(|&i| items[i]).collect();
            let mut after = items.clone();
            for (i, seq) in close_up(&listed) {
                assert_ne!(after[before[i]].seq, Some(seq), "{items:?}: no news");
                after[before[i]].seq = Some(seq);
            }
            assert_eq!(shown(&after), before, "{items:?}");
            let mut seqs: Vec<Option<u64>> = after.iter().map(|i| i.seq).collect();
            seqs.sort_unstable();
            assert!(
                seqs.iter().copied().eq((1..=items.len() as u64).map(Some)),
                "{items:?}"
            );
            folders += 1;
        }
        assert_eq!(folders, 11_111);
    }

    /// `(folder, seq)` rows.
    fn rows(rows: &[(bool, u64)]) -> Vec<Listed> {
        (rows.iter())
            .map(|&(folder, seq)| Listed {
                folder,
                seq: (seq > 0).then_some(seq),
            })
            .collect()
    }

    #[test]
    fn a_drop_beside_a_sibling_writes_only_the_numbers_that_change() {
        let (others, item) = (
            rows(&[(false, 1), (false, 2), (false, 4)]),
            rows(&[(false, 3)])[0],
        );
        let up = place(&others, item, Some(2), Slot::Before(1));
        assert_eq!((up.others, up.item), (vec![(1, 3)], Some(2)));
        let first = place(&others, item, Some(2), Slot::Before(0));
        assert_eq!((first.others, first.item), (vec![(0, 2), (1, 3)], Some(1)));
    }

    #[test]
    fn a_folder_between_two_requests_keeps_its_number() {
        // Shown: the folder at 2, then requests at 1, 3 and 4. The last request goes above 3.
        let others = rows(&[(true, 2), (false, 1), (false, 3)]);
        let item = rows(&[(false, 4)])[0];
        let moved = place(&others, item, Some(3), Slot::Before(2));
        assert_eq!((moved.others, moved.item), (vec![(2, 4)], Some(3)));
        // On a tie the folder counts first, so it keeps its 1 as well.
        assert_eq!(close_up(&rows(&[(true, 1), (false, 1)])), [(1, 2)]);
    }

    #[test]
    fn a_seq_of_zero_counts_as_none() {
        let folder = rows(&[(true, 1)])[0];
        let zero = Listed {
            folder: false,
            seq: Some(0),
        };
        assert_eq!(close_up(&[folder, zero]), [(1, 2)]);
    }

    #[test]
    fn a_number_that_is_missing_is_written_even_when_it_is_1() {
        let (none, first) = (rows(&[(false, 0)])[0], rows(&[(false, 1)])[0]);
        let moved = place(&[first], none, Some(1), Slot::Before(0));
        assert_eq!((moved.others, moved.item), (vec![(0, 2)], Some(1)));
        assert_eq!(close_up(&[none]), [(0, 1)]);
    }

    #[test]
    fn an_item_put_last_takes_the_next_number_and_leaves_the_others_alone() {
        let others = rows(&[(true, 3), (false, 3), (false, 9)]);
        let item = rows(&[(false, 1)])[0];
        let moved = place(&others, item, Some(1), Slot::Last { next: 10 });
        assert_eq!((moved.others, moved.item), (vec![], Some(10)));
        let same = Listed {
            seq: Some(10),
            ..item
        };
        let moved = place(&others, same, None, Slot::Last { next: 10 });
        assert_eq!(moved, Numbers::default(), "it already stores that number");
    }
}
