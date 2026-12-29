//! Tracks the commands of one multi-item delete, move, paste, cut or undo, so the sidebar can
//! show a single summary toast instead of one per item.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use apinata_core::{ItemPath, TreeError};

use crate::command::{Notice, NoticeKind};
use crate::confirm::{Ask, Choice, delete_ask};
use crate::sidebar::multi::{Tally, tally_rows};
use crate::snapshot::{Row, RowKind};
use crate::ui::ToastKind;

/// What a batch does to each of its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// Every item is deleted.
    Delete,
    /// Every item is moved.
    Move,
    /// Every item is pasted as a copy.
    Paste,
    /// Every item comes back from the trash.
    Restore,
    /// Every item is the original of a cut, removed now that its copy is written.
    RemoveOriginal,
}

/// An item the trash can never hold, with the kind it had when it was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// Where it is in the collection.
    pub item: ItemPath,
    /// Whether it was a folder.
    pub folder: bool,
    /// Why the trash refused it, for display.
    pub why: String,
}

/// The commands one gesture sent to one collection and how each ended.
pub struct Batch {
    verb: Verb,
    root: PathBuf,
    // The open generation of `root` the commands went to; only its notices answer them.
    generation: u64,
    items: BTreeMap<u64, ItemPath>,
    outcomes: BTreeMap<u64, Result<(), String>>,
    // The failed commands whose item the trash can never hold.
    refused: BTreeMap<u64, Refusal>,
    // The failed commands whose item is partly gone.
    partly: BTreeSet<u64>,
    // Items no command could be sent for, with the reason; failures from the start.
    unsent: Vec<(ItemPath, String)>,
    // Side-effect warnings of tracked commands, each text once however many commands raised it.
    warnings: Vec<String>,
    // The trash tickets of tracked commands that moved their item to the trash.
    tickets: Vec<u64>,
    // The undo entry a restore is for, and the tickets it sent that can't be tried again.
    undoes: Option<(u64, BTreeSet<u64>)>,
    // Pasted commands whose source had unsaved edits the copy left out.
    unsaved: BTreeSet<u64>,
    // Whether the paste was a cut, which leaves an unsaved source in place.
    cut: bool,
    // Whether the commands move their items to the trash.
    to_trash: bool,
    // Whether the commands delete for good what the trash cannot hold.
    for_good: bool,
    // What those commands deleted, at the path the collection found it.
    deleted: Vec<(u64, ItemPath)>,
    // Whether a Ctrl+Z pressed before the batch finished waits to undo it.
    undo_owed: bool,
}

impl Batch {
    /// A batch of `verb` over the commands `sent` (id and item) to the instance `generation`
    /// of the collection at `root`.
    pub fn new(verb: Verb, root: PathBuf, generation: u64, sent: Vec<(u64, ItemPath)>) -> Batch {
        Batch {
            verb,
            root,
            generation,
            items: sent.into_iter().collect(),
            outcomes: BTreeMap::new(),
            refused: BTreeMap::new(),
            partly: BTreeSet::new(),
            unsent: Vec::new(),
            warnings: Vec::new(),
            tickets: Vec::new(),
            undoes: None,
            unsaved: BTreeSet::new(),
            cut: false,
            to_trash: false,
            for_good: false,
            deleted: Vec::new(),
            undo_owed: false,
        }
    }

    /// Adds the commands of `ids` to the pastes of a source with unsaved edits, each counted
    /// once; `cut` says the sources stay in place, and holds for the batch once said.
    pub fn note_unsaved(&mut self, ids: Vec<u64>, cut: bool) {
        self.unsaved.extend(ids);
        self.cut |= cut;
    }

    /// The notice for the pastes of unsaved sources that succeeded, or None when none did.
    pub fn unsaved_notice(&self) -> Option<String> {
        let pasted = (self.unsaved.iter())
            .filter(|id| matches!(self.outcomes.get(id), Some(Ok(()))))
            .count();
        if pasted == 0 {
            return None;
        }
        let tail = if self.cut {
            "unsaved edits were not copied and the original was left in place."
        } else {
            "unsaved edits were not copied."
        };
        let noun = if pasted == 1 { "item" } else { "items" };
        Some(format!(
            "Pasted the saved version of {pasted} {noun}; {tail}"
        ))
    }

    /// Notes that the batch restores `tickets` of the undo entry `id`.
    pub fn undoing(mut self, id: u64, tickets: BTreeSet<u64>) -> Batch {
        self.undoes = Some((id, tickets));
        self
    }

    /// The undo entry noted by `undoing`, and those of its tickets that are used up once the
    /// batch is finished: every one sent but not answered with `NotRestored`.
    pub fn undoes(&self) -> Option<(u64, &BTreeSet<u64>)> {
        self.undoes.as_ref().map(|(id, used)| (*id, used))
    }

    /// Marks the batch as deletes into the trash, which an undo can take back.
    pub fn into_trash(mut self) -> Batch {
        self.to_trash = true;
        self
    }

    /// Marks the batch as deletes for good, which no undo takes back.
    pub fn for_good(mut self) -> Batch {
        self.for_good = true;
        self
    }

    /// Notes items of the batch no command could be sent for, each with the reason.
    pub fn with_unsent(mut self, unsent: Vec<(ItemPath, String)>) -> Batch {
        self.unsent = unsent;
        self
    }

    /// The items a delete for good removed, with their commands; empty for any other batch.
    pub fn deleted(&self) -> Vec<(u64, ItemPath)> {
        self.deleted.clone()
    }

    /// Whether a Ctrl+Z can still claim this batch: a delete into the trash that has not
    /// reported, and that no earlier press claimed.
    pub fn awaits_undo(&self) -> bool {
        self.to_trash && !self.undo_owed
    }

    /// Asks for the batch to be undone as soon as it finishes.
    pub fn owe_undo(&mut self) {
        self.undo_owed = true;
    }

    /// Whether a Ctrl+Z claimed the batch while it was still landing.
    pub fn undo_owed(&self) -> bool {
        self.undo_owed
    }

    /// The tickets that undo this batch's deletes, in the order the notices came.
    pub fn tickets(&self) -> &[u64] {
        &self.tickets
    }

    /// The Undo toast's text: the item's name, or a count when there are several.
    pub fn trashed_message(&self) -> String {
        match self.tickets.as_slice() {
            [ticket] => {
                let name = self.items.get(ticket).map_or("item", |i| i.file_name());
                format!("Deleted \"{}\"", name.strip_suffix(".yml").unwrap_or(name))
            }
            all => format!("Deleted {}", items_label(all.len())),
        }
    }

    /// The trashed items with the tickets that restore them, in the order the notices came.
    pub fn trashed(&self) -> Vec<(u64, ItemPath)> {
        (self.tickets.iter())
            .filter_map(|t| Some((*t, self.items.get(t)?.clone())))
            .collect()
    }

    /// The toast for a finished restore where every item came back, or None otherwise; a
    /// failure is told by `summary` instead.
    pub fn restored_message(&self) -> Option<String> {
        let clean = self.unsent.is_empty() && self.outcomes.values().all(Result::is_ok);
        if self.verb != Verb::Restore || self.items.is_empty() || !self.is_finished() || !clean {
            return None;
        }
        Some(match self.items.values().collect::<Vec<_>>().as_slice() {
            [item] => {
                let name = item.file_name();
                format!("Restored \"{}\"", name.strip_suffix(".yml").unwrap_or(name))
            }
            all => format!("Restored {}", items_label(all.len())),
        })
    }

    /// The items of a restore that came back, which a redo can delete again.
    pub fn restored(&self) -> Vec<ItemPath> {
        if self.verb != Verb::Restore {
            return Vec::new();
        }
        (self.items.iter())
            .filter(|(id, _)| matches!(self.outcomes.get(id), Some(Ok(()))))
            .map(|(_, item)| item.clone())
            .collect()
    }

    /// The item of each tracked command.
    pub fn paths(&self) -> impl Iterator<Item = &ItemPath> {
        self.items.values()
    }

    /// The collection the batch was sent to.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The open generation of the collection the batch was sent to.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether command `id` of the instance `generation` of `root` is one of this batch's.
    pub fn tracks(&self, root: &Path, generation: u64, id: u64) -> bool {
        root == self.root && generation == self.generation && self.items.contains_key(&id)
    }

    /// Notes the notice when it is about a tracked command of the instance `generation` of
    /// `root`; true when it was.
    pub fn record(&mut self, root: &Path, generation: u64, notice: &Notice) -> bool {
        if root != self.root
            || generation != self.generation
            || !self.items.contains_key(&notice.command)
        {
            return false;
        }
        // A warning does not decide the command's outcome: its own notice does.
        if let NoticeKind::Warnings(texts) = &notice.kind {
            for text in texts {
                if !self.warnings.contains(text) {
                    self.warnings.push(text.clone());
                }
            }
            return true;
        }
        if let NoticeKind::Trashed { item, ticket } = &notice.kind {
            self.tickets.push(*ticket);
            // A move still in flight may have changed the path since the delete was sent.
            self.items.insert(notice.command, item.clone());
        }
        if let NoticeKind::Deleted(item) = &notice.kind
            && self.for_good
        {
            self.deleted.push((notice.command, item.clone()));
        }
        if let NoticeKind::CannotTrash { item, folder, why } = &notice.kind {
            let refusal = Refusal {
                item: item.clone(),
                folder: *folder,
                why: why.clone(),
            };
            self.refused.insert(notice.command, refusal);
        }
        if let NoticeKind::NotRestored { ticket, .. } = &notice.kind
            && let Some((_, used)) = &mut self.undoes
        {
            used.remove(ticket);
        }
        if let NoticeKind::PartlyDeleted { .. } = &notice.kind {
            self.partly.insert(notice.command);
        }
        // An item that was already there neither moved nor failed, so the summary leaves it out.
        if let NoticeKind::Unmoved(_) = &notice.kind {
            self.items.remove(&notice.command);
            self.outcomes.remove(&notice.command);
            return true;
        }
        let outcome = match &notice.kind {
            NoticeKind::Deleted(_) | NoticeKind::Trashed { .. } | NoticeKind::Moved { .. } => {
                Ok(())
            }
            NoticeKind::Created(_) if self.verb == Verb::Paste => Ok(()),
            NoticeKind::Restored(_) if self.verb == Verb::Restore => Ok(()),
            NoticeKind::Failed { message, .. } => Err(message.clone()),
            NoticeKind::PartlyDeleted { why, .. } | NoticeKind::NotRestored { why, .. } => {
                Err(why.clone())
            }
            NoticeKind::CannotTrash { why, .. } => {
                Err(TreeError::TrashCannotHold { why: why.clone() }.to_string())
            }
            NoticeKind::NotFound(_) => Err("it no longer exists".to_owned()),
            NoticeKind::Stale(_) => Err("it changed on disk".to_owned()),
            _ => return false,
        };
        self.outcomes.insert(notice.command, outcome);
        true
    }

    /// Counts tracked commands up to `acked` that produced no notice as done, except a
    /// restore: its silence means the ticket was unknown, so the item did not come back.
    pub fn settle(&mut self, acked: u64) {
        let silent = match self.verb {
            Verb::Restore => Err("it is no longer in the trash".to_owned()),
            _ => Ok(()),
        };
        for id in self.items.keys().filter(|id| **id <= acked) {
            self.outcomes.entry(*id).or_insert_with(|| silent.clone());
        }
    }

    /// Whether every tracked command has an outcome.
    pub fn is_finished(&self) -> bool {
        self.outcomes.len() == self.items.len()
    }

    /// Takes the items a permanent delete can be offered for out of the batch, in command
    /// order, so its summary no longer counts them. Left in, they are failures like any other.
    pub fn take_refused(&mut self) -> Vec<Refusal> {
        let refused = std::mem::take(&mut self.refused);
        // Both maps lose the same ids, so a finished batch stays finished.
        for id in refused.keys() {
            self.items.remove(id);
            self.outcomes.remove(id);
        }
        refused.into_values().collect()
    }

    /// The toast kind and text, or None when nothing failed and nothing warned. A batch where
    /// nothing was done is an error; a partial one, or one with only side-effect warnings, is a
    /// warning. An original of a cut that stayed is a warning too, since its copy was written.
    pub fn summary(&self) -> Option<(ToastKind, String)> {
        let total = self.items.len() + self.unsent.len();
        let answered = (self.outcomes.iter()).filter_map(|(id, outcome)| {
            let why = outcome.as_ref().err()?;
            // A lone item needs no such note: the sentence before it says so.
            let part = if total > 1 && self.partly.contains(id) {
                "only part of it was deleted: "
            } else {
                ""
            };
            Some(format!("{} ({part}{why})", self.items[id].file_name()))
        });
        let unsent =
            (self.unsent.iter()).map(|(item, why)| format!("{} ({why})", item.file_name()));
        let failed: Vec<String> = answered.chain(unsent).collect();
        if failed.is_empty() {
            return (!self.warnings.is_empty())
                .then(|| (ToastKind::Warning, self.warnings.join(". ")));
        }
        let done = self.outcomes.values().filter(|o| o.is_ok()).count();
        let could_not = |past, bare| format!("{past} {done} of {total}. Could not {bare}");
        let start = match self.verb {
            Verb::Delete => could_not("Deleted", "delete"),
            Verb::Move => could_not("Moved", "move"),
            Verb::Paste => could_not("Pasted", "paste"),
            Verb::Restore => could_not("Restored", "restore"),
            Verb::RemoveOriginal => originals_kept(failed.len(), total, !self.partly.is_empty()),
        };
        let mut text = format!("{start}: {}", failed.join(", "));
        for warning in &self.warnings {
            text.push_str(". ");
            text.push_str(warning);
        }
        let kind = if done == 0 && self.verb != Verb::RemoveOriginal {
            ToastKind::Error
        } else {
            ToastKind::Warning
        };
        Some((kind, text))
    }
}

/// How the notice starts for a cut that left `kept` of its `total` originals; `partly` says some
/// of what stayed is no longer whole.
fn originals_kept(kept: usize, total: usize, partly: bool) -> String {
    if total == 1 {
        return if partly {
            "Pasted a complete copy, but only part of the original was deleted".to_owned()
        } else {
            "Pasted a copy, but the original was left in place".to_owned()
        };
    }
    let were = if kept == 1 { "was" } else { "were" };
    let how = if partly {
        "not fully removed"
    } else {
        "left in place"
    };
    format!("Pasted copies, but {kept} of {total} originals {were} {how}")
}

/// What a Ctrl+Z in the tree does while batches are landing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoClaim {
    /// The newest batch is a delete into the trash; it is undone as soon as it lands.
    Owed,
    /// The newest batch is a delete for good, so the key does nothing.
    Wait,
    /// Neither is landing: undo the newest finished step.
    Newest,
}

/// What a Ctrl+Z does now, by the newest of `batches` that deletes into the trash or for good.
/// Marks an `Owed` batch.
pub fn claim_undo(batches: &mut [Batch]) -> UndoClaim {
    let newest = (batches.iter_mut().rev()).find(|b| b.for_good || b.awaits_undo());
    match newest {
        Some(batch) if batch.for_good => UndoClaim::Wait,
        Some(batch) => {
            batch.owe_undo();
            UndoClaim::Owed
        }
        None => UndoClaim::Newest,
    }
}

/// The Undo toast's text for items removed by something other than a sidebar delete, such as
/// a spec update: the item's name, or a count when there are several.
pub fn removed_message(trashed: &[(u64, ItemPath)]) -> String {
    match trashed {
        [(_, item)] => {
            let name = item.file_name();
            format!("Removed \"{}\"", name.strip_suffix(".yml").unwrap_or(name))
        }
        all => format!("Removed {}", items_label(all.len())),
    }
}

/// "1 item" or "5 items".
pub fn items_label(n: usize) -> String {
    if n == 1 {
        "1 item".to_owned()
    } else {
        format!("{n} items")
    }
}

/// The detail line shared by the bulk prompts, before any permanence note: the `unpicked` rows
/// a selected folder takes along (or that folders go whole when there are none) and lost edits.
fn bulk_detail(items: Tally, unpicked: Tally, dirty: bool, permanent: bool) -> Option<String> {
    let count = |n: usize, noun: &str| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
    let along: Vec<String> = [
        (unpicked.requests, "request"),
        (unpicked.others, "other file"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, noun)| count(n, noun))
    .collect();
    let folder = match (items.folders, along.is_empty()) {
        (0, _) => None,
        (_, true) => Some("Folders are deleted with everything inside them.".to_owned()),
        (f, false) => Some(format!(
            "{} in {} {} not selected and will be deleted too.",
            along.join(" and "),
            if f == 1 {
                "this folder"
            } else {
                "these folders"
            },
            if unpicked.requests + unpicked.others == 1 {
                "was"
            } else {
                "were"
            },
        )),
    };
    let parts: Vec<String> = folder
        .into_iter()
        .chain(dirty.then(|| lost_edits(permanent).to_owned()))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The sentence about edits a delete drops: Undo brings the items back without them, and a
/// `permanent` delete has no Undo to speak of.
fn lost_edits(permanent: bool) -> &'static str {
    if permanent {
        "Unsaved edits are lost."
    } else {
        "Unsaved edits are lost, and Undo doesn't bring them back."
    }
}

/// The prompt for deleting one row; `dirty` says unsaved edits go with it. `permanent` says the
/// delete cannot be undone, as it is when there is no trash, and makes Cancel the default so a
/// stray Enter keeps the files.
pub fn single_delete_ask(name: &str, folder: bool, permanent: bool, dirty: bool) -> Ask {
    let parts: Vec<&str> = [
        folder.then_some("Everything inside it is deleted too."),
        dirty.then(|| lost_edits(permanent)),
        permanent.then_some("This is permanent."),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut ask = delete_ask(format!("Delete \"{name}\"?"), None);
    ask.detail = (!parts.is_empty()).then(|| parts.join(" ").into());
    if permanent {
        ask.default = ask.cancel;
    }
    ask
}

/// `bulk_delete_ask` for when there is no trash: the detail ends by saying it is permanent,
/// and Cancel is the default.
pub fn permanent_delete_ask(items: Tally, unpicked: Tally, dirty: bool) -> Ask {
    let mut ask = bulk_delete_ask(items, unpicked, dirty);
    ask.detail = Some(match bulk_detail(items, unpicked, dirty, true) {
        Some(text) => format!("{text} This is permanent.").into(),
        None => "This is permanent.".into(),
    });
    ask.default = ask.cancel;
    ask
}

/// The delete prompt for a multi-selection of `items`; `unpicked` counts the rows inside
/// selected folders that were not selected themselves.
pub fn bulk_delete_ask(items: Tally, unpicked: Tally, dirty: bool) -> Ask {
    let mut ask = delete_ask(format!("Delete {}?", items.describe()), None);
    ask.detail = bulk_detail(items, unpicked, dirty, false).map(Into::into);
    ask
}

/// The question for deleting `items` into the trash again when unsaved edits go with them. An
/// item can have lost its row in `rows` since its file went; then file names say what is meant.
pub(super) fn redo_delete_ask(items: &[ItemPath], rows: &[Row]) -> Ask {
    let found: Vec<&Row> = rows.iter().filter(|r| items.contains(&r.path)).collect();
    if let [item] = items {
        return match found.first() {
            Some(row) => single_delete_ask(&row.name, row.kind == RowKind::Folder, false, true),
            None => single_delete_ask(item.file_name(), false, false, true),
        };
    }
    let all_found = found.len() == items.len();
    let tally = tally_rows(found);
    if all_found {
        return bulk_delete_ask(tally, Tally::default(), true);
    }
    let mut parts = vec![listed_items(items.iter().map(ItemPath::file_name))];
    parts.extend(bulk_detail(tally, Tally::default(), true, false));
    let mut ask = delete_ask(format!("Delete {}?", items_label(items.len())), None);
    ask.detail = Some(parts.join(" ").into());
    ask
}

/// The question for deleting `refused`, which is not empty, for good. Cancel is the default.
pub fn delete_for_good_ask(refused: &[Refusal], dirty: bool) -> Ask {
    let title = match refused {
        [one] => format!("Delete \"{}\" for good?", one.item),
        all => format!("Delete {} for good?", items_label(all.len())),
    };
    let mut parts = vec![refusal_reason(refused)];
    if refused.len() > 1 {
        parts.push(listed_items(refused.iter().map(|r| r.item.as_str())));
    }
    if refused.iter().any(|r| r.folder) {
        let inside = match refused {
            [_] => "Everything inside it is deleted too.",
            _ => "Folders are deleted with everything inside them.",
        };
        parts.push(inside.to_owned());
    }
    if dirty {
        parts.push("Unsaved edits are lost.".to_owned());
    }
    parts.push("This is permanent.".to_owned());
    let mut ask = delete_ask(title, None);
    ask.detail = Some(parts.join(" ").into());
    ask.choices[1] = Choice {
        id: "confirm-delete-for-good",
        label: "Delete for good".into(),
        danger: true,
    };
    ask.default = ask.cancel;
    ask
}

/// Why the bin refused, as a sentence true of every item. Several items share a reason only
/// when it does not speak of one ("it is too large", "its path is too long").
fn refusal_reason(refused: &[Refusal]) -> String {
    let why = refused.first().map_or("", |r| r.why.as_str());
    let fits_all = refused.iter().all(|r| r.why == why) && !why.starts_with("it");
    let mut letters = why.chars();
    match letters.next() {
        Some(first) if refused.len() == 1 || fits_all => {
            format!("{}{}.", first.to_uppercase(), letters.as_str())
        }
        _ => "The Recycle Bin can't take them.".to_owned(),
    }
}

/// The items by name, the first five of them named and the rest counted.
fn listed_items<'n>(items: impl ExactSizeIterator<Item = &'n str>) -> String {
    const NAMED: usize = 5;
    let more = items.len().saturating_sub(NAMED);
    let names: Vec<String> = items.take(NAMED).map(|n| format!("\"{n}\"")).collect();
    let more = match more {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    format!("Items: {}{more}.", names.join(", "))
}
