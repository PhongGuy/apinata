//! Exact put-back of a move or rename: the item returns to a given path, and every numbered
//! sibling in the recorded folders gets the seq it had, so an undo leaves nothing in a diff.

use super::{INFO_ORDER, io_error, numbered, write_folder};
use crate::collection::{Collection, sort_lists};
use crate::error::{DiskAction, TreeError};
use crate::in_place::{Kind, is_free};
use crate::item_path::ItemPath;
use crate::naming::Destination;
use yaml_serde::Value;

/// Each numbered item of some folders, with the seq it stores (if any) and its display name,
/// read before a move or rename so that [`Collection::place`] can put them back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SeqRecord {
    items: Vec<Recorded>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    path: ItemPath,
    seq: Option<u64>,
    name: String,
}

impl Collection {
    /// The numbered items of each folder in `dirs` as they stand now; an unknown folder adds
    /// nothing.
    pub fn seq_record(&self, dirs: &[ItemPath]) -> SeqRecord {
        let mut items: Vec<Recorded> = Vec::new();
        for dir in dirs {
            let Some(folder) = self.folder(dir) else {
                continue;
            };
            for n in numbered(dir, folder) {
                if !items.iter().any(|r| r.path == n.path) {
                    items.push(Recorded {
                        path: n.path,
                        seq: n.stored,
                        name: n.item.name,
                    });
                }
            }
        }
        SeqRecord { items }
    }

    /// Put the item at `item` back at the exact path `to`, with the display name and the seqs
    /// `record` holds for it and its siblings. `record` names items by where they were, so the
    /// entry at `to` is the item's own. Returns the item's new path.
    ///
    /// Fails before any write with `NotFound` for an unknown item or folder, `InvalidMove` for the
    /// root or a path under the item, `Taken` when anything is at `to` or the tree holds another
    /// item there, and `Conflict` when a file to rewrite changed on disk. Also fails before any
    /// write with `ChangedOnDisk`, `TargetChangedOnDisk`, `UnsafeName` or `Io` as
    /// [`Collection::move_item`] does, whether or not the item goes to another path. `Renumber`
    /// means the item is at `to` but its name or a seq could not be written.
    pub fn place(
        &mut self,
        item: &ItemPath,
        to: &ItemPath,
        record: &SeqRecord,
    ) -> Result<ItemPath, TreeError> {
        let invalid = || TreeError::InvalidMove { item: item.clone() };
        if !self.exists(item) {
            return Err(TreeError::NotFound { item: item.clone() });
        }
        let dir = to.parent().ok_or_else(invalid)?;
        let under = to.as_str().starts_with(&format!("{}/", item.as_str()));
        if item.parent().is_none() || under {
            return Err(invalid());
        }
        if self.folder(&dir).is_none() {
            return Err(TreeError::NotFound { item: dir });
        }
        let kind = Kind::of(self.folder(item).is_some());
        // Asked for its own path too: the name and the seqs are written through that path.
        self.check_move(item, &dir, kind)?;
        let new = to.to_path(&self.root);
        let old = item.to_path(&self.root);
        // An item kept for its unsaved edits has its path too, though the disk has nothing there.
        let held = to != item && self.exists(to);
        if held || !is_free(&old, &new).map_err(|e| io_error(&new, e))? {
            return Err(TreeError::Taken { path: new });
        }
        // Each recorded item by where it is now: the placed item is still at `item`.
        let now = |p: &ItemPath| if p == to { item.clone() } else { p.clone() };
        let name = (record.items.iter())
            .find(|r| r.path == *to)
            .map(|r| r.name.clone())
            .filter(|n| self.name_of(item).is_some_and(|cur| cur != n));
        let seqs: Vec<(ItemPath, Option<u64>)> = (record.items.iter())
            .filter(|r| self.stored_seq(&now(&r.path)).is_some_and(|s| s != r.seq))
            .map(|r| (r.path.clone(), r.seq))
            .collect();
        let mut checked: Vec<(ItemPath, u64)> = seqs.iter().map(|(p, _)| (now(p), 0)).collect();
        if name.is_some() {
            checked.push((item.clone(), 0));
        }
        self.check_targets(&checked)?;
        // The rename goes first, so a refused one leaves every file as it was.
        if to != item {
            self.rename_on_disk(item, &Destination::put_back(to), kind, DiskAction::Moved)?;
        }
        let placed = to.clone();
        let named = name.map_or(Ok(()), |name| self.write_name(&placed, &name));
        let written = named
            .and_then(|()| (seqs.iter()).try_for_each(|(path, seq)| self.write_stored(path, *seq)));
        if let Err(source) = written {
            self.catch_up();
            return Err(TreeError::Renumber {
                moved: placed,
                source: Box::new(source),
            });
        }
        for (path, _) in &seqs {
            if let Some(folder) = path.parent().and_then(|p| self.folder_mut(&p)) {
                sort_lists(folder);
            }
        }
        Ok(placed)
    }

    // The seq the item at `path` stores, or `None` inside when it stores none; `None` when
    // there is no such item.
    fn stored_seq(&self, path: &ItemPath) -> Option<Option<u64>> {
        if let Some(r) = self.request(path) {
            return Some(r.seq());
        }
        if let Some(o) = self.opaque_item(path) {
            return Some(o.seq());
        }
        self.folder(path).map(|f| f.seq())
    }

    fn name_of(&self, path: &ItemPath) -> Option<&str> {
        if let Some(r) = self.request(path) {
            return Some(r.name());
        }
        self.folder(path).map(|f| f.name())
    }

    pub(super) fn write_name(&mut self, path: &ItemPath, name: &str) -> Result<(), TreeError> {
        if let Some(r) = self.request_mut(path) {
            let doc = r.document_mut();
            return Ok(doc.write_info("name", Some(Value::from(name)), INFO_ORDER)?);
        }
        match self.folder_mut(path) {
            Some(folder) => write_folder(folder, Some(name), None),
            None => Ok(()),
        }
    }

    // Writes `seq`, or takes the stored seq out when the item had none.
    fn write_stored(&mut self, path: &ItemPath, seq: Option<u64>) -> Result<(), TreeError> {
        if let Some(seq) = seq {
            return self.write_seq(path, seq);
        }
        let doc = if let Some(r) = self.request_mut(path) {
            r.document_mut()
        } else if let Some(o) = self.opaque_item_mut(path) {
            o.document_mut()
        } else if let Some(file) = self.folder_mut(path).and_then(|f| f.file.as_mut()) {
            file.document_mut()
        } else {
            return Ok(());
        };
        Ok(doc.write_info("seq", None, INFO_ORDER)?)
    }
}
